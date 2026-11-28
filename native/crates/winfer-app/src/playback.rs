//! What winfer is saying out loud, for barge-in: every player (live voice, spoken updates) holds a
//! [`Playing`] guard while it makes sound and stops (or ducks) once [`stopped_since`] says so. The
//! wake-word listener reads [`is_playing`] to gate itself against the speakers and calls
//! [`stop_all`] when the user talks over winfer.

use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

static PLAYING: AtomicUsize = AtomicUsize::new(0);
static STOPS: AtomicU64 = AtomicU64::new(0);

/// Held while a player is making sound; dropping it says it went quiet.
#[must_use]
pub struct Playing(());

impl Drop for Playing {
    fn drop(&mut self) {
        PLAYING.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Call when playback starts; keep the guard until it ends.
pub fn playing() -> Playing {
    PLAYING.fetch_add(1, Ordering::SeqCst);
    Playing(())
}

/// Whether anything winfer plays is audible right now.
pub fn is_playing() -> bool {
    PLAYING.load(Ordering::SeqCst) > 0
}

/// The stop counter: note it when playback starts, and stop once [`stopped_since`] is true.
pub fn stops() -> u64 {
    STOPS.load(Ordering::SeqCst)
}

/// Whether [`stop_all`] was called since `mark` (a value of [`stops`]). Cheap: fine per audio callback.
pub fn stopped_since(mark: u64) -> bool {
    STOPS.load(Ordering::SeqCst) != mark
}

/// Asks every player to stop now (the user started talking).
pub fn stop_all() {
    STOPS.fetch_add(1, Ordering::SeqCst);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn guards_and_stops() {
        let mark = stops();
        let g = playing();
        assert!(is_playing());
        assert!(!stopped_since(mark));
        stop_all();
        assert!(stopped_since(mark));
        drop(g);
    }
}
