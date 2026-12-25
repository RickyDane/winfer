//! Spoken updates: a short sentence through Fish Audio or the local voice (`local_voice` says
//! which) when something important happens (an agent
//! finished, needs the user or failed; a Home task is ready, needs the user, failed or reported).
//! Events coalesce for a few seconds, an LLM rewrites the batch into one or two human sentences
//! (a template when it can't), and one worker thread speaks them, one at a time. The UI side is
//! `ui/spoken_ui.rs`.
//!
//! Everything winfer says goes through the one speaker here: spoken updates and live voice's
//! replies (text from the Realtime model, spoken sentence by sentence in the same voice). Live
//! replies come first; a spoken update waits for them, or is dropped once stale.

use winfer_core::proactive::Source;
use winfer_core::reminders::{PREFIX, is_reminder_event};
use crate::local_voice::{self, Plan};
use crate::voice::resample::{Resampler, downmix};
use regex::Regex;
use serde_json::{Value, json};
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::sync::{Arc, Condvar, LazyLock, Mutex, OnceLock};
use std::time::{Duration, Instant};

pub const FISH_URL: &str = "https://api.fish.audio/v1/tts";
pub const FISH_MODEL: &str = "s2.1-pro-free";
pub const DEFAULT_VOICE: &str = "05b36da8574341d0803391491850db20";
/// Where the Fish Audio API key is kept: the keychain, next to live voice's OpenAI key
/// (Settings → Voice → Spoken updates). Nowhere else: not winfer's secrets, not the environment.
const KEY_SERVICE: &str = "dev.winfer.app.voice";
const KEY_NAME: &str = "FISH_API_KEY";
/// Spoken in Settings' Test.
pub const TEST_SENTENCE: &str = "Voice check, sir. All systems are, as ever, ready when you are.";
pub const TEST_SENTENCE_DE: &str = "Sprachtest, Sir. Alle Systeme sind wie immer bereit, wenn Sie es sind.";
const ROLE: &str = include_str!("../assets/spoken-role.txt");
/// The OpenAI model for the rewrite when only the voice assistant's API key is there.
const API_MODEL: &str = "gpt-6-luna";

/// A batch is spoken once no event came for this long…
const QUIET: Duration = Duration::from_secs(4);
/// …or this long after its first event, whichever is first.
const MAX_WAIT: Duration = Duration::from_secs(12);
/// The same thing about the same pane or task isn't said twice within this.
const REPEAT: Duration = Duration::from_secs(90);
/// At most this many events go into one rewrite.
const MAX_BATCH: usize = 8;
/// How long one rewrite attempt may take (a CLI provider starts a process).
const REWRITE_TIMEOUT: Duration = Duration::from_secs(20);
/// A provider that failed (out of usage, signed out) is skipped for this long.
const PROVIDER_PAUSE: Duration = Duration::from_secs(600);
/// The voice assistant's OpenAI key, as a rewrite "provider".
const OPENAI_API: &str = "openai-api";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
    Finished,
    NeedsInput,
    Failed,
    TaskReady,
    TaskMerged,
    TaskNeedsYou,
    TaskFailed,
    TaskReport,
    /// A reminder delivered to Home ("[winfer] Reminder: …").
    Reminder,
    /// A calendar event about to start.
    Calendar,
    /// Someone wrote to the user in Teams: who, never what.
    Teams,
    /// A watcher Home started reported, with no conductor to answer it.
    Watcher,
    /// An agent's own watcher reported.
    AgentWatcher,
    CiFailed,
    CiPassed,
}

/// What each fired reminder in a Home event (or a batch of them, one per line) is about.
pub fn reminders_in(text: &str) -> impl Iterator<Item = &str> {
    // A line that is a reminder event itself.
    text.lines().filter(|line| is_reminder_event(line)).map(|line| line.trim_start().trim_start_matches(PREFIX).trim().trim_start_matches('…').trim())
}

impl Kind {
    /// The kind for a settled pane status change (`home::Watch::tick`); None for anything else.
    pub fn of_pane(what: &str) -> Option<Self> {
        match what {
            "finished" => Some(Self::Finished),
            "needs input" => Some(Self::NeedsInput),
            "hit an error" => Some(Self::Failed),
            _ => None,
        }
    }

    /// A Home event's text: a reminder is important; any other event isn't spoken from here.
    pub fn of_home_event(text: &str) -> Option<Self> {
        is_reminder_event(text).then_some(Self::Reminder)
    }

    /// The kind a watcher's report is said as; `home`: Home started it.
    pub fn of_watcher(source: Source, home: bool) -> Self {
        match source {
            Source::CiFailed => Self::CiFailed,
            Source::CiPassed => Self::CiPassed,
            _ if home => Self::Watcher,
            _ => Self::AgentWatcher,
        }
    }

    /// What it's about, for its level (`winfer_core::proactive`).
    pub fn source(self) -> Source {
        match self {
            Self::Finished => Source::AgentFinished,
            Self::NeedsInput => Source::AgentNeedsYou,
            Self::Failed => Source::AgentFailed,
            Self::TaskReady => Source::TaskReady,
            Self::TaskMerged => Source::TaskMerged,
            Self::TaskNeedsYou => Source::TaskNeedsYou,
            Self::TaskFailed => Source::TaskFailed,
            Self::TaskReport => Source::TaskReport,
            Self::Reminder => Source::Reminder,
            Self::Calendar => Source::Calendar,
            Self::Teams => Source::Teams,
            Self::Watcher => Source::Watcher,
            Self::AgentWatcher => Source::AgentWatcher,
            Self::CiFailed => Source::CiFailed,
            Self::CiPassed => Source::CiPassed,
        }
    }

    fn describe(self) -> &'static str {
        match self {
            Self::Finished => "an agent finished its turn",
            Self::NeedsInput => "an agent is waiting for the user's approval or answer",
            Self::Failed => "an agent stopped with an error",
            Self::TaskReady => "a task is ready (its work is done)",
            Self::TaskMerged => "a task's work was merged",
            Self::TaskNeedsYou => "a task needs the user's decision",
            Self::TaskFailed => "a task failed",
            Self::TaskReport => "a task's orchestrator reported progress or a result",
            Self::Reminder => "a reminder the user set is due (say what it's about)",
            Self::Calendar => "a calendar event is about to start",
            Self::Teams => "someone wrote to the user in Teams",
            Self::Watcher => "something the user waited for happened (a watcher reported)",
            Self::AgentWatcher => "an agent's watcher reported",
            Self::CiFailed => "a CI run failed",
            Self::CiPassed => "a CI run passed",
        }
    }
}

/// One important event. Only `agent`, `pane` and `task` may ever be spoken as they are; `detail`
/// (raw agent text) only informs the rewrite.
#[derive(Clone, Debug, PartialEq)]
pub struct Event {
    pub kind: Kind,
    /// The pane or task it's about (repeats and superseded events are dropped by it).
    pub source: String,
    /// "Claude Code" (pane events).
    pub agent: Option<String>,
    /// Its number in the workspace, from 1.
    pub pane: Option<usize>,
    /// "Task 4".
    pub task: Option<String>,
    /// What it was about, or said: context for the rewrite, never read out.
    pub detail: Option<String>,
}

/// Settings → Voice's Fish Audio voices (reference ids): the default one, and one per language.
#[derive(Clone, Debug, Default)]
pub struct Voices {
    default: String,
    en: String,
    de: String,
}

impl Voices {
    /// From the settings' `voice` group.
    pub fn from_settings(voice: Option<&serde_json::Value>) -> Self {
        let get = |key: &str| voice.and_then(|v| v[key].as_str()).unwrap_or_default().trim().to_string();
        Self { default: get("fishVoice"), en: get("fishVoiceEn"), de: get("fishVoiceDe") }
    }

    /// `lang`'s ("de" or "en") voice, else the default one (empty: winfer's).
    pub fn for_language(&self, lang: &str) -> &str {
        let own = if lang == "de" { &self.de } else { &self.en };
        if own.is_empty() { &self.default } else { own }
    }
}

/// What the worker needs from the app, sent along with each event.
#[derive(Clone, Debug, Default)]
pub struct Config {
    /// The Fish Audio voice (reference_id) and model; empty for the defaults.
    pub voice: String,
    pub model: String,
    /// The LLM providers for the rewrite, in the order to try them (settings → AI first); after
    /// them, the voice assistant's OpenAI key, if any.
    pub llm: Vec<String>,
    /// The user turned AI writing off: templates only.
    pub llm_off: bool,
    /// "de" or "en".
    pub lang: &'static str,
}

/// Collects events into batches: waits for a burst to end, drops repeats and superseded events.
#[derive(Default)]
pub struct Coalescer {
    pending: Vec<Event>,
    first: Option<Instant>,
    last: Option<Instant>,
    spoken: HashMap<(String, Kind), Instant>,
}

impl Coalescer {
    /// Adds an event; false when it was dropped as a repeat. A reminder fires on purpose (a
    /// recurring one with the same words), so it's only dropped while the same one still waits.
    pub fn push(&mut self, event: Event, now: Instant) -> bool {
        let key = (event.source.clone(), event.kind);
        let repeat = event.kind != Kind::Reminder && self.spoken.get(&key).is_some_and(|at| now.duration_since(*at) < REPEAT);
        if repeat || self.pending.contains(&event) {
            return false;
        }
        // A newer status of the same pane or task replaces the older one (asked, then finished).
        let report = event.kind == Kind::TaskReport;
        self.pending.retain(|e| e.source != event.source || (e.kind == Kind::TaskReport) != report);
        self.pending.push(event);
        self.first.get_or_insert(now);
        self.last = Some(now);
        true
    }

    /// How long until the batch is due; None when nothing is waiting.
    pub fn wait(&self, now: Instant) -> Option<Duration> {
        let (first, last) = (self.first?, self.last?);
        let due = (last + QUIET).min(first + MAX_WAIT);
        Some(due.saturating_duration_since(now))
    }

    /// The batch, once it's due.
    pub fn take(&mut self, now: Instant) -> Option<Vec<Event>> {
        if self.pending.is_empty() || self.wait(now).is_some_and(|d| !d.is_zero()) {
            return None;
        }
        self.spoken.retain(|_, at| now.duration_since(*at) < REPEAT);
        let mut batch = std::mem::take(&mut self.pending);
        (self.first, self.last) = (None, None);
        for e in &batch {
            self.spoken.insert((e.source.clone(), e.kind), now);
        }
        // The ones that matter most first: reminders (never cut off) and what needs the user,
        // then failures, then good news.
        batch.sort_by_key(|e| match e.kind {
            Kind::Reminder | Kind::Calendar | Kind::NeedsInput | Kind::TaskNeedsYou => 0,
            Kind::Failed | Kind::TaskFailed | Kind::CiFailed => 1,
            _ => 2,
        });
        batch.truncate(MAX_BATCH);
        Some(batch)
    }

    pub fn clear(&mut self) {
        self.pending.clear();
        (self.first, self.last) = (None, None);
    }
}

// ───────────────────────── text ─────────────────────────

static FENCED: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?s)```.*?(```|$)").unwrap());
static INLINE_CODE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"`([^`]*)`").unwrap());
static LINK: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\[([^\]]*)\]\([^)]*\)").unwrap());
static URL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\b(https?://|www\.)\S+").unwrap());
static SPACE_BEFORE_PUNCT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\s+([,.!?;:])").unwrap());
static REPEATED_PUNCT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"([,;:])[,;:.]+|\.{2,}").unwrap());

/// A word that's a path, branch, file name, id or hash: nothing a person would say.
fn technical(word: &str) -> bool {
    let w = word.trim_matches(|c: char| !c.is_alphanumeric());
    if w.is_empty() {
        return false;
    }
    if w.contains(['/', '\\', '_', '=', '@', '$', '{', '}', '<', '>']) || word.starts_with('#') && w.chars().all(|c| c.is_ascii_digit()) {
        return true;
    }
    // "main.rs", "src.lib": a dot between letters.
    if let Some((a, b)) = w.rsplit_once('.')
        && a.chars().last().is_some_and(char::is_alphanumeric)
        && b.chars().next().is_some_and(char::is_alphabetic)
    {
        return true;
    }
    // "a1b2c3d", "rev-4f2a9c", "gpt-6-luna": letters and digits mixed in one long token.
    let has_digit = w.chars().any(|c| c.is_ascii_digit());
    let has_alpha = w.chars().any(char::is_alphabetic);
    has_digit && has_alpha && w.chars().count() >= 6
}

/// Files whose name alone can be said for them ("main.rs" → "main").
const FILE_ENDINGS: &[&str] = &["rs", "md", "toml", "json", "yaml", "yml", "ts", "tsx", "js", "jsx", "py", "go", "sh", "css", "html", "txt", "lock", "swift", "kt", "java", "c", "h", "cpp", "sql", "svelte", "vue"];

/// What's said for inline code: its words ("ask_user" → "ask user", "cargo test"), or for a path
/// (with `paths`) the name at its end. None for what nobody would say: URLs, ids and hashes,
/// commands with flags or operators, code expressions.
fn code_words(code: &str, paths: bool) -> Option<String> {
    let mut code = code.trim();
    let tokens = code.split_whitespace().count();
    if tokens == 0 || tokens > 5 || code.contains("://") || code.starts_with("www.") {
        return None;
    }
    if tokens == 1 {
        // "src/main.rs:42": the line number isn't part of the name.
        while let Some((head, line)) = code.rsplit_once(':')
            && !line.is_empty()
            && line.chars().all(|c| c.is_ascii_digit())
        {
            code = head;
        }
        let path = code.contains(['/', '\\']);
        let name = code.trim_end_matches(['/', '\\']).rsplit(['/', '\\']).next().unwrap_or_default();
        let file = name.rsplit_once('.').filter(|(_, end)| FILE_ENDINGS.contains(end));
        if path || file.is_some() {
            if !paths || !code.chars().all(|c| c.is_alphanumeric() || "/\\._-~".contains(c)) {
                return None;
            }
            code = file.map_or(name, |(stem, _)| stem).trim_start_matches('.');
        }
    }
    let mut words = Vec::new();
    for token in code.split_whitespace() {
        // A flag, or an operator on its own.
        if token.starts_with('-') || !token.chars().any(char::is_alphanumeric) {
            return None;
        }
        // A version number ("1.2.3") is said; other dots are code.
        let version = token.chars().all(|c| c.is_ascii_digit() || c == '.');
        if !token.chars().all(|c| c.is_alphanumeric() || matches!(c, '_' | '-' | '\'') || (version && c == '.')) {
            return None;
        }
        for part in token.split(['_', '-']).filter(|p| !p.is_empty()) {
            if technical(part) {
                return None;
            }
            words.push(part);
        }
    }
    (!words.is_empty()).then(|| words.join(" "))
}

/// Replaces inline code by what's said for it.
fn say_code(text: &str, paths: bool) -> std::borrow::Cow<'_, str> {
    INLINE_CODE.replace_all(text, |c: &regex::Captures| code_words(&c[1], paths).unwrap_or_else(|| " ".to_string()))
}

/// Makes text fit to be spoken: no markdown, code, links, paths, branch names or ids; at most
/// three sentences.
pub fn sanitize(text: &str) -> String {
    let t = FENCED.replace_all(text, " ");
    // Stricter than a live reply: paths aren't even named (updates mustn't leak event details).
    let t = say_code(&t, false);
    let t = LINK.replace_all(&t, "$1");
    let t = URL.replace_all(&t, " ");
    let words: Vec<&str> = t
        .split_whitespace()
        .filter(|w| !technical(w))
        .map(|w| w.trim_matches(|c: char| matches!(c, '*' | '_' | '#' | '>' | '~' | '|' | '[' | ']' | '(' | ')' | '"' | '“' | '”')))
        .filter(|w| !w.is_empty() && !matches!(*w, "-" | "–" | "•"))
        .collect();
    let t = words.join(" ");
    let t = SPACE_BEFORE_PUNCT.replace_all(&t, "$1");
    let t = REPEATED_PUNCT.replace_all(&t, |c: &regex::Captures| c.get(1).map_or(".", |m| m.as_str()).to_string());
    let t = t.trim_start_matches(|c: char| !c.is_alphanumeric()).trim();
    let mut out = String::new();
    let mut sentences = 0;
    for ch in t.chars() {
        out.push(ch);
        if matches!(ch, '.' | '!' | '?') {
            sentences += 1;
            if sentences == 3 {
                break;
            }
        }
    }
    let mut out = out.trim().to_string();
    if out.chars().count() > 320 {
        out = out.chars().take(320).collect::<String>();
        if let Some(cut) = out.rfind([' ', ',']) {
            out.truncate(cut);
        }
        out.push('.');
    }
    if !out.is_empty() && !out.ends_with(['.', '!', '?']) {
        out.push('.');
    }
    if out.chars().any(char::is_alphabetic) { out } else { String::new() }
}

/// "de" or "en" when `samples` clearly lean one way; `None` when neutral or empty.
pub fn detect_language<'a>(samples: impl IntoIterator<Item = &'a str>) -> Option<&'static str> {
    match language_words(samples) {
        (de, en) if de > en => Some("de"),
        (de, en) if en > de => Some("en"),
        _ => None,
    }
}

