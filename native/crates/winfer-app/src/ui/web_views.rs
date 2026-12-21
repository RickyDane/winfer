//! The web views laid over GPUI's view: plugin pages, HTML files, live pages in the chat, desktop
//! cards. [`place`] and [`show`] put them there; on macOS they also need help to get the keyboard
//! and the cursor, being subviews of GPUI's view, which doesn't know of them:
//! - AppKit offers arrows, Backspace and the like to every view before the focused one gets them,
//!   and a page passes on what it has no use for. GPUI hands such a key to its text input context,
//!   and macOS types the key's raw character (U+007F, U+001C...) where text is being edited: in the
//!   page.
//! - GPUI covers its whole view with one cursor, which wins over the page's own.
//!
//! So GPUI's view class gets a few methods at run time. Chromium's pages (`winfer_cef`) lie below
//! GPUI's view and have their own; both keep calling what was there before.

use wry::{Rect, WebView};

/// Before the app's first window.
pub fn prepare() {
    #[cfg(target_os = "macos")]
    mac::prepare();
}

pub fn place(webview: &WebView, at: Rect) {
    changing(webview, || _ = webview.set_bounds(at));
}

pub fn show(webview: &WebView, visible: bool) {
    changing(webview, || _ = webview.set_visible(visible));
}

#[cfg(target_os = "macos")]
use mac::changing;

#[cfg(not(target_os = "macos"))]
fn changing(_: &WebView, change: impl FnOnce()) {
    change();
}

#[cfg(target_os = "macos")]
mod mac {
    use objc2::ffi::{class_addMethod, class_replaceMethod};
    use objc2::runtime::{AnyClass, AnyObject, Bool, Imp, Sel};
    use objc2::{class, msg_send, sel};
    use objc2_app_kit::{NSEvent, NSEventModifierFlags, NSView};
    use objc2_foundation::{NSPoint, NSRect, NSSize};
    use std::sync::{Once, OnceLock};
    use wry::{WebView, WebViewExtMacOS};

    type Key = extern "C" fn(*mut AnyObject, Sel, *mut AnyObject) -> Bool;

    /// What GPUI's view did with key equivalents before.
    static KEY_EQUIVALENT: OnceLock<Key> = OnceLock::new();

    fn is_web_view(view: &NSView) -> bool {
        // WebKit is there once the first web view is.
        AnyClass::get(c"WKWebView").is_some_and(|class| {
            // SAFETY: NSObject's own method, with a class.
            unsafe { msg_send![view, isKindOfClass: class] }
        })
    }

    /// Whether a web view in GPUI view `host` has the keyboard.
    fn web_view_has_keyboard(host: &NSView) -> bool {
        let Some(focused) = host.window().and_then(|w| w.firstResponder()).and_then(|r| r.downcast::<NSView>().ok()) else { return false };
        host.subviews().iter().any(|view| focused.isDescendantOf(&view) && is_web_view(&view))
    }

    /// Plain keys are the page's; what it has no use for comes back as a key press. Shortcuts stay the
    /// app's first.
    extern "C" fn key_equivalent(this: *mut AnyObject, sel: Sel, event: *mut AnyObject) -> Bool {
        // SAFETY: AppKit passes the live view and event.
        let (view, flags) = unsafe { (&*(this as *const NSView), (*(event as *const NSEvent)).modifierFlags()) };
        if !flags.intersects(NSEventModifierFlags::Command | NSEventModifierFlags::Control) && web_view_has_keyboard(view) {
            return Bool::NO;
        }
        KEY_EQUIVALENT.get().map_or(Bool::NO, |original| original(this, sel, event))
    }

    /// None while a page is typed into: GPUI then only looks for a shortcut in a key.
    extern "C" fn input_context(this: *mut AnyObject, _: Sel) -> *mut AnyObject {
        // SAFETY: AppKit passes the live view; the superclass's own implementation, as before.
        unsafe {
            if web_view_has_keyboard(&*(this as *const NSView)) {
                return std::ptr::null_mut();
            }
            msg_send![super(this, class!(NSView)), inputContext]
        }
    }

    /// GPUI's cursor everywhere but over the web views shown.
    extern "C" fn add_cursor_rect(this: *mut AnyObject, _: Sel, rect: NSRect, cursor: *mut AnyObject) {
        // SAFETY: AppKit passes the live view.
        let view = unsafe { &*(this as *const NSView) };
        let pages: Vec<NSRect> = view.subviews().iter().filter(|v| !v.isHidden() && is_web_view(v)).map(|v| v.frame()).collect();
        for part in without(rect, &pages) {
            // SAFETY: the superclass's own implementation, with the cursor just passed in.
            let _: () = unsafe { msg_send![super(this, class!(NSView)), addCursorRect: part, cursor: cursor] };
        }
    }

