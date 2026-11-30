//! What is derived from what was seen, with plain rules on this computer (no model): the project
//! being worked on, the apps used and recurring topics, and from these the suggestions for the
//! memory. A suggestion is only ever buffered; the user confirms it.

use std::collections::{BTreeMap, BTreeSet};

use super::TEXT_TTL_MS;

/// A project worked on this long is suggested.
pub const PROJECT_MS: u64 = 20 * 60_000;
/// An app used this long is suggested.
pub const APP_MS: u64 = 60 * 60_000;
/// A topic seen this often, over at least [`TOPIC_SPAN_MS`], is suggested.
pub const TOPIC_SIGHTINGS: usize = 5;
pub const TOPIC_SPAN_MS: u64 = 5 * 60_000;
/// Times older than this start over.
const DAY_MS: u64 = 24 * 60 * 60_000;
const MAX_TOPICS: usize = 2_000;

/// Editors and IDEs, and where their window titles name the project.
enum TitleStyle {
    /// `file — project — App` (VS Code and its forks, Zed).
    Last,
    /// `project — file` (Xcode, JetBrains).
    First,
}

fn title_style(bundle: &str) -> Option<TitleStyle> {
    let b = bundle.to_ascii_lowercase();
    if ["com.microsoft.vscode", "com.todesktop.230313mzl4w4u92", "com.exafunction.windsurf", "com.vscodium", "dev.zed.zed"].iter().any(|x| b.starts_with(x)) {
        Some(TitleStyle::Last)
    } else if b.starts_with("com.jetbrains.") || b == "com.apple.dt.xcode" || b == "com.google.android.studio" {
        Some(TitleStyle::First)
    } else {
        None
    }
}

/// Folders people keep their projects in: the folder below one names the project.
const CODE_ROOTS: &[&str] = &["code", "coding", "projects", "projekte", "repos", "repositories", "developer", "dev", "src", "git", "workspace", "workspaces"];

fn project_name(s: &str) -> Option<String> {
    let s = s.trim().trim_start_matches(['●', '*', '•']).trim();
    (!s.is_empty() && s.chars().count() <= 60 && !s.contains('/')).then(|| s.to_string())
}

/// The project a window belongs to. `workspaces`: winfer's (name, folder).
pub fn project_of(bundle_id: Option<&str>, title: Option<&str>, document: Option<&str>, workspaces: &[(String, String)]) -> Option<String> {
    if let Some(path) = document {
        let inside = |root: &str| !root.is_empty() && path.strip_prefix(root.trim_end_matches('/')).is_some_and(|rest| rest.starts_with('/') || rest.is_empty());
        // The deepest workspace the document lies in.
        if let Some((name, _)) = workspaces.iter().filter(|(_, root)| inside(root)).max_by_key(|(_, root)| root.len()) {
            return Some(name.clone());
        }
    }
    let parts: Vec<&str> = title.map(|t| t.split(" — ").flat_map(|p| p.split(" – ")).flat_map(|p| p.split(" - ")).map(str::trim).collect()).unwrap_or_default();
    for (name, _) in workspaces {
        if name.chars().count() >= 3 && parts.iter().any(|p| p.eq_ignore_ascii_case(name)) {
            return Some(name.clone());
        }
    }
    if let Some(style) = bundle_id.and_then(title_style) {
        // The app's own name at the end isn't the project.
        let mut parts = parts;
        if parts.last().is_some_and(|p| ["visual studio code", "cursor", "windsurf", "vscodium", "zed"].contains(&p.to_lowercase().as_str())) {
            parts.pop();
        }
        if parts.len() >= 2 {
            let pick = match style {
                TitleStyle::Last => parts.last(),
                TitleStyle::First => parts.first(),
            };
            if let Some(name) = pick.and_then(|p| project_name(p)) {
                return Some(name);
            }
        }
    }
    let segments: Vec<&str> = document?.split('/').filter(|s| !s.is_empty()).collect();
    let at = segments.iter().position(|s| CODE_ROOTS.contains(&s.to_ascii_lowercase().as_str()))?;
    // Below the root and above the file.
    segments.get(at + 1).filter(|_| segments.len() > at + 2).and_then(|s| project_name(s))
}

/// Words that say nothing: German and English filler and the words of menus and buttons.
const STOPWORDS: &[&str] = &[
    "about", "after", "again", "alle", "allen", "alles", "also", "andere", "anderen", "apply", "auch", "aufrufen", "back", "bearbeiten", "because", "been", "before", "beim", "bereits", "between", "bitte", "branch", "browser", "button", "cancel", "chats", "check", "close", "commit", "could", "damit", "dann", "darstellung", "dass", "datei", "delete", "deine", "diese", "diesem", "diesen", "dieser", "dieses", "doch", "durch", "edit", "eine", "einem", "einen", "einer", "eines", "einfach", "einstellungen", "error", "false", "fenster", "file", "files", "find", "first", "folder", "format", "forward", "from", "function", "gehe", "have", "help", "here", "hilfe", "history", "home", "ihre", "immer", "import", "inbox", "into", "jetzt", "just", "kann", "kein", "keine", "last", "like", "line", "list", "loading", "login", "macht", "main", "mehr", "menu", "message", "messages", "more", "muss", "name", "neue", "neuen", "next", "nicht", "noch", "null", "oder", "only", "open", "other", "over", "page", "paste", "preferences", "profile", "public", "quit", "redo", "reload", "remove", "return", "save", "schon", "schließen", "search", "select", "send", "senden", "settings", "share", "should", "show", "sich", "sign", "sind", "some", "speichern", "start", "status", "string", "such", "suchen", "tabs", "terminal", "than", "that", "their", "them", "then", "there", "these", "they", "this", "today", "tools", "true", "type", "über", "undo", "unter", "update", "value", "verlauf", "view", "want", "weiter", "wenn", "werden", "were", "what", "when", "where", "which", "while", "will", "window", "wird", "with", "would", "your", "zurück", "const", "async", "await", "struct", "class", "public", "static", "https",
];

