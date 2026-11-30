//! Safety net for every mode in which an overlay takes the mouse (drawing, and any future one):
//! such a mode must never stay on by itself, or it eats all clicks on a screen.
//!
//! - [`Session`] (UI thread): the mode ends after [`IDLE`] without input, after [`MAX`] whatever
//!   happens, or when whoever started it is done. Esc, the menu bar and ⌃⌥⌘D end it too.
//! - [`Watch`] (a thread of its own, so a hung UI thread can't stop it): without the UI thread's
//!   heartbeat, or its confirmation that the windows let go, it queues their release on the main
//!   thread; if that doesn't happen either, the main thread is hung and winfer aborts, which takes
//!   its windows with it. AppKit windows may only be changed on the main thread, so ending the
//!   process is the one way that surely works then.
//!
//! **Agents working on winfer: never leave an input-catching mode on in a smoke test, and don't
//! enter one on the user's real screens at all.** The logic is covered by this file's tests.
//!
//! Time is passed in, so tests need no clock. `Instant` stands still while the Mac sleeps.

use std::sync::{Mutex, MutexGuard, Once, PoisonError};
use std::time::{Duration, Instant};

/// Ends after this long without pointer or key input on an overlay.
pub const IDLE: Duration = Duration::from_secs(60);
/// Ends after this long, input or not.
pub const MAX: Duration = Duration::from_secs(10 * 60);
/// [`MAX`] for a mode a development aid started: nobody is there to end it.
pub const DEBUG_MAX: Duration = Duration::from_secs(5);
/// No heartbeat for this long: the watchdog releases the windows.
const STALE: Duration = Duration::from_secs(5);
/// The release didn't happen for this long: the watchdog ends the process.
const KILL_AFTER: Duration = Duration::from_secs(10);
const POLL: Duration = Duration::from_millis(500);

/// On whose behalf the mode is on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Starter {
    User,
    /// A turn of Home's conductor (a tool of its): ends with the turn.
    #[cfg_attr(not(test), allow(dead_code))] // no tool starts one yet
    Conductor,
    /// `WINFER_NATIVE_DESKTOP`.
    #[cfg_attr(not(debug_assertions), allow(dead_code))]
    Debug,
}

/// Why a mode ended by itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum End {
    Idle,
    Max,
    /// Whoever started it is done.
    Starter,
}

/// One time the mode is on.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Session {
    starter: Starter,
    started: Instant,
    last_input: Instant,
}

impl Session {
    pub fn new(starter: Starter, now: Instant) -> Self {
        Self { starter, started: now, last_input: now }
    }

    pub fn input(&mut self, now: Instant) {
        self.last_input = now;
    }

