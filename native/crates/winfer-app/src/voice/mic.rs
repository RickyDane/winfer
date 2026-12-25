//! The microphone's one gate. While it's muted nothing in winfer opens it: the wake listener,
//! dictation, voice capture and the microphone test all ask here first (`wake::start`,
//! `dictation::start`, `voice::io::start`, `audio::test_microphone`), and muting closes whatever
//! is open. [`open`] counts what really is, for the indicator.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

pub const MUTED: &str = "The microphone is muted.";

/// A mute switch and the number of captures held open.
#[derive(Default)]
pub struct Gate {
    muted: AtomicBool,
    open: AtomicUsize,
}

/// A capture counted as open until it's dropped.
pub struct Open<'a>(&'a Gate);

impl Drop for Open<'_> {
    fn drop(&mut self) {
        self.0.open.fetch_sub(1, Ordering::SeqCst);
    }
}

impl Gate {
    pub const fn new() -> Self {
        Self { muted: AtomicBool::new(false), open: AtomicUsize::new(0) }
    }

    pub fn muted(&self) -> bool {
        self.muted.load(Ordering::SeqCst)
    }

    /// Whether this switched it from open to muted.
    pub fn set_muted(&self, muted: bool) -> bool {
        !self.muted.swap(muted, Ordering::SeqCst) && muted
    }

    /// Refused while muted.
    pub fn open(&self) -> Result<Open<'_>, &'static str> {
        if self.muted() {
            return Err(MUTED);
        }
        self.open.fetch_add(1, Ordering::SeqCst);
        Ok(Open(self))
    }

    pub fn held(&self) -> usize {
        self.open.load(Ordering::SeqCst)
    }
}

static GATE: Gate = Gate::new();

pub fn muted() -> bool {
    GATE.muted()
}

/// Muting closes the wake listener and dictation at once; captures of ours watch [`muted`] and
/// end by themselves.
pub fn set_muted(muted: bool) {
    if GATE.set_muted(muted) {
        crate::wake::stop();
        crate::dictation::cancel();
        crate::playback::reset_input();
    }
}

/// Has the Swift captures (dictation and the wake listener) report their samples to the input meter.
#[cfg(target_os = "macos")]
pub fn meter_native_captures() {
    unsafe extern "C" {
        fn wf_mic_set_level_sink(sink: extern "C" fn(*const f32, i32, f64));
    }
    unsafe { wf_mic_set_level_sink(native_samples) }
}

/// A block from CoreAudio's real-time thread; an empty one says the capture closed.
#[cfg(target_os = "macos")]
extern "C" fn native_samples(samples: *const f32, count: i32, rate: f64) {
    if samples.is_null() || count <= 0 {
        crate::playback::reset_input();
        return;
    }
    // SAFETY: Swift passes `count` samples that live for this call.
    let samples = unsafe { std::slice::from_raw_parts(samples, count as usize) };
    crate::playback::meter_input(samples.iter().copied(), rate as u32);
}

/// For a capture in this process (cpal): held while its stream runs.
pub fn capture() -> Result<Open<'static>, &'static str> {
    GATE.open()
}

/// Whether the microphone is open right now: a capture of ours, or (macOS) one in the Swift code,
/// which holds the wake listener's and dictation's.
pub fn is_open() -> bool {
    #[cfg(target_os = "macos")]
    {
        unsafe extern "C" {
            fn wf_mic_open_count() -> i32;
        }
        if unsafe { wf_mic_open_count() } > 0 {
            return true;
        }
    }
    GATE.held() > 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_muted_gate_opens_nothing_and_counts_what_is_open() {
        let gate = Gate::new();
        let first = gate.open().unwrap();
        assert_eq!(gate.held(), 1);
        assert!(gate.set_muted(true), "the switch to muted is when things are closed");
        assert!(!gate.set_muted(true));
        assert_eq!(gate.open().err(), Some(MUTED));
        drop(first);
        assert_eq!(gate.held(), 0);
        assert!(!gate.set_muted(false));
        assert!(gate.open().is_ok());
    }

    /// Every way to the microphone refuses while muted, before it touches any hardware.
    #[test]
    fn nothing_opens_the_microphone_while_muted() {
        set_muted(true);
        let (tx, rx) = async_channel::unbounded();
        crate::dictation::start("en-US", None, tx);
        assert_eq!(rx.try_recv(), Ok(crate::dictation::Event::Error(MUTED.into())));
        assert_eq!(rx.try_recv(), Ok(crate::dictation::Event::Ended));
        let (tx, rx) = async_channel::unbounded();
        crate::wake::start("Hey Jarvis", "en-US", None, std::time::Duration::from_secs(1), true, true, tx);
        assert_eq!(rx.try_recv(), Ok(crate::wake::Event::Ended));
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        assert_eq!(crate::voice::io::start(None, tx).err().as_deref(), Some(MUTED));
        assert_eq!(crate::audio::test_microphone(None, Default::default()).err().as_deref(), Some(MUTED));
        assert!(!is_open());
        set_muted(false);
    }
}