    /// Runs `change` on a page; if it was moved, shown or hidden, GPUI's cursor leaves out where it is now.
    pub fn changing(webview: &WebView, change: impl FnOnce()) {
        let page = webview.webview();
        let page: &NSView = &page;
        let before = (page.frame(), page.isHidden());
        change();
        if (page.frame(), page.isHidden()) != before
            // SAFETY: plain accessor.
            && let Some(host) = unsafe { page.superview() }
            && let Some(window) = page.window()
        {
            window.invalidateCursorRectsForView(&host);
        }
    }

    /// What is left of `rect` outside `holes`, in parts that don't overlap.
    fn without(rect: NSRect, holes: &[NSRect]) -> Vec<NSRect> {
        let from = |left: f64, bottom: f64, right: f64, top: f64| NSRect::new(NSPoint::new(left, bottom), NSSize::new(right - left, top - bottom));
        holes.iter().fold(vec![rect], |parts, hole| {
            let mut left_over = Vec::new();
            for part in parts {
                let (l, b, r, t) = (part.origin.x, part.origin.y, part.origin.x + part.size.width, part.origin.y + part.size.height);
                let (hl, hb) = (hole.origin.x.max(l), hole.origin.y.max(b));
                let (hr, ht) = ((hole.origin.x + hole.size.width).min(r), (hole.origin.y + hole.size.height).min(t));
                if hl >= hr || hb >= ht {
                    left_over.push(part);
                    continue;
                }
                let around = [from(l, b, r, hb), from(l, ht, r, t), from(l, hb, hl, ht), from(hr, hb, r, ht)];
                left_over.extend(around.into_iter().filter(|p| p.size.width > 0.0 && p.size.height > 0.0));
            }
            left_over
        })
    }

    /// Adds the methods above to GPUI's view class. On the main thread, before the first window.
    pub fn prepare() {
        static DONE: Once = Once::new();
        DONE.call_once(|| {
            let Some(class) = AnyClass::get(c"GPUIView") else { return eprintln!("GPUI has no view class: pages get no arrow keys") };
            let class = class as *const AnyClass as *mut AnyClass;
            // SAFETY: the signatures match the methods' own; the original stays callable for good.
            unsafe {
                let imp = |f: *const ()| -> Imp { std::mem::transmute(f) };
                if let Some(old) = class_replaceMethod(class, sel!(performKeyEquivalent:), imp(key_equivalent as *const ()), c"B@:@".as_ptr()) {
                    _ = KEY_EQUIVALENT.set(std::mem::transmute::<Imp, Key>(old));
                }
                class_addMethod(class, sel!(inputContext), imp(input_context as *const ()), c"@@:".as_ptr());
                class_addMethod(class, sel!(addCursorRect:cursor:), imp(add_cursor_rect as *const ()), c"v@:{CGRect={CGPoint=dd}{CGSize=dd}}@".as_ptr());
            }
        });
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        fn rect(x: f64, y: f64, width: f64, height: f64) -> NSRect {
            NSRect::new(NSPoint::new(x, y), NSSize::new(width, height))
        }

        fn covers(parts: &[NSRect], x: f64, y: f64) -> usize {
            parts.iter().filter(|p| x >= p.origin.x && x < p.origin.x + p.size.width && y >= p.origin.y && y < p.origin.y + p.size.height).count()
        }

        #[test]
        fn cursor_leaves_the_pages_out() {
            let window = rect(0.0, 0.0, 100.0, 80.0);
            assert_eq!(without(window, &[]), [window]);
            assert_eq!(without(window, &[rect(200.0, 0.0, 10.0, 10.0)]), [window]);
            assert!(without(window, &[rect(-5.0, -5.0, 200.0, 200.0)]).is_empty());
            // One inside, one over the edge, and the two overlapping.
            let pages = [rect(20.0, 10.0, 30.0, 40.0), rect(40.0, 30.0, 90.0, 20.0)];
            let parts = without(window, &pages);
            for x in 0..100 {
                for y in 0..80 {
                    let (x, y) = (f64::from(x) + 0.5, f64::from(y) + 0.5);
                    let expected = usize::from(covers(&pages, x, y) == 0);
                    assert_eq!(covers(&parts, x, y), expected, "at {x}, {y}");
                }
            }
        }
    }
}
