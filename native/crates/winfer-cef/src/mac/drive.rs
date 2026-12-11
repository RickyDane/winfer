//! Mouse and keys as a person would use them, for tests of a running window: events go through
//! AppKit from the top, so what gets them, and what the cursor and focus become, is real.
//! Only in debug builds.

use objc2_app_kit::{NSApplication, NSCursor, NSEvent, NSEventModifierFlags, NSEventType, NSView, NSWindow, NSWindowOcclusionState};
use objc2_foundation::{MainThreadMarker, NSPoint, NSString};
use std::ffi::c_void;

struct Driver<'a> {
    host: &'a NSView,
    window: objc2::rc::Retained<NSWindow>,
}

impl Driver<'_> {
    /// `x`, `y` from the window's top left.
    fn mouse(&self, kind: NSEventType, x: f64, y: f64, clicks: isize) {
        let at = NSPoint::new(x, self.host.bounds().size.height - y);
        let time = objc2_foundation::NSProcessInfo::processInfo().systemUptime();
        let pressure = if clicks > 0 { 1.0 } else { 0.0 };
        let event = NSEvent::mouseEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_clickCount_pressure(
            kind,
            at,
            NSEventModifierFlags::empty(),
            time,
            self.window.windowNumber(),
            None,
            0,
            clicks,
            pressure,
        )
        .expect("mouse event");
        // Moves reach tracking areas' owners, which a made-up event doesn't look up.
        if kind == NSEventType::MouseMoved {
            self.host.mouseMoved(&event);
            let hit = self.window.contentView().and_then(|c| c.hitTest(at));
            if let Some(view) = hit.filter(|v| !std::ptr::eq(&**v, self.host)) {
                view.mouseMoved(&event);
            }
            return;
        }
        if !self.window.isKeyWindow() {
            return self.press_behind(kind, at, &event);
        }
        NSApplication::sharedApplication(MainThreadMarker::new().expect("main thread")).sendEvent(&event);
    }

    /// A press as AppKit would pass it on in the key window. In another it only brings that to the
    /// front, which a test shouldn't do to whoever sits at this Mac.
    fn press_behind(&self, kind: NSEventType, at: NSPoint, event: &NSEvent) {
        thread_local!(static PRESSED: std::cell::RefCell<Option<objc2::rc::Retained<NSView>>> = const { std::cell::RefCell::new(None) });
        let down = matches!(kind, NSEventType::LeftMouseDown | NSEventType::RightMouseDown);
        if down {
            super::view::tell_host_of_press(event);
            PRESSED.set(self.window.contentView().and_then(|c| c.hitTest(at)));
        }
        let Some(view) = PRESSED.with_borrow(|p| p.clone()) else { return };
        match kind {
            NSEventType::LeftMouseDown => super::view::allowing_focus(|| {
                if view.acceptsFirstResponder() {
                    self.window.makeFirstResponder(Some(&view));
                }
                view.mouseDown(event)
            }),
            NSEventType::RightMouseDown => super::view::allowing_focus(|| view.rightMouseDown(event)),
            NSEventType::LeftMouseDragged => view.mouseDragged(event),
            NSEventType::LeftMouseUp => view.mouseUp(event),
            NSEventType::RightMouseUp => view.rightMouseUp(event),
            _ => {}
        }
    }

    /// Content moves up by `dy` points.
    fn wheel(&self, x: f64, y: f64, dy: i32) {
        unsafe extern "C" {
            fn CGEventCreateScrollWheelEvent2(source: *const c_void, units: u32, wheels: u32, wheel1: i32, wheel2: i32, wheel3: i32) -> *mut c_void;
            fn CGEventSetLocation(event: *mut c_void, at: NSPoint);
            fn CFRelease(object: *const c_void);
        }
        let at = NSPoint::new(x, self.host.bounds().size.height - y);
        let Some(view) = self.window.contentView().and_then(|c| c.hitTest(at)) else { return };
        let height = objc2_app_kit::NSScreen::screens(MainThreadMarker::new().expect("main thread")).firstObject().map_or(0.0, |s| s.frame().size.height);
        // SAFETY: plain Core Graphics calls on an event made and released here; NSEvent keeps its own.
        unsafe {
            let raw = CGEventCreateScrollWheelEvent2(std::ptr::null(), 0, 1, -dy, 0, 0);
            // The event belongs to no window: its place on the screen is taken as one in the view's.
            CGEventSetLocation(raw, NSPoint::new(at.x, height - at.y));
            let event: Option<objc2::rc::Retained<NSEvent>> = objc2::msg_send![objc2::class!(NSEvent), eventWithCGEvent: raw];
            if let Some(event) = event {
                view.scrollWheel(&event);
            }
            CFRelease(raw);
        }
    }

    fn key_event(&self, kind: NSEventType, code: u16, flags: NSEventModifierFlags, characters: &str) -> objc2::rc::Retained<NSEvent> {
        let time = objc2_foundation::NSProcessInfo::processInfo().systemUptime();
        let text = NSString::from_str(characters);
        NSEvent::keyEventWithType_location_modifierFlags_timestamp_windowNumber_context_characters_charactersIgnoringModifiers_isARepeat_keyCode(
            kind,
            NSPoint::ZERO,
            flags,
            time,
            self.window.windowNumber(),
            None,
            &text,
            &text,
            false,
            code,
        )
        .expect("key event")
    }

    fn key(&self, code: u16, flags: NSEventModifierFlags, characters: &str) {
        for kind in [NSEventType::KeyDown, NSEventType::KeyUp] {
            let event = self.key_event(kind, code, flags, characters);
            let app = NSApplication::sharedApplication(MainThreadMarker::new().expect("main thread"));
            // AppKit asks only the key window about shortcuts, before the menu.
            let asks = kind == NSEventType::KeyDown && flags.intersects(NSEventModifierFlags::Command | NSEventModifierFlags::Control) && !self.window.isKeyWindow();
            if asks && (super::view::offer_shortcut(&event) || self.window.performKeyEquivalent(&event) || app.mainMenu().is_some_and(|m| m.performKeyEquivalent(&event))) {
                continue;
            }
            app.sendEvent(&event);
        }
    }

    fn state(&self) -> String {
        let responder = self.window.firstResponder().map(|r| r.class().name().to_string_lossy().into_owned()).unwrap_or_default();
        #[allow(deprecated)]
        let cursor = NSCursor::currentCursor();
        let cursor = [(NSCursor::pointingHandCursor(), "hand"), (NSCursor::IBeamCursor(), "ibeam"), (NSCursor::arrowCursor(), "arrow")].into_iter().find(|(c, _)| *c == cursor).map_or("other", |(_, n)| n);
        let page = super::page_has_focus(self.host as *const NSView as *mut c_void);
        format!("pageFocus={page} responder={responder} cursor={cursor} key={} visible={}", self.window.isKeyWindow(), self.window.occlusionState().contains(NSWindowOcclusionState::Visible))
    }
}

