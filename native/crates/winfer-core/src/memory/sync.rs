//! Pure-data sync protocol for Jarvis memory over Winfer Connect (plan section 3.1).
//!
//! No network I/O lives here: callers exchange [`MemHello`], [`MemDelta`], and [`MemAck`] over
//! whatever transport they use and feed them into [`compute_delta`] / [`apply_delta`] (or the
//! convenience methods on [`super::MemoryStore`]).

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

use super::hlc::{Hlc, HlcClock};
use super::types::{Conflict, Entry, Tombstone};

/// Per-origin high-water mark describing which revisions a machine has already seen.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Stand {
    /// Highest HLC revision observed from each `machine_id` (across entries and tombstones).
    pub clocks: BTreeMap<String, Hlc>,
}

impl Stand {
    pub fn new() -> Self {
        Self::default()
    }

    /// Records that `rev` (from `rev.machine_id`) has been observed.
    pub fn observe(&mut self, rev: &Hlc) {
        self.clocks
            .entry(rev.machine_id.clone())
            .and_modify(|seen| {
                if rev > seen {
                    *seen = rev.clone();
                }
            })
            .or_insert_with(|| rev.clone());
    }

    /// Returns true if this stand already includes `rev` (or a newer revision from the same origin).
    pub fn covers(&self, rev: &Hlc) -> bool {
        self.clocks.get(&rev.machine_id).is_some_and(|seen| seen >= rev)
    }

    /// Builds a stand from a set of entries and tombstones.
    pub fn from_state<'a>(
        entries: impl IntoIterator<Item = &'a Entry>,
        tombstones: impl IntoIterator<Item = &'a Tombstone>,
    ) -> Self {
        let mut stand = Self::new();
        for e in entries {
            stand.observe(&e.revision);
        }
        for t in tombstones {
            stand.observe(&t.revision);
        }
        stand
    }
}

/// Handshake message advertising a peer's current sync stand (`mem.hello`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MemHello {
    pub stand: Stand,
}

/// Incremental payload of entries and tombstones the peer has not yet seen (`mem.delta`).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MemDelta {
    pub entries: Vec<Entry>,
    pub tombstones: Vec<Tombstone>,
}

impl MemDelta {
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty() && self.tombstones.is_empty()
    }
}

/// Acknowledgement returned after applying a [`MemDelta`] (`mem.ack`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MemAck {
    pub stand: Stand,
    pub applied_entries: usize,
    pub applied_tombstones: usize,
    pub conflicts: usize,
}

/// Computes the [`MemDelta`] containing every local entry and tombstone not yet covered by
/// `peer_stand`.
pub fn compute_delta(
    entries: &BTreeMap<String, Entry>,
    tombstones: &BTreeMap<String, Tombstone>,
    peer_stand: &Stand,
) -> MemDelta {
    let delta_tombstones = tombstones
        .values()
        .filter(|t| !peer_stand.covers(&t.revision))
        .cloned()
        .collect();

    let delta_entries = entries
        .values()
        .filter(|e| !tombstones.contains_key(&e.id) && !peer_stand.covers(&e.revision))
        .cloned()
        .collect();

    MemDelta { entries: delta_entries, tombstones: delta_tombstones }
}

