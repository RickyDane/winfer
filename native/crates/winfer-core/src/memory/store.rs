//! Persistent Jarvis memory store rooted at a directory (e.g. `<data>/home/memory/`).

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use super::hlc::{Hlc, HlcClock};
use super::markdown::{parse_markdown, render_markdown};
use super::secrets::SecretFilter;
use super::suggestions::{DEFAULT_REPEAT_THRESHOLD, ObserveOutcome, RecordResult, Suggestion, SuggestionBuffer};
use super::sync::{MemAck, MemDelta, MemHello, Stand, apply_delta, compute_delta};
use super::types::{
    Area, Conflict, ConflictResolution, DEFAULT_PROMPT_MAX_TOKENS, Entry, ForgetCandidate, ForgetPlan,
    MemoryError, OBSERVATION_TTL_MS, RememberRequest, Scope, SearchHit, Source, Tombstone, content_hash,
    generate_id, normalize_entry_text, now_ms, sanitize_workspace_slug,
};

/// A single JSONL line persisted in `index.jsonl`.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "record", rename_all = "snake_case")]
enum IndexRecord {
    Entry(IndexEntryMeta),
    Tombstone(Tombstone),
    Conflict(Conflict),
}

/// Entry metadata stored in `index.jsonl` (without duplicating Markdown text on disk).
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct IndexEntryMeta {
    id: String,
    area: Area,
    #[serde(rename = "quelle", alias = "source")]
    source: Source,
    #[serde(rename = "erstellt", alias = "createdAt")]
    created_at: u64,
    #[serde(rename = "zuletzt_genutzt", alias = "lastUsedAt")]
    last_used_at: u64,
    #[serde(rename = "vertrauen", alias = "confidence")]
    confidence: f32,
    #[serde(rename = "bereich", alias = "scope")]
    scope: Scope,
    #[serde(rename = "ablauf", alias = "expiresAt", default, skip_serializing_if = "Option::is_none")]
    expires_at: Option<u64>,
    #[serde(rename = "sensibel", alias = "sensitive", default)]
    sensitive: bool,
    revision: Hlc,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    prev_revision: Option<Hlc>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    resolved_revisions: Vec<Hlc>,
    origin_machine: String,
    content_hash: String,
    #[serde(default)]
    manual: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    local_only: bool,
}

impl From<&Entry> for IndexEntryMeta {
    fn from(e: &Entry) -> Self {
        Self {
            id: e.id.clone(),
            area: e.area.clone(),
            source: e.source,
            created_at: e.created_at,
            last_used_at: e.last_used_at,
            confidence: e.confidence,
            scope: e.scope.clone(),
            expires_at: e.expires_at,
            sensitive: e.sensitive,
            revision: e.revision.clone(),
            prev_revision: e.prev_revision.clone(),
            resolved_revisions: e.resolved_revisions.clone(),
            origin_machine: e.origin_machine.clone(),
            content_hash: e.content_hash.clone(),
            manual: e.manual,
            local_only: e.local_only,
        }
    }
}

impl IndexEntryMeta {
    fn into_entry(self, text: String) -> Entry {
        Entry {
            id: self.id,
            area: self.area,
            text,
            source: self.source,
            created_at: self.created_at,
            last_used_at: self.last_used_at,
            confidence: self.confidence,
            scope: self.scope,
            expires_at: self.expires_at,
            sensitive: self.sensitive,
            revision: self.revision,
            prev_revision: self.prev_revision,
            resolved_revisions: self.resolved_revisions,
            origin_machine: self.origin_machine,
            content_hash: self.content_hash,
            manual: self.manual,
            local_only: self.local_only,
        }
    }
}

/// Platform-neutral core of Jarvis's persistent memory.
///
/// Manages Markdown area files (`ich.md`, `projekte/<workspace>.md`, `leute.md`, `beobachtet.md`),
/// `index.jsonl` metadata + tombstones + conflicts, a local-only observation suggestion buffer,
/// secret filtering, full-text search, prompt excerpts, and Connect sync state.
#[derive(Debug)]
pub struct MemoryStore {
    root: PathBuf,
    clock: HlcClock,
    secret_filter: SecretFilter,
    entries: BTreeMap<String, Entry>,
    tombstones: BTreeMap<String, Tombstone>,
    conflicts: Vec<Conflict>,
    stand: Stand,
    suggestions: SuggestionBuffer,
    last_entry_id: Option<String>,
    /// The turn using the store runs locally ("Alles lokal"); else local-only entries are
    /// left out of the excerpt, search and forget.
    local_tier: bool,
}

