//! The native views behind the tabs. A shown tab sits *below* GPUI's view in the window, which
//! leaves a clear hole there: menus, dialogs and tooltips GPUI draws over the page just work, and
//! the mouse goes to the page wherever GPUI has nothing on top.
//!
//! GPUI's view class gets a few methods for that at run time: a hit test that lets the page
//! through, cursor rects that leave the page its own cursor, and key equivalents that keep plain
//! keys for the page.

use objc2::rc::Retained;
use objc2::runtime::{AnyClass, AnyObject, Bool, Imp, Sel};
use objc2::{MainThreadMarker, MainThreadOnly, msg_send, sel};
use objc2_app_kit::{NSAutoresizingMaskOptions, NSBackingStoreType, NSColor, NSEvent, NSEventModifierFlags, NSEventType, NSResponder, NSView, NSWindow, NSWindowOrderingMode, NSWindowStyleMask};
use objc2_foundation::{NSPoint, NSRect, NSSize};
use objc2_quartz_core::CACornerMask;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::OnceLock;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Frame {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    /// Of the two bottom corners (the panel's own are round there).
    pub radius: f64,
}

struct Hole {
    host: Retained<NSView>,
    container: Retained<NSView>,
    rect: NSRect,
    /// Whether GPUI has the mouse: it's outside the page, or over something on top of it.
    covered: Cell<bool>,
}

impl Hole {
    /// `point` in the views' shared superview.
    fn open_at(&self, point: NSPoint) -> bool {
        let r = self.rect;
        !self.covered.get() && point.x >= r.origin.x && point.x < r.origin.x + r.size.width && point.y >= r.origin.y && point.y < r.origin.y + r.size.height
    }
}

thread_local! {
    /// By GPUI view: the page showing through it.
    static HOLES: RefCell<HashMap<usize, Hole>> = RefCell::default();
    static PARKING: RefCell<Option<Retained<NSWindow>>> = const { RefCell::new(None) };
}

/// A new page's size until it is shown.
const SIZE: NSSize = NSSize::new(1280.0, 800.0);

pub struct Container {
    view: Retained<NSView>,
    /// Goes on as if shown while it's parked.
    awake: Cell<bool>,
}

impl Container {
    /// Tells it from other containers, as [`page_focused`](super::engine::page_focused) gets it.
    pub(crate) fn id(&self) -> usize {
        key(&self.view)
    }

    pub fn new() -> Self {
        let mtm = MainThreadMarker::new().expect("browser tabs live on the main thread");
        let view = NSView::initWithFrame(NSView::alloc(mtm), NSRect::new(NSPoint::ZERO, SIZE));
        view.setWantsLayer(true);
        park(&view, true, mtm);
        Self { view, awake: Cell::new(false) }
    }

    pub fn ptr(&self) -> *mut c_void {
        Retained::as_ptr(&self.view) as *mut c_void
    }

    pub fn bounds(&self) -> cef::Rect {
        let b = self.view.bounds();
        cef::Rect { x: 0, y: 0, width: b.size.width as i32, height: b.size.height as i32 }
    }

    /// The page's own view turned up.
    pub fn filled(&self) {
        self.fit_children();
        // It only hears of changes: without one, a page that was never shown believes it is.
        if self.view.isHidden() {
            self.view.setHidden(false);
            self.view.setHidden(true);
        }
    }

    pub fn keep_awake(&self) {
        self.awake.set(true);
        self.view.setHidden(false);
    }

