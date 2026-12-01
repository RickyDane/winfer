//! Hands-free voice: an always-on listener for the wake phrase ("Hey Jarvis") that hands the
//! request after it to the app, and stops winfer's voice when the user talks over it (see
//! `playback`). macOS only (`listener.swift`: the microphone, with echo cancellation where
//! that's safe, into SFSpeechRecognizer, on the device only, so no audio leaves the machine before the wake);
//! elsewhere `supported()` is false. The decisions are in `detect`.
//!
//! Continuous listening (plan 2.6) runs the same listener and recognizer without a phrase:
//! `segment` cuts utterances, `crate::listen` decides about them.
//!
//! One listener at a time; every one ends with exactly one `Event::Ended`. While anything holds a
//! [`Pause`] (live voice, dictation), it lets go of the microphone.

pub mod detect;
#[cfg(target_os = "macos")]
mod macos;
pub mod segment;

pub use segment::Utterance;

#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    /// Listening for the phrase (again).
    Waiting,
    /// The phrase: `request` is what came after it so far; `interrupted` is true when winfer
    /// was actively speaking and silenced for this capture. The only event that lets a request
    /// leave the machine.
    Woke { request: String, interrupted: bool },
    /// The user talked over winfer: its playback stopped; listening (locally) for the phrase.
    BargeIn,
    /// A barge-in ended without the phrase.
    Released,
    /// The request so far.
    Heard(String),
    /// The request is over (empty when nothing followed the phrase).
    Request(String),
    /// Continuous listening: something was said.
    Utterance(Utterance),
    /// Not listening for now: `why` ("" when winfer paused it itself).
    Paused(String),
    Error(String),
    Ended,
}

pub fn supported() -> bool {
    cfg!(target_os = "macos")
}

/// Starts listening for `phrase` in `language` (see `dictation::language`), ending a listener
/// that is still running. `input_device` is the microphone's name (`None`, or one that isn't
/// connected: the system's default). `pause`: the quiet that ends a request. `continuous`: no
/// phrase to wait for, every utterance is reported.
pub fn start(phrase: &str, language: &str, input_device: Option<&str>, pause: std::time::Duration, continuous: bool, tx: async_channel::Sender<Event>) {
    if crate::voice::mic::muted() {
        let _ = tx.try_send(Event::Ended);
        return;
    }
    #[cfg(target_os = "macos")]
    macos::start(phrase, language, input_device, pause, continuous, tx);
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (phrase, language, input_device, pause, continuous);
        let _ = tx.try_send(Event::Error("Listening for a wake phrase isn't available on this system.".into()));
        let _ = tx.try_send(Event::Ended);
    }
}

/// Waits until a pause asked for so far has taken effect (the listener's microphone is off).
/// Blocks: not on the UI thread.
pub fn settle() {
    #[cfg(target_os = "macos")]
    macos::settle();
}

/// The short sound for "heard you".
pub fn cue() {
    #[cfg(target_os = "macos")]
    macos::cue();
}

pub fn stop() {
    #[cfg(target_os = "macos")]
    macos::stop();
}

static PAUSES: parking_lot::Mutex<usize> = parking_lot::Mutex::new(0);

/// Held while something else needs the microphone; the listener resumes once the last is dropped.
#[must_use]
pub struct Pause(());

impl Drop for Pause {
    fn drop(&mut self) {
        let mut n = PAUSES.lock();
        *n -= 1;
        if *n == 0 {
            set_paused(false);
        }
    }
}

pub fn pause() -> Pause {
    let mut n = PAUSES.lock();
    *n += 1;
    if *n == 1 {
        set_paused(true);
    }
    Pause(())
}

fn set_paused(paused: bool) {
    #[cfg(target_os = "macos")]
    macos::set_paused(paused);
    #[cfg(not(target_os = "macos"))]
    let _ = paused;
}