impl MemoryStore {
    /// Opens (or initializes) a memory store at `root` for `machine_id`, reconciling any hand
    /// edits made directly to the Markdown files.
    pub fn open(root: impl Into<PathBuf>, machine_id: impl Into<String>) -> Result<Self, MemoryError> {
        Self::open_with_secrets(root, machine_id, SecretFilter::default())
    }

    /// Opens a memory store with a configured [`SecretFilter`] (including vault secret names).
    pub fn open_with_secrets(
        root: impl Into<PathBuf>,
        machine_id: impl Into<String>,
        secret_filter: SecretFilter,
    ) -> Result<Self, MemoryError> {
        let root = root.into();
        fs::create_dir_all(&root)?;
        let suggestions = SuggestionBuffer::load(&root, DEFAULT_REPEAT_THRESHOLD)?;
        let mut store = Self {
            root,
            clock: HlcClock::new(machine_id),
            secret_filter,
            entries: BTreeMap::new(),
            tombstones: BTreeMap::new(),
            conflicts: Vec::new(),
            stand: Stand::new(),
            suggestions,
            last_entry_id: None,
            local_tier: false,
        };
        store.reload_at(now_ms())?;
        Ok(store)
    }

    /// Whether what's saved and read now stays on the user's machines. Off by default: a
    /// caller that doesn't say gets nothing local-only.
    pub fn set_local_tier(&mut self, on: bool) {
        self.local_tier = on;
    }

    fn visible(&self, entry: &Entry) -> bool {
        self.local_tier || !entry.local_only
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn machine_id(&self) -> &str {
        self.clock.machine_id()
    }

    pub fn secret_filter(&self) -> &SecretFilter {
        &self.secret_filter
    }

    pub fn secret_filter_mut(&mut self) -> &mut SecretFilter {
        &mut self.secret_filter
    }

    /// Reloads `index.jsonl` and Markdown files from disk, reconciling any hand edits.
    ///
    /// Hand edits always win: changed text is turned into a new `manual: true` revision, newly
    /// added bullets get an ID written back, and hand-deleted bullets become tombstones.
    pub fn reload(&mut self) -> Result<(), MemoryError> {
        self.reload_at(now_ms())
    }

    /// Deterministic variant of [`Self::reload`] using an explicit wall-clock timestamp.
    pub fn reload_at(&mut self, ts: u64) -> Result<(), MemoryError> {
        let mut metas: BTreeMap<String, IndexEntryMeta> = BTreeMap::new();
        self.tombstones.clear();
        self.conflicts.clear();
        self.stand = Stand::new();

        let index_path = self.index_path();
        if index_path.exists() {
            let raw = fs::read_to_string(&index_path)?;
            for line in raw.lines() {
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    continue;
                }
                match serde_json::from_str::<IndexRecord>(trimmed)? {
                    IndexRecord::Entry(m) => {
                        self.clock.seed(&m.revision);
                        self.stand.observe(&m.revision);
                        metas.insert(m.id.clone(), m);
                    }
                    IndexRecord::Tombstone(t) => {
                        self.clock.seed(&t.revision);
                        self.stand.observe(&t.revision);
                        self.tombstones.insert(t.id.clone(), t);
                    }
                    IndexRecord::Conflict(c) => {
                        self.conflicts.push(c);
                    }
                }
            }
        }

        // Purge any metadata shadowed by a tombstone.
        metas.retain(|id, _| !self.tombstones.contains_key(id));
        self.conflicts.retain(|c| !self.tombstones.contains_key(&c.entry_id));

        // Discover all Markdown area files currently on disk.
        let disk_areas = self.discover_markdown_areas()?;
        let mut new_entries: BTreeMap<String, Entry> = BTreeMap::new();
        let mut dirty_areas: BTreeSet<Area> = BTreeSet::new();
        let mut index_dirty = false;
        let mut seen_ids_on_disk: BTreeSet<String> = BTreeSet::new();

        for area in &disk_areas {
            let path = self.area_path(area);
            let content = fs::read_to_string(&path)?;
            let parsed = parse_markdown(&content);

            for mut item in parsed {
                // A copied line carries its original's ID: the copy is a new entry.
                if item.id.as_ref().is_some_and(|id| seen_ids_on_disk.contains(id)) {
                    item.id = None;
                }
                match item.id {
                    Some(id) => {
                        // Ignore items whose ID is tombstoned (unless user removed the ID comment).
                        if self.tombstones.contains_key(&id) {
                            dirty_areas.insert(area.clone());
                            continue;
                        }
                        seen_ids_on_disk.insert(id.clone());
                        let hash = content_hash(&item.text);

                        if let Some(meta) = metas.remove(&id) {
                            let mut entry = meta.into_entry(item.text);
                            // Hand edit detected by content hash or area move!
                            if entry.content_hash != hash || entry.area != *area {
                                let prev = entry.revision.clone();
                                entry.area = area.clone();
                                entry.content_hash = hash;
                                entry.prev_revision = Some(prev);
                                entry.revision = self.clock.tick(ts);
                                entry.manual = true;
                                entry.last_used_at = entry.last_used_at.max(ts);
                                self.stand.observe(&entry.revision);
                                index_dirty = true;
                            }
                            new_entries.insert(entry.id.clone(), entry);
                        } else {
                            // Bullet had an ID comment not in index.jsonl: adopt as manual entry.
                            let rev = self.clock.tick(ts);
                            self.stand.observe(&rev);
                            let entry = Entry {
                                id: id.clone(),
                                area: area.clone(),
                                text: item.text,
                                source: Source::Said,
                                created_at: ts,
                                last_used_at: ts,
                                confidence: Source::Said.default_confidence(),
                                scope: area.default_scope(),
                                expires_at: None,
                                sensitive: false,
                                revision: rev,
                                prev_revision: None,
                                resolved_revisions: Vec::new(),
                                origin_machine: self.clock.machine_id().to_string(),
                                content_hash: hash,
                                manual: true,
                                local_only: false,
                            };
                            new_entries.insert(id, entry);
                            index_dirty = true;
                        }
                    }
                    None => {
                        // User added a brand-new bullet by hand without an ID comment.
                        let id = generate_id("m");
                        let hash = content_hash(&item.text);
                        let rev = self.clock.tick(ts);
                        self.stand.observe(&rev);
                        let entry = Entry {
                            id: id.clone(),
                            area: area.clone(),
                            text: item.text,
                            source: Source::Said,
                            created_at: ts,
                            last_used_at: ts,
                            confidence: Source::Said.default_confidence(),
                            scope: area.default_scope(),
                            expires_at: None,
                            sensitive: false,
                            revision: rev,
                            prev_revision: None,
                            resolved_revisions: Vec::new(),
                            origin_machine: self.clock.machine_id().to_string(),
                            content_hash: hash,
                            manual: true,
                            local_only: false,
                        };
                        new_entries.insert(id, entry);
                        dirty_areas.insert(area.clone());
                        index_dirty = true;
                    }
                }
            }
        }

        // Entries still left in `metas` were deleted by hand (their line, or their whole file):
        // hand edits always win, so turn them into permanent tombstones.
        for id in metas.into_keys() {
            if !seen_ids_on_disk.contains(&id) {
                let rev = self.clock.tick(ts);
                self.stand.observe(&rev);
                let tomb = Tombstone {
                    id: id.clone(),
                    deleted_at: ts,
                    revision: rev,
                    origin_machine: self.clock.machine_id().to_string(),
                };
                self.tombstones.insert(id.clone(), tomb);
                self.conflicts.retain(|c| c.entry_id != id);
                index_dirty = true;
            }
        }

        self.entries = new_entries;

        // Prune expired observations and suggestions.
        let pruned_entries = self.prune_expired_entries_inner(ts, &mut dirty_areas);
        if pruned_entries > 0 {
            index_dirty = true;
        }
        let _ = self.suggestions.prune_expired(ts)?;

        for area in dirty_areas {
            self.write_area_markdown(&area)?;
        }
        if index_dirty {
            self.write_index()?;
        }

        Ok(())
    }

