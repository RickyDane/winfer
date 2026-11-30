//! Core data types for Jarvis's persistent memory store.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fmt;
use std::path::{Path, PathBuf};

use super::hlc::Hlc;

/// Duration of one day in milliseconds.
pub const DAY_MS: u64 = 86_400_000;

/// Suggestions in the observation buffer expire after 7 days.
pub const SUGGESTION_TTL_MS: u64 = 7 * DAY_MS;

/// Promoted observations expire after 30 days without use.
pub const OBSERVATION_TTL_MS: u64 = 30 * DAY_MS;

/// Default token budget for [`super::MemoryStore::prompt_excerpt`].
pub const DEFAULT_PROMPT_MAX_TOKENS: usize = 1500;

/// Markdown file area where an entry is stored.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(tag = "kind", content = "workspace", rename_all = "snake_case")]
pub enum Area {
    /// `ich.md` — preferences and habits.
    Me,
    /// `projekte/<workspace>.md` — workspace-specific knowledge.
    Project(String),
    /// `leute.md` — people and relationships.
    People,
    /// `beobachtet.md` — promoted observations.
    Observed,
}

impl Area {
    /// Relative path of the Markdown file inside the memory root directory.
    pub fn relative_path(&self) -> PathBuf {
        match self {
            Area::Me => PathBuf::from("ich.md"),
            Area::Project(ws) => PathBuf::from("projekte").join(format!("{}.md", sanitize_workspace_slug(ws))),
            Area::People => PathBuf::from("leute.md"),
            Area::Observed => PathBuf::from("beobachtet.md"),
        }
    }

    /// Heading rendered at the top of the Markdown file.
    pub fn heading(&self) -> String {
        match self {
            Area::Me => "Ich".to_string(),
            Area::Project(ws) => format!("Projekt: {}", sanitize_workspace_slug(ws)),
            Area::People => "Leute".to_string(),
            Area::Observed => "Beobachtet".to_string(),
        }
    }

    /// Default visibility scope for entries stored in this area.
    pub fn default_scope(&self) -> Scope {
        match self {
            Area::Project(ws) => Scope::Workspace(sanitize_workspace_slug(ws)),
            Area::Me | Area::People | Area::Observed => Scope::Global,
        }
    }

    /// Returns a canonical copy of the area with any workspace slug sanitized.
    pub fn canonicalize(self) -> Self {
        match self {
            Area::Project(ws) => Area::Project(sanitize_workspace_slug(&ws)),
            other => other,
        }
    }

    /// Infers the area from a path relative to the memory root.
    pub fn from_relative_path(rel: &Path) -> Option<Self> {
        let mut comps = rel.components();
        let first = comps.next()?.as_os_str().to_str()?;
        match (first, comps.next()) {
            ("ich.md", None) => Some(Area::Me),
            ("leute.md", None) => Some(Area::People),
            ("beobachtet.md", None) => Some(Area::Observed),
            ("projekte", Some(second)) if comps.next().is_none() => {
                let file = second.as_os_str().to_str()?;
                let slug = file.strip_suffix(".md")?;
                if slug.is_empty() { None } else { Some(Area::Project(slug.to_string())) }
            }
            _ => None,
        }
    }
}

/// Sanitizes a workspace identifier into a safe filename stem (no path separators or traversal).
pub fn sanitize_workspace_slug(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut last_dash = false;
    for ch in raw.trim().chars() {
        if ch.is_ascii_alphanumeric() || ch == '_' || ch == '-' {
            out.push(ch);
            last_dash = false;
        } else if !last_dash && !out.is_empty() {
            out.push('-');
            last_dash = true;
        }
    }
    let trimmed = out.trim_matches('-').to_string();
    if trimmed.is_empty() { "default".to_string() } else { trimmed }
}

/// Visibility / applicability scope of a memory entry (`bereich`).
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "type", content = "id", rename_all = "snake_case")]
pub enum Scope {
    Global,
    Workspace(String),
    Machine(String),
}

/// Provenance of a memory entry (`quelle`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Source {
    /// Explicitly told by the user ("merk dir …").
    #[serde(rename = "gesagt", alias = "said")]
    Said,
    /// Promoted from the observation suggestion buffer.
    #[serde(rename = "beobachtet", alias = "observed")]
    Observed,
    /// Derived from interactions or patterns.
    #[serde(rename = "abgeleitet", alias = "derived")]
    Derived,
}

impl Source {
    /// Default initial confidence for a given provenance.
    pub fn default_confidence(self) -> f32 {
        match self {
            Source::Said => 1.0,
            Source::Derived => 0.8,
            Source::Observed => 0.7,
        }
    }
}

/// A single persistent memory entry with text, metadata, and sync revision.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Entry {
    pub id: String,
    pub area: Area,
    pub text: String,
    #[serde(rename = "quelle", alias = "source")]
    pub source: Source,
    #[serde(rename = "erstellt", alias = "createdAt")]
    pub created_at: u64,
    #[serde(rename = "zuletzt_genutzt", alias = "lastUsedAt")]
    pub last_used_at: u64,
    #[serde(rename = "vertrauen", alias = "confidence")]
    pub confidence: f32,
    #[serde(rename = "bereich", alias = "scope")]
    pub scope: Scope,
    #[serde(rename = "ablauf", alias = "expiresAt", default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<u64>,
    #[serde(rename = "sensibel", alias = "sensitive", default)]
    pub sensitive: bool,
    /// Monotonic HLC revision of the latest write to this entry.
    pub revision: Hlc,
    /// Revision this write was based on, used to distinguish fast-forward updates from conflicts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prev_revision: Option<Hlc>,
    /// Conflicting peer revisions explicitly superseded when this entry resolved a conflict.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub resolved_revisions: Vec<Hlc>,
    /// Machine ID that originally created this entry (preserved across sync).
    pub origin_machine: String,
    /// SHA-256 hex digest of the normalized entry text, used to detect hand edits in Markdown.
    pub content_hash: String,
    /// True when the latest revision came from a manual edit or explicit user resolution.
    #[serde(default)]
    pub manual: bool,
    /// Saved while "Alles lokal" was on: never given to a cloud model. Sticky, and synced.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub local_only: bool,
}