/// "de" when the user's own words look German, else "en".
pub fn language<'a>(samples: impl IntoIterator<Item = &'a str>) -> &'static str {
    let (de, en) = language_words(samples);
    if de > en { "de" } else if en > 0 { "en" } else { locale_language() }
}

/// The language to say `text` in ("de" or "en"): the one more of its words are in; when they
/// don't tell, that of `context` (what was asked).
pub fn language_of(text: &str, context: Option<&str>) -> &'static str {
    detect_language([text]).unwrap_or_else(|| language(context))
}

/// Language for a bare wake-phrase reply ("Hmm?" / "Yes, sir?" vs "Hm?" / "Ja, Sir?"):
/// 1. Explicit speech language setting (`de*` or `en*`),
/// 2. Recent spoken conversation (`asked`, then `answered`),
/// 3. Language hint in a custom wake phrase (default `"Hey Jarvis"` is neutral),
/// 4. System locale fallback (env or macOS preferred language).
pub fn resolve_wake_language(setting: &str, asked: Option<&str>, answered: Option<&str>, wake_phrase: &str) -> &'static str {
    resolve_wake_language_with_fallback(setting, asked, answered, wake_phrase, locale_language())
}

pub(crate) fn resolve_wake_language_with_fallback(
    setting: &str,
    asked: Option<&str>,
    answered: Option<&str>,
    wake_phrase: &str,
    fallback: &'static str,
) -> &'static str {
    if let Some(lang) = explicit_language_setting(setting) {
        return lang;
    }
    if let Some(lang) = asked.and_then(|s| detect_language([s])) {
        return lang;
    }
    if let Some(lang) = answered.and_then(|s| detect_language([s])) {
        return lang;
    }
    if let Some(lang) = wake_phrase_language_hint(wake_phrase) {
        return lang;
    }
    if fallback == "de" { "de" } else { "en" }
}

fn explicit_language_setting(setting: &str) -> Option<&'static str> {
    let s = setting.trim().to_lowercase();
    if s == "de" || s.starts_with("de-") || s.starts_with("de_") {
        Some("de")
    } else if s == "en" || s.starts_with("en-") || s.starts_with("en_") {
        Some("en")
    } else {
        None
    }
}

fn wake_phrase_language_hint(phrase: &str) -> Option<&'static str> {
    const DE_HINTS: &[&str] = &["hallo", "moin", "servus", "guten", "tach", "grüß", "gruß", "na"];
    const EN_HINTS: &[&str] = &["hello", "good", "excuse"];
    if let Some(lang) = detect_language([phrase]) {
        return Some(lang);
    }
    let (mut de, mut en) = (0usize, 0usize);
    for w in phrase.split(|c: char| !c.is_alphabetic()).filter(|w| !w.is_empty()) {
        let w = w.to_lowercase();
        de += usize::from(DE_HINTS.contains(&w.as_str()));
        en += usize::from(EN_HINTS.contains(&w.as_str()));
    }
    if de > en {
        Some("de")
    } else if en > de {
        Some("en")
    } else {
        None
    }
}

/// How many words look German, and how many English.
fn language_words<'a>(samples: impl IntoIterator<Item = &'a str>) -> (usize, usize) {
    const GERMAN: [&str; 24] = ["und", "der", "die", "das", "ist", "nicht", "ich", "bitte", "mit", "für", "auf", "ein", "eine", "den", "dem", "wenn", "noch", "auch", "mach", "soll", "wir", "kannst", "dass", "oder"];
    const ENGLISH: [&str; 20] = ["the", "and", "is", "not", "please", "with", "for", "on", "a", "an", "if", "make", "should", "we", "can", "you", "that", "this", "or", "to"];
    let (mut de, mut en) = (0, 0);
    for s in samples {
        for w in s.split(|c: char| !c.is_alphabetic()).filter(|w| !w.is_empty()) {
            let w = w.to_lowercase();
            de += usize::from(GERMAN.contains(&w.as_str()) || w.contains(['ä', 'ö', 'ü', 'ß']));
            en += usize::from(ENGLISH.contains(&w.as_str()));
        }
    }
    (de, en)
}

#[cfg(target_os = "macos")]
fn system_locale_is_german() -> bool {
    unsafe extern "C" {
        fn wf_system_locale_is_german() -> bool;
    }
    unsafe { wf_system_locale_is_german() }
}

#[cfg(not(target_os = "macos"))]
fn system_locale_is_german() -> bool {
    false
}

fn locale_from_env_or_system(env: Option<&str>, system_is_german: bool) -> &'static str {
    if let Some(raw) = env.map(str::trim).filter(|s| !s.is_empty()) {
        let lower = raw.to_lowercase();
        if !matches!(lower.as_str(), "c" | "posix") && !lower.starts_with("c.") && !lower.starts_with("posix.") {
            return if lower.starts_with("de") { "de" } else { "en" };
        }
    }
    if system_is_german { "de" } else { "en" }
}

fn locale_language() -> &'static str {
    let env = ["LC_ALL", "LC_MESSAGES", "LANG"].iter().find_map(|k| std::env::var(k).ok().filter(|v| !v.is_empty()));
    locale_from_env_or_system(env.as_deref(), system_locale_is_german())
}

fn who(e: &Event, lang: &str) -> String {
    let agent = e.agent.clone().map(|a| sanitize_name(&a)).filter(|a| !a.is_empty());
    match (agent, e.pane) {
        (Some(a), Some(n)) if lang == "de" => format!("{a} in Fenster {n}"),
        (Some(a), Some(n)) => format!("{a} in pane {n}"),
        (Some(a), None) => a,
        (None, Some(n)) if lang == "de" => format!("Der Agent in Fenster {n}"),
        (None, Some(n)) => format!("The agent in pane {n}"),
        (None, None) if lang == "de" => "Ein Agent".into(),
        (None, None) => "An agent".into(),
    }
}

/// A name as it may be spoken (no ids or paths).
fn sanitize_name(name: &str) -> String {
    sanitize(name).trim_end_matches('.').to_string()
}

fn sentence(e: &Event, lang: &str) -> String {
    let task = e.task.as_deref().map(sanitize_name).filter(|t| !t.is_empty());
    let de = lang == "de";
    let task = task.unwrap_or_else(|| if de { "Eine Aufgabe".into() } else { "A task".into() });
    let who = who(e, lang);
    match (e.kind, de) {
        (Kind::Finished, false) => format!("{who} is done."),
        (Kind::Finished, true) => format!("{who} ist fertig."),
        (Kind::NeedsInput, false) => format!("{who} needs your input."),
        (Kind::NeedsInput, true) => format!("{who} braucht Ihre Eingabe."),
        (Kind::Failed, false) => format!("{who} ran into a problem."),
        (Kind::Failed, true) => format!("{who} hat ein Problem."),
        (Kind::TaskReady, false) => format!("{task} is ready."),
        (Kind::TaskReady, true) => format!("{task} ist fertig."),
        (Kind::TaskMerged, false) => format!("{task} is merged."),
        (Kind::TaskMerged, true) => format!("{task} ist gemergt."),
        (Kind::TaskNeedsYou, false) => format!("{task} needs you."),
        (Kind::TaskNeedsYou, true) => format!("{task} braucht Sie."),
        (Kind::TaskFailed, false) => format!("{task} failed."),
        (Kind::TaskFailed, true) => format!("{task} ist fehlgeschlagen."),
        (Kind::TaskReport, false) => format!("There's news on {task}."),
        (Kind::TaskReport, true) => format!("Es gibt Neuigkeiten zu {task}."),
        (Kind::Calendar | Kind::Teams | Kind::Watcher | Kind::AgentWatcher | Kind::CiFailed | Kind::CiPassed, _) => {
            // An invitation's title or a watcher's name: made speakable.
            let about: String = e.detail.as_deref().map(sanitize).unwrap_or_default().chars().take(140).collect();
            let about = about.trim().trim_end_matches(['.', '!', '?']);
            let lead = match (e.kind, de) {
                (Kind::Calendar, false) => "Calendar",
                (Kind::Calendar, true) => "Termin",
                (Kind::Teams, _) => "Teams",
                (Kind::CiFailed, false) => "CI failed",
                (Kind::CiFailed, true) => "Die CI ist fehlgeschlagen",
                (Kind::CiPassed, false) => "CI passed",
                (Kind::CiPassed, true) => "Die CI ist durch",
                (_, false) => "A watcher reported",
                (_, true) => "Ein Watcher meldet sich",
            };
            if about.is_empty() { format!("{lead}.") } else { format!("{lead}: {about}.") }
        }
        (Kind::Reminder, _) => {
            // The user's own reminder, made speakable; never an agent's words.
            let about: String = e.detail.as_deref().map(sanitize).unwrap_or_default().chars().take(140).collect();
            let about = about.trim().trim_end_matches(['.', '!', '?']);
            match (about.is_empty(), de) {
                (true, false) => "You have a reminder.".into(),
                (true, true) => "Sie haben eine Erinnerung.".into(),
                (false, false) => format!("Reminder: {about}."),
                (false, true) => format!("Erinnerung: {about}."),
            }
        }
    }
}

/// What to say when the rewrite isn't available: a sentence per event, or a count for many.
pub fn template(batch: &[Event], lang: &str) -> String {
    // A task's stage says more than its report.
    let shown: Vec<&Event> = batch
        .iter()
        .filter(|e| e.kind != Kind::TaskReport || !batch.iter().any(|o| o.kind != Kind::TaskReport && o.task.is_some() && o.task == e.task))
        .collect();
    match shown.len() {
        0 => String::new(),
        1..=3 => shown.iter().map(|e| sentence(e, lang)).collect::<Vec<_>>().join(" "),
        _ => {
            // Reminders and events are always said; the rest is counted.
            let (reminders, rest): (Vec<&Event>, Vec<&Event>) = shown.into_iter().partition(|e| matches!(e.kind, Kind::Reminder | Kind::Calendar));
            let mut said: Vec<String> = reminders.iter().map(|e| sentence(e, lang)).collect();
            if rest.len() <= 1 {
                said.extend(rest.iter().map(|e| sentence(e, lang)));
                return said.join(" ");
            }
            let (n, shown) = (rest.len(), rest);
            let waiting = shown.iter().filter(|e| matches!(e.kind, Kind::NeedsInput | Kind::TaskNeedsYou)).count();
            said.push(match (lang == "de", waiting) {
                (false, 0) => format!("{n} updates are in."),
                (false, 1) => format!("{n} updates are in, and one of them needs you."),
                (false, w) => format!("{n} updates are in, and {w} of them need you."),
                (true, 0) => format!("Es gibt {n} neue Updates."),
                (true, 1) => format!("Es gibt {n} neue Updates, und eins braucht Sie."),
                (true, w) => format!("Es gibt {n} neue Updates, und {w} davon brauchen Sie."),
            });
            said.join(" ")
        }
    }
}

/// The rewrite's input: what happened, as plain facts.
pub fn prompt(batch: &[Event], lang: &str) -> String {
    let language = if lang == "de" { "German" } else { "English" };
    let mut out = format!("Language: {language}\nEvents:\n");
    for e in batch {
        out.push_str(&format!("- {}", e.kind.describe()));
        if let Some(t) = &e.task {
            out.push_str(&format!("; task: {t}"));
        }
        if let Some(a) = &e.agent {
            out.push_str(&format!("; agent: {a}"));
        }
        if let Some(n) = e.pane {
            out.push_str(&format!("; pane {n}"));
        }
        if let Some(d) = e.detail.as_deref().map(str::trim).filter(|d| !d.is_empty()) {
            let d: String = d.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(500).collect();
            let label = if e.kind == Kind::Reminder { "what to remind of" } else { "context (don't quote)" };
            out.push_str(&format!("; {label}: {d}"));
        }
        out.push('\n');
    }
    out
}

// ───────────────────────── the worker ─────────────────────────

enum Msg {
    Event(Box<(Event, Config)>),
    Clear,
}

static ENABLED: AtomicBool = AtomicBool::new(false);
static WORKER: OnceLock<Mutex<Sender<Msg>>> = OnceLock::new();

fn worker() -> &'static Mutex<Sender<Msg>> {
    WORKER.get_or_init(|| {
        let (tx, rx) = mpsc::channel::<Msg>();
        let spawned = std::thread::Builder::new().name("winfer-spoken".into()).spawn(move || {
            let mut queue = Coalescer::default();
            let mut config = Config::default();
            loop {
                let msg = match queue.wait(Instant::now()) {
                    None => rx.recv().map_err(|_| RecvTimeoutError::Disconnected),
                    Some(d) => rx.recv_timeout(d),
                };
                match msg {
                    Ok(Msg::Event(payload)) => {
                        let (e, c) = *payload;
                        config = c;
                        queue.push(e, Instant::now());
                    }
                    Ok(Msg::Clear) => queue.clear(),
                    Err(RecvTimeoutError::Timeout) => {}
                    Err(RecvTimeoutError::Disconnected) => break,
                }
                if let Some(batch) = queue.take(Instant::now())
                    && ENABLED.load(Ordering::Relaxed)
                {
                    speak(&batch, &config);
                }
            }
        });
        if let Err(e) = spawned {
            eprintln!("spoken updates: couldn't start the worker: {e}");
        }
        Mutex::new(tx)
    })
}

/// Turns spoken updates on or off; off drops whatever is waiting.
pub fn set_enabled(on: bool) {
    if ENABLED.swap(on, Ordering::Relaxed) && !on {
        let _ = worker().lock().map(|tx| tx.send(Msg::Clear));
    }
}

/// Queues an event to be spoken (when enabled). Never blocks.
pub fn push(event: Event, config: Config) {
    if ENABLED.load(Ordering::Relaxed) {
        let _ = worker().lock().map(|tx| tx.send(Msg::Event(Box::new((event, config)))));
    }
}

/// The per-batch trace (events, text and where it came from, playback times): on in debug builds,
/// or with `WINFER_SPOKEN_LOG=1`. Never the key, never an event's raw text.
fn trace(msg: impl FnOnce() -> String) {
    static ON: LazyLock<bool> = LazyLock::new(|| cfg!(debug_assertions) || std::env::var_os("WINFER_SPOKEN_LOG").is_some());
    if *ON {
        eprintln!("[spoken {}] {}", clock(), msg());
    }
}

/// Concise wake-reply trace when `WINFER_NATIVE_WAKE_LOG` is set.
fn wake_log(msg: impl FnOnce() -> String) {
    static ON: LazyLock<bool> = LazyLock::new(|| std::env::var_os("WINFER_NATIVE_WAKE_LOG").is_some());
    if *ON {
        eprintln!("[wake-reply {}] {}", clock(), msg());
    }
}

/// HH:MM:SS.mmm (UTC).
fn clock() -> String {
    let ms = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis());
    let s = (ms / 1000) % 86_400;
    format!("{:02}:{:02}:{:02}.{:03}", s / 3600, s / 60 % 60, s % 60, ms % 1000)
}

/// The batch as one text. Calendar titles come from strangers' invitations, and names in Teams from
/// whoever writes: no model reads them, they're said by the template.
fn words(batch: &[Event], config: &Config) -> (String, String) {
    let (strangers, rest): (Vec<Event>, Vec<Event>) = batch.iter().cloned().partition(|e| matches!(e.kind, Kind::Calendar | Kind::Teams));
    let mut said = vec![template(&strangers, config.lang)];
    let mut by = "template".to_string();
    if !rest.is_empty() {
        let (text, writer) = rewrite(&rest, config).unwrap_or_else(|e| {
            eprintln!("spoken updates: rewrite failed ({e}); using a template");
            (template(&rest, config.lang), "fallback".into())
        });
        said.push(text);
        by = writer;
    }
    said.retain(|t| !t.is_empty());
    (said.join(" "), by)
}

fn speak(batch: &[Event], config: &Config) {
    // Quiet times, levels and the hourly limit, as they are now.
    let levels: Vec<_> = batch.iter().map(|e| crate::proactive::level(e.kind.source())).collect();
    let plan = crate::proactive::admit(&levels);
    if let Some(why) = plan.quiet {
        trace(|| format!("quiet ({}): {} not said{}", why.words(), batch.len(), if plan.cue { ", cue played" } else { "" }));
    }
    let batch: Vec<Event> = plan.speak.iter().map(|&i| batch[i].clone()).collect();
    if batch.is_empty() {
        return;
    }
    let batch = batch.as_slice();
    // The user talking over winfer (barge-in) drops this utterance, even before it's audible.
    let mark = crate::playback::stops();
    trace(|| {
        let events: Vec<String> = batch.iter().map(|e| format!("{:?}({})", e.kind, e.task.clone().or(e.pane.map(|n| format!("pane {n}"))).unwrap_or_else(|| e.source.chars().take(16).collect()))).collect();
        format!("batch of {}: {}", batch.len(), events.join(", "))
    });
    if local_voice::plan_for(config.lang, has_api_key()) == Plan::Silent {
        static WARNED: AtomicBool = AtomicBool::new(false);
        if !WARNED.swap(true, Ordering::Relaxed) {
            eprintln!("spoken updates: no voice to say them with (Settings → Voice: a Fish Audio API key or the local voice); staying quiet");
        }
        return;
    }
    let started = Instant::now();
    let (text, by) = words(batch, config);
    trace(|| format!("text by {by} ({} ms, {}): {text}", started.elapsed().as_millis(), config.lang));
    if text.is_empty() {
        return;
    }
    if crate::playback::stopped_since(mark) {
        return;
    }
    let key = api_key();
    // Asked again: writing the text took a moment.
    let said = match (local_voice::plan_for(config.lang, key.is_some()), key) {
        (Plan::Fish { or_local }, Some(key)) => {
            let tts = Instant::now();
            match fish_tts(&key, voice_or_default(&config.voice), model_or_default(&config.model), &text) {
                Ok(mp3) => {
                    trace(|| format!("fish: {} bytes in {} ms", mp3.len(), tts.elapsed().as_millis()));
                    play(&mp3, mark)
                }
                Err(e) => {
                    local_voice::fish_failed();
                    if or_local {
                        eprintln!("spoken updates: {e}; using the local voice");
                        play_local(config.lang, &text, mark)
                    } else {
                        Err(e)
                    }
                }
            }
        }
        (Plan::Local, _) => play_local(config.lang, &text, mark),
        _ => Ok(()),
    };
    if let Err(e) = said {
        eprintln!("spoken updates: {e}");
    }
}