    /// Saves a new memory entry immediately (e.g. when the user says "merk dir …").
    pub fn remember(&mut self, text: impl Into<String>, area: Area, source: Source) -> Result<Entry, MemoryError> {
        self.remember_with_at(RememberRequest::new(text, area, source), now_ms())
    }

    /// Saves a new memory entry with full metadata control.
    pub fn remember_with(&mut self, req: RememberRequest) -> Result<Entry, MemoryError> {
        self.remember_with_at(req, now_ms())
    }

    /// Deterministic variant of [`Self::remember_with`] using an explicit timestamp.
    pub fn remember_with_at(&mut self, req: RememberRequest, ts: u64) -> Result<Entry, MemoryError> {
        let normalized = normalize_entry_text(&req.text);
        if normalized.is_empty() {
            return Err(MemoryError::EmptyText);
        }
        self.secret_filter.check(&normalized)?;

        let area = req.area.canonicalize();
        let expires_at = req.expires_at.or_else(|| {
            if req.source == Source::Observed { Some(ts.saturating_add(OBSERVATION_TTL_MS)) } else { None }
        });
        let scope = req.scope.unwrap_or_else(|| area.default_scope());
        let confidence = req.confidence.unwrap_or_else(|| req.source.default_confidence());
        let id = generate_id("m");
        let rev = self.clock.tick(ts);
        self.stand.observe(&rev);

        let entry = Entry {
            id: id.clone(),
            area: area.clone(),
            text: normalized.clone(),
            source: req.source,
            created_at: ts,
            last_used_at: ts,
            confidence,
            scope,
            expires_at,
            sensitive: req.sensitive,
            revision: rev,
            prev_revision: None,
            resolved_revisions: Vec::new(),
            origin_machine: self.clock.machine_id().to_string(),
            content_hash: content_hash(&normalized),
            manual: req.manual,
            local_only: self.local_tier || req.local_only,
        };

        self.entries.insert(id.clone(), entry.clone());
        self.last_entry_id = Some(id);
        self.write_area_markdown(&area)?;
        self.write_index()?;
        Ok(entry)
    }

