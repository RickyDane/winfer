//! Whether a connection to the relay is still alive: a network that goes without a word leaves the socket
//! open for as long as the system waits. For the phones' connections (relay.rs) and, included from there,
//! those between machines (native/crates/winfer-connect). Only `std` here.

use std::time::{Duration, Instant, SystemTime};

/// When a silent connection counts as dead.
#[derive(Clone, Copy)]
pub struct Patience {
    /// The relay answers `ping` by itself, without waking the room.
    pub ping: Duration,
    /// Nothing heard for this long, though pinged. What's still being sent gets more, see [`Pulse`].
    pub quiet: Duration,
    /// After the machine slept: most connections are gone then.
    pub woken: Duration,
}

pub const PATIENCE: Patience = Patience { ping: Duration::from_secs(10), quiet: Duration::from_secs(25), woken: Duration::from_secs(5) };
/// The slowest upload that's waited for, bytes a second: a pong comes only after what was sent before its ping.
pub const SLOWEST: u64 = 32 * 1024;
/// The longest wait for an answer, or for one frame to leave.
pub const LONGEST: Duration = Duration::from_secs(120);
pub const CONNECT: Duration = Duration::from_secs(15);

/// Notices that the machine slept: the clock on the wall went on, the monotonic one didn't. (On
/// Windows both do; there a connection is simply silent for too long.)
pub struct SleepWatch {
    wall: SystemTime,
    awake: Instant,
}

impl SleepWatch {
    pub fn new() -> SleepWatch {
        SleepWatch { wall: SystemTime::now(), awake: Instant::now() }
    }

    /// Whether it slept since the last call.
    pub fn slept(&mut self) -> bool {
        let before = std::mem::replace(self, SleepWatch::new());
        let wall = self.wall.duration_since(before.wall).unwrap_or_default();
        wall.saturating_sub(self.awake - before.awake) > Duration::from_secs(5)
    }
}

/// Whether the relay still answers.
pub struct Pulse {
    patience: Patience,
    heard: Instant,
    pinged: Instant,
    /// Bytes sent since the last ping that was answered.
    pub sent: u64,
    /// Of these, the ones before the ping that's out.
    asked: Option<u64>,
    /// Answer by then, or it's dead.
    by: Option<Instant>,
}

impl Pulse {
    pub fn new(patience: Patience) -> Pulse {
        let now = Instant::now();
        Pulse { patience, heard: now, pinged: now, sent: 0, asked: None, by: None }
    }

    pub fn heard(&mut self, pong: bool) {
        self.heard = Instant::now();
        self.by = None;
        if pong {
            self.sent -= self.asked.take().unwrap_or(0);
        }
    }

    pub fn woke(&mut self) {
        self.by = Some(Instant::now() + self.patience.woken);
    }

    pub fn dead(&self) -> bool {
        let wait = (self.patience.quiet + Duration::from_secs(self.sent / SLOWEST)).min(LONGEST.max(self.patience.quiet));
        self.heard.elapsed() > wait || self.by.is_some_and(|by| Instant::now() > by)
    }

    /// Whether to ping now; one at a time.
    pub fn ping(&mut self) -> bool {
        if self.asked.is_some() || (self.by.is_none() && self.pinged.elapsed() < self.patience.ping) {
            return false;
        }
        self.pinged = Instant::now();
        self.asked = Some(self.sent);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_slow_upload_gets_time_and_a_silent_relay_doesnt() {
        let ago = |s: u64| Instant::now().checked_sub(Duration::from_secs(s));
        let mut p = Pulse::new(PATIENCE);
        let (Some(short), Some(long)) = (ago(20), ago(30)) else { return };
        p.heard = short;
        assert!(!p.dead());
        p.heard = long;
        assert!(p.dead());
        // 1 MiB on its way: 32 s more.
        p.sent = 1 << 20;
        assert!(!p.dead());
        p.pinged = long;
        assert!(p.ping() && !p.ping(), "one ping at a time");
        p.sent += 100;
        p.heard(true);
        assert_eq!(p.sent, 100, "what came after the ping is still on its way");
        p.woke();
        assert!(!p.dead() && p.ping(), "asked at once after sleep");
    }
}