    /// Whether it's over. `conductor_busy`: Home's conductor is in a turn.
    pub fn over(&self, now: Instant, conductor_busy: bool) -> Option<End> {
        let max = if self.starter == Starter::Debug { DEBUG_MAX } else { MAX };
        if self.starter == Starter::Conductor && !conductor_busy {
            Some(End::Starter)
        } else if now.saturating_duration_since(self.started) >= max {
            Some(End::Max)
        } else if now.saturating_duration_since(self.last_input) >= IDLE {
            Some(End::Idle)
        } else {
            None
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    Keep,
    /// Queue the release of the windows on the main thread.
    Release,
    /// The main thread doesn't answer: end the process.
    Kill,
}

#[derive(Clone, Copy, Debug)]
struct Armed {
    beat: Instant,
    /// The UI thread ended the mode; its confirmation is due.
    ending: bool,
    /// The watchdog asked for the release then.
    asked: Option<Instant>,
}

/// What the watchdog knows.
#[derive(Debug, Default)]
pub struct Watch {
    armed: Option<Armed>,
    /// It released the windows; the UI has yet to hear of it.
    tripped: bool,
}

impl Watch {
    pub const fn new() -> Self {
        Self { armed: None, tripped: false }
    }

    /// Before the windows take the mouse.
    pub fn arm(&mut self, now: Instant) {
        self.armed = Some(Armed { beat: now, ending: false, asked: None });
        self.tripped = false;
    }

    /// The UI thread is alive.
    pub fn beat(&mut self, now: Instant) {
        if let Some(a) = self.armed.as_mut().filter(|a| !a.ending) {
            a.beat = now;
        }
    }

    /// The release is queued on the main thread; [`Self::released`] must follow.
    pub fn ending(&mut self, now: Instant) {
        if let Some(a) = self.armed.as_mut() {
            a.beat = now;
            a.ending = true;
        }
    }

    /// The main thread got to what was queued. Ignored for a mode that's on again since.
    pub fn released(&mut self) {
        if let Some(a) = self.armed.filter(|a| a.ending || a.asked.is_some()) {
            self.tripped = a.asked.is_some();
            self.armed = None;
        }
    }

    /// Whether the watchdog took the windows' input away behind the UI's back (once).
    pub fn take_tripped(&mut self) -> bool {
        std::mem::take(&mut self.tripped)
    }

    pub fn check(&mut self, now: Instant) -> Verdict {
        let Some(a) = self.armed.as_mut() else { return Verdict::Keep };
        match a.asked {
            Some(asked) if now.saturating_duration_since(asked) >= KILL_AFTER => Verdict::Kill,
            None if now.saturating_duration_since(a.beat) >= STALE => {
                a.asked = Some(now);
                Verdict::Release
            }
            _ => Verdict::Keep,
        }
    }
}

static WATCH: Mutex<Watch> = Mutex::new(Watch::new());

/// The process's watch.
pub fn watch() -> MutexGuard<'static, Watch> {
    WATCH.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Starts the watchdog's thread, once. `release` must not block: it only queues work.
pub fn start_watchdog(release: fn()) {
    static STARTED: Once = Once::new();
    STARTED.call_once(|| {
        let spawned = std::thread::Builder::new().name("overlay-watchdog".into()).spawn(move || {
            loop {
                std::thread::sleep(POLL);
                let verdict = watch().check(Instant::now());
                match verdict {
                    Verdict::Keep => {}
                    Verdict::Release => {
                        eprintln!("[desktop] watchdog: no sign of life while an overlay takes the mouse; releasing it");
                        release();
                    }
                    Verdict::Kill => {
                        eprintln!("[desktop] watchdog: the UI thread hangs with an overlay taking the mouse; ending winfer");
                        std::process::abort();
                    }
                }
            }
        });
        // Without it the mode must not start: let the caller's panic say so.
        spawned.expect("couldn't start the overlay watchdog");
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    const S: Duration = Duration::from_secs(1);

    #[test]
    fn a_mode_ends_when_idle_and_input_keeps_it() {
        let t = Instant::now();
        let mut s = Session::new(Starter::User, t);
        assert_eq!(s.over(t + IDLE - S, false), None);
        assert_eq!(s.over(t + IDLE, false), Some(End::Idle));
        s.input(t + 50 * S);
        assert_eq!(s.over(t + IDLE, false), None);
        assert_eq!(s.over(t + 50 * S + IDLE, false), Some(End::Idle));
    }

    #[test]
    fn a_mode_ends_at_the_hard_max_whatever_the_input() {
        let t = Instant::now();
        let mut s = Session::new(Starter::User, t);
        s.input(t + MAX - S);
        assert_eq!(s.over(t + MAX - S, false), None);
        assert_eq!(s.over(t + MAX, false), Some(End::Max));
    }

    #[test]
    fn a_mode_ends_with_whoever_started_it() {
        let t = Instant::now();
        let turn = Session::new(Starter::Conductor, t);
        assert_eq!(turn.over(t + S, true), None);
        assert_eq!(turn.over(t + S, false), Some(End::Starter));
        let debug = Session::new(Starter::Debug, t);
        assert_eq!(debug.over(t + DEBUG_MAX - S, false), None);
        assert_eq!(debug.over(t + DEBUG_MAX, false), Some(End::Max));
        assert!(DEBUG_MAX <= 10 * S);
    }

    #[test]
    fn a_heartbeat_keeps_the_watchdog_quiet() {
        let t = Instant::now();
        let mut w = Watch::new();
        assert_eq!(w.check(t + MAX), Verdict::Keep, "off");
        w.arm(t);
        for n in 1..100 {
            w.beat(t + n * S);
            assert_eq!(w.check(t + n * S), Verdict::Keep);
        }
    }

    #[test]
    fn a_stopped_heartbeat_releases_then_kills_a_hung_main_thread() {
        let t = Instant::now();
        let mut w = Watch::new();
        w.arm(t);
        assert_eq!(w.check(t + STALE - S), Verdict::Keep);
        assert_eq!(w.check(t + STALE), Verdict::Release);
        assert_eq!(w.check(t + STALE + KILL_AFTER - S), Verdict::Keep);
        // A late heartbeat doesn't call it off: only the release itself does.
        w.beat(t + STALE + KILL_AFTER - S);
        assert_eq!(w.check(t + STALE + KILL_AFTER), Verdict::Kill);
    }

    #[test]
    fn a_release_by_the_watchdog_is_reported_to_the_ui_once() {
        let t = Instant::now();
        let mut w = Watch::new();
        w.arm(t);
        assert_eq!(w.check(t + STALE), Verdict::Release);
        w.released();
        assert_eq!(w.check(t + MAX), Verdict::Keep);
        assert!(w.take_tripped());
        assert!(!w.take_tripped());
    }

    #[test]
    fn ending_needs_the_main_threads_confirmation() {
        let t = Instant::now();
        let mut w = Watch::new();
        w.arm(t);
        w.ending(t + S);
        w.released();
        assert_eq!(w.check(t + MAX), Verdict::Keep);
        assert!(!w.take_tripped(), "the UI ended it itself");
        // Hung between ending and the windows letting go.
        w.arm(t);
        w.ending(t);
        w.beat(t + STALE);
        assert_eq!(w.check(t + STALE), Verdict::Release);
        assert_eq!(w.check(t + STALE + KILL_AFTER), Verdict::Kill);
    }

    #[test]
    fn an_old_confirmation_does_not_disarm_a_new_mode() {
        let t = Instant::now();
        let mut w = Watch::new();
        w.arm(t);
        w.ending(t);
        w.arm(t);
        w.released();
        assert_eq!(w.check(t + STALE), Verdict::Release);
    }
}