    /// Returns a single active entry by ID.
    pub fn get(&self, id: &str) -> Option<&Entry> {
        self.entries.get(id)
    }

    /// Returns all active entries in deterministic order.
    pub fn entries(&self) -> Vec<&Entry> {
        self.entries.values().collect()
    }

    /// Returns all active entries belonging to a specific area.
    pub fn entries_in(&self, area: &Area) -> Vec<&Entry> {
        let canonical = area.clone().canonicalize();
        self.entries.values().filter(|e| e.area == canonical).collect()
    }

    /// Returns all permanent tombstones.
    pub fn tombstones(&self) -> &BTreeMap<String, Tombstone> {
        &self.tombstones
    }

    /// Returns all currently unresolved sync conflicts.
    pub fn conflicts(&self) -> &[Conflict] {
        &self.conflicts
    }

    /// Marks an entry as recently mentioned (updating `zuletzt_genutzt` and the "forget last"
    /// target, and sliding an observation's 30-day expiry window).
    pub fn mark_mentioned(&mut self, id: &str) -> Result<bool, MemoryError> {
        self.mark_mentioned_at(id, now_ms())
    }

    /// Deterministic variant of [`Self::mark_mentioned`].
    pub fn mark_mentioned_at(&mut self, id: &str, ts: u64) -> Result<bool, MemoryError> {
        let Some(entry) = self.entries.get_mut(id) else {
            return Ok(false);
        };
        touch_entry(entry, ts);
        self.last_entry_id = Some(id.to_string());
        self.write_index()?;
        Ok(true)
    }

    /// Full-text search across active entries, ranked by relevance.
    ///
    /// Updates `zuletzt_genutzt` (`last_used_at`) on matched entries, slides expiry on matched
    /// observations, and updates the "forget last" target to the top hit.
    pub fn search(&mut self, query: &str) -> Result<Vec<SearchHit>, MemoryError> {
        self.search_at(query, now_ms())
    }

    /// Deterministic variant of [`Self::search`].
    pub fn search_at(&mut self, query: &str, ts: u64) -> Result<Vec<SearchHit>, MemoryError> {
        self.prune_expired_at(ts)?;
        let ranked = self.score_matches(query);
        if ranked.is_empty() {
            return Ok(Vec::new());
        }

        let mut hits = Vec::with_capacity(ranked.len());
        for (id, score) in ranked {
            if let Some(entry) = self.entries.get_mut(&id) {
                touch_entry(entry, ts);
                hits.push(SearchHit { entry: entry.clone(), score });
            }
        }
        if let Some(first) = hits.first() {
            self.last_entry_id = Some(first.entry.id.clone());
        }
        self.write_index()?;
        Ok(hits)
    }

    /// Returns a preview of the entry targeted by "forget last" (most recently saved or mentioned).
    pub fn preview_forget_last(&self) -> Option<ForgetCandidate> {
        let id = self.last_entry_id.as_deref()?;
        self.entries.get(id).filter(|e| self.visible(e)).map(ForgetCandidate::from)
    }

    /// Returns a preview of a single entry before forgetting it.
    pub fn preview_forget_id(&self, id: &str) -> Option<ForgetCandidate> {
        self.entries.get(id).filter(|e| self.visible(e)).map(ForgetCandidate::from)
    }

    /// Finds entries matching `query` and returns them as a [`ForgetPlan`] for caller confirmation
    /// *without* deleting anything yet. Call [`Self::confirm_forget`] to delete them for real.
    pub fn forget_matching(&self, query: &str) -> ForgetPlan {
        let ranked = self.score_matches(query);
        let candidates = ranked
            .into_iter()
            .filter_map(|(id, _)| self.entries.get(&id).map(ForgetCandidate::from))
            .collect();
        ForgetPlan { query: query.to_string(), candidates }
    }

    /// Permanently deletes all entries in `ids` from Markdown and `index.jsonl`, leaving only
    /// content-free tombstones.
    pub fn confirm_forget(&mut self, ids: &[String]) -> Result<Vec<Tombstone>, MemoryError> {
        self.confirm_forget_at(ids, now_ms())
    }