/// The keychain, or in tests a map in memory (tests never touch the developer's keychain).
mod key_store {
    #[cfg(not(test))]
    pub use winfer_backend::vault::values::{delete, get, set};

    #[cfg(test)]
    pub use memory::{delete, get, set};

    #[cfg(test)]
    mod memory {
        use std::collections::HashMap;
        use std::sync::Mutex;
        static VALUES: Mutex<Option<HashMap<(String, String), String>>> = Mutex::new(None);
        pub fn get(service: &str, key: &str) -> Result<String, String> {
            VALUES.lock().unwrap().as_ref().and_then(|m| m.get(&(service.into(), key.into())).cloned()).ok_or_else(|| "not found".into())
        }
        pub fn set(service: &str, key: &str, value: &str) -> Result<(), String> {
            VALUES.lock().unwrap().get_or_insert_with(HashMap::new).insert((service.into(), key.into()), value.into());
            Ok(())
        }
        pub fn delete(service: &str, key: &str) -> Result<(), String> {
            VALUES.lock().unwrap().get_or_insert_with(HashMap::new).remove(&(service.into(), key.into()));
            Ok(())
        }
    }
}

static KEY_CACHE: Mutex<Option<(Option<String>, Instant)>> = Mutex::new(None);

/// The Fish Audio API key from the keychain (only there). Cached for a while (its absence for half
/// a minute, so asking for every piece of a reply doesn't read the keychain each time); saving or
/// removing it in Settings takes effect at once.
pub fn api_key() -> Option<String> {
    let mut cache = KEY_CACHE.lock().ok()?;
    if let Some((key, at)) = cache.as_ref()
        && at.elapsed() < if key.is_some() { Duration::from_secs(600) } else { Duration::from_secs(30) }
    {
        return key.clone();
    }
    let key = key_store::get(KEY_SERVICE, KEY_NAME).ok().map(|k| k.trim().to_string()).filter(|k| !k.is_empty());
    *cache = Some((key.clone(), Instant::now()));
    key
}

/// Whether a Fish Audio API key is saved.
pub fn has_api_key() -> bool {
    api_key().is_some()
}

/// Saves the Fish Audio API key in the keychain (`None` or blank: removes it).
pub fn set_api_key(key: Option<String>) -> Result<(), String> {
    let result = match key.map(|k| k.trim().to_string()).filter(|k| !k.is_empty()) {
        Some(k) => key_store::set(KEY_SERVICE, KEY_NAME, &k),
        None => key_store::delete(KEY_SERVICE, KEY_NAME),
    };
    // Read afresh next time, whatever happened.
    if let Ok(mut cache) = KEY_CACHE.lock() {
        *cache = None;
    }
    result
}

/// Settings' Test: speaks `lang`'s test sentence in `voice` with `key` (else the saved one),
/// through the same speaker as everything else. Blocks until it's heard; the error never contains
/// the key.
pub fn speak_test(key: Option<String>, voice: &str, model: &str, lang: &str) -> Result<(), String> {
    let key = key.map(|k| k.trim().to_string()).filter(|k| !k.is_empty()).or_else(api_key).ok_or("No Fish Audio API key: enter one first.")?;
    let mp3 = fish_tts(&key, voice_or_default(voice), model_or_default(model), test_sentence(lang)).map_err(|e| e.replace(&key, "…"))?;
    play(&mp3, crate::playback::stops())
}

/// Settings' test of the local voice: speaks `lang`'s test sentence with it. Blocks until heard.
pub fn speak_local_test(lang: &str) -> Result<(), String> {
    play_local(lang, test_sentence(lang), crate::playback::stops())
}

pub fn test_sentence(lang: &str) -> &'static str {
    if lang == "de" { TEST_SENTENCE_DE } else { TEST_SENTENCE }
}

/// The batch as one to three spoken sentences, and who wrote them: the user's LLMs (fast models)
/// in order, then the voice assistant's OpenAI key; a provider that fails is skipped for a while.
/// Errors when none works or every answer is unusable.
fn rewrite(batch: &[Event], config: &Config) -> Result<(String, String), String> {
    static PAUSED: LazyLock<Mutex<HashMap<String, Instant>>> = LazyLock::new(Mutex::default);
    if config.llm_off {
        return Err("AI writing is off".into());
    }
    let user = prompt(batch, config.lang);
    let mut errors = Vec::new();
    let candidates = config.llm.iter().map(String::as_str).chain(winfer_backend::realtime::stored_api_key().is_some().then_some(OPENAI_API));
    for provider in candidates {
        if PAUSED.lock().is_ok_and(|p| p.get(provider).is_some_and(|at| at.elapsed() < PROVIDER_PAUSE)) {
            continue;
        }
        match rewrite_with(provider, &user).and_then(|answer| Some(sanitize(&answer)).filter(|t| !t.is_empty()).ok_or_else(|| "empty answer".to_string())) {
            Ok(text) => return Ok((text, provider.to_string())),
            Err(e) => {
                if let Ok(mut p) = PAUSED.lock() {
                    p.insert(provider.to_string(), Instant::now());
                }
                let e = format!("{provider}: {}", e.lines().next().unwrap_or_default().chars().take(160).collect::<String>());
                trace(|| format!("rewrite attempt failed, trying the next: {e}"));
                errors.push(e);
            }
        }
    }
    Err(if errors.is_empty() { "no LLM available".into() } else { errors.join("; ") })
}

/// One rewrite attempt with `provider`, given up after [`REWRITE_TIMEOUT`].
fn rewrite_with(provider: &str, user: &str) -> Result<String, String> {
    let (provider, user) = (provider.to_string(), user.to_string());
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let answer = if provider == OPENAI_API {
            winfer_backend::realtime::stored_api_key().ok_or_else(|| "no OpenAI key".to_string()).and_then(|key| openai_respond(&key, ROLE, &user))
        } else {
            let req = serde_json::from_value(json!({ "provider": provider, "model": "", "system": ROLE, "user": user, "fast": true })).map_err(|e| e.to_string());
            req.and_then(|req| tauri::async_runtime::block_on(winfer_backend::llm::llm_compose(req)))
        };
        let _ = tx.send(answer);
    });
    rx.recv_timeout(REWRITE_TIMEOUT).map_err(|_| "timed out".to_string())?
}

fn agent(timeout: Duration) -> ureq::Agent {
    ureq::Agent::config_builder().timeout_global(Some(timeout)).http_status_as_error(false).build().into()
}

/// One answer from OpenAI's Responses API with an API key.
fn openai_respond(key: &str, instructions: &str, input: &str) -> Result<String, String> {
    winfer_backend::net_lock::check("https://api.openai.com/v1/responses", "OpenAI")?;
    let body = json!({ "model": API_MODEL, "instructions": instructions, "input": input, "store": false });
    let mut res = agent(Duration::from_secs(25))
        .post("https://api.openai.com/v1/responses")
        .header("Authorization", &format!("Bearer {key}"))
        .send_json(&body)
        .map_err(|e| format!("couldn't reach OpenAI: {e}"))?;
    let status = res.status().as_u16();
    let json: Value = res.body_mut().read_json().unwrap_or(Value::Null);
    if !(200..300).contains(&status) {
        return Err(format!("OpenAI answered {status}: {}", json["error"]["message"].as_str().unwrap_or_default()));
    }
    let text: String = json["output"]
        .as_array()
        .into_iter()
        .flatten()
        .flat_map(|o| o["content"].as_array().cloned().unwrap_or_default())
        .filter(|c| c["type"] == "output_text")
        .filter_map(|c| c["text"].as_str().map(str::to_string))
        .collect();
    if text.trim().is_empty() { Err("OpenAI gave no text".into()) } else { Ok(text) }
}

fn voice_or_default(voice: &str) -> &str {
    if voice.trim().is_empty() { DEFAULT_VOICE } else { voice.trim() }
}

/// Speaks `text` in voice `reference_id`: the mp3 bytes.
/// The Fish Audio model to use: the setting (`voice.fishModel`), else [`FISH_MODEL`].
pub fn model_or_default(model: &str) -> &str {
    if model.trim().is_empty() { FISH_MODEL } else { model.trim() }
}

/// Speaks `text` in voice `reference_id` with Fish model `model`: the mp3 bytes.
pub fn fish_tts(key: &str, reference_id: &str, model: &str, text: &str) -> Result<Vec<u8>, String> {
    fish_tts_with(&agent(Duration::from_secs(60)), key, reference_id, model, text, None)
}

/// [`fish_tts`] through `agent`, with Fish's `latency` mode ("balanced": sooner, for live replies).
fn fish_tts_with(agent: &ureq::Agent, key: &str, reference_id: &str, model: &str, text: &str, latency: Option<&str>) -> Result<Vec<u8>, String> {
    let mut body = json!({ "text": text, "reference_id": reference_id, "format": "mp3" });
    if let Some(l) = latency {
        body["latency"] = json!(l);
    }
    let body = serde_json::to_vec(&body).map_err(|e| e.to_string())?;
    winfer_backend::net_lock::check(FISH_URL, "Fish Audio")?;
    let mut res = agent
        .post(FISH_URL)
        .header("Authorization", &format!("Bearer {key}"))
        .header("Content-Type", "application/json")
        .header("model", model)
        .send(&body[..])
        .map_err(|e| format!("couldn't reach Fish Audio: {e}"))?;
    let status = res.status().as_u16();
    if !(200..300).contains(&status) {
        let detail: String = res.body_mut().read_to_string().unwrap_or_default().chars().take(300).collect();
        return Err(format!("Fish Audio answered {status}: {}", detail.trim()));
    }
    let mp3 = res.body_mut().with_config().limit(32 * 1024 * 1024).read_to_vec().map_err(|e| format!("couldn't read Fish Audio's answer: {e}"))?;
    if mp3.is_empty() { Err("Fish Audio sent no audio".into()) } else { Ok(mp3) }
}

// ───────────────────────── playback ─────────────────────────

/// Mono samples and their rate.
pub fn decode_mp3(bytes: &[u8]) -> Result<(Vec<f32>, u32), String> {
    use symphonia::core::audio::SampleBuffer;
    use symphonia::core::codecs::DecoderOptions;
    use symphonia::core::errors::Error;
    use symphonia::core::formats::FormatOptions;
    use symphonia::core::io::MediaSourceStream;
    use symphonia::core::meta::MetadataOptions;
    use symphonia::core::probe::Hint;

    let source = MediaSourceStream::new(Box::new(std::io::Cursor::new(bytes.to_vec())), Default::default());
    let mut hint = Hint::new();
    hint.with_extension("mp3");
    let probed = symphonia::default::get_probe().format(&hint, source, &FormatOptions::default(), &MetadataOptions::default()).map_err(|e| format!("not an mp3: {e}"))?;
    let mut format = probed.format;
    let track = format.default_track().ok_or("the mp3 has no audio track")?;
    let id = track.id;
    let mut decoder = symphonia::default::get_codecs().make(&track.codec_params, &DecoderOptions::default()).map_err(|e| e.to_string())?;
    let (mut samples, mut rate) = (Vec::new(), 0);
    while let Ok(packet) = format.next_packet() {
        if packet.track_id() != id {
            continue;
        }
        match decoder.decode(&packet) {
            Ok(audio) => {
                let spec = *audio.spec();
                rate = spec.rate;
                let mut buf = SampleBuffer::<f32>::new(audio.capacity() as u64, spec);
                buf.copy_interleaved_ref(audio);
                samples.extend(downmix(buf.samples(), spec.channels.count()));
            }
            Err(Error::DecodeError(_)) => continue,
            Err(e) => return Err(e.to_string()),
        }
    }
    if samples.is_empty() || rate == 0 { Err("the mp3 had no audio".into()) } else { Ok((samples, rate)) }
}

/// Plays a spoken update's mp3 (after any live reply) and waits for it to end, or for a barge-in
/// after `mark` (a [`crate::playback::stops`] value).
fn play(mp3: &[u8], mark: u64) -> Result<(), String> {
    let (mono, rate) = decode_mp3(mp3)?;
    if crate::playback::stopped_since(mark) {
        return Ok(());
    }
    // Over once the speaker drops the sender (played, cut off or dropped as stale).
    let _ = queue_update(mono, rate, mark).recv();
    Ok(())
}

/// Queues a spoken update's audio. The receiver hears `()` if it was cut off while playing, and
/// is disconnected once it's over.
fn queue_update(samples: Vec<f32>, rate: u32, mark: u64) -> mpsc::Receiver<()> {
    let (done_tx, done) = mpsc::channel::<()>();
    speaker().push_update(Clip { samples, rate, epoch: 0, done: Some(done_tx), ack: false, wake_reply: false, text: String::new() }, mark);
    done
}

/// Speaks `text` as a spoken update in the local voice, a sentence at a time: the next one is made
/// while one plays. The rest isn't said after a barge-in or once a live reply cut in.
fn play_local(lang: &str, text: &str, mark: u64) -> Result<(), String> {
    let mut playing: Option<mpsc::Receiver<()>> = None;
    let mut failed = None;
    for piece in local_voice::chunks(text) {
        let started = Instant::now();
        let (samples, rate) = match local_voice::synthesize(lang, &piece) {
            Ok(audio) => audio,
            Err(e) => {
                failed = Some(e);
                continue;
            }
        };
        trace(|| format!("local voice: {:.1} s of audio in {} ms", samples.len() as f64 / rate.max(1) as f64, started.elapsed().as_millis()));
        if playing.take().is_some_and(|before| before.recv().is_ok()) || crate::playback::stopped_since(mark) {
            return Ok(());
        }
        playing = Some(queue_update(samples, rate, mark));
    }
    if let Some(last) = playing {
        let _ = last.recv();
    }
    failed.map_or(Ok(()), Err)
}

// ───────────────────────── live replies ─────────────────────────

/// Splits a reply streaming in as text into pieces to speak: whole sentences, and the first one
/// early (at a clause break once it's long enough), so speech starts soon.
#[derive(Default)]
pub struct Sentences {
    buf: String,
    pieces: usize,
}

/// The first piece may end at a comma once it has this many characters.
const FIRST_CLAUSE: usize = 20;
/// A full stop ends a piece only after this many characters ("Dr. ", "Ok. " at the start stay).
const MIN_PIECE: usize = 12;
/// A run without a sentence end is split at a space after this many characters.
const MAX_PIECE: usize = 240;

impl Sentences {
    /// Adds a delta of the reply: the pieces it completed.
    pub fn push(&mut self, delta: &str) -> Vec<String> {
        self.buf.push_str(delta);
        let mut out = Vec::new();
        while let Some(cut) = self.cut() {
            let piece: String = self.buf.drain(..cut).collect();
            let piece = piece.trim();
            if !piece.is_empty() {
                out.push(piece.to_string());
                self.pieces += 1;
            }
        }
        out
    }

    /// The reply is over: what's left.
    pub fn finish(&mut self) -> Option<String> {
        let rest = std::mem::take(&mut self.buf);
        let rest = rest.trim();
        (!rest.is_empty()).then(|| {
            self.pieces += 1;
            rest.to_string()
        })
    }

