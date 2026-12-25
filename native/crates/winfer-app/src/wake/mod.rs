//! Hands-free voice: an always-on listener for the wake phrase ("Hey Jarvis") that hands the
//! request after it to the app, and stops winfer's voice when the user talks over it (see
//! `playback`). macOS only (`listener.swift`: the microphone, with echo cancellation where
//! that's safe, into SFSpeechRecognizer, on the device only, so no audio leaves the machine before the wake);
//! elsewhere `supported()` is false. The decisions are in `detect`.
//!
//! Transcripts also work on Windows and Linux ([`can_record`]): there `local` listens, with a
//! speech model the user downloads (`speech_model`).
//!
//! Continuous listening (plan 2.6) runs the same listener and recognizer without a phrase:
//! `segment` cuts utterances, `crate::listen` decides about them.
//!
//! One listener at a time; every one ends with exactly one `Event::Ended`. While anything holds a
//! [`Pause`] (live voice, dictation), it lets go of the microphone.

pub mod detect;
#[cfg(all(feature = "local-asr", any(test, not(target_os = "macos"))))]
#[cfg_attr(target_os = "macos", allow(dead_code))]
mod local;
#[cfg(target_os = "macos")]
mod macos;
pub mod segment;
pub mod speech_model;

pub use segment::Utterance;

use detect::{Action, Detector, Feed};
use segment::Segmenter;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

/// Whether an addressed voice turn is actively running: lets Wake mode segment mid-turn steers
/// without requiring the wake phrase to be repeated (still filtered locally by `crate::listen`).
static ACTIVE_TURN: AtomicBool = AtomicBool::new(false);

pub fn set_active_turn(active: bool) {
    ACTIVE_TURN.store(active, Ordering::SeqCst);
}

pub fn active_turn() -> bool {
    ACTIVE_TURN.load(Ordering::SeqCst)
}

/// What decides about audio buffers and transcripts: waiting for the wake phrase (switching to
/// utterance segmentation while an addressed turn is actively running), or continuous listening.
#[allow(dead_code)]
pub(crate) enum Ears {
    Wake {
        detector: Box<Detector>,
        segmenter: Segmenter,
        mid_turn: bool,
        pause: Duration,
        twice: bool,
    },
    Continuous(Segmenter),
}

#[allow(dead_code)]
impl Ears {
    pub(crate) fn new(phrase: &str, pause: Duration, twice: bool, continuous: bool) -> Self {
        if continuous {
            Ears::Continuous(Segmenter::new(pause, twice))
        } else {
            Ears::Wake {
                detector: Box::new(Detector::new(phrase).with_pause(pause).hearing_twice(twice)),
                segmenter: Segmenter::new(pause, twice),
                mid_turn: false,
                pause,
                twice,
            }
        }
    }

    pub(crate) fn level(&mut self, rms: f32, secs: f32, playing: bool, active_turn: bool) -> (Feed, Option<Action>) {
        match self {
            Ears::Wake { detector, segmenter, mid_turn, pause, twice } => {
                if active_turn && !*mid_turn && !detector.capturing() {
                    *mid_turn = true;
                    *segmenter = Segmenter::new(*pause, *twice);
                } else if !active_turn && *mid_turn && !segmenter.active() {
                    *mid_turn = false;
                }
                if *mid_turn { segmenter.level(rms, secs, playing) } else { detector.level(rms, secs, playing) }
            }
            Ears::Continuous(s) => s.level(rms, secs, playing),
        }
    }

    pub(crate) fn text(&mut self, task: u64, text: &str, last: bool) -> Option<Action> {
        match self {
            Ears::Wake { detector, segmenter, mid_turn, .. } => {
                if *mid_turn { segmenter.text(task, text, last) } else { detector.text(task, text, last) }
            }
            Ears::Continuous(s) => s.text(task, text, last),
        }
    }

    /// The microphone closes: what was being said, as far as it was recognized.
    pub(crate) fn flush(&mut self) -> Option<Action> {
        match self {
            Ears::Wake { .. } => None,
            Ears::Continuous(s) => s.finish(),
        }
    }

    /// A wake-phrase request is actively being heard (playback should give way).
    pub(crate) fn capturing(&self) -> bool {
        matches!(self, Ears::Wake { detector, mid_turn: false, .. } if detector.capturing())
    }
}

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

/// Listening for the wake phrase, and continuously.
pub fn supported() -> bool {
    cfg!(target_os = "macos")
}

/// Transcripts are made with the downloaded [`speech_model`] here.
pub const LOCAL_MODEL: bool = cfg!(all(feature = "local-asr", not(target_os = "macos")));