    /// Deterministic variant of [`Self::confirm_forget`].
    pub fn confirm_forget_at(&mut self, ids: &[String], ts: u64) -> Result<Vec<Tombstone>, MemoryError> {
        let mut created = Vec::new();
        let mut dirty_areas = BTreeSet::new();

        for id in ids {
            let Some(removed) = self.entries.remove(id) else {
                continue;
            };
            dirty_areas.insert(removed.area);
            self.conflicts.retain(|c| c.entry_id != *id);
            if self.last_entry_id.as_deref() == Some(id.as_str()) {
                self.last_entry_id = None;
            }
            let rev = self.clock.tick(ts);
            self.stand.observe(&rev);
            let tomb = Tombstone {
                id: id.clone(),
                deleted_at: ts,
                revision: rev,
                origin_machine: self.clock.machine_id().to_string(),
            };
            self.tombstones.insert(id.clone(), tomb.clone());
            created.push(tomb);
        }

        if !created.is_empty() {
            for area in dirty_areas {
                self.write_area_markdown(&area)?;
            }
            self.write_index()?;
        }

        Ok(created)
    }

    /// Permanently forgets a single entry by ID, leaving only a tombstone.
    pub fn forget(&mut self, id: &str) -> Result<Option<Tombstone>, MemoryError> {
        self.forget_at(id, now_ms())
    }

    /// Deterministic variant of [`Self::forget`].
    pub fn forget_at(&mut self, id: &str, ts: u64) -> Result<Option<Tombstone>, MemoryError> {
        let mut tombs = self.confirm_forget_at(&[id.to_string()], ts)?;
        Ok(tombs.pop())
    }

    /// Permanently forgets the most recently saved or mentioned entry ("vergiss das").
    pub fn forget_last(&mut self) -> Result<Option<Tombstone>, MemoryError> {
        self.forget_last_at(now_ms())
    }

    /// Deterministic variant of [`Self::forget_last`].
    pub fn forget_last_at(&mut self, ts: u64) -> Result<Option<Tombstone>, MemoryError> {
        let Some(id) = self.last_entry_id.clone() else {
            return Ok(None);
        };
        self.forget_at(&id, ts)
    }

    /// Records an observation in the local-only suggestion buffer.
    ///
    /// Non-screen observations auto-promote when they repeat; screen-content observations
    /// (`from_screen = true`) remain buffered until explicitly confirmed via
    /// [`Self::confirm_suggestion`].
    pub fn observe(
        &mut self,
        text: impl Into<String>,
        area: Area,
        from_screen: bool,
    ) -> Result<ObserveOutcome, MemoryError> {
        self.observe_at(text, area, from_screen, now_ms())
    }

    /// Deterministic variant of [`Self::observe`].
    pub fn observe_at(
        &mut self,
        text: impl Into<String>,
        area: Area,
        from_screen: bool,
        ts: u64,
    ) -> Result<ObserveOutcome, MemoryError> {
        let raw = text.into();
        let normalized = normalize_entry_text(&raw);
        if normalized.is_empty() {
            return Err(MemoryError::EmptyText);
        }
        self.secret_filter.check(&normalized)?;

        let area = area.canonicalize();
        let scope = area.default_scope();
        let confidence = Source::Observed.default_confidence();
        match self.suggestions.record(&normalized, area, scope, from_screen, confidence, self.local_tier, ts)? {
            RecordResult::Buffered(sug) => Ok(ObserveOutcome::Buffered(sug)),
            RecordResult::AutoPromote(sug) => {
                let entry = self.promote_suggestion(sug, ts)?;
                Ok(ObserveOutcome::Promoted(entry))
            }
        }
    }

    /// Explicitly confirms a buffered suggestion (including screen-derived ones), promoting it
    /// into persistent memory with a 30-day inactivity expiry.
    pub fn confirm_suggestion(&mut self, suggestion_id: &str) -> Result<Entry, MemoryError> {
        self.confirm_suggestion_at(suggestion_id, now_ms())
    }

    /// Deterministic variant of [`Self::confirm_suggestion`].
    pub fn confirm_suggestion_at(&mut self, suggestion_id: &str, ts: u64) -> Result<Entry, MemoryError> {
        self.suggestions.prune_expired(ts)?;
        let Some(sug) = self.suggestions.take(suggestion_id)? else {
            return Err(MemoryError::NotFound(format!("suggestion {suggestion_id}")));
        };
        self.promote_suggestion(sug, ts)
    }

    /// Discards a pending suggestion from the local buffer.
    pub fn dismiss_suggestion(&mut self, suggestion_id: &str) -> Result<bool, MemoryError> {
        Ok(self.suggestions.take(suggestion_id)?.is_some())
    }