    fn cut(&self) -> Option<usize> {
        let chars: Vec<(usize, char)> = self.buf.char_indices().collect();
        let start = chars.iter().position(|(_, c)| !c.is_whitespace())?;
        // Inside a ``` block nothing is cut (a part of it would be read out), inside `inline code`
        // only at a line's end or when it runs far too long (a stray backtick).
        let (mut fenced, mut code, mut ticks) = (false, false, 0);
        for (k, &(i, c)) in chars.iter().enumerate().skip(start) {
            let len = k - start + 1;
            let end = i + c.len_utf8();
            if c == '`' {
                ticks += 1;
                if ticks == 3 {
                    (fenced, code, ticks) = (!fenced, false, 0);
                }
                continue;
            }
            // One or two backticks open or close inline code.
            if ticks == 1 && !fenced {
                code = !code;
            }
            ticks = 0;
            if fenced {
                continue;
            }
            if c == '\n' && len > 1 {
                return Some(end);
            }
            if c == '\n' {
                code = false;
            }
            if code && len < 2 * MAX_PIECE {
                continue;
            }
            if len >= MAX_PIECE && c.is_whitespace() {
                return Some(i);
            }
            // What follows decides: a space ends it, "3.5" or "e.g" doesn't.
            let Some(&(_, next)) = chars.get(k + 1) else { break };
            if !next.is_whitespace() {
                continue;
            }
            let ends = match c {
                '!' | '?' | '…' => true,
                '.' if len >= MIN_PIECE => {
                    // And the word after it: "e.g. for", "the 3. of" go on (wait until it's there).
                    let Some(&(_, word)) = chars[k + 1..].iter().find(|(_, c)| !c.is_whitespace()) else { break };
                    !word.is_lowercase() && !abbreviation(&self.buf[..i], &self.buf[end..])
                }
                // Not before a "sir": "Two agents are running right now, sir." stays whole.
                ',' | ';' | ':' | '—' | '–' => {
                    self.pieces == 0 && len >= FIRST_CLAUSE && {
                        let rest = self.buf[end..].trim_start();
                        let word: String = rest.chars().take_while(|c| c.is_alphabetic()).collect::<String>().to_lowercase();
                        // Wait for the word to be complete before deciding.
                        if word.len() == rest.len() && "sir".starts_with(&word) {
                            break;
                        }
                        word != "sir"
                    }
                }
                _ => false,
            };
            if ends {
                return Some(end);
            }
        }
        None
    }
}

/// Whether the full stop after `before` belongs to it rather than ending a sentence, though the
/// next word (in `after`) is capitalized: "Dr. Smith", "z.B. Claude", "am 3. Mai".
fn abbreviation(before: &str, after: &str) -> bool {
    const ABBREVIATIONS: &[&str] = &["dr", "mr", "mrs", "ms", "prof", "st", "vs", "nr", "ca", "bzw", "e.g", "i.e", "z.b", "u.a", "d.h", "u.s", "u.k", "a.m", "p.m", "o.k"];
    const MONTHS: &[&str] = &["januar", "jänner", "january", "februar", "february", "märz", "march", "april", "mai", "may", "juni", "june", "juli", "july", "august", "september", "oktober", "october", "november", "dezember", "december"];
    let word = before.rsplit(char::is_whitespace).next().unwrap_or_default().to_lowercase();
    let next = after.split_whitespace().next().unwrap_or_default().trim_matches(|c: char| !c.is_alphanumeric()).to_lowercase();
    ABBREVIATIONS.contains(&word.as_str()) || (!word.is_empty() && word.len() <= 2 && word.chars().all(|c| c.is_ascii_digit()) && MONTHS.contains(&next.as_str()))
}

/// Short abbreviations that look technical to `technical` but are said as words.
fn plain_abbreviation(word: &str) -> bool {
    let w = word.trim_matches(|c: char| !c.is_alphanumeric()).to_lowercase();
    matches!(w.as_str(), "a.m" | "p.m" | "e.g" | "i.e" | "u.s" | "u.k" | "z.b" | "d.h" | "u.a" | "o.k")
}

/// "yes/no", "and/or": two plain words.
fn slash_pair(word: &str) -> bool {
    let w = word.trim_matches(|c: char| !c.is_alphanumeric());
    let parts: Vec<&str> = w.split('/').collect();
    parts.len() == 2 && parts.iter().all(|p| !p.is_empty() && p.chars().count() <= 12 && p.chars().all(char::is_alphabetic))
}

/// A piece of a reply as it's spoken: no markdown, code blocks, links, paths or ids. Unlike `sanitize`
/// (for spoken updates), it keeps the whole piece, numbers ("42.", "9:30"), abbreviations
/// ("a.m.", "e.g.") and word pairs ("and/or"), and a clause stays a clause.
pub fn speakable(piece: &str) -> String {
    let t = FENCED.replace_all(piece, " ");
    let t = say_code(&t, true);
    let t = LINK.replace_all(&t, "$1");
    let t = URL.replace_all(&t, " ");
    let mut words: Vec<String> = Vec::new();
    for w in t.split_whitespace() {
        if !plain_abbreviation(w) && !slash_pair(w) && technical(w) {
            // A dropped id keeps the sentence's end: "commit a1b2c3d4." → "commit."
            let end: String = w.chars().rev().take_while(|c| matches!(c, '.' | ',' | '!' | '?' | ';' | ':')).collect::<Vec<_>>().into_iter().rev().collect();
            if let Some(last) = words.last_mut()
                && !last.ends_with(['.', ',', '!', '?', ';', ':'])
            {
                last.push_str(&end);
            }
            continue;
        }
        let w = w.replace(['*', '#', '`', '~', '|', '[', ']', '"', '“', '”'], "").replace("__", "").trim_matches(|c: char| matches!(c, '_' | '>' | '(' | ')')).to_string();
        if !w.is_empty() && !matches!(w.as_str(), "-" | "–" | "•" | "+") {
            words.push(w);
        }
    }
    let t = words.join(" ");
    let t = SPACE_BEFORE_PUNCT.replace_all(&t, "$1");
    let t = REPEATED_PUNCT.replace_all(&t, |c: &regex::Captures| c.get(1).map_or(".", |m| m.as_str()).to_string());
    let t = t.trim_start_matches(|c: char| !c.is_alphanumeric()).trim();
    if t.chars().any(char::is_alphanumeric) { t.to_string() } else { String::new() }
}

/// A live reply is being written (between the model's response.created and response.done): spoken
/// updates wait meanwhile.
static LIVE_OPEN: AtomicBool = AtomicBool::new(false);
/// A live clip is playing (set with the queue locked as it's taken, so `live_active` never dips
/// between taking it and hearing it).
static LIVE_PLAYING: AtomicBool = AtomicBool::new(false);
/// The currently playing live clip is a wake-activation reply ("Hmm?" / "Yes, sir?" / "Hm?" / "Ja, Sir?").
static WAKE_REPLY_PLAYING: AtomicBool = AtomicBool::new(false);
/// The sentence of a live reply being said (the voice strip's caption).
static CAPTION: Mutex<Caption> = Mutex::new(Caption(None));

/// The caption follows the pieces as they're played: set as one starts, kept while the next piece
/// of the same reply is on its way, gone once the reply has been said or cut off.
#[derive(Default)]
struct Caption(Option<String>);

impl Caption {
    fn start(&mut self, piece: &str) {
        self.0 = (!piece.is_empty()).then(|| piece.to_string());
    }

    /// A piece is over; `more`: the reply goes on.
    fn ended(&mut self, more: bool) {
        if !more {
            self.0 = None;
        }
    }
}

/// The sentence being said right now, as it's spoken (no markdown).
pub fn saying() -> Option<String> {
    CAPTION.lock().ok().and_then(|c| c.0.clone())
}

/// Bumped by [`live_cut`]: what live voice had queued from before is dropped.
static LIVE_EPOCH: AtomicU64 = AtomicU64::new(0);
/// The live voice session that may cut and hold (an old one's late calls do nothing).
static LIVE_SESSION: AtomicU64 = AtomicU64::new(0);

/// Fish calls in flight at most: the next pieces are fetched while one plays, without flooding Fish.
const FETCHERS: usize = 3;
/// A live piece that takes longer is given up (a reply can't wait for it).
const PIECE_TIMEOUT: Duration = Duration::from_secs(15);

struct Job {
    slot: u64,
    text: String,
    /// "de" or "en": the local voice that would say it.
    lang: &'static str,
    mark: u64,
    epoch: u64,
    voice: String,
    model: String,
}

fn stale(mark: u64, epoch: u64) -> bool {
    epoch != LIVE_EPOCH.load(Ordering::SeqCst) || crate::playback::stopped_since(mark)
}

fn jobs() -> &'static Mutex<Sender<Job>> {
    static JOBS: OnceLock<Mutex<Sender<Job>>> = OnceLock::new();
    JOBS.get_or_init(|| {
        let (tx, rx) = mpsc::channel::<Job>();
        let rx = Arc::new(Mutex::new(rx));
        for n in 0..FETCHERS {
            let rx = rx.clone();
            let spawned = std::thread::Builder::new().name(format!("winfer-live-tts-{n}")).spawn(move || {
                let agent = agent(PIECE_TIMEOUT);
                loop {
                    let Ok(job) = rx.lock().map_err(drop).and_then(|r| r.recv().map_err(drop)) else { return };
                    let clip = fetch_piece(&agent, &job);
                    let s = speaker();
                    if let Ok(mut q) = s.queue.lock() {
                        q.fill(job.slot, clip);
                    }
                    s.wake.notify_all();
                }
            });
            if let Err(e) = spawned {
                eprintln!("live voice: couldn't start the speech threads: {e}");
            }
        }
        Mutex::new(tx)
    })
}

/// The piece's audio; none once it's stale (checked again after the slow call, so a cut-off reply
/// isn't queued).
fn fetch_piece(agent: &ureq::Agent, job: &Job) -> Option<Clip> {
    if stale(job.mark, job.epoch) {
        return None;
    }
    let started = Instant::now();
    let (samples, rate) = piece_audio(agent, job).map_err(|e| eprintln!("live voice: {e}")).ok()?;
    if stale(job.mark, job.epoch) {
        return None;
    }
    trace(|| format!("live piece in {} ms ({:.1} s): {}", started.elapsed().as_millis(), samples.len() as f64 / rate.max(1) as f64, job.text));
    Some(Clip { samples, rate, epoch: job.epoch, done: None, ack: false, wake_reply: false, text: job.text.clone() })
}

/// The piece from whoever is to say it: Fish Audio, with the local voice behind it, or that alone.
fn piece_audio(agent: &ureq::Agent, job: &Job) -> Result<(Vec<f32>, u32), String> {
    let key = api_key();
    match (local_voice::plan_for(job.lang, key.is_some()), key) {
        (Plan::Fish { or_local }, Some(key)) => fish_tts_with(agent, &key, voice_or_default(&job.voice), model_or_default(&job.model), &job.text, Some("balanced"))
            .and_then(|mp3| decode_mp3(&mp3))
            .or_else(|e| {
                local_voice::fish_failed();
                if !or_local || stale(job.mark, job.epoch) {
                    return Err(e);
                }
                eprintln!("live voice: {e}; using the local voice");
                local_voice::synthesize(job.lang, &job.text)
            }),
        (Plan::Local, _) => local_voice::synthesize(job.lang, &job.text),
        _ => Err("no voice to speak with".into()),
    }
}

/// A new live voice session: only it may [`live_cut_for`] and [`live_hold_for`] from now on.
pub fn live_session() -> u64 {
    LIVE_SESSION.fetch_add(1, Ordering::SeqCst) + 1
}

/// Speaks a piece of a live reply (from [`Sentences`]) in `lang`, after the pieces before it: in
/// the Fish voice `voice` or in the local one; dropped if the user talks over winfer after `mark`.
/// Nothing when there's no voice for it.
pub fn live_say(piece: &str, lang: &'static str, mark: u64, voice: &str, model: &str) {
    let text = speakable(piece);
    if text.is_empty() || local_voice::plan_for(lang, has_api_key()) == Plan::Silent {
        return;
    }
    let epoch = LIVE_EPOCH.load(Ordering::SeqCst);
    // Its place in the queue now; filled when its audio is there (in any order).
    let Some(slot) = speaker().queue.lock().ok().map(|mut q| q.reserve(mark, epoch, Instant::now())) else { return };
    let sent = jobs().lock().ok().is_some_and(|tx| tx.send(Job { slot, text, lang, mark, epoch, voice: voice.to_string(), model: model.to_string() }).is_ok());
    if !sent && let Ok(mut q) = speaker().queue.lock() {
        q.fill(slot, None);
    }
}

/// A live reply is being written (`true`) or done, in `session`.
pub fn live_hold_for(session: u64, open: bool) {
    if session == LIVE_SESSION.load(Ordering::SeqCst) {
        LIVE_OPEN.store(open, Ordering::SeqCst);
        speaker().wake.notify_all();
    }
}

/// A live reply is on its way to being heard: fetching, queued or playing (not one cut off).
pub fn live_active() -> bool {
    LIVE_PLAYING.load(Ordering::SeqCst) || speaker().queue.lock().is_ok_and(|q| q.live_pending(stale))
}

/// A wake-activation reply ("Hmm?" / "Yes, sir?" / "Hm?" / "Ja, Sir?") is queued or playing right now.
pub fn wake_reply_active() -> bool {
    WAKE_REPLY_PLAYING.load(Ordering::SeqCst)
        || speaker().queue.lock().is_ok_and(|q| q.live.iter().any(|s| !stale(s.mark, s.epoch) && s.clip.as_ref().is_some_and(|c| c.wake_reply)))
}

/// Drops whatever live voice has queued or playing.
pub fn live_cut() {
    LIVE_EPOCH.fetch_add(1, Ordering::SeqCst);
    LIVE_OPEN.store(false, Ordering::SeqCst);
    if let Ok(mut q) = speaker().queue.lock() {
        q.clear_live();
    }
    if let Ok(mut c) = CAPTION.lock() {
        c.ended(false);
    }
    speaker().wake.notify_all();
}

// ───────────────────────── instant acknowledgements & wake replies ─────────────────────────

/// What Jarvis says the moment it has a request, before Home answers (rendered once in the Fish
/// voice and kept on disk).
const ACKS_EN: &[&str] = &["On it.", "One moment.", "Right away."];
const ACKS_DE: &[&str] = &["Einen Moment.", "Bin dran.", "Sofort."];

/// What Jarvis says the moment the user activates him via the wake phrase (pre-cached alongside `ACKS`).
const WAKE_REPLIES_EN: &[&str] = &["Hmm?", "Yes, sir?"];
const WAKE_REPLIES_DE: &[&str] = &["Hm?", "Ja, Sir?"];
const WAKE_REPLIES_ALL: &[&str] = &["Hmm?", "Yes, sir?", "Hm?", "Ja, Sir?"];

fn acks(lang: &str) -> &'static [&'static str] {
    if lang == "de" { ACKS_DE } else { ACKS_EN }
}

/// The wake-activation reply phrases Jarvis uses in `lang` ("de" or "en").
pub fn wake_reply_phrases(lang: &str) -> &'static [&'static str] {
    if lang == "de" { WAKE_REPLIES_DE } else { WAKE_REPLIES_EN }
}

/// All wake-activation reply phrases across languages (for STT echo filtering).
pub fn all_wake_reply_phrases() -> &'static [&'static str] {
    WAKE_REPLIES_ALL
}

/// All pre-cached phrases for `lang`: wake replies first (needed on activation), then acks.
fn cached_phrases(lang: &str) -> impl Iterator<Item = &'static str> {
    wake_reply_phrases(lang).iter().chain(acks(lang).iter()).copied()
}

/// Strips any leading wake-reply echo ("Hmm?", "Yes, sir?", "Hm?", "Ja, Sir?") from an STT
/// transcript so Jarvis never mistakes his own wake greeting for user speech.
pub fn strip_wake_reply_echo(text: &str) -> String {
    const PATTERNS: &[&[&str]] = &[
        &["yes", "sir"],
        &["ja", "sir"],
        &["hmm"],
        &["hm"],
        &["hmmm"],
        &["hmmmm"],
        &["mhm"],
        &["mm"],
        &["mh"],
    ];
    let mut rest = text.trim();
    loop {
        let tokens = crate::wake::detect::words(rest);
        let matched = PATTERNS.iter().find(|pat| {
            tokens.len() >= pat.len() && tokens.iter().zip(pat.iter()).all(|((w, ..), p)| w == p)
        });
        let Some(pat) = matched else {
            return rest.to_string();
        };
        let end = tokens[pat.len() - 1].2;
        let next = rest[end..].trim_start_matches(|c: char| !c.is_alphanumeric()).trim();
        if next.len() == rest.len() {
            return rest.to_string();
        }
        rest = next;
    }
}

/// True when `text` consists solely of Jarvis's own wake-activation reply echoing back into STT.
pub fn is_wake_reply_echo(text: &str) -> bool {
    !crate::wake::detect::words(text).is_empty() && strip_wake_reply_echo(text).is_empty()
}

/// Where an acknowledgement is kept: one file per voice, model, language and phrase.
fn ack_file(dir: &std::path::Path, voice: &str, model: &str, lang: &str, phrase: &str) -> std::path::PathBuf {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    (voice, model, lang, phrase).hash(&mut h);
    dir.join(format!("{lang}-{:016x}.mp3", h.finish()))
}

/// The local voice's acknowledgements are kept apart from Fish's, in memory only (made in no
/// time): this names one.
fn local_ack(lang: &str, phrase: &str) -> std::path::PathBuf {
    ["local-voice", local_voice::voices::for_language(lang).id, phrase].iter().collect()
}

fn ack_dir() -> std::path::PathBuf {
    crate::backend::data_dir().join("voice-acks")
}

type CachedClip = (Arc<Vec<f32>>, u32);
type CachedClipMap = HashMap<std::path::PathBuf, CachedClip>;

