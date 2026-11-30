//! Local-only suggestion buffer for observations (never synced across machines).
//!
//! Observations enter the buffer first and are promoted to real memory either when they repeat
//! enough times (default: 2) or when the user explicitly confirms them. Observations derived
//! from screen content (`from_screen = true`) are *only* promoted on explicit confirmation.

use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

use super::types::{Area, MemoryError, SUGGESTION_TTL_MS, Scope, generate_id, normalize_entry_text};

/// Default number of sightings required before a non-screen observation auto-promotes.
pub const DEFAULT_REPEAT_THRESHOLD: u32 = 2;

/// A buffered observation waiting for repetition or explicit user confirmation.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Suggestion {
    pub id: String,
    pub area: Area,
    pub scope: Scope,
    pub text: String,
    pub count: u32,
    pub from_screen: bool,
    /// Saved while "Alles lokal" was on: never given to a cloud model. Sticky, and synced.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub local_only: bool,
    pub confidence: f32,
    pub first_seen_at: u64,
    pub last_seen_at: u64,
    pub expires_at: u64,
}

impl Suggestion {
    pub fn is_expired(&self, now_ms: u64) -> bool {
        now_ms >= self.expires_at
    }
}

/// Result of recording a new observation.
#[derive(Clone, Debug, PartialEq)]
pub enum ObserveOutcome {
    /// Kept in the local suggestion buffer awaiting repetition or user confirmation.
    Buffered(Suggestion),
    /// Automatically promoted into persistent memory because it repeated (and was not from screen).
    Promoted(super::types::Entry),
}

/// Manages `<root>/suggestions.jsonl` (strictly local, excluded from sync).
#[derive(Clone, Debug)]
pub struct SuggestionBuffer {
    path: PathBuf,
    items: Vec<Suggestion>,
    repeat_threshold: u32,
}

impl SuggestionBuffer {
    pub fn load(root: &Path, repeat_threshold: u32) -> Result<Self, MemoryError> {
        let path = root.join("suggestions.jsonl");
        let mut items = Vec::new();
        if path.exists() {
            let raw = fs::read_to_string(&path)?;
            for line in raw.lines() {
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    continue;
                }
                let item: Suggestion = serde_json::from_str(trimmed)?;
                items.push(item);
            }
        }
        Ok(Self { path, items, repeat_threshold: repeat_threshold.max(2) })
    }

    pub fn repeat_threshold(&self) -> u32 {
        self.repeat_threshold
    }

    pub fn set_repeat_threshold(&mut self, threshold: u32) {
        self.repeat_threshold = threshold.max(2);
    }

    /// Removes expired suggestions (`now_ms >= expires_at`). Returns the number removed.
    pub fn prune_expired(&mut self, now_ms: u64) -> Result<usize, MemoryError> {
        let before = self.items.len();
        self.items.retain(|s| !s.is_expired(now_ms));
        let removed = before - self.items.len();
        if removed > 0 {
            self.save()?;
        }
        Ok(removed)
    }

    pub fn items(&self) -> &[Suggestion] {
        &self.items
    }

    /// Records an observation. Returns `Ok(Right(suggestion))` when ready to auto-promote
    /// (removed from the buffer), or `Ok(Left(suggestion))` when buffered.
    pub fn record(
        &mut self,
        text: &str,
        area: Area,
        scope: Scope,
        from_screen: bool,
        confidence: f32,
        local_only: bool,
        now_ms: u64,
    ) -> Result<RecordResult, MemoryError> {
        self.prune_expired(now_ms)?;

        let normalized = normalize_entry_text(text);
        if normalized.is_empty() {
            return Err(MemoryError::EmptyText);
        }
        let key = dedup_key(&normalized);

        if let Some(pos) = self.items.iter().position(|s| s.area == area && dedup_key(&s.text) == key) {
            let item = &mut self.items[pos];
            item.count = item.count.saturating_add(1);
            item.last_seen_at = now_ms;
            item.expires_at = now_ms.saturating_add(SUGGESTION_TTL_MS);
            // Screen-derived flag is sticky so screen content can never auto-promote by repeating.
            item.from_screen = item.from_screen || from_screen;
            item.local_only |= local_only;
            item.confidence = item.confidence.max(confidence);

            if !item.from_screen && item.count >= self.repeat_threshold {
                let promoted = self.items.remove(pos);
                self.save()?;
                return Ok(RecordResult::AutoPromote(promoted));
            }
            let cloned = item.clone();
            self.save()?;
            return Ok(RecordResult::Buffered(cloned));
        }

        let suggestion = Suggestion {
            id: generate_id("sug"),
            area,
            scope,
            text: normalized,
            count: 1,
            from_screen,
            local_only,
            confidence,
            first_seen_at: now_ms,
            last_seen_at: now_ms,
            expires_at: now_ms.saturating_add(SUGGESTION_TTL_MS),
        };
        self.items.push(suggestion.clone());
        self.save()?;
        Ok(RecordResult::Buffered(suggestion))
    }

    /// Removes and returns a suggestion by ID (used when confirming or dismissing).
    pub fn take(&mut self, id: &str) -> Result<Option<Suggestion>, MemoryError> {
        let Some(pos) = self.items.iter().position(|s| s.id == id) else {
            return Ok(None);
        };
        let item = self.items.remove(pos);
        self.save()?;
        Ok(Some(item))
    }

    /// Removes every suggestion derived from the screen. Returns the number removed.
    pub fn take_screen(&mut self) -> Result<usize, MemoryError> {
        let before = self.items.len();
        self.items.retain(|s| !s.from_screen);
        let removed = before - self.items.len();
        if removed > 0 {
            self.save()?;
        }
        Ok(removed)
    }

    fn save(&self) -> Result<(), MemoryError> {
        if let Some(parent) = self.path.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut buf = String::new();
        for item in &self.items {
            buf.push_str(&serde_json::to_string(item)?);
            buf.push('\n');
        }
        fs::write(&self.path, buf)?;
        Ok(())
    }
}

/// Internal result of [`SuggestionBuffer::record`].
#[derive(Clone, Debug)]
pub enum RecordResult {
    Buffered(Suggestion),
    AutoPromote(Suggestion),
}

fn dedup_key(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase()
}