    /// Discards every pending suggestion that came from the screen ("forget everything you
    /// saw"); how many there were.
    pub fn dismiss_screen_suggestions(&mut self) -> Result<usize, MemoryError> {
        self.suggestions.take_screen()
    }

    /// Returns all non-expired pending suggestions in the local buffer.
    pub fn pending_suggestions(&mut self) -> Result<Vec<Suggestion>, MemoryError> {
        self.pending_suggestions_at(now_ms())
    }

    /// Deterministic variant of [`Self::pending_suggestions`].
    pub fn pending_suggestions_at(&mut self, ts: u64) -> Result<Vec<Suggestion>, MemoryError> {
        self.suggestions.prune_expired(ts)?;
        Ok(self.suggestions.items().to_vec())
    }

    /// Prunes expired promoted observations (30 days without use) and expired suggestions (7 days).
    pub fn prune_expired(&mut self) -> Result<usize, MemoryError> {
        self.prune_expired_at(now_ms())
    }

    /// Deterministic variant of [`Self::prune_expired`].
    pub fn prune_expired_at(&mut self, ts: u64) -> Result<usize, MemoryError> {
        let mut dirty_areas = BTreeSet::new();
        let removed_entries = self.prune_expired_entries_inner(ts, &mut dirty_areas);
        let removed_suggestions = self.suggestions.prune_expired(ts)?;

        if removed_entries > 0 {
            for area in dirty_areas {
                self.write_area_markdown(&area)?;
            }
            self.write_index()?;
        }
        Ok(removed_entries + removed_suggestions)
    }

    /// Builds a concise prompt excerpt (estimated at `chars / 4` tokens, capped at `max_tokens`,
    /// default [`DEFAULT_PROMPT_MAX_TOKENS`] ≈ 1500) combining `ich.md` and the optional
    /// workspace's project memory.
    pub fn prompt_excerpt(&self, workspace: Option<&str>, max_tokens: usize) -> String {
        let max_chars = max_tokens.saturating_mul(4);
        if max_chars == 0 {
            return String::new();
        }

        let mut sections: Vec<(String, Vec<&Entry>)> = Vec::new();
        let mut me_entries = self.entries_in(&Area::Me);
        me_entries.retain(|e| self.visible(e));
        if !me_entries.is_empty() {
            sections.push((Area::Me.heading(), me_entries));
        }
        if let Some(ws) = workspace {
            let slug = sanitize_workspace_slug(ws);
            let proj_area = Area::Project(slug);
            let mut proj_entries = self.entries_in(&proj_area);
            proj_entries.retain(|e| self.visible(e));
            if !proj_entries.is_empty() {
                sections.push((proj_area.heading(), proj_entries));
            }
        }

        let mut out = String::new();
        let mut used_chars = 0usize;

        for (heading, entries) in sections {
            let header = if out.is_empty() { format!("# {heading}\n") } else { format!("\n# {heading}\n") };
            let header_chars = header.chars().count();
            if used_chars + header_chars >= max_chars {
                break;
            }
            out.push_str(&header);
            used_chars += header_chars;

            for entry in entries {
                let line = format!("- {}\n", normalize_entry_text(&entry.text));
                let line_chars = line.chars().count();
                if used_chars + line_chars > max_chars {
                    let remaining = max_chars.saturating_sub(used_chars);
                    if remaining > 4 {
                        let truncated: String = line.chars().take(remaining.saturating_sub(1)).collect();
                        out.push_str(truncated.trim_end());
                        out.push('…');
                    }
                    return out;
                }
                out.push_str(&line);
                used_chars += line_chars;
            }
        }

        out
    }

    /// Convenience wrapper around [`Self::prompt_excerpt`] with [`DEFAULT_PROMPT_MAX_TOKENS`].
    pub fn default_prompt_excerpt(&self, workspace: Option<&str>) -> String {
        self.prompt_excerpt(workspace, DEFAULT_PROMPT_MAX_TOKENS)
    }

    /// Returns this store's current sync stand.
    pub fn stand(&self) -> Stand {
        self.stand.clone()
    }

    /// Builds a `mem.hello` handshake message for Connect sync.
    pub fn hello(&self) -> MemHello {
        MemHello { stand: self.stand.clone() }
    }

    /// Computes the `mem.delta` of entries and tombstones that `peer_stand` has not seen yet.
    ///
    /// Note: the local suggestion buffer is intentionally excluded from sync.
    pub fn compute_delta(&self, peer_stand: &Stand) -> MemDelta {
        compute_delta(&self.entries, &self.tombstones, peer_stand)
    }