/// Acknowledgements decoded and ready to play, by file (filled off the UI thread).
fn ack_clips() -> &'static Mutex<CachedClipMap> {
    static CLIPS: OnceLock<Mutex<CachedClipMap>> = OnceLock::new();
    CLIPS.get_or_init(Default::default)
}

/// A decoded acknowledgement, if it's in memory (never touches the disk).
fn ack_clip(path: &std::path::Path) -> Option<CachedClip> {
    ack_clips().lock().ok()?.get(path).cloned()
}

/// Writes `bytes` so that `path` is either missing or complete (a crash mid-write leaves no
/// half-written mp3 to play).
fn write_atomic(path: &std::path::Path, bytes: &[u8]) -> std::io::Result<()> {
    let tmp = path.with_extension(format!("tmp{}", std::process::id()));
    std::fs::write(&tmp, bytes)?;
    std::fs::rename(&tmp, path).inspect_err(|_| {
        let _ = std::fs::remove_file(&tmp);
    })
}

/// Picks the next cached clip from `phrases`, cycling through them. Returns `(selected, needs_warm)`.
fn select_cached_clip(
    phrases: &'static [&'static str],
    next: &AtomicU64,
    plan: Plan,
    dir: &std::path::Path,
    lang: &str,
    voice: &str,
    model: &str,
) -> (Option<(&'static str, CachedClip)>, bool) {
    if plan == Plan::Silent || phrases.is_empty() {
        return (None, false);
    }
    let idx = next.fetch_add(1, Ordering::Relaxed) as usize % phrases.len();
    let path_for = |phrase: &str| match plan {
        Plan::Local => local_ack(lang, phrase),
        Plan::Fish { .. } => ack_file(dir, voice, model, lang, phrase),
        Plan::Silent => unreachable!(),
    };
    let chosen = phrases[idx];
    if let Some(clip) = ack_clip(&path_for(chosen)) {
        return (Some((chosen, clip)), false);
    }
    // Chosen clip isn't loaded yet: fall back to any other ready clip in the set while asking to warm.
    let fallback = phrases
        .iter()
        .enumerate()
        .filter(|&(i, _)| i != idx)
        .find_map(|(_, &p)| ack_clip(&path_for(p)).map(|clip| (p, clip)));
    (fallback, true)
}

fn play_cached(
    phrases: &'static [&'static str],
    next: &AtomicU64,
    lang: &str,
    voice: &str,
    model: &str,
    wake_reply: bool,
) -> bool {
    let (voice, model) = (voice_or_default(voice).to_string(), model_or_default(model).to_string());
    let dir = ack_dir();
    let plan = local_voice::plan_for(lang, has_api_key());
    let (selected, needs_warm) = select_cached_clip(phrases, next, plan, &dir, lang, &voice, &model);
    if needs_warm {
        warm_acks(dir.clone(), model.clone(), vec![(lang.to_string(), voice.clone())]);
    }
    let Some((phrase, (samples, rate))) = selected else {
        if wake_reply {
            wake_log(|| {
                let reason = if plan == Plan::Silent {
                    "plan=Silent".to_string()
                } else if phrases.is_empty() {
                    "no_phrases".to_string()
                } else if plan == Plan::Local {
                    "local_not_cached_yet".to_string()
                } else {
                    let on_disk = phrases.iter().filter(|p| ack_file(&dir, &voice, &model, lang, p).exists()).count();
                    format!("not_in_memory (on_disk={on_disk}/{}, warming={needs_warm})", phrases.len())
                };
                format!("miss (lang={lang}, plan={plan:?}, voice={voice}, model={model}, reason={reason})")
            });
        }
        return false;
    };
    if wake_reply {
        wake_log(|| {
            let secs = samples.len() as f64 / rate.max(1) as f64;
            format!("hit (lang={lang}, phrase={phrase:?}, rate={rate}, dur={secs:.2}s, fallback_warm={needs_warm})")
        });
    }
    let epoch = LIVE_EPOCH.load(Ordering::SeqCst);
    let s = speaker();
    if let Ok(mut q) = s.queue.lock() {
        let slot = q.reserve(crate::playback::stops(), epoch, Instant::now());
        q.fill(slot, Some(Clip { samples: samples.to_vec(), rate, epoch, done: None, ack: true, wake_reply, text: phrase.to_string() }));
    }
    s.wake.notify_all();
    true
}

/// Plays an acknowledgement in `lang` at once, on the live lane (it gives way to the answer and
/// to a barge-in). False when none is ready yet (they're loaded or rendered meanwhile, in the
/// background). Called on the UI thread: it only looks in memory.
pub fn ack(lang: &str, voice: &str, model: &str) -> bool {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    play_cached(acks(lang), &NEXT, lang, voice, model, false)
}

/// Plays a pre-cached wake-activation reply ("Hmm?" / "Yes, sir?" in English; "Hm?" / "Ja, Sir?"
/// in German) at once on the live lane. Returns `false` if not yet cached or TTS is unavailable
/// (warming the cache in the background) so callers can fall back to `crate::wake::cue()`.
pub fn wake_reply(lang: &str, voice: &str, model: &str) -> bool {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    play_cached(wake_reply_phrases(lang), &NEXT, lang, voice, model, true)
}

/// Gets the wake replies and acknowledgements ready ahead of a request (in the background), each
/// language's in its voice.
pub fn warm_acks_for(voice_en: &str, voice_de: &str, model: &str) {
    let langs = [("en", voice_en), ("de", voice_de)].map(|(lang, voice)| (lang.to_string(), voice_or_default(voice).to_string())).to_vec();
    warm_acks(ack_dir(), model_or_default(model).to_string(), langs);
}

struct WarmRequest {
    dir: std::path::PathBuf,
    model: String,
    langs: Vec<(String, String)>,
}

#[derive(Default)]
struct WarmState {
    running: bool,
    pending: Option<WarmRequest>,
}

/// Loads wake replies and acknowledgements into memory, rendering those not there yet (once at a
/// time; Fish's none without a key). With the local voice this also loads it, ahead of the first reply.
fn warm_acks(dir: std::path::PathBuf, model: String, langs: Vec<(String, String)>) {
    static STATE: Mutex<WarmState> = Mutex::new(WarmState { running: false, pending: None });
    {
        let Ok(mut state) = STATE.lock() else { return };
        state.pending = Some(WarmRequest { dir, model, langs });
        if state.running {
            return;
        }
        state.running = true;
    }
    std::thread::spawn(move || {
        struct Guard;
        impl Drop for Guard {
            fn drop(&mut self) {
                if let Ok(mut state) = STATE.lock() {
                    state.running = false;
                }
            }
        }
        let _guard = Guard;
        loop {
            let next = {
                let Ok(mut state) = STATE.lock() else { return };
                match state.pending.take() {
                    Some(req) => req,
                    None => {
                        state.running = false;
                        return;
                    }
                }
            };
            warm_acks_batch(&next.dir, &next.model, &next.langs);
        }
    });
}

fn warm_acks_batch(dir: &std::path::Path, model: &str, langs: &[(String, String)]) {
    // Pass 1: load every already-cached MP3 from disk across all languages first (fast, no
    // network) so cached clips are ready in memory immediately even if another language needs TTS.
    for (lang, voice, phrase) in langs.iter().flat_map(|(l, v)| cached_phrases(l).map(move |p| (l.as_str(), v.as_str(), p))) {
        if !matches!(local_voice::plan_for(lang, has_api_key()), Plan::Fish { .. }) {
            continue;
        }
        let path = ack_file(dir, voice, model, lang, phrase);
        if ack_clip(&path).is_some() {
            continue;
        }
        if let Ok(mp3) = std::fs::read(&path) {
            match decode_mp3(&mp3) {
                Ok((samples, rate)) => {
                    if let Ok(mut clips) = ack_clips().lock() {
                        clips.insert(path, (Arc::new(samples), rate));
                    }
                }
                // A broken file: rendered again in pass 2.
                Err(_) => {
                    let _ = std::fs::remove_file(&path);
                }
            }
        }
    }
    // Pass 2: synthesize anything still missing (never aborting other languages on one failure).
    let mut key = None;
    let mut fish_unavailable = false;
    for (lang, voice, phrase) in langs.iter().flat_map(|(l, v)| cached_phrases(l).map(move |p| (l.as_str(), v.as_str(), p))) {
        let plan = local_voice::plan_for(lang, has_api_key());
        if plan == Plan::Local {
            let path = local_ack(lang, phrase);
            if ack_clip(&path).is_none() {
                match local_voice::synthesize(lang, phrase) {
                    Ok((samples, rate)) => {
                        if let Ok(mut clips) = ack_clips().lock() {
                            clips.insert(path, (Arc::new(samples), rate));
                        }
                    }
                    Err(e) => eprintln!("voice: couldn't render an acknowledgement: {e}"),
                }
            }
            continue;
        }
        if plan == Plan::Silent || fish_unavailable {
            continue;
        }
        let path = ack_file(dir, voice, model, lang, phrase);
        if ack_clip(&path).is_some() {
            continue;
        }
        if key.is_none() {
            key = api_key();
        }
        let Some(k) = key.as_deref() else {
            fish_unavailable = true;
            continue;
        };
        let mp3 = match fish_tts(k, voice, model, phrase) {
            Ok(mp3) => {
                let _ = std::fs::create_dir_all(dir);
                let _ = write_atomic(&path, &mp3);
                mp3
            }
            Err(e) => {
                eprintln!("voice: couldn't render an acknowledgement: {e}");
                fish_unavailable = true;
                continue;
            }
        };
        match decode_mp3(&mp3) {
            Ok((samples, rate)) => {
                if let Ok(mut clips) = ack_clips().lock() {
                    clips.insert(path, (Arc::new(samples), rate));
                }
            }
            Err(_) => {
                let _ = std::fs::remove_file(&path);
            }
        }
    }
}

// ───────────────────────── the speaker ─────────────────────────

/// Whose a clip is: live voice's replies come first.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lane {
    Live,
    Update,
}

/// How long a spoken update may wait behind live replies before it's no news any more.
const STALE: Duration = Duration::from_secs(30);

/// Clips waiting to be played, in two lanes: live replies first, in the order they were said
/// (a piece has its place from the moment it's said, and is filled when its audio arrives);
/// spoken updates only when no live reply is queued or on its way, and not once stale. Each clip has
/// the barge-in mark (and live ones the epoch) it dies with: a dead piece never holds up the
/// pieces after it, even while its fetch still runs.
pub struct Queue<T> {
    live: VecDeque<Slot<T>>,
    updates: VecDeque<(T, u64, Instant)>,
    next_slot: u64,
}

struct Slot<T> {
    id: u64,
    mark: u64,
    epoch: u64,
    /// None while it's being fetched.
    clip: Option<T>,
    at: Instant,
}

/// A live piece that hasn't arrived in this long is given up (its fetch gave up already).
const SLOT_TIMEOUT: Duration = Duration::from_secs(20);

impl<T> Default for Queue<T> {
    fn default() -> Self {
        Self { live: VecDeque::new(), updates: VecDeque::new(), next_slot: 0 }
    }
}

impl<T> Queue<T> {
    /// A spoken update, ready to play.
    pub fn push_update(&mut self, clip: T, mark: u64, now: Instant) {
        self.updates.push_back((clip, mark, now));
    }

    /// A place for a live piece: [`fill`](Self::fill) it with the id.
    pub fn reserve(&mut self, mark: u64, epoch: u64, now: Instant) -> u64 {
        self.next_slot += 1;
        self.live.push_back(Slot { id: self.next_slot, mark, epoch, clip: None, at: now });
        self.next_slot
    }

    /// A live piece's audio arrived (`None`: it failed or went stale).
    pub fn fill(&mut self, id: u64, clip: Option<T>) {
        match clip {
            Some(clip) => {
                if let Some(slot) = self.live.iter_mut().find(|s| s.id == id) {
                    slot.clip = Some(clip);
                }
            }
            None => self.live.retain(|s| s.id != id),
        }
    }

    fn prune(&mut self, now: Instant, stale: &impl Fn(u64, u64) -> bool, stopped: &impl Fn(u64) -> bool) {
        self.live.retain(|s| !stale(s.mark, s.epoch) && (s.clip.is_some() || now.duration_since(s.at) < SLOT_TIMEOUT));
        self.updates.retain(|(_, m, at)| !stopped(*m) && now.duration_since(*at) < STALE);
    }

    /// The next clip to play. `live_open`: a live reply is still being written; `stale(mark,
    /// epoch)`: a live piece was cut off; `stopped(mark)`: the user talked over winfer since.
    pub fn next(&mut self, now: Instant, live_open: bool, stale: impl Fn(u64, u64) -> bool, stopped: impl Fn(u64) -> bool) -> Option<(Lane, T, u64)> {
        self.prune(now, &stale, &stopped);
        if let Some(front) = self.live.front() {
            // In order: the first piece still on its way holds up the rest (and the updates).
            front.clip.as_ref()?;
            let slot = self.live.pop_front()?;
            return Some((Lane::Live, slot.clip?, slot.mark));
        }
        if live_open {
            return None;
        }
        self.updates.pop_front().map(|(clip, mark, _)| (Lane::Update, clip, mark))
    }

    /// A live piece that isn't cut off is coming or queued.
    pub fn live_pending(&self, stale: impl Fn(u64, u64) -> bool) -> bool {
        self.live.iter().any(|s| !stale(s.mark, s.epoch))
    }

    /// A live piece is ready to play now (so a spoken update playing gives way).
    pub fn live_ready(&self, stale: impl Fn(u64, u64) -> bool) -> bool {
        self.live.iter().find(|s| !stale(s.mark, s.epoch)).is_some_and(|s| s.clip.is_some())
    }

    pub fn clear_live(&mut self) {
        self.live.clear();
    }
}

struct Clip {
    samples: Vec<f32>,
    rate: u32,
    /// Live clips: the [`LIVE_EPOCH`] they belong to.
    epoch: u64,
    /// Told when the clip is cut off while playing, dropped when it's over (a spoken update waits
    /// on it).
    done: Option<Sender<()>>,
    /// An instant acknowledgement or wake reply: it gives way once the answer is ready to play.
    ack: bool,
    /// A wake-activation reply ("Hmm?" / "Yes, sir?" / "Hm?" / "Ja, Sir?").
    wake_reply: bool,
    /// What a live clip says ([`saying`]).
    text: String,
}

struct Speaker {
    queue: Mutex<Queue<Clip>>,
    wake: Condvar,
}

impl Speaker {
    fn push_update(&self, clip: Clip, mark: u64) {
        if let Ok(mut q) = self.queue.lock() {
            q.push_update(clip, mark, Instant::now());
        }
        self.wake.notify_all();
    }
}

fn speaker() -> &'static Speaker {
    static SPEAKER: OnceLock<Speaker> = OnceLock::new();
    static THREAD: OnceLock<()> = OnceLock::new();
    let s = SPEAKER.get_or_init(|| Speaker { queue: Mutex::new(Queue::default()), wake: Condvar::new() });
    THREAD.get_or_init(|| {
        if let Err(e) = std::thread::Builder::new().name("winfer-speaker".into()).spawn(speak_loop) {
            eprintln!("spoken updates: couldn't start the speaker: {e}");
        }
    });
    s
}

/// What the output stream plays: the current clip, at the device's rate.
struct Current {
    samples: Arc<Vec<f32>>,
    pos: usize,
    mark: u64,
    meter: crate::playback::AudioMeter,
}

impl Current {
    fn new(rate: u32) -> Self {
        Self {
            samples: Arc::new(Vec::new()),
            pos: 0,
            mark: crate::playback::stops(),
            meter: crate::playback::AudioMeter::new(rate),
        }
    }
}

/// The default output, kept open while clips follow each other (no gap between a reply's pieces).
struct Output {
    _stream: cpal::Stream,
    current: Arc<Mutex<Current>>,
    rate: u32,
}

