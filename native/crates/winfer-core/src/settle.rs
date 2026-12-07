//! Threads that go quiet settle on their own: the last time each thread was touched, which
//! ones are settled (by the user or automatically), and the rules for moving them there.
//! A thread is keyed `task:‹id›` or `pane:‹id›`.

use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};

/// How long a thread may sit untouched before it settles, in hours, unless set otherwise.
pub const DEFAULT_HOURS: u32 = 24;
/// The most a thread's time is refreshed while it keeps working: not worth saving more often.
pub const TOUCH_EVERY_MS: u64 = 60_000;
/// Longer than this since the last check and the machine slept or the clock jumped.
pub const CHECK_EVERY_MS: u64 = 10 * 60_000;

pub fn task_key(id: &str) -> String {
    format!("task:{id}")
}

pub fn pane_key(id: &str) -> String {
    format!("pane:{id}")
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Mark {
    /// When the thread was last touched, in ms since the epoch.
    pub last: u64,
    /// Settled: by the user, or by itself once it was quiet long enough.
    pub settled: Option<Settled>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Settled {
    pub auto: bool,
}

/// What the check needs to know about one thread.
#[derive(Clone, Debug)]
pub struct Candidate {
    pub key: String,
    /// Settling doesn't apply to it (a shell, a remote thread, already merged or cancelled).
    pub exempt: bool,
    /// It works, asks something, or has a sub-agent or background process running.
    pub active: bool,
    /// It is open in front of the user.
    pub viewed: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Marks(pub HashMap<String, Mark>);

impl Marks {
    pub fn get(&self, key: &str) -> Option<&Mark> {
        self.0.get(key)
    }

    pub fn settled(&self, key: &str) -> Option<Settled> {
        self.0.get(key).and_then(|m| m.settled)
    }

    /// Whether `touch` would change anything: false while it was touched a minute ago already.
    pub fn stale(&self, key: &str, now: u64) -> bool {
        self.0.get(key).is_none_or(|m| m.settled.is_some() || now.saturating_sub(m.last) >= TOUCH_EVERY_MS || m.last > now)
    }

    /// Something happened in the thread: its time starts over, and it is no longer settled.
    /// Returns whether it was settled.
    pub fn touch(&mut self, key: &str, now: u64) -> bool {
        let mark = self.0.entry(key.to_string()).or_default();
        mark.last = now;
        mark.settled.take().is_some()
    }

    pub fn settle(&mut self, key: &str, now: u64, auto: bool) {
        let mark = self.0.entry(key.to_string()).or_insert(Mark { last: now, settled: None });
        mark.settled = Some(Settled { auto });
    }

    /// Moves every thread quiet for `hours` into Settled; returns the ones it moved.
    ///
    /// Threads without a time (saved before this existed, or new) are seeded with `now` and wait
    /// a full period, so an upgrade settles nothing. `checked_ago`: ms since the last check, if
    /// there was one; after a gap that long (sleep, a clock change) nothing settles this time.
    /// Threads that are no longer listed are forgotten.
    pub fn sweep(&mut self, candidates: &[Candidate], now: u64, hours: u32, enabled: bool, checked_ago: Option<u64>) -> Vec<String> {
        let window = u64::from(hours.max(1)) * 3_600_000;
        let skip = checked_ago.is_some_and(|ago| ago > 3 * CHECK_EVERY_MS);
        let listed: HashSet<&str> = candidates.iter().map(|c| c.key.as_str()).collect();
        self.0.retain(|key, _| listed.contains(key.as_str()));
        let mut moved = Vec::new();
        for c in candidates {
            let Some(mark) = self.0.get_mut(&c.key) else {
                self.0.insert(c.key.clone(), Mark { last: now, settled: None });
                continue;
            };
            if mark.last > now {
                mark.last = now;
            }
            if c.exempt {
                continue;
            }
            if c.active {
                // Working again: a settled thread comes back (the user's own settling too).
                mark.last = now;
                mark.settled = None;
            } else if enabled && !skip && !c.viewed && mark.settled.is_none() && now - mark.last >= window {
                mark.settled = Some(Settled { auto: true });
                moved.push(c.key.clone());
            }
        }
        moved
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const H: u64 = 3_600_000;

    fn thread(key: &str) -> Candidate {
        Candidate { key: key.into(), exempt: false, active: false, viewed: false }
    }

    fn seeded(now: u64) -> Marks {
        let mut m = Marks::default();
        m.sweep(&[thread("task:a")], now, 24, true, None);
        m
    }

    #[test]
    fn an_upgrade_settles_nothing_and_waits_a_full_period() {
        let mut m = Marks::default();
        assert!(m.sweep(&[thread("task:old"), thread("pane:p")], 1_000 * H, 24, true, None).is_empty());
        assert_eq!(m.get("task:old").map(|m| m.last), Some(1_000 * H));
        assert!(m.sweep(&[thread("task:old")], 1_000 * H + 24 * H - 1, 24, true, None).is_empty());
    }

    #[test]
    fn it_settles_at_the_boundary_and_not_before() {
        let mut m = seeded(100 * H);
        assert!(m.sweep(&[thread("task:a")], 124 * H - 1, 24, true, None).is_empty());
        assert_eq!(m.sweep(&[thread("task:a")], 124 * H, 24, true, None), ["task:a"]);
        assert_eq!(m.settled("task:a"), Some(Settled { auto: true }));
        // Already settled: not moved again.
        assert!(m.sweep(&[thread("task:a")], 200 * H, 24, true, None).is_empty());
    }

    #[test]
    fn working_asking_viewed_and_exempt_threads_stay() {
        let mut m = seeded(0);
        let mut busy = thread("task:a");
        busy.active = true;
        assert!(m.sweep(&[busy], 50 * H, 24, true, None).is_empty());
        assert_eq!(m.get("task:a").map(|m| m.last), Some(50 * H), "working counts as being touched");
        let mut viewed = thread("task:a");
        viewed.viewed = true;
        assert!(m.sweep(&[viewed], 200 * H, 24, true, None).is_empty());
        let mut exempt = thread("task:a");
        exempt.exempt = true;
        assert!(m.sweep(&[exempt], 200 * H, 24, true, None).is_empty());
        assert_eq!(m.sweep(&[thread("task:a")], 200 * H, 24, true, None), ["task:a"], "once it is none of those");
    }

    #[test]
    fn activity_unsettles_but_looking_does_not() {
        let mut m = seeded(0);
        m.sweep(&[thread("task:a")], 30 * H, 24, true, None);
        assert!(m.settled("task:a").is_some());
        // New work in a settled thread, found by the next check.
        let mut busy = thread("task:a");
        busy.active = true;
        m.sweep(&[busy], 31 * H, 24, true, None);
        assert_eq!(m.settled("task:a"), None);
        // A touch (a message sent) does too, and says so.
        m.settle("task:a", 31 * H, false);
        assert!(m.touch("task:a", 32 * H));
        assert!(!m.touch("task:a", 33 * H));
        assert_eq!(m.get("task:a").map(|m| m.last), Some(33 * H));
        // A touch a minute ago is enough: no need to save again.
        assert!(!m.stale("task:a", 33 * H + 1000) && m.stale("task:a", 33 * H + TOUCH_EVERY_MS));
        m.settle("task:a", 33 * H, true);
        assert!(m.stale("task:a", 33 * H), "settled ones always take the touch");
    }

    #[test]
    fn disabled_changed_duration_and_clock_jumps() {
        let mut m = seeded(0);
        assert!(m.sweep(&[thread("task:a")], 100 * H, 24, false, None).is_empty(), "off: nothing settles");
        assert!(m.sweep(&[thread("task:a")], 100 * H, 168, true, None).is_empty(), "a longer period waits");
        assert_eq!(m.sweep(&[thread("task:a")], 100 * H, 6, true, None), ["task:a"], "a shorter one settles");
        // The machine slept: this check settles nothing, the next one may.
        let mut m = seeded(0);
        assert!(m.sweep(&[thread("task:a")], 40 * H, 24, true, Some(30 * H)).is_empty());
        assert_eq!(m.sweep(&[thread("task:a")], 40 * H + CHECK_EVERY_MS, 24, true, Some(CHECK_EVERY_MS)), ["task:a"]);
        // A time in the future (clock set back) is clamped, so it settles a period from now.
        let mut m = Marks::default();
        m.0.insert("task:a".into(), Mark { last: 500 * H, settled: None });
        assert!(m.sweep(&[thread("task:a")], 100 * H, 24, true, None).is_empty());
        assert_eq!(m.get("task:a").map(|m| m.last), Some(100 * H));
    }

    #[test]
    fn unlisted_threads_are_forgotten_and_marks_round_trip() {
        let mut m = seeded(0);
        m.sweep(&[thread("task:b")], H, 24, true, None);
        assert!(m.get("task:a").is_none() && m.get("task:b").is_some());
        m.settle("task:b", H, true);
        let back: Marks = serde_json::from_value(serde_json::to_value(&m).unwrap()).unwrap();
        assert_eq!(back, m);
    }
}
