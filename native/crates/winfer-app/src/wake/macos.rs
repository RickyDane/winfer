//! The Rust side of `listener.swift`: a boxed [`Listener`] goes over as the callbacks' context and is
//! freed on the listener's `ended` event. Swift calls both callbacks on its own serial queue.

use super::{Ears, Event};
use super::detect::{Action, Feed};
use std::ffi::{CStr, CString, c_char, c_void};

type EventCallback = extern "C" fn(*mut c_void, i32, u64, *const c_char);
type LevelCallback = extern "C" fn(*mut c_void, f32, f32) -> i32;

unsafe extern "C" {
    fn wf_wake_start(ctx: *mut c_void, on_event: EventCallback, on_level: LevelCallback, phrase: *const c_char, device: *const c_char, recording: bool);
    fn wf_wake_stop();
    fn wf_wake_pause(paused: bool);
    fn wf_wake_cue();
    fn wf_wake_settle();
}

struct Listener {
    tx: async_channel::Sender<Event>,
    phrase: String,
    /// In auto: the final transcript can come from a second hearing.
    twice: bool,
    pause: std::time::Duration,
    continuous: bool,
    /// Transcribing: what was being said when the microphone closes counts.
    recording: bool,
    ears: parking_lot::Mutex<Ears>,
}

impl Listener {
    /// While transcribing, hands over the sentence the microphone closed on.
    fn flush(&self) {
        if self.recording {
            let said = self.ears.lock().flush();
            if let Some(a) = said {
                self.act(a);
            }
        }
    }

    fn act(&self, action: Action) {
        let ev = match action {
            Action::Woke(request) => {
                let interrupted = (crate::playback::is_playing() || crate::spoken::live_active()) && !crate::spoken::wake_reply_active();
                crate::playback::stop_all();
                // For a bare wake phrase, `voice_woke` speaks Jarvis's wake reply ("Hmm?" / "Yes, sir?")
                // and falls back to `wf_wake_cue()` only when TTS isn't cached or available.
                if request.chars().any(char::is_alphanumeric) {
                    unsafe { wf_wake_cue() };
                }
                Event::Woke { request, interrupted }
            }
            // No cue: the sound means "heard the phrase".
            Action::BargeIn => {
                crate::playback::stop_all();
                Event::BargeIn
            }
            Action::Utterance(u) => Event::Utterance(u),
            Action::Heard(t) => Event::Heard(t),
            Action::Request(t) => Event::Request(t),
            Action::Released => Event::Released,
        };
        let _ = self.tx.try_send(ev);
    }
}

/// kind: 0 transcript of recognition task `task` (5: its final one), 1 listening, 2 paused (text: why), 3 error, 4 ended.
extern "C" fn on_event(ctx: *mut c_void, kind: i32, task: u64, text: *const c_char) {
    if ctx.is_null() {
        return;
    }
    let text = if text.is_null() { String::new() } else { unsafe { CStr::from_ptr(text) }.to_string_lossy().into_owned() };
    let l = unsafe { &*(ctx as *const Listener) };
    match kind {
        0 | 5 => {
            let action = l.ears.lock().text(task, &text, kind == 5);
            if let Some(a) = action {
                l.act(a);
            }
        }
        1 => {
            l.flush();
            *l.ears.lock() = Ears::new(&l.phrase, l.pause, l.twice, l.continuous);
            let _ = l.tx.try_send(Event::Waiting);
        }
        2 => {
            l.flush();
            let _ = l.tx.try_send(Event::Paused(text));
        }
        3 => {
            let _ = l.tx.try_send(Event::Error(text));
        }
        _ => {
            l.flush();
            let _ = l.tx.try_send(Event::Ended);
            // Swift calls `ended` exactly once per listener, after which it drops the context.
            drop(unsafe { Box::from_raw(ctx as *mut Listener) });
        }
    }
}

/// One microphone buffer: what the recognizer does with it (0 skip, 1 hear, 2 hear afresh).
extern "C" fn on_level(ctx: *mut c_void, rms: f32, secs: f32) -> i32 {
    if ctx.is_null() {
        return 0;
    }
    let l = unsafe { &*(ctx as *const Listener) };
    let playing = crate::playback::is_playing();
    let wake_reply = crate::spoken::wake_reply_active();
    let mut ears = l.ears.lock();
    // Don't treat Jarvis's own brief wake reply ("Hmm?" / "Yes, sir?") as speech to barge in over,
    // and don't let the capture that just woke Jarvis stop its own wake reply.
    let (feed, action) = ears.level(rms, secs, playing && !wake_reply, super::active_turn());
    // The user is saying what they need: whatever starts playing now (a spoken update) waits.
    // Re-check live state right before stopping so a wake reply queued concurrently on the UI
    // thread is never cut off by a stale pre-lock `playing && !wake_reply` snapshot.
    if playing && ears.capturing() && !wake_reply && crate::playback::is_playing() && !crate::spoken::wake_reply_active() {
        crate::playback::stop_all();
    }
    drop(ears);
    if let Some(a) = action {
        l.act(a);
    }
    match feed {
        Feed::Skip => 0,
        Feed::Hear => 1,
        Feed::Fresh => 2,
    }
}

pub fn start(phrase: &str, language: &str, input_device: Option<&str>, pause: std::time::Duration, continuous: bool, recording: bool, tx: async_channel::Sender<Event>) {
    crate::voice::mic::meter_native_captures();
    crate::dictation::set_language(language);
    let c_phrase = CString::new(phrase.replace('\0', "")).unwrap_or_default();
    let device = input_device.and_then(|d| CString::new(d).ok());
    let twice = language == crate::dictation::AUTO;
    let ears = parking_lot::Mutex::new(Ears::new(phrase, pause, twice, continuous));
    let ctx = Box::into_raw(Box::new(Listener { tx, phrase: phrase.to_string(), twice, pause, continuous, recording, ears })) as *mut c_void;
    // Swift copies the strings before returning.
    unsafe { wf_wake_start(ctx, on_event, on_level, c_phrase.as_ptr(), device.as_ref().map_or(std::ptr::null(), |d| d.as_ptr()), recording) };
}

pub fn stop() {
    unsafe { wf_wake_stop() };
}

pub fn cue() {
    unsafe { wf_wake_cue() };
}

pub fn settle() {
    unsafe { wf_wake_settle() };
}

pub fn set_paused(paused: bool) {
    unsafe { wf_wake_pause(paused) };
}
