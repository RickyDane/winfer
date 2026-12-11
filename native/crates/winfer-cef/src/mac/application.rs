//! What Chromium needs of the app's `NSApplication`: it must know when an event is being handled
//! (`CrAppControlProtocol`), so it doesn't close windows or run nested work in the middle of one.
//! GPUI registers the application class itself, so the methods are added to it at run time.

use objc2::ffi::{class_addMethod, class_addProtocol, class_replaceMethod, objc_getProtocol};
use objc2::runtime::{AnyClass, AnyObject, Bool, Imp, Sel};
use objc2::{msg_send, sel};
use objc2_app_kit::{NSEvent, NSEventType};
use std::sync::atomic::{AtomicBool, Ordering};

static HANDLING: AtomicBool = AtomicBool::new(false);

extern "C" fn is_handling_send_event(_: *mut AnyObject, _: Sel) -> Bool {
    Bool::new(HANDLING.load(Ordering::Relaxed))
}

extern "C" fn set_handling_send_event(_: *mut AnyObject, _: Sel, handling: Bool) {
    HANDLING.store(handling.as_bool(), Ordering::Relaxed);
}

extern "C" fn send_event(this: *mut AnyObject, _: Sel, event: *mut AnyObject) {
    let before = HANDLING.swap(true, Ordering::Relaxed);
    // SAFETY: AppKit passes a live NSEvent.
    if let Some(event) = unsafe { (event as *const NSEvent).as_ref() } {
        super::view::tell_host_of_press(event);
        if super::view::offer_shortcut(event) {
            HANDLING.store(before, Ordering::Relaxed);
            return;
        }
    }
    // SAFETY: the superclass's own implementation, with the event AppKit just passed in.
    let send = || unsafe { msg_send![super(this, objc2::class!(NSApplication)), sendEvent: event] };
    // SAFETY: as above.
    if unsafe { (event as *const NSEvent).as_ref() }.is_some_and(|e| matches!(e.r#type(), NSEventType::LeftMouseDown | NSEventType::RightMouseDown | NSEventType::OtherMouseDown)) {
        super::view::allowing_focus(send)
    } else {
        send()
    }
    HANDLING.store(before, Ordering::Relaxed);
}

/// Adds the protocol to the running application's class. Call once the framework is loaded (it
/// brings the protocol) and on the main thread.
pub fn adopt() {
    // SAFETY: the signatures match the type encodings; the class is the live application's.
    unsafe {
        let app: *mut AnyObject = msg_send![objc2::class!(NSApplication), sharedApplication];
        let class = (*app).class() as *const AnyClass as *mut AnyClass;
        let imp = |f: *const ()| -> Imp { std::mem::transmute(f) };
        class_addMethod(class, sel!(isHandlingSendEvent), imp(is_handling_send_event as *const ()), c"B@:".as_ptr());
        class_addMethod(class, sel!(setHandlingSendEvent:), imp(set_handling_send_event as *const ()), c"v@:B".as_ptr());
        if std::ptr::eq((*app).class(), objc2::class!(NSApplication)) {
            log::warn!("the application has no class of its own: the browser can't see its events");
        } else {
            class_replaceMethod(class, sel!(sendEvent:), imp(send_event as *const ()), c"v@:@".as_ptr());
        }
        for name in [c"CrAppProtocol", c"CrAppControlProtocol", c"CefAppProtocol"] {
            let protocol = objc_getProtocol(name.as_ptr());
            if !protocol.is_null() {
                class_addProtocol(class, protocol);
            }
        }
    }
}