/// The words of a window's text worth counting: letters only, five or more, no filler; once each.
pub fn topics<'a>(lines: impl IntoIterator<Item = &'a str>) -> BTreeSet<String> {
    lines
        .into_iter()
        .flat_map(|l| l.split(|c: char| !(c.is_alphanumeric() || c == '-')))
        .map(|w| w.trim_matches('-'))
        .filter(|w| (5..=32).contains(&w.chars().count()) && w.chars().all(|c| c.is_alphabetic() || c == '-'))
        .filter(|w| !STOPWORDS.contains(&w.to_lowercase().as_str()))
        .map(str::to_string)
        .take(300)
        .collect()
}

#[derive(Clone, Copy, Debug, Default)]
struct Used {
    ms: u64,
    last: u64,
}

impl Used {
    fn add(&mut self, now: u64, span: u64) {
        if now.saturating_sub(self.last) > DAY_MS {
            self.ms = 0;
        }
        self.ms += span;
        self.last = now;
    }
}

#[derive(Debug, Default)]
struct Topic {
    shown: String,
    /// When, and in which window.
    seen: Vec<(u64, String)>,
}

/// Counts what was seen, in memory only, and says what is worth suggesting.
#[derive(Debug, Default)]
pub struct Learner {
    projects: BTreeMap<String, Used>,
    apps: BTreeMap<String, Used>,
    topics: BTreeMap<String, Topic>,
}

impl Learner {
    /// One look: `span` is the time since the last one, spent in `app` on `project`. `window`
    /// tells the windows apart that `words` were read in.
    pub fn add(&mut self, now: u64, span: u64, app: &str, project: Option<&str>, window: &str, words: &BTreeSet<String>) {
        if !app.is_empty() {
            self.apps.entry(app.to_string()).or_default().add(now, span);
        }
        if let Some(p) = project {
            self.projects.entry(p.to_string()).or_default().add(now, span);
        }
        self.forget_old(now);
        for w in words {
            if self.topics.len() >= MAX_TOPICS && !self.topics.contains_key(&w.to_lowercase()) {
                continue;
            }
            let t = self.topics.entry(w.to_lowercase()).or_default();
            t.shown = w.clone();
            t.seen.push((now, window.to_string()));
        }
    }

    /// Words from the screen don't outlive [`TEXT_TTL_MS`].
    pub fn forget_old(&mut self, now: u64) {
        self.topics.retain(|_, t| {
            t.seen.retain(|(at, _)| now.saturating_sub(*at) <= TEXT_TTL_MS);
            !t.seen.is_empty()
        });
    }

    /// The topics seen more than once in the last minutes, most frequent first.
    pub fn recurring(&self, now: u64, n: usize) -> Vec<String> {
        let mut found: Vec<(usize, &str)> = self
            .topics
            .values()
            .filter_map(|t| {
                let count = t.seen.iter().filter(|(at, _)| now.saturating_sub(*at) <= TEXT_TTL_MS).count();
                (count >= 2).then_some((count, t.shown.as_str()))
            })
            .collect();
        found.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(b.1)));
        found.into_iter().take(n).map(|(_, w)| w.to_string()).collect()
    }

    /// What is worth suggesting now, each a sentence for the memory. The caller drops the ones
    /// already suggested.
    pub fn proposals(&self, now: u64, german: bool) -> Vec<String> {
        let mut out = Vec::new();
        let fresh = |u: &Used| now.saturating_sub(u.last) <= DAY_MS;
        for (p, _) in self.projects.iter().filter(|(_, u)| fresh(u) && u.ms >= PROJECT_MS) {
            out.push(if german { format!("Du arbeitest am Projekt „{p}“.") } else { format!("You work on the project “{p}”.") });
        }
        for (a, _) in self.apps.iter().filter(|(_, u)| fresh(u) && u.ms >= APP_MS) {
            out.push(if german { format!("Du nutzt häufig die App {a}.") } else { format!("You often use the app {a}.") });
        }
        // One topic at a time: the most frequent. A word that just stays on one screen is none.
        let topic = self
            .topics
            .values()
            .filter(|t| t.seen.len() >= TOPIC_SIGHTINGS && t.seen.last().zip(t.seen.first()).is_some_and(|(l, f)| l.0 - f.0 >= TOPIC_SPAN_MS))
            .filter(|t| t.seen.iter().any(|(_, w)| *w != t.seen[0].1))
            .max_by_key(|t| t.seen.len());
        if let Some(t) = topic {
            let w = &t.shown;
            out.push(if german { format!("Du beschäftigst dich gerade öfter mit „{w}“.") } else { format!("You keep coming back to “{w}”.") });
        }
        out
    }

    pub fn clear(&mut self) {
        *self = Self::default();
    }
}
