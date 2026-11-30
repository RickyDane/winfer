//! The observation log: what was seen, as metadata only (app, window title, project, site) —
//! never a picture and never recognized screen text. A local file, pruned after the retention
//! time; deleting rewrites it, so what's gone is gone.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::memory::{SecretFilter, content_hash, generate_id};

const DAY_MS: u64 = 24 * 60 * 60_000;
/// Two looks at the same thing this close together are one entry…
pub const MERGE_GAP_MS: u64 = 3 * 60_000;
/// …but an entry never covers longer than this.
const MAX_SPAN_MS: u64 = 60 * 60_000;
const MAX_ENTRIES: usize = 20_000;
const MAX_TEXT: usize = 200;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    /// Something that happened in winfer.
    Winfer,
    /// The window in front.
    #[default]
    Window,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Entry {
    pub id: String,
    pub kind: Kind,
    pub from_ms: u64,
    pub to_ms: u64,
    /// The app, or "winfer".
    pub app: String,
    /// The window title, or what happened in winfer.
    pub title: Option<String>,
    pub project: Option<String>,
    /// A browser page's host.
    pub host: Option<String>,
    /// Seen while "Alles lokal" was on: never given to a cloud model.
    pub local_only: bool,
}

impl Entry {
    fn same(&self, o: &Entry) -> bool {
        self.kind == o.kind && self.app == o.app && self.title == o.title && self.project == o.project && self.host == o.host && self.local_only == o.local_only
    }
}

/// A suggestion already made (by hash), so a discarded one doesn't come back at once.
#[derive(Clone, Debug, Serialize, Deserialize)]
struct Proposed {
    hash: String,
    at: u64,
}

#[derive(Debug)]
pub struct ObservationLog {
    dir: PathBuf,
    entries: Vec<Entry>,
    proposed: Vec<Proposed>,
}

const LOG: &str = "log.jsonl";
const PROPOSED: &str = "proposed.json";

/// Writes `text` to `path` for the user only, in one piece.
fn write_private(path: &Path, text: &str) -> io::Result<()> {
    let tmp = path.with_extension("tmp");
    fs::write(&tmp, text)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600))?;
    }
    fs::rename(&tmp, path)
}

fn remove(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

/// A title as it may be kept: one line, cut, and nothing at all if it looks like a secret.
pub fn kept_text(text: &str, secrets: &SecretFilter) -> Option<String> {
    let line: String = text.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(MAX_TEXT).collect();
    // Checked whole: cutting could hide the end of a secret.
    (!line.is_empty() && secrets.check(text).is_ok()).then_some(line)
}

impl ObservationLog {
    /// Opens the log in `dir` (created with the first entry). Unreadable lines are dropped.
    pub fn open(dir: impl Into<PathBuf>) -> Self {
        let dir = dir.into();
        let entries = fs::read_to_string(dir.join(LOG)).map(|raw| raw.lines().filter_map(|l| serde_json::from_str(l).ok()).collect()).unwrap_or_default();
        let proposed = fs::read_to_string(dir.join(PROPOSED)).ok().and_then(|raw| serde_json::from_str(&raw).ok()).unwrap_or_default();
        Self { dir, entries, proposed }
    }

    /// Oldest first.
    pub fn entries(&self) -> &[Entry] {
        &self.entries
    }

    /// Entries that reach into the time after `since`.
    pub fn since(&self, since: u64) -> impl Iterator<Item = &Entry> {
        self.entries.iter().filter(move |e| e.to_ms >= since)
    }

    /// Records one look at `entry.from_ms`; the same thing seen again extends its entry.
    pub fn record(&mut self, mut entry: Entry) -> io::Result<()> {
        let at = entry.from_ms;
        entry.to_ms = at;
        // The newest entry of this kind: winfer's events don't break up a window's.
        let last = self.entries.iter_mut().rev().find(|e| e.kind == entry.kind);
        match last {
            Some(e) if e.same(&entry) && at.saturating_sub(e.to_ms) <= MERGE_GAP_MS && at.saturating_sub(e.from_ms) <= MAX_SPAN_MS => e.to_ms = at.max(e.to_ms),
            _ => {
                entry.id = generate_id("obs");
                self.entries.push(entry);
                let over = self.entries.len().saturating_sub(MAX_ENTRIES);
                self.entries.drain(..over);
            }
        }
        self.save()
    }

    /// Drops what began before the retention time. How many entries went.
    pub fn prune(&mut self, now: u64, retention_days: u32) -> io::Result<usize> {
        let cutoff = now.saturating_sub(u64::from(retention_days) * DAY_MS);
        let (before, proposed) = (self.entries.len(), self.proposed.len());
        self.entries.retain(|e| e.from_ms >= cutoff);
        self.proposed.retain(|p| p.at >= cutoff);
        if self.proposed.len() != proposed {
            self.save_proposed()?;
        }
        let gone = before - self.entries.len();
        if gone > 0 {
            self.save()?;
        }
        Ok(gone)
    }

    pub fn delete(&mut self, id: &str) -> io::Result<bool> {
        let before = self.entries.len();
        self.entries.retain(|e| e.id != id);
        if self.entries.len() == before {
            return Ok(false);
        }
        self.save().map(|()| true)
    }

    /// "Forget everything you saw": the log and the record of suggestions, files and all.
    pub fn clear(&mut self) -> io::Result<()> {
        self.entries.clear();
        self.proposed.clear();
        remove(&self.dir.join(LOG))?;
        remove(&self.dir.join(PROPOSED))?;
        remove(&self.dir.join(LOG).with_extension("tmp"))?;
        remove(&self.dir.join(PROPOSED).with_extension("tmp"))
    }

    /// Whether `text` wasn't suggested yet; remembers it.
    pub fn first_proposal(&mut self, text: &str, now: u64) -> io::Result<bool> {
        let hash = content_hash(&text.to_lowercase());
        if self.proposed.iter().any(|p| p.hash == hash) {
            return Ok(false);
        }
        self.proposed.push(Proposed { hash, at: now });
        self.save_proposed().map(|()| true)
    }

    fn ensure_dir(&self) -> io::Result<()> {
        fs::create_dir_all(&self.dir)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&self.dir, fs::Permissions::from_mode(0o700))?;
        }
        Ok(())
    }

    fn save(&self) -> io::Result<()> {
        if self.entries.is_empty() {
            return remove(&self.dir.join(LOG));
        }
        self.ensure_dir()?;
        let mut text = String::new();
        for e in &self.entries {
            text.push_str(&serde_json::to_string(e).map_err(io::Error::other)?);
            text.push('\n');
        }
        write_private(&self.dir.join(LOG), &text)
    }

    fn save_proposed(&self) -> io::Result<()> {
        if self.proposed.is_empty() {
            return remove(&self.dir.join(PROPOSED));
        }
        self.ensure_dir()?;
        write_private(&self.dir.join(PROPOSED), &serde_json::to_string(&self.proposed).map_err(io::Error::other)?)
    }
}