    fn fit_children(&self) {
        for child in self.view.subviews().iter() {
            child.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable | NSAutoresizingMaskOptions::ViewHeightSizable);
            if child.frame() != self.view.bounds() {
                child.setFrame(self.view.bounds());
            }
        }
    }

    pub fn place(&self, at: Option<(*mut c_void, Frame)>) {
        let mtm = MainThreadMarker::new().expect("main thread");
        let Some((host, frame)) = at else {
            park(&self.view, !self.awake.get(), mtm);
            return;
        };
        // SAFETY: the live GPUI view of the window the panel is drawn in.
        let Some(host) = (unsafe { Retained::retain(host as *mut NSView) }) else { return };
        // SAFETY: plain accessor.
        let Some(content) = (unsafe { host.superview() }) else { return };
        let before = HOLES.with_borrow(|h| h.get(&key(&host)).map(|hole| (hole.container.clone(), hole.covered.get())));
        // The tab shown there until now.
        if let Some((old, _)) = before.as_ref().filter(|(old, _)| !std::ptr::eq(&**old, &*self.view)) {
            park(old, true, mtm);
        }
        let height = content.bounds().size.height;
        let y = if content.isFlipped() { frame.y } else { height - frame.y - frame.height };
        let rect = NSRect::new(NSPoint::new(frame.x, y), NSSize::new(frame.width.max(1.0), frame.height.max(1.0)));
        // SAFETY: plain accessor.
        if unsafe { self.view.superview() }.is_none_or(|s| !std::ptr::eq(&*s, &*content)) {
            HOLES.with_borrow_mut(|h| h.retain(|_, hole| !std::ptr::eq(&*hole.container, &*self.view)));
            content.addSubview_positioned_relativeTo(&self.view, NSWindowOrderingMode::Below, Some(&host));
        }
        if self.view.frame() != rect {
            self.view.setFrame(rect);
        }
        if let Some(layer) = self.view.layer()
            && layer.cornerRadius() != frame.radius
        {
            layer.setCornerRadius(frame.radius);
            // The layer's y axis points up in a view that isn't flipped.
            layer.setMaskedCorners(CACornerMask::LayerMinXMinYCorner | CACornerMask::LayerMaxXMinYCorner);
            layer.setMasksToBounds(frame.radius > 0.0);
        }
        self.fit_children();
        if self.view.isHidden() {
            self.view.setHidden(false);
        }
        let covered = before.is_none_or(|(_, covered)| covered);
        HOLES.with_borrow_mut(|h| h.insert(key(&host), Hole { host, container: self.view.clone(), rect, covered: Cell::new(covered) }));
    }
}

impl Drop for Container {
    fn drop(&mut self) {
        give_up_focus(&self.view);
        HOLES.with_borrow_mut(|h| h.retain(|_, hole| !std::ptr::eq(&*hole.container, &*self.view)));
        self.view.removeFromSuperview();
    }
}

fn key(host: &NSView) -> usize {
    host as *const NSView as usize
}

/// Into a window that is never shown, hidden: the page keeps its size, and stops drawing unless an
/// agent keeps it awake.
fn park(view: &NSView, hide: bool, mtm: MainThreadMarker) {
    give_up_focus(view);
    HOLES.with_borrow_mut(|h| h.retain(|_, hole| !std::ptr::eq(&*hole.container, view)));
    let window = PARKING.with_borrow_mut(|p| {
        p.get_or_insert_with(|| {
            // SAFETY: plain window creation on the main thread; never closed or released.
            unsafe {
                let w = NSWindow::initWithContentRect_styleMask_backing_defer(
                    NSWindow::alloc(mtm),
                    NSRect::new(NSPoint::ZERO, SIZE),
                    NSWindowStyleMask::Borderless,
                    NSBackingStoreType::Buffered,
                    true,
                );
                w.setReleasedWhenClosed(false);
                w
            }
        })
        .clone()
    });
    view.setHidden(hide);
    if let Some(content) = window.contentView() {
        content.addSubview(view);
    }
}

fn focused_view(window: &NSWindow) -> Option<Retained<NSView>> {
    window.firstResponder().and_then(|r| r.downcast::<NSView>().ok())
}

/// A view that leaves its window with the keyboard would leave the window deaf.
fn give_up_focus(view: &NSView) {
    let Some(window) = view.window() else { return };
    if focused_view(&window).is_some_and(|f| f.isDescendantOf(view)) {
        let host = HOLES.with_borrow(|h| h.values().find(|hole| std::ptr::eq(&*hole.container, view)).map(|hole| hole.host.clone()));
        window.makeFirstResponder(host.as_deref().map(|h| h as &NSResponder));
    }
}

/// Whether the page shown in GPUI view `host` has the keyboard.
pub fn page_has_focus(host: *mut c_void) -> bool {
    let hole = HOLES.with_borrow(|h| h.get(&(host as usize)).map(|hole| (hole.host.clone(), hole.container.clone())));
    hole.is_some_and(|(host, container)| host.window().and_then(|w| focused_view(&w)).is_some_and(|f| f.isDescendantOf(&container)))
}

/// Whether another native view in the window of GPUI view `host` has the keyboard: a plugin's page
/// or an HTML file's, which are web views of their own.
pub fn other_has_focus(host: *mut c_void) -> bool {
    // SAFETY: the caller's live GPUI view.
    let view: &NSView = unsafe { &*(host as *const NSView) };
    let focused = view.window().and_then(|w| focused_view(&w));
    focused.is_some_and(|f| !std::ptr::eq(&*f, view) && f.isDescendantOf(view)) && !page_has_focus(host)
}

/// Takes the keyboard from the page back to GPUI.
pub fn focus_host(host: *mut c_void) {
    if page_has_focus(host) {
        // SAFETY: `page_has_focus` found it among the views it holds.
        let view: &NSView = unsafe { &*(host as *const NSView) };
        if let Some(window) = view.window() {
            window.makeFirstResponder(Some(view));
        }
    }
}