/// A key's name as the characters it types.
fn key_characters(name: &str) -> &str {
    match name {
        "up" => "\u{f700}",
        "down" => "\u{f701}",
        "left" => "\u{f702}",
        "right" => "\u{f703}",
        "enter" => "\r",
        "tab" => "\t",
        "escape" => "\u{1b}",
        "backspace" => "\u{7f}",
        other => other,
    }
}

/// Runs one line in the window of GPUI view `host`, and answers (None: not a line for this):
/// `move <x> <y>`, `click <x> <y> [left|right] [times]`, `drag <x> <y> <x2> <y2>`,
/// `wheel <x> <y> <dy>`, `type <text>`, `key <code> [cmd,shift,ctrl,alt] [characters]`, `menukey <code> <characters>`
/// (to an open menu), `back` and `front` (the window, among all others), `state`.
/// Main thread, outside GPUI's updates.
pub fn run(host: *mut c_void, line: &str) -> Option<String> {
    // SAFETY: the caller's live GPUI view.
    let host: &NSView = unsafe { &*(host as *const NSView) };
    let driver = Driver { host, window: host.window()? };
    let words: Vec<&str> = line.split(' ').collect();
    let number = |i: usize| words.get(i).and_then(|w| w.parse::<f64>().ok()).unwrap_or(0.0);
    let word = |i: usize| words.get(i).copied().unwrap_or_default();
    let (x, y) = (number(1), number(2));
    match word(0) {
        "move" => driver.mouse(NSEventType::MouseMoved, x, y, 0),
        "click" => {
            driver.mouse(NSEventType::MouseMoved, x, y, 0);
            let (down, up) = if word(3) == "right" { (NSEventType::RightMouseDown, NSEventType::RightMouseUp) } else { (NSEventType::LeftMouseDown, NSEventType::LeftMouseUp) };
            for i in 1..=number(4).max(1.0) as isize {
                driver.mouse(down, x, y, i);
                driver.mouse(up, x, y, i);
            }
        }
        "drag" => {
            let (x2, y2) = (number(3), number(4));
            driver.mouse(NSEventType::MouseMoved, x, y, 0);
            driver.mouse(NSEventType::LeftMouseDown, x, y, 1);
            for i in 1..=8 {
                let part = i as f64 / 8.0;
                driver.mouse(NSEventType::LeftMouseDragged, x + (x2 - x) * part, y + (y2 - y) * part, 1);
            }
            driver.mouse(NSEventType::LeftMouseUp, x2, y2, 1);
        }
        "wheel" => driver.wheel(x, y, number(3) as i32),
        "type" => line.split_once(' ').map_or("", |(_, text)| text).chars().for_each(|c| driver.key(0, NSEventModifierFlags::empty(), &c.to_string())),
        "key" => {
            let flags = word(2).split(',').fold(NSEventModifierFlags::empty(), |flags, name| {
                flags
                    | match name {
                        "cmd" => NSEventModifierFlags::Command,
                        "shift" => NSEventModifierFlags::Shift,
                        "ctrl" => NSEventModifierFlags::Control,
                        "alt" => NSEventModifierFlags::Option,
                        _ => NSEventModifierFlags::empty(),
                    }
            });
            driver.key(number(1) as u16, flags, key_characters(word(3)));
        }
        // A key for an open menu, which takes events off the queue itself.
        "menukey" => {
            let code = number(1) as u16;
            let app = NSApplication::sharedApplication(MainThreadMarker::new().expect("main thread"));
            app.postEvent_atStart(&driver.key_event(NSEventType::KeyDown, code, NSEventModifierFlags::empty(), key_characters(word(2))), false);
        }
        "back" => driver.window.orderBack(None),
        "front" => driver.window.orderFrontRegardless(),
        "state" => return Some(driver.state()),
        _ => return None,
    }
    Some(String::new())
}