impl Output {
    fn open() -> Result<Self, String> {
        use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
        use cpal::{Sample, SampleFormat};
        let speaker = cpal::default_host().default_output_device().ok_or("no audio output")?;
        let config = speaker.default_output_config().map_err(|e| e.to_string())?;
        let (rate, channels) = (config.sample_rate().0, (config.channels() as usize).max(1));
        let current = Arc::new(Mutex::new(Current::new(rate)));
        let shared = current.clone();
        // The audio callback: a short lock, no allocation.
        let next = move |frames: &mut dyn FnMut(f32) -> bool| {
            let Ok(mut c) = shared.lock() else { return };
            if c.pos >= c.samples.len() || crate::playback::stopped_since(c.mark) {
                c.meter.reset();
                crate::playback::reset_level();
                crate::playback::hold_output_rms(0.0);
                while frames(0.0) {}
                return;
            }
            let mut played = false;
            loop {
                let s = if !crate::playback::stopped_since(c.mark) {
                    c.samples.get(c.pos).copied()
                } else {
                    None
                };
                let out = s.unwrap_or(0.0);
                if !frames(out) {
                    break;
                }
                if s.is_some() {
                    c.pos += 1;
                    played = true;
                }
                c.meter.feed_sample(out);
            }
            if played && !crate::playback::stopped_since(c.mark) {
                let levels = c.meter.commit_block();
                crate::playback::publish_levels(levels);
                crate::playback::hold_output_rms(c.meter.rms());
            } else {
                c.meter.reset();
                crate::playback::reset_level();
                crate::playback::hold_output_rms(0.0);
            }
        };
        let on_error = |e| eprintln!("spoken updates: audio output: {e}");
        let stream_config = config.config();
        let stream = match config.sample_format() {
            SampleFormat::F32 => speaker.build_output_stream(
                &stream_config,
                move |data: &mut [f32], _: &_| {
                    let mut frames = data.chunks_exact_mut(channels);
                    next(&mut |s| frames.next().map(|f| f.fill(s)).is_some());
                },
                on_error,
                None,
            ),
            SampleFormat::I16 => speaker.build_output_stream(
                &stream_config,
                move |data: &mut [i16], _: &_| {
                    let mut frames = data.chunks_exact_mut(channels);
                    next(&mut |s| frames.next().map(|f| f.fill(Sample::from_sample(s))).is_some());
                },
                on_error,
                None,
            ),
            other => return Err(format!("unsupported output format {other}")),
        }
        .map_err(|e| format!("couldn't open the speakers: {e}"))?;
        stream.play().map_err(|e| e.to_string())?;
        Ok(Self { _stream: stream, current, rate })
    }

    fn play(&self, samples: Vec<f32>, mark: u64) {
        if let Ok(mut c) = self.current.lock() {
            c.samples = Arc::new(samples);
            c.pos = 0;
            c.mark = mark;
        }
    }

    fn done(&self) -> bool {
        self.current.lock().map_or(true, |c| c.pos >= c.samples.len())
    }

    fn cut(&self) {
        if let Ok(mut c) = self.current.lock() {
            c.pos = c.samples.len();
            c.meter.reset();
        }
        crate::playback::reset_level();
    }
}

/// How long the output stays open with nothing to play (live voice may be fetching the next piece,
/// or the user is speaking their request right after a wake reply).
const KEEP_OPEN: Duration = Duration::from_secs(4);

/// Cold-start lead-in (ms) for a freshly opened output device so Bluetooth/HDMI/USB audio wakes
/// and unmutes before short clips begin.
#[cfg(target_os = "macos")]
fn output_cold_start_ms() -> u32 {
    unsafe extern "C" {
        fn wf_output_cold_start_ms() -> u32;
    }
    unsafe { wf_output_cold_start_ms() }
}

#[cfg(not(target_os = "macos"))]
fn output_cold_start_ms() -> u32 {
    120
}

/// Steady-state output pipeline latency (ms) so short wake replies finish playing out of the
/// hardware buffer before `WAKE_REPLY_PLAYING` / `audible` drop.
#[cfg(target_os = "macos")]
fn output_latency_ms() -> u32 {
    unsafe extern "C" {
        fn wf_output_latency_ms() -> u32;
    }
    unsafe { wf_output_latency_ms() }
}

#[cfg(not(target_os = "macos"))]
fn output_latency_ms() -> u32 {
    60
}

/// Amplitude of the inaudible cold-start wake-up carrier (`-68 dBFS`: ~13 LSBs in 16-bit PCM so
/// Bluetooth A2DP / HDMI / USB auto-mute circuits unmute, while 22 dB below `AudioMeter`'s `-46 dBFS`
/// noise floor so the Jarvis orb stays calm until speech starts).
const WAKEUP_CARRIER_AMP: f32 = 0.0004;
const WAKEUP_CARRIER_HZ: f32 = 80.0;

/// Prepends an inaudible wake-up lead-in (when opening a cold output stream) and appends trailing
/// silence (so hardware/Bluetooth output buffers finish draining before playback state clears).
fn prepare_playback_samples(samples: Vec<f32>, rate: u32, lead_in_ms: u32, tail_drain_ms: u32) -> Vec<f32> {
    if (lead_in_ms == 0 && tail_drain_ms == 0) || rate == 0 {
        return samples;
    }
    let lead_frames = (u64::from(rate) * u64::from(lead_in_ms) / 1000) as usize;
    let tail_frames = (u64::from(rate) * u64::from(tail_drain_ms) / 1000) as usize;
    let mut out = Vec::with_capacity(lead_frames + samples.len() + tail_frames);
    if lead_frames > 0 {
        let fade = ((u64::from(rate) * 10 / 1000) as usize).min(lead_frames / 2).max(1);
        let sr = rate as f32;
        for i in 0..lead_frames {
            let env = if i < fade {
                i as f32 / fade as f32
            } else if i + fade >= lead_frames {
                (lead_frames - 1 - i) as f32 / fade as f32
            } else {
                1.0
            };
            let phase = std::f32::consts::TAU * WAKEUP_CARRIER_HZ * i as f32 / sr;
            out.push(WAKEUP_CARRIER_AMP * env * phase.sin());
        }
    }
    out.extend_from_slice(&samples);
    out.resize(out.len() + tail_frames, 0.0);
    out
}