/// Whether GPUI has something over the page where the mouse is, or the mouse is elsewhere (GPUI
/// then gets the mouse and sets the cursor).
pub fn set_covered(host: *mut c_void, covered: bool) {
    let changed = HOLES.with_borrow(|h| h.get(&(host as usize)).filter(|hole| hole.covered.replace(covered) != covered).map(|hole| hole.host.clone()));
    if let Some(host) = changed
        && let Some(window) = host.window()
    {
        window.invalidateCursorRectsForView(&host);
    }
}

/// Puts a colour behind everything in the window of GPUI view `host`: the hole for a page that has
/// just moved, or not drawn yet, shows it rather than what is behind the window.
pub fn set_backdrop(host: *mut c_void, [r, g, b]: [f64; 3]) {
    // SAFETY: the caller's live GPUI view.
    let view: &NSView = unsafe { &*(host as *const NSView) };
    if let Some(window) = view.window() {
        window.setBackgroundColor(Some(&NSColor::colorWithSRGBRed_green_blue_alpha(r, g, b, 1.0)));
        window.setOpaque(true);
    }
}

/// A press that the page gets is told to GPUI first, as a click: it closes menus and moves GPUI's
/// focus to the panel, as a click anywhere else in the window does.
pub fn tell_host_of_press(event: &NSEvent) {
    let kind = event.r#type();
    let up = match kind {
        NSEventType::LeftMouseDown => NSEventType::LeftMouseUp,
        NSEventType::RightMouseDown => NSEventType::RightMouseUp,
        _ => return,
    };
    let mtm = MainThreadMarker::new().expect("main thread");
    let Some(window) = event.window(mtm) else { return };
    let at = event.locationInWindow();
    let host = HOLES.with_borrow(|h| {
        h.values()
            .find(|hole| {
                // SAFETY: plain accessor.
                hole.host.window().is_some_and(|w| std::ptr::eq(&*w, &*window)) && unsafe { hole.host.superview() }.is_some_and(|s| hole.open_at(s.convertPoint_fromView(at, None)))
            })
            .map(|hole| hole.host.clone())
    });
    let Some(host) = host else { return };
    let release = NSEvent::mouseEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_clickCount_pressure(
        up,
        at,
        event.modifierFlags(),
        event.timestamp(),
        event.windowNumber(),
        None,
        event.eventNumber(),
        event.clickCount(),
        0.0,
    );
    if kind == NSEventType::LeftMouseDown {
        host.mouseDown(event);
        if let Some(release) = release {
            host.mouseUp(&release);
        }
    } else {
        host.rightMouseDown(event);
        if let Some(release) = release {
            host.rightMouseUp(&release);
        }
    }
}

type Key = extern "C" fn(*mut AnyObject, Sel, *mut AnyObject) -> Bool;
type Plain = extern "C" fn(*mut AnyObject, Sel);

/// GPUI's own implementations.
static KEY_EQUIVALENT: OnceLock<Key> = OnceLock::new();
static RESET_CURSOR_RECTS: OnceLock<Plain> = OnceLock::new();

thread_local!(static ALLOW_FOCUS: Cell<bool> = const { Cell::new(false) });

/// Runs `f`, in which the page may take the keyboard.
pub fn allowing_focus<R>(f: impl FnOnce() -> R) -> R {
    let before = ALLOW_FOCUS.replace(true);
    let out = f();
    ALLOW_FOCUS.set(before);
    out
}

/// A page brought to the front makes itself the first responder (agents do that all the time),
/// which would take the keyboard from what the user types in. Only a press on it and
/// [`allowing_focus`] may.
/// A page that does get the keyboard tells its tab, so the app knows who types.
extern "C" fn make_first_responder(this: *mut AnyObject, _: Sel, responder: *mut AnyObject) -> Bool {
    // SAFETY: AppKit passes the live window and a live responder, or null.
    let (window, view) = unsafe { (&*(this as *const NSWindow), responder.cast::<NSResponder>().as_ref()) };
    let page = view
        .and_then(|r| r.downcast_ref::<NSView>())
        .and_then(|view| HOLES.with_borrow(|h| h.values().find(|hole| view.isDescendantOf(&hole.container)).map(|hole| hole.container.clone())))
        .filter(|page| !focused_view(window).is_some_and(|f| f.isDescendantOf(page)));
    if page.is_some() && !ALLOW_FOCUS.get() {
        return Bool::NO;
    }
    // SAFETY: the superclass's own implementation, with the arguments just passed in.
    let done: Bool = unsafe { msg_send![super(this, objc2::class!(NSWindow)), makeFirstResponder: responder] };
    if let Some(page) = page.filter(|_| done.as_bool()) {
        let page = key(&page);
        crate::on_main(move || super::engine::page_focused(page));
    }
    done
}

