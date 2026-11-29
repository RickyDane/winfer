//! Hybrid Logical Clock (HLC) for causal ordering of memory revisions across machines.

use serde::{Deserialize, Serialize};
use std::cmp::Ordering;

/// Hybrid logical clock timestamp identifying a revision.
///
/// Ordered lexicographically by `(wall_ms, counter, machine_id)` so every revision has a
/// deterministic total order across peers.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Hlc {
    pub wall_ms: u64,
    pub counter: u32,
    pub machine_id: String,
}

impl Hlc {
    pub fn new(wall_ms: u64, counter: u32, machine_id: impl Into<String>) -> Self {
        Self { wall_ms, counter, machine_id: machine_id.into() }
    }

    pub fn zero(machine_id: impl Into<String>) -> Self {
        Self::new(0, 0, machine_id)
    }
}

impl Ord for Hlc {
    fn cmp(&self, other: &Self) -> Ordering {
        self.wall_ms
            .cmp(&other.wall_ms)
            .then_with(|| self.counter.cmp(&other.counter))
            .then_with(|| self.machine_id.cmp(&other.machine_id))
    }
}

impl PartialOrd for Hlc {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// Local HLC generator that advances monotonically on local writes and merges remote clocks.
#[derive(Clone, Debug)]
pub struct HlcClock {
    last_wall_ms: u64,
    counter: u32,
    machine_id: String,
}

impl HlcClock {
    pub fn new(machine_id: impl Into<String>) -> Self {
        Self { last_wall_ms: 0, counter: 0, machine_id: machine_id.into() }
    }

    pub fn machine_id(&self) -> &str {
        &self.machine_id
    }

    /// Generates the next strictly greater HLC timestamp for a local event.
    pub fn tick(&mut self, now_ms: u64) -> Hlc {
        if now_ms > self.last_wall_ms {
            self.last_wall_ms = now_ms;
            self.counter = 0;
        } else {
            self.counter = self.counter.saturating_add(1);
        }
        Hlc { wall_ms: self.last_wall_ms, counter: self.counter, machine_id: self.machine_id.clone() }
    }

    /// Advances the local clock past an observed remote HLC timestamp.
    pub fn observe(&mut self, remote: &Hlc, now_ms: u64) {
        let max_wall = self.last_wall_ms.max(remote.wall_ms).max(now_ms);
        if max_wall == self.last_wall_ms && max_wall == remote.wall_ms {
            self.counter = self.counter.max(remote.counter).saturating_add(1);
        } else if max_wall == self.last_wall_ms {
            self.counter = self.counter.saturating_add(1);
        } else if max_wall == remote.wall_ms {
            self.counter = remote.counter.saturating_add(1);
        } else {
            self.counter = 0;
        }
        self.last_wall_ms = max_wall;
    }

    /// Seeds the clock from a previously persisted HLC without incrementing unnecessarily.
    pub fn seed(&mut self, existing: &Hlc) {
        if existing.wall_ms > self.last_wall_ms {
            self.last_wall_ms = existing.wall_ms;
            self.counter = existing.counter;
        } else if existing.wall_ms == self.last_wall_ms && existing.counter > self.counter {
            self.counter = existing.counter;
        }
    }
}