impl Entry {
    /// Returns true if this entry has an expiry timestamp and `now_ms >= expires_at`.
    pub fn is_expired(&self, now_ms: u64) -> bool {
        self.expires_at.is_some_and(|exp| now_ms >= exp)
    }
}

/// Permanent deletion marker left behind when an entry is forgotten.
///
/// Intentionally stores no entry content: only the ID, deletion timestamp, and sync revision.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Tombstone {
    pub id: String,
    pub deleted_at: u64,
    pub revision: Hlc,
    pub origin_machine: String,
}

/// A visible conflict recorded when the same entry was concurrently modified on two machines.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Conflict {
    pub entry_id: String,
    pub area: Area,
    pub winner_revision: Hlc,
    pub loser_text: String,
    pub loser_revision: Hlc,
    pub loser_origin: String,
    #[serde(rename = "loserQuelle", alias = "loserSource")]
    pub loser_source: Source,
    pub loser_manual: bool,
    pub detected_at: u64,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub loser_local_only: bool,
}

/// How the user chooses to resolve a [`Conflict`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConflictResolution {
    /// Keep the winning entry text and discard the conflicting variant.
    KeepWinner,
    /// Replace the entry with the conflicting variant's text.
    KeepLoser,
    /// Replace the entry with custom merged text.
    Custom(String),
}

/// Full-text search result ranked by relevance.
#[derive(Clone, Debug, PartialEq)]
pub struct SearchHit {
    pub entry: Entry,
    pub score: f32,
}

/// Preview item returned before permanently forgetting entries.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ForgetCandidate {
    pub id: String,
    pub area: Area,
    pub text: String,
    pub source: Source,
}

impl From<&Entry> for ForgetCandidate {
    fn from(entry: &Entry) -> Self {
        Self { id: entry.id.clone(), area: entry.area.clone(), text: entry.text.clone(), source: entry.source }
    }
}

/// Preview list produced by `forget_matching` for caller confirmation before real deletion.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ForgetPlan {
    pub query: String,
    pub candidates: Vec<ForgetCandidate>,
}

impl ForgetPlan {
    pub fn is_empty(&self) -> bool {
        self.candidates.is_empty()
    }

    pub fn ids(&self) -> Vec<String> {
        self.candidates.iter().map(|c| c.id.clone()).collect()
    }
}

/// Optional parameters when remembering an entry with full metadata control.
#[derive(Clone, Debug)]
pub struct RememberRequest {
    pub text: String,
    pub area: Area,
    pub source: Source,
    pub scope: Option<Scope>,
    pub confidence: Option<f32>,
    pub expires_at: Option<u64>,
    pub sensitive: bool,
    pub manual: bool,
    pub local_only: bool,
}

impl RememberRequest {
    pub fn new(text: impl Into<String>, area: Area, source: Source) -> Self {
        Self {
            text: text.into(),
            area,
            source,
            scope: None,
            confidence: None,
            expires_at: None,
            sensitive: false,
            manual: false,
            local_only: false,
        }
    }
}

/// Errors returned by memory operations.
#[derive(Debug)]
pub enum MemoryError {
    /// Entry text was rejected by the secret filter.
    SecretRejected { reason: String },
    /// Entry text was empty after trimming.
    EmptyText,
    /// Requested entry, suggestion, or conflict was not found.
    NotFound(String),
    /// Filesystem I/O error.
    Io(std::io::Error),
    /// Serialization or index format error.
    Serde(serde_json::Error),
}

impl fmt::Display for MemoryError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            MemoryError::SecretRejected { reason } => write!(f, "refused to store secret: {reason}"),
            MemoryError::EmptyText => write!(f, "memory text cannot be empty"),
            MemoryError::NotFound(what) => write!(f, "not found: {what}"),
            MemoryError::Io(e) => write!(f, "memory I/O error: {e}"),
            MemoryError::Serde(e) => write!(f, "memory serialization error: {e}"),
        }
    }
}

impl std::error::Error for MemoryError {}

impl From<std::io::Error> for MemoryError {
    fn from(err: std::io::Error) -> Self {
        MemoryError::Io(err)
    }
}

impl From<serde_json::Error> for MemoryError {
    fn from(err: serde_json::Error) -> Self {
        MemoryError::Serde(err)
    }
}

/// Computes the canonical SHA-256 hex digest of an entry's text for hand-edit detection.
pub fn content_hash(text: &str) -> String {
    let normalized = normalize_entry_text(text);
    let digest = Sha256::digest(normalized.as_bytes());
    let mut hex = String::with_capacity(64);
    for b in digest {
        use std::fmt::Write;
        let _ = write!(&mut hex, "{b:02x}");
    }
    hex
}

/// Normalizes entry text to a single trimmed line so Markdown list items round-trip cleanly.
pub fn normalize_entry_text(text: &str) -> String {
    text.lines().map(str::trim).filter(|l| !l.is_empty()).collect::<Vec<_>>().join(" ")
}

/// Generates a random 16-character hex entry ID (`m_<16 hex>`).
pub fn generate_id(prefix: &str) -> String {
    let a: u64 = rand::random();
    format!("{prefix}_{a:016x}")
}

/// Current wall-clock time in Unix milliseconds.
pub fn now_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}
