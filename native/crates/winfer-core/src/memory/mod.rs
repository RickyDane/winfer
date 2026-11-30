//! Platform-neutral core of Jarvis's persistent memory (docs/plans/jarvis-desktop.md, sections 3 & 3.1).
//!
//! Stores human-readable Markdown files (`ich.md`, `projekte/<workspace>.md`, `leute.md`,
//! `beobachtet.md`) alongside `index.jsonl` metadata/tombstones/conflicts, a local-only
//! observation suggestion buffer, a secret filter, full-text search, prompt excerpts, and a
//! pure-data sync engine for Winfer Connect.

pub mod hlc;
pub mod markdown;
pub mod secrets;
pub mod store;
pub mod suggestions;
pub mod sync;
pub mod tools;
pub mod wire;
pub mod types;

#[cfg(test)]
mod tests;

pub use hlc::{Hlc, HlcClock};
pub use secrets::SecretFilter;
pub use store::MemoryStore;
pub use suggestions::{DEFAULT_REPEAT_THRESHOLD, ObserveOutcome, Suggestion};
pub use sync::{MemAck, MemDelta, MemHello, Stand, apply_delta, compute_delta};
pub use types::{
    Area, Conflict, ConflictResolution, DAY_MS, DEFAULT_PROMPT_MAX_TOKENS, Entry, ForgetCandidate,
    ForgetPlan, MemoryError, OBSERVATION_TTL_MS, RememberRequest, SUGGESTION_TTL_MS, Scope, SearchHit,
    Source, Tombstone, content_hash, generate_id, sanitize_workspace_slug,
};