    /// Applies a `mem.delta` from a peer, persists updated Markdown and `index.jsonl`, and returns
    /// the resulting [`MemAck`].
    pub fn apply_delta(&mut self, delta: &MemDelta) -> Result<MemAck, MemoryError> {
        self.apply_delta_at(delta, now_ms())
    }

    /// Deterministic variant of [`Self::apply_delta`].
    pub fn apply_delta_at(&mut self, delta: &MemDelta, ts: u64) -> Result<MemAck, MemoryError> {
        let mut dirty_areas: BTreeSet<Area> = BTreeSet::new();

        // Track areas of entries that may be removed by tombstones or overwritten.
        for t in &delta.tombstones {
            if let Some(e) = self.entries.get(&t.id) {
                dirty_areas.insert(e.area.clone());
            }
        }
        for e in &delta.entries {
            dirty_areas.insert(e.area.clone());
            if let Some(existing) = self.entries.get(&e.id) {
                dirty_areas.insert(existing.area.clone());
            }
        }

        let ack = apply_delta(
            &mut self.entries,
            &mut self.tombstones,
            &mut self.conflicts,
            &mut self.stand,
            &mut self.clock,
            delta,
            ts,
        );

        if let Some(last) = &self.last_entry_id
            && !self.entries.contains_key(last)
        {
            self.last_entry_id = None;
        }

        if ack.applied_entries > 0 || ack.applied_tombstones > 0 || ack.conflicts > 0 {
            for area in dirty_areas {
                self.write_area_markdown(&area)?;
            }
            self.write_index()?;
        }

        Ok(ack)
    }

    /// Resolves a visible sync conflict for `entry_id`, creating a new `manual: true` revision.
    pub fn resolve_conflict(
        &mut self,
        entry_id: &str,
        resolution: ConflictResolution,
    ) -> Result<Entry, MemoryError> {
        self.resolve_conflict_at(entry_id, resolution, now_ms())
    }

    /// Deterministic variant of [`Self::resolve_conflict`].
    pub fn resolve_conflict_at(
        &mut self,
        entry_id: &str,
        resolution: ConflictResolution,
        ts: u64,
    ) -> Result<Entry, MemoryError> {
        let Some(pos) = self.conflicts.iter().position(|c| c.entry_id == entry_id) else {
            return Err(MemoryError::NotFound(format!("conflict for {entry_id}")));
        };
        let conflict = self.conflicts.remove(pos);

        let Some(entry) = self.entries.get_mut(entry_id) else {
            self.write_index()?;
            return Err(MemoryError::NotFound(format!("entry {entry_id}")));
        };

        let new_text = match resolution {
            ConflictResolution::KeepWinner => entry.text.clone(),
            ConflictResolution::KeepLoser => conflict.loser_text.clone(),
            ConflictResolution::Custom(text) => {
                let norm = normalize_entry_text(&text);
                if norm.is_empty() {
                    self.conflicts.push(conflict);
                    return Err(MemoryError::EmptyText);
                }
                if let Err(err) = self.secret_filter.check(&norm) {
                    self.conflicts.push(conflict);
                    return Err(err);
                }
                norm
            }
        };

        let prev = entry.revision.clone();
        entry.text = new_text;
        entry.content_hash = content_hash(&entry.text);
        entry.prev_revision = Some(prev);
        if !entry.resolved_revisions.contains(&conflict.loser_revision) {
            entry.resolved_revisions.push(conflict.loser_revision);
        }
        entry.revision = self.clock.tick(ts);
        entry.manual = true;
        entry.local_only |= conflict.loser_local_only;
        entry.last_used_at = entry.last_used_at.max(ts);
        self.stand.observe(&entry.revision);

        let updated = entry.clone();
        self.write_area_markdown(&updated.area)?;
        self.write_index()?;
        Ok(updated)
    }

    fn promote_suggestion(&mut self, sug: Suggestion, ts: u64) -> Result<Entry, MemoryError> {
        let mut req = RememberRequest::new(sug.text, sug.area, Source::Observed);
        req.scope = Some(sug.scope);
        req.confidence = Some(sug.confidence);
        req.expires_at = Some(ts.saturating_add(OBSERVATION_TTL_MS));
        req.local_only = sug.local_only;
        self.remember_with_at(req, ts)
    }

    fn prune_expired_entries_inner(&mut self, ts: u64, dirty_areas: &mut BTreeSet<Area>) -> usize {
        let expired_ids: Vec<(String, Area)> = self
            .entries
            .values()
            .filter(|e| e.is_expired(ts))
            .map(|e| (e.id.clone(), e.area.clone()))
            .collect();
        for (id, area) in &expired_ids {
            self.entries.remove(id);
            self.conflicts.retain(|c| c.entry_id != *id);
            if self.last_entry_id.as_deref() == Some(id.as_str()) {
                self.last_entry_id = None;
            }
            dirty_areas.insert(area.clone());
        }
        expired_ids.len()
    }