/// One line for an entry, without its time.
pub fn line(e: &Entry) -> String {
    let mut s = e.app.clone();
    if let Some(h) = &e.host {
        s.push_str(&format!(" ({h})"));
    }
    if let Some(t) = &e.title {
        s.push_str(&format!(": {t}"));
    }
    if let Some(p) = e.project.as_deref().filter(|p| e.title.as_deref().is_none_or(|t| !t.contains(p))) {
        s.push_str(&format!(" [project {p}]"));
    }
    s
}

/// What `observation_recent` says about the last `minutes`: time per project and app, then the
/// entries, newest first. `local_tier`: local-only entries only show then.
pub fn summary(entries: &[Entry], now: u64, minutes: u64, local_tier: bool) -> String {
    let since = now.saturating_sub(minutes * 60_000);
    let seen: Vec<&Entry> = entries.iter().filter(|e| e.to_ms >= since && (local_tier || !e.local_only)).collect();
    if seen.is_empty() {
        return format!("Nothing was observed in the last {minutes} minutes.");
    }
    let totals = |key: &dyn Fn(&Entry) -> Option<String>| {
        let mut by: std::collections::BTreeMap<String, u64> = Default::default();
        for e in seen.iter().filter(|e| e.kind == Kind::Window) {
            if let Some(k) = key(e) {
                *by.entry(k).or_default() += e.to_ms.saturating_sub(e.from_ms.max(since));
            }
        }
        let mut list: Vec<(String, u64)> = by.into_iter().collect();
        list.sort_by_key(|e| std::cmp::Reverse(e.1));
        list.into_iter().take(8).map(|(k, ms)| format!("{k} ({} min)", ms.div_ceil(60_000))).collect::<Vec<_>>().join(", ")
    };
    let mut out = format!("Observed in the last {minutes} minutes:");
    for (label, text) in [("Projects", totals(&|e| e.project.clone())), ("Apps", totals(&|e| Some(e.app.clone())))] {
        if !text.is_empty() {
            out.push_str(&format!("\n{label}: {text}"));
        }
    }
    out.push_str("\nTimeline, newest first:");
    for e in seen.iter().rev().take(60) {
        let ago = now.saturating_sub(e.to_ms) / 60_000;
        let long = e.to_ms.saturating_sub(e.from_ms) / 60_000;
        let long = if long > 0 { format!(", {long} min") } else { String::new() };
        out.push_str(&format!("\n- {ago} min ago{long}: {}", line(e)));
    }
    out
}