/// Transcribing in the background.
pub fn can_record() -> bool {
    supported() || LOCAL_MODEL
}

/// How long a stopped recording may take for its last words. The local model may still be loading,
/// or be behind.
pub fn last_words() -> Duration {
    Duration::from_secs(if LOCAL_MODEL { 60 } else { 4 })
}

/// Starts listening for `phrase` in `language` (see `dictation::language`), ending a listener
/// that is still running. `input_device` is the microphone's name (`None`, or one that isn't
/// connected: the system's default). `pause`: the quiet that ends a request. `continuous`: no
/// phrase to wait for, every utterance is reported. `recording`: for a transcript the user asked
/// for, so it keeps listening while another app (a call) has the microphone too, and the sentence
/// it's stopped or paused in is reported as far as it was heard.
pub fn start(phrase: &str, language: &str, input_device: Option<&str>, pause: std::time::Duration, continuous: bool, recording: bool, tx: async_channel::Sender<Event>) {
    if crate::voice::mic::muted() {
        let _ = tx.try_send(Event::Ended);
        return;
    }
    #[cfg(target_os = "macos")]
    macos::start(phrase, language, input_device, pause, continuous, recording, tx);
    #[cfg(all(feature = "local-asr", not(target_os = "macos")))]
    if recording {
        return local::start(input_device, pause, tx);
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (phrase, language, input_device, pause, continuous, recording);
        let _ = tx.try_send(Event::Error("Listening for a wake phrase isn't available on this system.".into()));
        let _ = tx.try_send(Event::Ended);
    }
}

/// Waits until a pause asked for so far has taken effect (the listener's microphone is off).
/// Blocks: not on the UI thread.
pub fn settle() {
    #[cfg(target_os = "macos")]
    macos::settle();
    #[cfg(all(feature = "local-asr", not(target_os = "macos")))]
    local::settle();
}

/// The short sound for "heard you".
pub fn cue() {
    #[cfg(target_os = "macos")]
    macos::cue();
}

pub fn stop() {
    #[cfg(target_os = "macos")]
    macos::stop();
    #[cfg(all(feature = "local-asr", not(target_os = "macos")))]
    local::stop();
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

/// Something else needs the microphone.
#[cfg(all(feature = "local-asr", any(test, not(target_os = "macos"))))]
fn paused() -> bool {
    *PAUSES.lock() > 0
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_closing_microphone_hands_over_the_sentence_so_far() {
        let mut ears = Ears::new("Hey Jarvis", Duration::from_secs(1), false, true);
        for _ in 0..20 {
            ears.level(0.002, 0.1, false, false);
        }
        for _ in 0..8 {
            ears.level(0.05, 0.1, false, false);
        }
        assert_eq!(ears.text(1, "and the last thing is", false), None);
        assert!(matches!(ears.flush(), Some(Action::Utterance(u)) if u.text == "and the last thing is"));
        assert_eq!(ears.flush(), None);
    }

    #[test]
    fn wake_ears_segments_mid_turn_steers_without_wake_phrase_and_returns_to_strict_wake() {
        let mut ears = Ears::new("Hey Jarvis", Duration::from_secs(2), false, false);
        // Idle: speech without the wake phrase is ignored.
        for _ in 0..10 {
            assert_eq!(ears.level(0.05, 0.1, false, false).1, None);
        }
        assert_eq!(ears.text(1, "and what's next on my calendar?", true), None);

        // Active addressed turn: switches to utterance segmentation so mid-turn steers are heard
        // directly without repeating "Hey Jarvis" or clicking the bubble.
        for _ in 0..20 {
            ears.level(0.002, 0.1, false, true);
        }
        for _ in 0..8 {
            ears.level(0.05, 0.1, false, true);
        }
        assert_eq!(ears.text(2, "Oh, and could you tell me what's next on my calendar?", true), None);
        let mut got = None;
        for _ in 0..30 {
            if let Some(a) = ears.level(0.002, 0.1, false, true).1 {
                got = Some(a);
                break;
            }
        }
        match got {
            Some(Action::Utterance(u)) => assert_eq!(u.text, "Oh, and could you tell me what's next on my calendar?"),
            other => panic!("expected mid-turn utterance, got {other:?}"),
        }

        // Turn over: returns to strict wake-phrase-only detection.
        for _ in 0..10 {
            assert_eq!(ears.level(0.05, 0.1, false, false).1, None);
        }
        assert_eq!(ears.text(3, "still talking without wake phrase", true), None);
        assert_eq!(ears.text(4, "Hey Jarvis, status", false), Some(Action::Woke("status".into())));
    }
}