/// Applies an incoming [`MemDelta`] to in-memory state following the plan's merge rules:
///
/// 1. Tombstones are applied first; deletion beats any concurrent modification and tombstones are
///    retained forever.
/// 2. Distinct entries merge cleanly while preserving provenance (`source`, `origin_machine`).
/// 3. Concurrent edits to the same entry resolve deterministically: manual edits beat automatic
///    ones, otherwise the newer HLC revision wins. The losing variant is kept as a visible
///    [`Conflict`] until resolved.
pub fn apply_delta(
    entries: &mut BTreeMap<String, Entry>,
    tombstones: &mut BTreeMap<String, Tombstone>,
    conflicts: &mut Vec<Conflict>,
    stand: &mut Stand,
    clock: &mut HlcClock,
    delta: &MemDelta,
    now_ms: u64,
) -> MemAck {
    let mut applied_tombstones = 0usize;
    let mut applied_entries = 0usize;
    let mut new_conflicts = 0usize;

    // 1. Apply tombstones first: delete always beats concurrent edits.
    for tomb in &delta.tombstones {
        clock.observe(&tomb.revision, now_ms);
        stand.observe(&tomb.revision);

        let is_new_or_newer = match tombstones.get(&tomb.id) {
            None => true,
            Some(existing) => tomb.revision > existing.revision,
        };
        if is_new_or_newer {
            tombstones.insert(tomb.id.clone(), tomb.clone());
            applied_tombstones += 1;
        }
        // Always ensure deleted entries and their conflicts are purged.
        entries.remove(&tomb.id);
        conflicts.retain(|c| c.entry_id != tomb.id);
    }

    // 2. Apply entries.
    for inc in &delta.entries {
        clock.observe(&inc.revision, now_ms);
        stand.observe(&inc.revision);

        // Delete beats any concurrent change.
        if tombstones.contains_key(&inc.id) {
            continue;
        }

        // Ignore already-expired observations.
        if inc.is_expired(now_ms) {
            continue;
        }

        // The flag only ever goes on, whichever side wins (an older peer drops it).
        let mut inc = inc.clone();
        if let Some(local) = entries.get_mut(&inc.id) {
            inc.local_only |= local.local_only;
            local.local_only = inc.local_only;
        }
        let inc = &inc;

        let Some(local) = entries.get(&inc.id).cloned() else {
            entries.insert(inc.id.clone(), inc.clone());
            applied_entries += 1;
            continue;
        };

        if local.revision == inc.revision {
            continue;
        }

        // Same content & area: fast-forward metadata without creating a conflict.
        if local.content_hash == inc.content_hash && local.area == inc.area {
            if inc.revision > local.revision {
                let mut merged = inc.clone();
                merged.last_used_at = merged.last_used_at.max(local.last_used_at);
                merged.expires_at = match (merged.expires_at, local.expires_at) {
                    (Some(a), Some(b)) => Some(a.max(b)),
                    (Some(a), None) | (None, Some(a)) => Some(a),
                    (None, None) => None,
                };
                entries.insert(inc.id.clone(), merged);
                applied_entries += 1;
            }
            continue;
        }

        // Clean causal descendant (fast-forward):
        // - direct child (`prev_revision == local.revision`)
        // - explicit conflict resolution superseding `local.revision`
        // - linear history on the same machine (`same machine_id` and strictly newer revision)
        let inc_supersedes_local = inc.prev_revision.as_ref() == Some(&local.revision)
            || inc.resolved_revisions.contains(&local.revision)
            || (inc.revision.machine_id == local.revision.machine_id && inc.revision > local.revision);
        if inc_supersedes_local {
            entries.insert(inc.id.clone(), inc.clone());
            conflicts.retain(|c| c.entry_id != inc.id);
            applied_entries += 1;
            continue;
        }

        // Local is already a causal descendant of incoming.
        let local_supersedes_inc = local.prev_revision.as_ref() == Some(&inc.revision)
            || local.resolved_revisions.contains(&inc.revision)
            || (local.revision.machine_id == inc.revision.machine_id && local.revision > inc.revision);
        if local_supersedes_inc {
            continue;
        }

        // Concurrent modification on both sides: manual beats automatic, else newer HLC wins.
        let inc_wins = (inc.manual, &inc.revision) > (local.manual, &local.revision);
        let (winner, loser) = if inc_wins { (inc.clone(), local) } else { (local, inc.clone()) };

        if inc_wins {
            entries.insert(winner.id.clone(), winner.clone());
            applied_entries += 1;
        }

        let conflict = Conflict {
            entry_id: winner.id.clone(),
            area: winner.area.clone(),
            winner_revision: winner.revision.clone(),
            loser_text: loser.text,
            loser_revision: loser.revision,
            loser_origin: loser.origin_machine,
            loser_source: loser.source,
            loser_manual: loser.manual,
            detected_at: now_ms,
            loser_local_only: loser.local_only,
        };

        let already_recorded = conflicts
            .iter()
            .any(|c| c.entry_id == conflict.entry_id && c.loser_revision == conflict.loser_revision);
        if !already_recorded {
            conflicts.push(conflict);
            new_conflicts += 1;
        }
    }

    MemAck {
        stand: stand.clone(),
        applied_entries,
        applied_tombstones,
        conflicts: new_conflicts,
    }
}