/// Nothing of GPUI's where the page shows: AppKit then finds the page's view, right below.
extern "C" fn hit_test(this: *mut AnyObject, _: Sel, point: NSPoint) -> *mut AnyObject {
    if HOLES.with_borrow(|h| h.get(&(this as usize)).is_some_and(|hole| hole.open_at(point))) {
        return std::ptr::null_mut();
    }
    // SAFETY: NSView's own hit test, as before.
    unsafe { msg_send![super(this, objc2::class!(NSView)), hitTest: point] }
}

/// GPUI covers its whole view with one cursor; over the page that would fight the page's own.
extern "C" fn reset_cursor_rects(this: *mut AnyObject, sel: Sel) {
    let open = HOLES.with_borrow(|h| h.get(&(this as usize)).is_some_and(|hole| !hole.covered.get()));
    if !open && let Some(original) = RESET_CURSOR_RECTS.get() {
        original(this, sel);
    }
}

/// AppKit offers keys to every view before the focused one gets them. With the page focused, GPUI
/// has had the shortcuts already ([`offer_shortcut`]), and the rest is the page's: GPUI would hand
/// arrows and the like to its own input method.
extern "C" fn key_equivalent(this: *mut AnyObject, sel: Sel, event: *mut AnyObject) -> Bool {
    if page_has_focus(this as *mut c_void) {
        return Bool::NO;
    }
    KEY_EQUIVALENT.get().map_or(Bool::NO, |original| original(this, sel, event))
}

/// With the page focused, gives the app the first look at a shortcut: the page's view would
/// otherwise take it, being asked first. True when the app used it.
pub fn offer_shortcut(event: &NSEvent) -> bool {
    if event.r#type() != NSEventType::KeyDown || !event.modifierFlags().intersects(NSEventModifierFlags::Command | NSEventModifierFlags::Control) {
        return false;
    }
    let mtm = MainThreadMarker::new().expect("main thread");
    let Some(window) = event.window(mtm) else { return false };
    let host = HOLES.with_borrow(|h| h.values().find(|hole| hole.host.window().is_some_and(|w| std::ptr::eq(&*w, &*window))).map(|hole| hole.host.clone()));
    let Some(host) = host.filter(|h| page_has_focus(Retained::as_ptr(h) as *mut c_void)) else { return false };
    let this = Retained::as_ptr(&host) as *mut AnyObject;
    KEY_EQUIVALENT.get().is_some_and(|original| original(this, sel!(performKeyEquivalent:), event as *const NSEvent as *mut AnyObject).as_bool())
}

/// Adds the methods above to GPUI's view class. Call before the app's first window: AppKit looks
/// once, when a view is made, whether its class has a hit test of its own.
pub fn prepare() {
    super::pump::install();
    static DONE: std::sync::Once = std::sync::Once::new();
    DONE.call_once(|| {
        let Some(class) = AnyClass::get(c"GPUIView") else {
            return log::error!("GPUI has no view class: the browser can't be clicked");
        };
        let class = class as *const AnyClass as *mut AnyClass;
        // SAFETY: the signatures match the methods' own; the originals stay callable for good.
        unsafe {
            let imp = |f: *const ()| -> Imp { std::mem::transmute(f) };
            objc2::ffi::class_addMethod(class, sel!(hitTest:), imp(hit_test as *const ()), c"@@:{CGPoint=dd}".as_ptr());
            match AnyClass::get(c"GPUIWindow") {
                Some(window) => _ = objc2::ffi::class_addMethod(window as *const AnyClass as *mut AnyClass, sel!(makeFirstResponder:), imp(make_first_responder as *const ()), c"B@:@".as_ptr()),
                None => log::error!("GPUI has no window class: pages can take the keyboard"),
            }
            if let Some(old) = objc2::ffi::class_replaceMethod(class, sel!(performKeyEquivalent:), imp(key_equivalent as *const ()), c"B@:@".as_ptr()) {
                _ = KEY_EQUIVALENT.set(std::mem::transmute::<Imp, Key>(old));
            }
            if let Some(old) = objc2::ffi::class_replaceMethod(class, sel!(resetCursorRects), imp(reset_cursor_rects as *const ()), c"v@:".as_ptr()) {
                _ = RESET_CURSOR_RECTS.set(std::mem::transmute::<Imp, Plain>(old));
            }
        }
    });
}