fn speak_loop() {
    let s = speaker();
    let mut output: Option<Output> = None;
    let mut idle_since = Instant::now();
    loop {
        let next = {
            let Ok(mut q) = s.queue.lock() else { return };
            loop {
                if let Some(n) = q.next(Instant::now(), LIVE_OPEN.load(Ordering::SeqCst), stale, crate::playback::stopped_since) {
                    // Still under the lock: `live_active` / `wake_reply_active` see it playing from here on.
                    LIVE_PLAYING.store(n.0 == Lane::Live, Ordering::SeqCst);
                    WAKE_REPLY_PLAYING.store(n.0 == Lane::Live && n.1.wake_reply, Ordering::SeqCst);
                    break Some(n);
                }
                if output.is_some() && idle_since.elapsed() > KEEP_OPEN && !live_coming_locked(&q) {
                    break None;
                }
                let Ok((guard, _)) = s.wake.wait_timeout(q, Duration::from_millis(100)) else { return };
                q = guard;
            }
        };
        let Some((lane, clip, mark)) = next else {
            // Nothing for a while: let the device go (its buffer has long played out).
            output = None;
            continue;
        };
        let fresh_output = output.is_none();
        if fresh_output {
            match Output::open() {
                Ok(o) => output = Some(o),
                Err(e) => {
                    eprintln!("spoken updates: {e}");
                    if clip.wake_reply {
                        wake_log(|| format!("output open failed: {e}"));
                    }
                    WAKE_REPLY_PLAYING.store(false, Ordering::SeqCst);
                    LIVE_PLAYING.store(false, Ordering::SeqCst);
                    continue;
                }
            }
        }
        let out = output.as_ref().unwrap();
        let lead_in_ms = if fresh_output { output_cold_start_ms() } else { 0 };
        let tail_drain_ms = if clip.wake_reply { output_latency_ms().clamp(80, 250) } else { 0 };
        let resampled = if clip.rate == out.rate { clip.samples } else { Resampler::new(clip.rate, out.rate).process(&clip.samples) };
        let samples = prepare_playback_samples(resampled, out.rate, lead_in_ms, tail_drain_ms);
        let secs = samples.len() as f64 / out.rate.max(1) as f64;
        let overlapping = crate::playback::is_playing();
        let audible = crate::playback::playing();
        out.play(samples, mark);
        if clip.wake_reply {
            wake_log(|| format!("play start (fresh_output={fresh_output}, lead_in={lead_in_ms}ms, tail={tail_drain_ms}ms, total={secs:.2}s, rate={})", out.rate));
        }
        trace(|| format!("playback start ({lane:?}, {secs:.1} s of audio{})", if overlapping { ", WHILE OTHER AUDIO PLAYS" } else { "" }));
        if lane == Lane::Live
            && let Ok(mut c) = CAPTION.lock()
        {
            c.start(&clip.text);
        }
        let started = Instant::now();
        let mut why = "";
        while !out.done() {
            if crate::playback::stopped_since(mark) {
                why = " (stopped: barge-in)";
            } else if lane == Lane::Live && clip.epoch != LIVE_EPOCH.load(Ordering::SeqCst) {
                why = " (stopped: live voice ended)";
            } else if clip.ack && s.queue.lock().is_ok_and(|q| q.live_ready(stale)) {
                why = " (stopped: the answer is here)";
            } else if lane == Lane::Update && s.queue.lock().is_ok_and(|q| q.live_ready(stale)) {
                // A live reply is an answer to the user: it doesn't wait for an update.
                why = " (stopped: a live reply)";
            } else if started.elapsed() > Duration::from_secs_f64(secs + 3.0) {
                why = STALLED;
            }
            if !why.is_empty() {
                if let Some(done) = &clip.done {
                    let _ = done.send(());
                }
                out.cut();
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        // A stalled device is let go: the next clip opens the current default output.
        if why == STALLED {
            output = None;
        }
        // Drop `audible` BEFORE clearing `WAKE_REPLY_PLAYING` so `is_playing() && !wake_reply_active()`
        // is never transiently true at the end of a wake reply.
        drop(audible);
        WAKE_REPLY_PLAYING.store(false, Ordering::SeqCst);
        LIVE_PLAYING.store(false, Ordering::SeqCst);
        drop(clip.done);
        let more = why.is_empty() && (LIVE_OPEN.load(Ordering::SeqCst) || s.queue.lock().is_ok_and(|q| q.live_pending(stale)));
        // An acknowledgement giving way to the answer is replaced by its first sentence.
        if let Ok(mut c) = CAPTION.lock() {
            c.ended(more);
        }
        idle_since = Instant::now();
        if clip.wake_reply {
            wake_log(|| format!("play end (elapsed={}ms{why})", started.elapsed().as_millis()));
        }
        trace(|| format!("playback end{why}"));
    }
}

const STALLED: &str = " (stopped: the device stalled)";

fn live_coming_locked(q: &Queue<Clip>) -> bool {
    LIVE_OPEN.load(Ordering::SeqCst) || q.live_pending(stale)
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_caption_follows_the_pieces_as_they_are_said() {
        let mut sentences = super::Sentences::default();
        let mut pieces = sentences.push("Your **Mac** is a MacBook Pro. It has 36 GB of memory. ");
        pieces.extend(sentences.finish());
        let pieces: Vec<String> = pieces.iter().map(|p| super::speakable(p)).collect();
        assert_eq!(pieces, ["Your Mac is a MacBook Pro.", "It has 36 GB of memory."]);
        let mut caption = super::Caption(None);
        caption.start(&pieces[0]);
        assert_eq!(caption.0.as_deref(), Some("Your Mac is a MacBook Pro."));
        // The next sentence is still being fetched: the last one stays.
        caption.ended(true);
        assert_eq!(caption.0.as_deref(), Some("Your Mac is a MacBook Pro."));
        caption.start(&pieces[1]);
        assert_eq!(caption.0.as_deref(), Some("It has 36 GB of memory."));
        caption.ended(false);
        assert_eq!(caption.0, None);
    }

    use super::*;

    #[test]
    fn calendar_titles_are_said_without_a_model() {
        let event = Event { kind: Kind::Calendar, source: "c".into(), agent: None, pane: None, task: None, detail: Some("in 10 Minuten, Planung".into()) };
        // A configured writer isn't asked: there's nothing else in the batch.
        let config = Config { llm: vec!["claude".into()], lang: "de", ..Default::default() };
        assert_eq!(words(&[event.clone()], &config), ("Termin: in 10 Minuten, Planung.".to_string(), "template".to_string()));
        let teams = Event { kind: Kind::Teams, detail: Some("Nachricht von Ada".into()), ..event };
        assert_eq!(words(&[teams], &config), ("Teams: Nachricht von Ada.".to_string(), "template".to_string()));
    }

    fn pane(kind: Kind, source: &str, n: usize) -> Event {
        Event { kind, source: source.into(), agent: Some("Claude Code".into()), pane: Some(n), task: None, detail: Some("raw agent text /src/main.rs".into()) }
    }

    fn task(kind: Kind, number: u32) -> Event {
        Event { kind, source: format!("task-{number}"), agent: None, pane: None, task: Some(format!("Task {number}")), detail: None }
    }

    #[test]
    fn acknowledgements_are_written_whole_and_played_from_memory() {
        let dir = std::env::temp_dir().join(format!("winfer-acks-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = ack_file(&dir, "voice", "s1", "en", "On it.");
        write_atomic(&path, b"mp3 bytes").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"mp3 bytes");
        write_atomic(&path, b"newer").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"newer");
        let left: Vec<_> = std::fs::read_dir(&dir).unwrap().filter_map(Result::ok).map(|e| e.file_name()).collect();
        assert_eq!(left.len(), 1, "no temporary file left: {left:?}");
        // On disk but not loaded: the UI thread doesn't read or decode it, it isn't ready yet.
        assert!(ack_clip(&path).is_none());
        ack_clips().lock().unwrap().insert(path.clone(), (Arc::new(vec![0.0; 4]), 24_000));
        assert_eq!(ack_clip(&path).map(|(s, r)| (s.len(), r)), Some((4, 24_000)));
        ack_clips().lock().unwrap().remove(&path);
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn pieces(deltas: &[&str]) -> Vec<String> {
        let mut s = Sentences::default();
        let mut out: Vec<String> = deltas.iter().flat_map(|d| s.push(d)).collect();
        out.extend(s.finish());
        out
    }

    #[test]
    fn replies_are_spoken_sentence_by_sentence_the_first_early() {
        // The first piece ends at a clause break once long enough; later ones at sentence ends.
        assert_eq!(
            pieces(&["Two agents are running right now, ", "one is building the app. The other ", "waits for you! Want me", " to open it?"]),
            ["Two agents are running right now,", "one is building the app.", "The other waits for you!", "Want me to open it?"]
        );
        // A short first sentence goes at once; versions, abbreviations and numbers don't split.
        assert_eq!(pieces(&["Sure! Version 3.5 is out, e.g. for Dr. Smith on the 3. of May. Done."]), ["Sure!", "Version 3.5 is out, e.g. for Dr. Smith on the 3. of May.", "Done."]);
        // Lines end pieces; a long run without an end is split at a space.
        assert_eq!(pieces(&["First line\nsecond"]), ["First line", "second"]);
        let long = "word ".repeat(80);
        let split = pieces(&[&long]);
        assert!(split.len() >= 2 && split.iter().all(|p| p.chars().count() <= MAX_PIECE));
        // Nothing is lost or made up.
        assert_eq!(pieces(&["  "]), Vec::<String>::new());
    }

    #[test]
    fn a_piece_is_speakable() {
        assert_eq!(speakable("Two agents are running right now,"), "Two agents are running right now,");
        assert_eq!(speakable("**Done**: see `main.rs`."), "Done: see main.");
    }

    #[test]
    fn live_replies_come_before_spoken_updates() {
        let now = Instant::now();
        let fresh = |_, _| false;
        let never = |_| false;
        let mut q = Queue::default();
        q.push_update("update", 0, now);
        let (r1, r2) = (q.reserve(0, 0, now), q.reserve(0, 0, now));
        // The second piece's audio comes back first: it still plays second.
        q.fill(r2, Some("reply 2"));
        assert!(q.next(now, false, fresh, never).is_none(), "waits for the first piece, and so does the update");
        q.fill(r1, Some("reply 1"));
        assert_eq!(q.next(now, false, fresh, never).map(|n| n.1), Some("reply 1"));
        assert_eq!(q.next(now, false, fresh, never).map(|n| n.1), Some("reply 2"));
        // While a reply is still being written, the update waits.
        assert!(q.next(now, true, fresh, never).is_none());
        assert_eq!(q.next(now, false, fresh, never).map(|n| (n.0, n.1)), Some((Lane::Update, "update")));
        // An update that waited too long is no news any more.
        q.push_update("old", 0, now);
        assert!(q.next(now + STALE, false, fresh, never).is_none());
        // A failed piece doesn't hold up the next one.
        let (a, b) = (q.reserve(0, 0, now), q.reserve(0, 0, now));
        q.fill(b, Some("after a failure"));
        q.fill(a, None);
        assert_eq!(q.next(now, false, fresh, never).map(|n| n.1), Some("after a failure"));
        // Nor does one that never comes back.
        let (_lost, c) = (q.reserve(0, 0, now), q.reserve(0, 0, now));
        q.fill(c, Some("after a lost one"));
        assert_eq!(q.next(now + SLOT_TIMEOUT, false, fresh, never).map(|n| n.1), Some("after a lost one"));
    }

    #[test]
    fn a_cut_off_reply_never_holds_up_the_next() {
        let now = Instant::now();
        let mut q = Queue::default();
        // Reply 1 (mark 1) is still fetching when the user talks over it; reply 2 (mark 2) is ready.
        let _hung = q.reserve(1, 0, now);
        let next = q.reserve(2, 0, now);
        q.fill(next, Some("reply 2"));
        let stale = |mark, _| mark == 1;
        assert!(q.live_pending(stale) && q.live_ready(stale));
        assert_eq!(q.next(now, false, stale, |m| m == 1).map(|n| n.1), Some("reply 2"));
        // Nothing of it counts as coming any more (the HUD and the idle timer don't wait for it).
        let _hung = q.reserve(1, 0, now);
        assert!(!q.live_pending(stale) && !q.live_ready(stale));
        // An ended session (older epoch) likewise; and a spoken update isn't cut for a dead piece.
        let old = q.reserve(3, 0, now);
        q.fill(old, Some("old session"));
        let ended = |_, epoch| epoch == 0;
        assert!(!q.live_ready(ended));
        q.push_update("update", 3, now);
        assert_eq!(q.next(now, false, ended, |_| false).map(|n| n.1), Some("update"));
        q.reserve(4, 1, now);
        q.clear_live();
        assert!(!q.live_pending(|_, _| false));
    }

    #[test]
    fn sentences_end_where_a_new_one_begins() {
        assert_eq!(pieces(&["Claude finished in pane 2. Codex needs input in pane 3."]), ["Claude finished in pane 2.", "Codex needs input in pane 3."]);
        assert_eq!(pieces(&["Version 3.5 is out. Want me to merge?"]), ["Version 3.5 is out.", "Want me to merge?"]);
        assert_eq!(pieces(&["Ich habe es am 3. Mai gebaut. Passt das?"]), ["Ich habe es am 3. Mai gebaut.", "Passt das?"]);
        assert_eq!(pieces(&["Ask Dr. Smith about it, e.g. tomorrow. Or not!"]), ["Ask Dr. Smith about it,", "e.g. tomorrow.", "Or not!"]);
        // A full stop at the end of a delta waits for the next word before it decides.
        let mut s = Sentences::default();
        assert!(s.push("We finished the build in pane 2. ").is_empty());
        assert_eq!(s.push("Codex is next"), ["We finished the build in pane 2."]);
    }

    #[test]
    fn spoken_pieces_keep_numbers_abbreviations_and_word_pairs() {
        assert_eq!(speakable("Version 3.5 is out, e.g. for Dr. Smith on the 3. of May."), "Version 3.5 is out, e.g. for Dr. Smith on the 3. of May.");
        assert_eq!(speakable("Check 1.2, 1.3, and 1.4 now."), "Check 1.2, 1.3, and 1.4 now.");
        assert_eq!(speakable("It runs at 9 a.m. in the U.S., yes/no?"), "It runs at 9 a.m. in the U.S., yes/no?");
        assert_eq!(speakable("42."), "42.");
        assert_eq!(speakable("9:30."), "9:30.");
        assert_eq!(speakable("100%"), "100%");
        // Still no code, paths or ids.
        assert_eq!(speakable("See `cargo test` in src/main.rs, commit a1b2c3d4."), "See cargo test in, commit.");
    }

    #[test]
    fn only_the_current_session_may_end_its_reply() {
        let old = live_session();
        let new = live_session();
        live_hold_for(new, true);
        live_hold_for(old, false);
        assert!(LIVE_OPEN.load(Ordering::SeqCst), "an old session can't end the new one's reply");
        live_hold_for(new, false);
        assert!(!LIVE_OPEN.load(Ordering::SeqCst));
    }

    #[test]
    fn only_settled_important_pane_events_are_spoken() {
        assert_eq!(Kind::of_pane("finished"), Some(Kind::Finished));
        assert_eq!(Kind::of_pane("needs input"), Some(Kind::NeedsInput));
        assert_eq!(Kind::of_pane("hit an error"), Some(Kind::Failed));
        assert_eq!(Kind::of_pane("working"), None);
        assert_eq!(Kind::of_pane(""), None);
        // Reminders delivered to Home are important; other Home events aren't spoken from there.
        assert_eq!(Kind::of_home_event("[winfer] Reminder: call the dentist"), Some(Kind::Reminder));
        assert_eq!(Kind::of_home_event("  [winfer] Reminder: Build prüfen"), Some(Kind::Reminder));
        assert_eq!(Kind::of_home_event("[winfer] Task 4's agent finished."), None);
        assert_eq!(Kind::of_home_event("Reminder: not from winfer"), None);
        assert_eq!(Kind::of_home_event("[winfer] reminder: wrong case"), None);
    }

    #[test]
    fn fired_reminders_are_always_spoken() {
        // Whatever winfer's scheduler sends, also after other events in a batch.
        let batch = format!("[winfer] Task 3 finished.\n{PREFIX} tea\n{PREFIX} call Ann (missed while winfer was closed, was due today at 09:00)");
        assert_eq!(Kind::of_home_event(&batch), Some(Kind::Reminder));
        assert_eq!(reminders_in(&batch).collect::<Vec<_>>(), ["tea", "call Ann (missed while winfer was closed, was due today at 09:00)"]);

        let reminder = |about: &str| Event { kind: Kind::Reminder, source: about.into(), agent: None, pane: None, task: None, detail: Some(about.into()) };
        // The same one again soon after (it recurs) is said again.
        let (mut c, start) = (Coalescer::default(), Instant::now());
        assert!(c.push(reminder("drink water"), start));
        assert!(c.take(start + MAX_WAIT).is_some());
        assert!(c.push(reminder("drink water"), start + Duration::from_secs(60)));
        // In a crowd it's neither cut off nor folded into the count.
        for n in 0..MAX_BATCH {
            c.push(pane(Kind::Finished, &format!("p-{n}"), n), start + Duration::from_secs(61));
        }
        let batch = c.take(start + Duration::from_secs(90)).unwrap();
        let said = template(&batch, "en");
        assert!(said.starts_with("Reminder: drink water. "), "{said}");
        assert!(said.ends_with("7 updates are in."), "{said}");
    }

    #[test]
    fn a_burst_becomes_one_batch_after_the_quiet() {
        let t0 = Instant::now();
        let mut q = Coalescer::default();
        assert_eq!(q.wait(t0), None);
        assert!(q.push(pane(Kind::Finished, "p1", 1), t0));
        assert!(q.push(pane(Kind::NeedsInput, "p2", 2), t0 + Duration::from_secs(2)));
        // Still within the quiet window of the last event.
        assert!(q.take(t0 + Duration::from_secs(5)).is_none());
        assert_eq!(q.wait(t0 + Duration::from_secs(5)), Some(Duration::from_secs(1)));
        let batch = q.take(t0 + Duration::from_secs(6)).unwrap();
        assert_eq!(batch.len(), 2);
        // Needing the user comes first.
        assert_eq!(batch[0].kind, Kind::NeedsInput);
        assert_eq!(q.wait(t0 + Duration::from_secs(6)), None);
    }

    #[test]
    fn a_steady_stream_is_still_spoken_after_the_max_wait() {
        let t0 = Instant::now();
        let mut q = Coalescer::default();
        // One every three seconds: the quiet never comes.
        for i in 0..4u64 {
            q.push(pane(Kind::Finished, &format!("p{i}"), i as usize), t0 + Duration::from_secs(i * 3));
        }
        assert!(q.take(t0 + Duration::from_secs(11)).is_none());
        assert_eq!(q.take(t0 + MAX_WAIT).unwrap().len(), 4);
    }

    #[test]
    fn repeats_and_superseded_events_are_dropped() {
        let t0 = Instant::now();
        let mut q = Coalescer::default();
        q.push(pane(Kind::NeedsInput, "p1", 1), t0);
        assert!(!q.push(pane(Kind::NeedsInput, "p1", 1), t0));
        // It answered and finished: only the newer status is said.
        q.push(pane(Kind::Finished, "p1", 1), t0 + Duration::from_secs(1));
        // A task's report and its stage are told together.
        q.push(task(Kind::TaskReport, 4), t0 + Duration::from_secs(1));
        q.push(task(Kind::TaskReady, 4), t0 + Duration::from_secs(1));
        let batch = q.take(t0 + Duration::from_secs(10)).unwrap();
        let kinds: Vec<Kind> = batch.iter().map(|e| e.kind).collect();
        assert_eq!(kinds, [Kind::Finished, Kind::TaskReport, Kind::TaskReady]);
        // Said a moment ago: not again.
        assert!(!q.push(pane(Kind::Finished, "p1", 1), t0 + Duration::from_secs(20)));
        assert!(q.push(pane(Kind::Finished, "p1", 1), t0 + Duration::from_secs(10) + REPEAT));
        q.clear();
        assert_eq!(q.wait(t0), None);
    }

    #[test]
    fn inline_code_that_reads_as_words_is_said() {
        for (written, said) in [
            ("`ask_user` ohne Rückfrage", "ask user ohne Rückfrage"),
            ("Das soll auf `main` laufen.", "Das soll auf main laufen."),
            ("Call `answer_agent`, `Sir`.", "Call answer agent, Sir."),
            ("Run `cargo test` on `main`.", "Run cargo test on main."),
            ("Das `ask_user`-Tool fragt nach.", "Das ask user-Tool fragt nach."),
            ("The fix is in `native/src/voice_ui.rs:42`.", "The fix is in voice ui."),
        ] {
            assert_eq!(speakable(written), said);
        }
        assert_eq!(sanitize("`ask_user` ohne Rückfrage auf `main`."), "ask user ohne Rückfrage auf main.");
        for unreadable in ["https://example.com/x", "a1b2c3d4", "rev-4f2a9c", "cargo test -p winfer-app", "a && b", "x = 1", "foo.bar()", "Vec<String>", "--force"] {
            assert_eq!(speakable(&format!("Use `{unreadable}` now.")), "Use now.", "{unreadable}");
        }
    }

    #[test]
    fn code_arriving_in_pieces_stays_whole() {
        let say = |deltas: &[&str]| {
            let mut s = Sentences::default();
            let mut out: Vec<String> = deltas.iter().flat_map(|d| s.push(d)).collect();
            out.extend(s.finish());
            out.iter().map(|p| speakable(p)).filter(|p| !p.is_empty()).collect::<Vec<_>>()
        };
        assert_eq!(say(&["Ich frage mit `ask", "_user` nach. Dann läuft es auf `", "main", "` weiter."]), ["Ich frage mit ask user nach.", "Dann läuft es auf main weiter."]);
        assert_eq!(say(&["The message says `done. Next` here."]), ["The message says here."]);
        assert_eq!(say(&["Here it is:\n``", "`rust\nlet x = 1;\n", "// Done. Really.\n```\nThat's all."]), ["Here it is:", "That's all."]);
    }

    #[test]
    fn sanitize_strips_markdown_code_paths_and_ids() {
        assert_eq!(sanitize("**Task 4** is merged and pushed. I'm keeping an eye on the build."), "Task 4 is merged and pushed. I'm keeping an eye on the build.");
        assert_eq!(sanitize("Fixed `parse()` in src/ui/home.rs on branch task/fix-login (a1b2c3d4)."), "Fixed in on branch.");
        assert_eq!(sanitize("Fixed `src/ui/home.rs` on `task/fix-login` with `ask_user`."), "Fixed on with ask user.");
        assert_eq!(sanitize("See [the PR](https://github.com/x/y/pull/3) or https://example.com now"), "See the PR or now.");
        assert_eq!(sanitize("# Done\n- one\n- two\n```rust\nfn main() {}\n```\nAll good"), "Done one two All good.");
        assert_eq!(sanitize("One. Two! Three? Four."), "One. Two! Three?");
        assert_eq!(sanitize("main.rs rev-4f2a9c"), "");
        assert_eq!(sanitize("`code` only"), "code only.");
        assert_eq!(sanitize("   "), "");
        assert!(sanitize(&"word ".repeat(200)).chars().count() <= 321);
        // German umlauts and ordinary numbers stay.
        assert_eq!(sanitize("Aufgabe 4 ist fertig, die Tests laufen grün."), "Aufgabe 4 ist fertig, die Tests laufen grün.");
    }

    #[test]
    fn templates_never_read_raw_text() {
        let one = template(&[pane(Kind::NeedsInput, "p1", 2)], "en");
        assert_eq!(one, "Claude Code in pane 2 needs your input.");
        assert!(!one.contains("main.rs"));
        assert_eq!(template(&[task(Kind::TaskReady, 4)], "de"), "Task 4 ist fertig.");
        // The report is covered by the stage.
        assert_eq!(template(&[task(Kind::TaskReport, 4), task(Kind::TaskReady, 4)], "en"), "Task 4 is ready.");
        let many: Vec<Event> = (1..=5).map(|i| pane(if i == 1 { Kind::NeedsInput } else { Kind::Finished }, &format!("p{i}"), i)).collect();
        assert_eq!(template(&many, "en"), "5 updates are in, and one of them needs you.");
        assert_eq!(template(&many, "de"), "Es gibt 5 neue Updates, und eins braucht Sie.");
        let reminder = |d: &str| Event { kind: Kind::Reminder, source: "r".into(), agent: None, pane: None, task: None, detail: Some(d.into()) };
        assert_eq!(template(&[reminder("Check the build of src/main.rs at 5.")], "en"), "Reminder: Check the build of at 5.");
        assert_eq!(template(&[reminder("`x()`")], "de"), "Sie haben eine Erinnerung.");
    }

    #[test]
    fn prompt_lists_facts_and_the_language() {
        let p = prompt(&[pane(Kind::Failed, "p1", 3)], "de");
        assert!(p.starts_with("Language: German\n"));
        assert!(p.contains("an agent stopped with an error; agent: Claude Code; pane 3; context (don't quote): raw agent text"));
    }

    #[test]
    fn language_follows_the_users_words() {
        assert_eq!(language(["Mach bitte die Tests grün und push das"]), "de");
        assert_eq!(language(["Please make the tests pass and push"]), "en");
        assert_eq!(language(["Prüfe den Build"]), "de");
    }

    #[test]
    fn each_language_gets_its_voice_or_the_default() {
        let all = Voices::from_settings(Some(&serde_json::json!({"fishVoice": "d", "fishVoiceEn": " e ", "fishVoiceDe": "g"})));
        assert_eq!((all.for_language("en"), all.for_language("de")), ("e", "g"));
        let german = Voices::from_settings(Some(&serde_json::json!({"fishVoice": "d", "fishVoiceEn": null, "fishVoiceDe": "g"})));
        assert_eq!((german.for_language("en"), german.for_language("de")), ("d", "g"));
        let default = Voices::from_settings(Some(&serde_json::json!({"fishVoice": "d", "fishVoiceDe": "  "})));
        assert_eq!((default.for_language("en"), default.for_language("de")), ("d", "d"));
        assert_eq!(Voices::from_settings(None).for_language("de"), "");
    }

    #[test]
    fn a_telling_text_picks_its_language_else_the_request_does() {
        let (de, en) = ("Mach bitte die Tests grün", "Please run the tests");
        assert_eq!(language_of("The build is green.", Some(de)), "en");
        assert_eq!(language_of("Der Build ist grün.", Some(en)), "de");
        assert_eq!(language_of("Okay.", Some(de)), "de");
        assert_eq!(language_of("Okay.", Some(en)), "en");
    }

    /// The ignored tests below call Fish Audio with a key from the environment (only here):
    /// `FISHAUDIO_API_KEY=… cargo test -p winfer-app fish_live -- --ignored --nocapture`
    fn env_key() -> String {
        let key = std::env::var("FISHAUDIO_API_KEY").expect("set FISHAUDIO_API_KEY");
        set_api_key(Some(key.clone())).unwrap();
        key
    }

    #[test]
    fn the_key_lives_in_the_keychain_only_and_changes_at_once() {
        let _one = KEY_LOCK.lock();
        set_api_key(None).unwrap();
        // The environment (and winfer's secrets) don't count.
        unsafe { std::env::set_var("FISHAUDIO_API_KEY", "from-the-environment") };
        assert_eq!(api_key(), None);
        unsafe { std::env::remove_var("FISHAUDIO_API_KEY") };
        // Cached as missing, yet a save is seen at once (not after the 30 s), and so is a removal.
        set_api_key(Some("  fish-key  ".into())).unwrap();
        assert_eq!(api_key().as_deref(), Some("fish-key"));
        assert!(has_api_key());
        set_api_key(Some(" ".into())).unwrap();
        assert!(!has_api_key());
        assert_eq!(key_store::get(KEY_SERVICE, KEY_NAME), Err("not found".into()));
    }

    /// Spoken updates and Home's voice are the same character; each keeps its working rules.
    #[test]
    fn both_voices_are_jarvis_and_keep_their_rules() {
        let home = include_str!("../assets/conductor-role.txt");
        for role in [ROLE, home] {
            assert!(role.contains("JARVIS") && role.to_lowercase().contains("\"sir\"") && role.contains("Sie"), "{role}");
            assert!(role.contains("Aufgabe 4 ist gemergt, Sir."));
        }
        for rule in ["User (via voice)", "Never joke about real trouble", "no markdown, lists, links", "reply exactly [silent]", "Never [silent] for a reminder", "confirmed: true", "1–3 short lines of markdown"] {
            assert!(home.contains(rule), "Home's role lost: {rule}");
        }
        for rule in ["no questions back", "ids, hashes", "Put what needs the user first"] {
            assert!(ROLE.contains(rule), "spoken role lost: {rule}");
        }
    }

    /// Prints what the prompts make real models say (no keychain: winfer's LLM providers, as
    /// spoken updates use them). `cargo test -p winfer-app jarvis_samples -- --ignored --nocapture`
    #[test]
    #[ignore = "calls real models"]
    fn jarvis_samples() {
        let providers: Vec<String> = std::env::var("WINFER_SAMPLE_LLM").unwrap_or_else(|_| "chatgpt,claude".into()).split(',').map(str::to_string).collect();
        let ev = |kind, task: Option<&str>, agent: Option<&str>, pane: Option<usize>, detail: Option<&str>| Event { kind, source: "t".into(), task: task.map(Into::into), agent: agent.map(Into::into), pane, detail: detail.map(Into::into) };
        let batches: Vec<(&str, Vec<Event>)> = vec![
            ("en", vec![ev(Kind::TaskMerged, Some("Task 4"), None, None, Some("merged after three attempts; the first two failed review"))]),
            ("en", vec![ev(Kind::Failed, None, Some("Codex"), Some(2), Some("cargo build failed again, same linker error as an hour ago"))]),
            ("en", vec![ev(Kind::NeedsInput, None, Some("Claude Code"), Some(3), Some("Would you like me to proceed with deleting the old migration files? (y/n)"))]),
            ("de", vec![ev(Kind::TaskMerged, Some("Task 7"), None, None, Some("nach drei Anläufen gemergt"))]),
        ];
        for (lang, batch) in batches {
            let config = Config { llm: providers.clone(), lang: if lang == "de" { "de" } else { "en" }, ..Default::default() };
            match rewrite(&batch, &config) {
                Ok((text, by)) => println!("SPOKEN [{lang}, {by}]: {text}"),
                Err(e) => println!("SPOKEN [{lang}] failed: {e}"),
            }
        }
        let live = include_str!("../assets/conductor-role.txt");
        for user in ["User (via voice): did the nightly build pass? (It failed again in the integration tests, the second time today; Task 4 was merged an hour ago after three attempts.)", "User (via voice): Wartet Claude in Pane 3 noch auf mich? (Pane 3, Claude Code, fragt: \"Would you like me to proceed with deleting the old migration files? (y/n)\")"] {
            for p in &providers {
                let req = serde_json::from_value(json!({ "provider": p, "model": "", "system": live, "user": user, "fast": true })).unwrap();
                match tauri::async_runtime::block_on(winfer_backend::llm::llm_compose(req)) {
                    Ok(t) => {
                        println!("LIVE [{p}]: {}", t.trim());
                        break;
                    }
                    Err(e) => println!("LIVE [{p}] failed: {}", e.lines().next().unwrap_or_default()),
                }
            }
        }
    }

    #[test]
    fn acknowledgements_are_kept_per_voice_model_and_language() {
        let dir = std::path::Path::new("/tmp/acks");
        let a = ack_file(dir, DEFAULT_VOICE, FISH_MODEL, "en", "On it.");
        assert_eq!(a, ack_file(dir, DEFAULT_VOICE, FISH_MODEL, "en", "On it."));
        assert_ne!(a, ack_file(dir, "other", FISH_MODEL, "en", "On it."));
        assert_ne!(a, ack_file(dir, DEFAULT_VOICE, "s1", "en", "On it."));
        assert!(ack_file(dir, DEFAULT_VOICE, FISH_MODEL, "de", "Bin dran.")
            .file_name()
            .unwrap()
            .to_string_lossy()
            .starts_with("de-"));
        assert!(acks("de").iter().chain(acks("en")).all(|a| !a.to_lowercase().contains("sir")));
        assert!(acks("en").iter().all(|a| speakable(a) == *a));
    }

    #[test]
    fn wake_reply_phrases_and_cycling_en_and_de() {
        assert_eq!(wake_reply_phrases("en"), &["Hmm?", "Yes, sir?"]);
        assert_eq!(wake_reply_phrases("de"), &["Hm?", "Ja, Sir?"]);
        assert_eq!(all_wake_reply_phrases(), &["Hmm?", "Yes, sir?", "Hm?", "Ja, Sir?"]);
        assert!(all_wake_reply_phrases().iter().all(|p| speakable(p) == *p));
        // Warming warms wake replies alongside (and before) acks for both languages.
        let warmed_en: Vec<&str> = cached_phrases("en").collect();
        let warmed_de: Vec<&str> = cached_phrases("de").collect();
        assert!(warmed_en.starts_with(&["Hmm?", "Yes, sir?"]));
        assert!(warmed_en.contains(&"On it."));
        assert!(warmed_de.starts_with(&["Hm?", "Ja, Sir?"]));
        assert!(warmed_de.contains(&"Bin dran."));

        let dir = std::env::temp_dir().join(format!("winfer-wake-replies-{}", std::process::id()));
        let voice = "wake-test-voice";
        let model = "wake-test-model";
        // Uncached or Silent returns None / false so callers fall back to wake::cue().
        let counter = AtomicU64::new(0);
        let (sel, needs_warm) = select_cached_clip(wake_reply_phrases("en"), &counter, Plan::Fish { or_local: false }, &dir, "en", voice, model);
        assert!(sel.is_none() && needs_warm);
        let (sel, needs_warm) = select_cached_clip(wake_reply_phrases("en"), &counter, Plan::Silent, &dir, "en", voice, model);
        assert!(sel.is_none() && !needs_warm);

        // Populate memory cache for EN and DE and verify clean cycling between phrases.
        let mut inserted = Vec::new();
        for (lang, phrases) in [("en", wake_reply_phrases("en")), ("de", wake_reply_phrases("de"))] {
            for &phrase in phrases {
                let path = ack_file(&dir, voice, model, lang, phrase);
                ack_clips().lock().unwrap().insert(path.clone(), (Arc::new(vec![0.1; 8]), 24_000));
                inserted.push(path);
            }
        }
        let en_counter = AtomicU64::new(0);
        let en_seq: Vec<&str> = (0..4)
            .map(|_| select_cached_clip(wake_reply_phrases("en"), &en_counter, Plan::Fish { or_local: false }, &dir, "en", voice, model).0.unwrap().0)
            .collect();
        assert_eq!(en_seq, ["Hmm?", "Yes, sir?", "Hmm?", "Yes, sir?"]);

        let de_counter = AtomicU64::new(0);
        let de_seq: Vec<&str> = (0..4)
            .map(|_| select_cached_clip(wake_reply_phrases("de"), &de_counter, Plan::Fish { or_local: false }, &dir, "de", voice, model).0.unwrap().0)
            .collect();
        assert_eq!(de_seq, ["Hm?", "Ja, Sir?", "Hm?", "Ja, Sir?"]);

        for path in inserted {
            ack_clips().lock().unwrap().remove(&path);
        }
    }

    #[test]
    fn wake_language_resolution_checks_setting_recent_turn_phrase_and_fallback() {
        // Explicit speech language setting wins over everything.
        assert_eq!(resolve_wake_language_with_fallback("de-DE", Some("Please run the tests"), Some("All tests passed."), "Hey Jarvis", "en"), "de");
        assert_eq!(resolve_wake_language_with_fallback("en-US", Some("Mach bitte die Tests grün"), Some("Alle Tests sind grün."), "Hallo Jarvis", "de"), "en");
        assert_eq!(resolve_wake_language_with_fallback("de", None, None, "Hey Jarvis", "en"), "de");
        assert_eq!(resolve_wake_language_with_fallback("en", None, None, "Hey Jarvis", "de"), "en");

        // In auto/system/empty, recent spoken turn (`asked`, then `answered`) decides.
        assert_eq!(resolve_wake_language_with_fallback("auto", Some("Mach bitte die Tests grün"), None, "Hey Jarvis", "en"), "de");
        assert_eq!(resolve_wake_language_with_fallback("auto", Some("Please check the build"), None, "Hey Jarvis", "de"), "en");
        // Neutral `asked` falls back to `answered`.
        assert_eq!(resolve_wake_language_with_fallback("auto", Some("Status?"), Some("Alle Tests sind grün, Sir."), "Hey Jarvis", "en"), "de");
        assert_eq!(resolve_wake_language_with_fallback("auto", Some("Status?"), Some("The build is green, sir."), "Hey Jarvis", "de"), "en");

        // Custom wake-phrase hints work when no explicit setting or recent turn tells; "Hey Jarvis" stays neutral.
        assert_eq!(resolve_wake_language_with_fallback("auto", None, None, "Hallo Jarvis", "en"), "de");
        assert_eq!(resolve_wake_language_with_fallback("auto", None, None, "Moin Jarvis", "en"), "de");
        assert_eq!(resolve_wake_language_with_fallback("auto", None, None, "Hello Jarvis", "de"), "en");
        assert_eq!(resolve_wake_language_with_fallback("auto", None, None, "Hey Jarvis", "de"), "de");
        assert_eq!(resolve_wake_language_with_fallback("auto", None, None, "Hey Jarvis", "en"), "en");

        // System locale fallback handles env vars and falls back to macOS locale when env is empty or C/POSIX.
        assert_eq!(locale_from_env_or_system(Some("de_DE.UTF-8"), false), "de");
        assert_eq!(locale_from_env_or_system(Some("en_US.UTF-8"), true), "en");
        assert_eq!(locale_from_env_or_system(None, true), "de");
        assert_eq!(locale_from_env_or_system(None, false), "en");
        assert_eq!(locale_from_env_or_system(Some("C.UTF-8"), true), "de");
        assert_eq!(locale_from_env_or_system(Some("POSIX"), true), "de");
    }

    #[test]
    fn wake_reply_echo_detection_and_stripping() {
        for echo in ["Hmm?", "Hmm", "Hm?", "Hm", "Yes, sir?", "Yes sir", "Ja, Sir?", "Ja sir", "Hmm? Yes, sir?"] {
            assert!(is_wake_reply_echo(echo), "expected wake reply echo: {echo:?}");
            assert_eq!(strip_wake_reply_echo(echo), "", "{echo:?}");
        }
        assert_eq!(strip_wake_reply_echo("Yes, sir? open the browser"), "open the browser");
        assert_eq!(strip_wake_reply_echo("Ja, Sir? Öffne den Browser."), "Öffne den Browser.");
        assert_eq!(strip_wake_reply_echo("Hmm? Check the build"), "Check the build");
        // Plain user answers ("Yes", "Ja") are never mistaken for wake-reply echo.
        for user in ["", "Yes", "Ja", "Yes, please", "Ja, bitte", "Open the browser"] {
            assert!(!is_wake_reply_echo(user), "must not treat user speech as echo: {user:?}");
            assert_eq!(strip_wake_reply_echo(user), user.trim());
        }
    }

    #[test]
    fn cold_start_lead_in_wakes_dac_while_staying_below_meter_floor_and_preserves_clip() {
        let rate = 44_100u32;
        let clip = vec![0.25f32, -0.25, 0.5, -0.5];
        // No lead-in / no tail is an exact no-op.
        assert_eq!(prepare_playback_samples(clip.clone(), rate, 0, 0), clip);

        let prepared = prepare_playback_samples(clip.clone(), rate, 600, 200);
        let lead_frames = (u64::from(rate) * 600 / 1000) as usize;
        let tail_frames = (u64::from(rate) * 200 / 1000) as usize;
        assert_eq!(prepared.len(), lead_frames + clip.len() + tail_frames);
        // Original clip is preserved verbatim after lead-in; tail is pure silence.
        assert_eq!(&prepared[lead_frames..lead_frames + clip.len()], clip.as_slice());
        assert!(prepared[lead_frames + clip.len()..].iter().all(|&s| s == 0.0));

        // Lead-in is non-zero even after 16-bit PCM quantization (wakes Bluetooth/HDMI/USB auto-mute),
        // yet stays completely below AudioMeter's noise floor so the Jarvis orb doesn't animate early.
        let lead = &prepared[..lead_frames];
        let peak_i16 = lead.iter().map(|&s| (s * 32767.0).abs() as i32).max().unwrap_or(0);
        assert!(peak_i16 >= 5, "lead-in must survive 16-bit quantization: peak_i16={peak_i16}");
        assert!(lead.iter().all(|&s| s.abs() <= WAKEUP_CARRIER_AMP + 1e-6));
        assert_eq!(lead[0], 0.0, "smooth fade-in avoids clicks");
        assert!(lead[lead_frames - 1].abs() < 1e-5, "smooth fade-out avoids clicks");

        let mut meter = crate::playback::AudioMeter::new(rate);
        let levels = meter.push_samples(lead);
        assert_eq!(levels, crate::playback::Levels::ZERO, "lead-in must not trigger bubble meter: {levels:?}");
    }

    #[test]
    fn warm_acks_batch_loads_cached_de_files_before_synthesis() {
        let _one = KEY_LOCK.lock();
        // Minimal valid MPEG-1 Layer III 128 kbps 44100 Hz mono silent frames (417 bytes each).
        let mut mp3 = vec![0u8; 417 * 2];
        for frame in mp3.as_chunks_mut::<417>().0 {
            frame[0] = 0xFF;
            frame[1] = 0xFB;
            frame[2] = 0x90;
            frame[3] = 0xC4;
        }
        assert!(decode_mp3(&mp3).is_ok(), "synthetic mp3 fixture must decode");

        let dir = std::env::temp_dir().join(format!("winfer-warm-de-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let voice = "warm-batch-test-voice";
        let model = "warm-batch-test-model";
        let de_path = ack_file(&dir, voice, model, "de", "Hm?");
        write_atomic(&de_path, &mp3).unwrap();

        set_api_key(Some("dummy-key-never-called".into())).unwrap();
        for p in cached_phrases("en") {
            let p_en = ack_file(&dir, voice, model, "en", p);
            ack_clips().lock().unwrap().insert(p_en, (Arc::new(vec![0.0; 4]), 44_100));
        }
        for p in cached_phrases("de").filter(|&p| p != "Hm?") {
            let p_de = ack_file(&dir, voice, model, "de", p);
            ack_clips().lock().unwrap().insert(p_de, (Arc::new(vec![0.0; 4]), 44_100));
        }
        assert!(ack_clip(&de_path).is_none());
        let langs = vec![("en".to_string(), voice.to_string()), ("de".to_string(), voice.to_string())];
        warm_acks_batch(&dir, model, &langs);
        assert!(ack_clip(&de_path).is_some(), "Pass 1 must load cached DE wake reply from disk into memory");

        set_api_key(None).unwrap();
        if let Ok(mut clips) = ack_clips().lock() {
            clips.retain(|k, _| !k.starts_with(&dir));
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn links_keep_their_label() {
        assert_eq!(speakable("[Task 3](winfer://task/3) is merged."), "Task 3 is merged.");
        assert_eq!(speakable("See [the review](https://example.com/r/1), sir."), "See the review, sir.");
    }

    #[test]
    fn the_fish_model_defaults_when_unset() {
        assert_eq!(model_or_default(""), FISH_MODEL);
        assert_eq!(model_or_default("  "), "s2.1-pro-free");
        assert_eq!(model_or_default(" s1 "), "s1");
    }

    #[test]
    fn the_test_needs_a_key_and_says_so() {
        let _one = KEY_LOCK.lock();
        set_api_key(None).unwrap();
        assert_eq!(speak_test(Some("   ".into()), "", "", "en"), Err("No Fish Audio API key: enter one first.".into()));
    }

    static KEY_LOCK: Mutex<()> = Mutex::new(());

    #[test]
    #[ignore = "calls Fish Audio and plays on the speakers"]
    fn live_reply_out_loud() {
        env_key();
        // A reply streaming in: when it begins to be heard, and that the pieces play in order.
        let started = Instant::now();
        let mark = crate::playback::stops();
        let mut sentences = Sentences::default();
        let session = live_session();
        live_hold_for(session, true);
        for delta in ["Two agents are ", "running right now, one is building ", "the app. The other waits for you. Want me to open it?"] {
            for piece in sentences.push(delta) {
                live_say(&piece, "en", mark, "", "");
            }
            std::thread::sleep(Duration::from_millis(80));
        }
        live_say(&sentences.finish().unwrap_or_default(), "en", mark, "", "");
        live_hold_for(session, false);
        while !crate::playback::is_playing() {
            assert!(started.elapsed() < Duration::from_secs(15), "nothing played");
            std::thread::sleep(Duration::from_millis(5));
        }
        println!("first audio {} ms after the reply began", started.elapsed().as_millis());
        while live_active() {
            std::thread::sleep(Duration::from_millis(20));
        }
        println!("done after {} ms", started.elapsed().as_millis());
    }

    /// Writes the mp3 to `$TMPDIR/winfer-fish-test.mp3`.
    #[test]
    #[ignore]
    fn fish_live() {
        let key = env_key();
        let mp3 = fish_tts(&key, DEFAULT_VOICE, FISH_MODEL, "Task 4 is merged and pushed. I'm keeping an eye on the build.").expect("Fish Audio call");
        assert!(mp3.len() > 1000, "only {} bytes", mp3.len());
        let path = std::env::temp_dir().join("winfer-fish-test.mp3");
        std::fs::write(&path, &mp3).unwrap();
        let (samples, rate) = decode_mp3(&mp3).expect("decodes");
        println!("wrote {} bytes to {}: {:.1} s at {rate} Hz", mp3.len(), path.display(), samples.len() as f64 / rate as f64);
        assert!(samples.len() as f64 / rate as f64 > 1.0);
    }
}