    fn score_matches(&self, query: &str) -> Vec<(String, f32)> {
        let q_lower = query.trim().to_lowercase();
        if q_lower.is_empty() {
            return Vec::new();
        }
        let tokens: Vec<String> = tokenize(&q_lower);
        if tokens.is_empty() {
            return Vec::new();
        }

        let mut scored: Vec<(String, f32, u64)> = Vec::new();
        for entry in self.entries.values().filter(|e| self.visible(e)) {
            let haystack = entry.text.to_lowercase();
            let mut score = 0.0f32;

            if haystack.contains(&q_lower) {
                score += 10.0;
            }

            let mut matched_tokens = 0usize;
            for tok in &tokens {
                if haystack.contains(tok.as_str()) {
                    matched_tokens += 1;
                    score += 2.0;
                }
            }
            if matched_tokens == 0 {
                continue;
            }
            if matched_tokens == tokens.len() {
                score += 4.0;
            } else {
                score *= matched_tokens as f32 / tokens.len() as f32;
            }

            let source_boost = match entry.source {
                Source::Said => 1.2,
                Source::Derived => 1.0,
                Source::Observed => 0.9,
            };
            score *= source_boost * (0.5 + 0.5 * entry.confidence.clamp(0.0, 1.0));
            scored.push((entry.id.clone(), score, entry.last_used_at));
        }

        scored.sort_by(|a, b| {
            b.1.partial_cmp(&a.1)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| b.2.cmp(&a.2))
                .then_with(|| a.0.cmp(&b.0))
        });

        scored.into_iter().map(|(id, score, _)| (id, score)).collect()
    }

    fn index_path(&self) -> PathBuf {
        self.root.join("index.jsonl")
    }

    fn area_path(&self, area: &Area) -> PathBuf {
        self.root.join(area.relative_path())
    }

    fn discover_markdown_areas(&self) -> Result<BTreeSet<Area>, MemoryError> {
        let mut areas = BTreeSet::new();
        for fixed in [Area::Me, Area::People, Area::Observed] {
            if self.area_path(&fixed).exists() {
                areas.insert(fixed);
            }
        }
        let proj_dir = self.root.join("projekte");
        if proj_dir.is_dir() {
            for entry in fs::read_dir(&proj_dir)? {
                let entry = entry?;
                let path = entry.path();
                if path.is_file()
                    && let Ok(rel) = path.strip_prefix(&self.root)
                    && let Some(area) = Area::from_relative_path(rel)
                {
                    areas.insert(area);
                }
            }
        }
        Ok(areas)
    }

    fn write_area_markdown(&self, area: &Area) -> Result<(), MemoryError> {
        let path = self.area_path(area);
        let mut entries: Vec<&Entry> = self.entries.values().filter(|e| &e.area == area).collect();
        entries.sort_by(|a, b| a.created_at.cmp(&b.created_at).then_with(|| a.id.cmp(&b.id)));
        let conflicts: Vec<&Conflict> = self.conflicts.iter().filter(|c| &c.area == area).collect();

        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let rendered = render_markdown(area, &entries, &conflicts);
        fs::write(&path, rendered)?;
        Ok(())
    }

    fn write_index(&self) -> Result<(), MemoryError> {
        fs::create_dir_all(&self.root)?;
        let mut buf = String::new();
        for entry in self.entries.values() {
            let rec = IndexRecord::Entry(IndexEntryMeta::from(entry));
            buf.push_str(&serde_json::to_string(&rec)?);
            buf.push('\n');
        }
        for tomb in self.tombstones.values() {
            let rec = IndexRecord::Tombstone(tomb.clone());
            buf.push_str(&serde_json::to_string(&rec)?);
            buf.push('\n');
        }
        for conflict in &self.conflicts {
            let rec = IndexRecord::Conflict(conflict.clone());
            buf.push_str(&serde_json::to_string(&rec)?);
            buf.push('\n');
        }
        fs::write(self.index_path(), buf)?;
        Ok(())
    }
}

fn touch_entry(entry: &mut Entry, ts: u64) {
    entry.last_used_at = entry.last_used_at.max(ts);
    if entry.source == Source::Observed {
        entry.expires_at = Some(ts.saturating_add(OBSERVATION_TTL_MS));
    }
}

fn tokenize(s: &str) -> Vec<String> {
    s.split(|c: char| !c.is_alphanumeric() && c != '_' && c != '-')
        .filter(|tok| !tok.is_empty())
        .map(str::to_string)
        .collect()
}
