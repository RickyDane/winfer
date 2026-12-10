//! The Rust side of `macos.swift`: a boxed channel sender goes over as the callback's context and
//! is freed on the session's `ended` callback.

use super::Event;
use std::ffi::{CStr, c_char, c_void};

type Callback = extern "C" fn(*mut c_void, i32, *const c_char);

unsafe extern "C" {
    fn wf_dictation_start(ctx: *mut c_void, cb: Callback, device: *const c_char);
    fn wf_dictation_stop();
    fn wf_dictation_cancel();
    fn wf_speech_context(terms: *const c_char);
    fn wf_speech_language(language: *const c_char);
    fn wf_speech_require_local(require: bool);
    fn wf_mic_denied() -> bool;
}

extern "C" fn on_event(ctx: *mut c_void, kind: i32, text: *const c_char) {
    if ctx.is_null() {
        return;
    }
    let text = if text.is_null() { String::new() } else { unsafe { CStr::from_ptr(text) }.to_string_lossy().into_owned() };
    let tx = unsafe { &*(ctx as *const async_channel::Sender<Event>) };
    let ev = event_of(kind, text);
    let ended = ev == Event::Ended;
    let _ = tx.try_send(ev);
    if ended {
        // Swift calls `ended` exactly once per session, after which it drops the context.
        drop(unsafe { Box::from_raw(ctx as *mut async_channel::Sender<Event>) });
    }
}

pub fn mic_denied() -> bool {
    unsafe { wf_mic_denied() }
}

/// The Swift side's event kinds (`macos.swift`).
fn event_of(kind: i32, text: String) -> Event {
    match kind {
        0 => Event::Text { text, done: false },
        1 => Event::Text { text, done: true },
        2 => Event::Error(text),
        4 => Event::MicDenied(text),
        _ => Event::Ended,
    }
}

pub fn start(input_device: Option<&str>, tx: async_channel::Sender<Event>) {
    crate::voice::mic::meter_native_captures();
    let device = input_device.and_then(|d| std::ffi::CString::new(d).ok());
    let ctx = Box::into_raw(Box::new(tx)) as *mut c_void;
    // Swift copies the name before returning.
    unsafe { wf_dictation_start(ctx, on_event, device.as_ref().map_or(std::ptr::null(), |d| d.as_ptr())) };
}

pub fn set_context(terms: &[String]) {
    let joined: String = terms.iter().map(|t| t.replace('\n', " ")).collect::<Vec<_>>().join("\n");
    if let Ok(c) = std::ffi::CString::new(joined) {
        unsafe { wf_speech_context(c.as_ptr()) };
    }
}

pub fn set_language(language: &str) {
    if let Ok(c) = std::ffi::CString::new(language) {
        unsafe {
            wf_speech_require_local(crate::local_tier::on());
            wf_speech_language(c.as_ptr());
        }
    }
}

pub fn stop() {
    unsafe { wf_dictation_stop() };
}

pub fn cancel() {
    unsafe { wf_dictation_cancel() };
}

#[cfg(test)]
mod tests {
    use super::{Event, event_of};

    #[test]
    fn a_refused_microphone_is_its_own_event() {
        assert_eq!(event_of(4, "Allow winfer".into()), Event::MicDenied("Allow winfer".into()));
        assert_eq!(event_of(2, "Recognition failed".into()), Event::Error("Recognition failed".into()));
        assert_eq!(event_of(3, String::new()), Event::Ended);
    }
}
