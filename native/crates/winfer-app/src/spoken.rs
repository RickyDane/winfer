//! Spoken updates: a short sentence through Fish Audio when something important happens (an agent
//! finished, needs the user or failed; a Home task is ready, needs the user, failed or reported).
//! Events coalesce for a few seconds, an LLM rewrites the batch into one or two human sentences
//! (a template when it can't), and one worker thread speaks them, one at a time. The UI side is
//! `ui/spoken_ui.rs`.

use winfer_core::reminders::{PREFIX, is_reminder_event};
use crate::voice::resample::{Resampler, downmix};
use regex::Regex;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::sync::{Arc, LazyLock, Mutex, OnceLock};
use std::time::{Duration, Instant};

pub const FISH_URL: &str = "https://api.fish.audio/v1/tts";
pub const FISH_MODEL: &str = "s2.1-pro-free";
pub const DEFAULT_VOICE: &str = "05b36da8574341d0803391491850db20";
/// The winfer secret (Secrets plugin) holding the Fish Audio key; also read from the environment.
pub const KEY_NAME: &str = "FISHAUDIO_API_KEY";
const SECRETS_PLUGIN: &str = "secrets";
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

/// What the worker needs from the app, sent along with each event.
#[derive(Clone, Debug, Default)]
pub struct Config {
    /// The Fish Audio voice (reference_id).
    pub voice: String,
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
            Kind::Reminder | Kind::NeedsInput | Kind::TaskNeedsYou => 0,
            Kind::Failed | Kind::TaskFailed => 1,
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
static INLINE_CODE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"`[^`]*`").unwrap());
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

/// Makes text fit to be spoken: no markdown, code, links, paths, branch names or ids; at most
/// three sentences.
pub fn sanitize(text: &str) -> String {
    let t = FENCED.replace_all(text, " ");
    let t = INLINE_CODE.replace_all(&t, " ");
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

/// "de" when the user's own words look German, else "en".
pub fn language<'a>(samples: impl IntoIterator<Item = &'a str>) -> &'static str {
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
    if de > en { "de" } else if en > 0 { "en" } else { locale_language() }
}

fn locale_language() -> &'static str {
    let lang = ["LC_ALL", "LC_MESSAGES", "LANG"].iter().find_map(|k| std::env::var(k).ok().filter(|v| !v.is_empty())).unwrap_or_default();
    if lang.to_lowercase().starts_with("de") { "de" } else { "en" }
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
        (Kind::NeedsInput, true) => format!("{who} braucht deine Eingabe."),
        (Kind::Failed, false) => format!("{who} ran into a problem."),
        (Kind::Failed, true) => format!("{who} hat ein Problem."),
        (Kind::TaskReady, false) => format!("{task} is ready."),
        (Kind::TaskReady, true) => format!("{task} ist fertig."),
        (Kind::TaskMerged, false) => format!("{task} is merged."),
        (Kind::TaskMerged, true) => format!("{task} ist gemergt."),
        (Kind::TaskNeedsYou, false) => format!("{task} needs you."),
        (Kind::TaskNeedsYou, true) => format!("{task} braucht dich."),
        (Kind::TaskFailed, false) => format!("{task} failed."),
        (Kind::TaskFailed, true) => format!("{task} ist fehlgeschlagen."),
        (Kind::TaskReport, false) => format!("There's news on {task}."),
        (Kind::TaskReport, true) => format!("Es gibt Neuigkeiten zu {task}."),
        (Kind::Reminder, _) => {
            // The user's own reminder, made speakable; never an agent's words.
            let about: String = e.detail.as_deref().map(sanitize).unwrap_or_default().chars().take(140).collect();
            let about = about.trim().trim_end_matches(['.', '!', '?']);
            match (about.is_empty(), de) {
                (true, false) => "You have a reminder.".into(),
                (true, true) => "Du hast eine Erinnerung.".into(),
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
            // Reminders are always said; the rest is counted.
            let (reminders, rest): (Vec<&Event>, Vec<&Event>) = shown.into_iter().partition(|e| e.kind == Kind::Reminder);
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
                (true, 1) => format!("Es gibt {n} neue Updates, und eins braucht dich."),
                (true, w) => format!("Es gibt {n} neue Updates, und {w} davon brauchen dich."),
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
    Event(Event, Config),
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
                    Ok(Msg::Event(e, c)) => {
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
        let _ = worker().lock().map(|tx| tx.send(Msg::Event(event, config)));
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

/// HH:MM:SS.mmm (UTC).
fn clock() -> String {
    let ms = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis());
    let s = (ms / 1000) % 86_400;
    format!("{:02}:{:02}:{:02}.{:03}", s / 3600, s / 60 % 60, s % 60, ms % 1000)
}

fn speak(batch: &[Event], config: &Config) {
    // The user talking over winfer (barge-in) drops this utterance, even before it's audible.
    let mark = crate::playback::stops();
    trace(|| {
        let events: Vec<String> = batch.iter().map(|e| format!("{:?}({})", e.kind, e.task.clone().or(e.pane.map(|n| format!("pane {n}"))).unwrap_or_else(|| e.source.chars().take(16).collect()))).collect();
        format!("batch of {}: {}", batch.len(), events.join(", "))
    });
    let Some(key) = api_key() else {
        static WARNED: AtomicBool = AtomicBool::new(false);
        if !WARNED.swap(true, Ordering::Relaxed) {
            eprintln!("spoken updates: no {KEY_NAME} in winfer's secrets or the environment; staying quiet");
        }
        return;
    };
    let started = Instant::now();
    let (text, by) = match rewrite(batch, config) {
        Ok(done) => done,
        Err(e) => {
            eprintln!("spoken updates: rewrite failed ({e}); using a template");
            (template(batch, config.lang), "fallback".into())
        }
    };
    trace(|| format!("text by {by} ({} ms, {}): {text}", started.elapsed().as_millis(), config.lang));
    if text.is_empty() {
        return;
    }
    if crate::playback::stopped_since(mark) {
        return;
    }
    let voice = if config.voice.trim().is_empty() { DEFAULT_VOICE } else { config.voice.trim() };
    let tts = Instant::now();
    match fish_tts(&key, voice, &text).and_then(|mp3| {
        trace(|| format!("fish: {} bytes in {} ms", mp3.len(), tts.elapsed().as_millis()));
        play(&mp3, mark)
    }) {
        Ok(()) => {}
        Err(e) => eprintln!("spoken updates: {e}"),
    }
}

/// The Fish Audio key: winfer's secret store first, then the environment. Cached for a while.
pub fn api_key() -> Option<String> {
    static CACHE: Mutex<Option<(String, Instant)>> = Mutex::new(None);
    let mut cache = CACHE.lock().ok()?;
    if let Some((key, at)) = cache.as_ref()
        && at.elapsed() < Duration::from_secs(600)
    {
        return Some(key.clone());
    }
    let key = winfer_backend::vault::value(SECRETS_PLUGIN, KEY_NAME)
        .ok()
        .or_else(|| std::env::var(KEY_NAME).ok())
        .map(|k| k.trim().to_string())
        .filter(|k| !k.is_empty())?;
    *cache = Some((key.clone(), Instant::now()));
    Some(key)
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

/// Speaks `text` in voice `reference_id`: the mp3 bytes.
pub fn fish_tts(key: &str, reference_id: &str, text: &str) -> Result<Vec<u8>, String> {
    let body = serde_json::to_vec(&json!({ "text": text, "reference_id": reference_id, "format": "mp3" })).map_err(|e| e.to_string())?;
    let mut res = agent(Duration::from_secs(60))
        .post(FISH_URL)
        .header("Authorization", &format!("Bearer {key}"))
        .header("Content-Type", "application/json")
        .header("model", FISH_MODEL)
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
    loop {
        let packet = match format.next_packet() {
            Ok(p) => p,
            Err(_) => break,
        };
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

/// Plays an mp3 on the default output and waits for it to end, or for a barge-in after `mark`
/// (a [`crate::playback::stops`] value).
fn play(mp3: &[u8], mark: u64) -> Result<(), String> {
    use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
    use cpal::{Sample, SampleFormat};

    let (mono, rate) = decode_mp3(mp3)?;
    if crate::playback::stopped_since(mark) {
        return Ok(());
    }
    let speaker = cpal::default_host().default_output_device().ok_or("no audio output")?;
    let config = speaker.default_output_config().map_err(|e| e.to_string())?;
    let (out_rate, channels) = (config.sample_rate().0, (config.channels() as usize).max(1));
    let samples = Arc::new(Resampler::new(rate, out_rate).process(&mono));
    let pos = Arc::new(AtomicUsize::new(0));
    let next = {
        let (samples, pos) = (samples.clone(), pos.clone());
        move || {
            if crate::playback::stopped_since(mark) {
                pos.store(samples.len(), Ordering::Relaxed);
                return 0.0;
            }
            let i = pos.fetch_add(1, Ordering::Relaxed);
            samples.get(i).copied().unwrap_or(0.0)
        }
    };
    let on_error = |e| eprintln!("spoken updates: audio output: {e}");
    let stream_config = config.config();
    let stream = match config.sample_format() {
        SampleFormat::F32 => speaker.build_output_stream(&stream_config, move |data: &mut [f32], _: &_| data.chunks_exact_mut(channels).for_each(|f| f.fill(next())), on_error, None),
        SampleFormat::I16 => speaker.build_output_stream(&stream_config, move |data: &mut [i16], _: &_| data.chunks_exact_mut(channels).for_each(|f| f.fill(Sample::from_sample(next()))), on_error, None),
        other => return Err(format!("unsupported output format {other}")),
    }
    .map_err(|e| format!("couldn't open the speakers: {e}"))?;
    let overlapping = crate::playback::is_playing();
    let audible = crate::playback::playing();
    stream.play().map_err(|e| e.to_string())?;
    trace(|| format!("playback start ({:.1} s of audio{})", samples.len() as f64 / out_rate.max(1) as f64, if overlapping { ", WHILE OTHER AUDIO PLAYS" } else { "" }));
    let length = Duration::from_secs_f64(samples.len() as f64 / out_rate.max(1) as f64);
    let started = Instant::now();
    while pos.load(Ordering::Relaxed) < samples.len() && started.elapsed() < length + Duration::from_secs(3) && !crate::playback::stopped_since(mark) {
        std::thread::sleep(Duration::from_millis(20));
    }
    // Let the device's buffer drain (not after a barge-in: stop now).
    if !crate::playback::stopped_since(mark) {
        std::thread::sleep(Duration::from_millis(250));
    }
    drop(stream);
    drop(audible);
    trace(|| format!("playback end{}", if crate::playback::stopped_since(mark) { " (stopped: barge-in)" } else { "" }));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pane(kind: Kind, source: &str, n: usize) -> Event {
        Event { kind, source: source.into(), agent: Some("Claude Code".into()), pane: Some(n), task: None, detail: Some("raw agent text /src/main.rs".into()) }
    }

    fn task(kind: Kind, number: u32) -> Event {
        Event { kind, source: format!("task-{number}"), agent: None, pane: None, task: Some(format!("Task {number}")), detail: None }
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
    fn sanitize_strips_markdown_code_paths_and_ids() {
        assert_eq!(sanitize("**Task 4** is merged and pushed. I'm keeping an eye on the build."), "Task 4 is merged and pushed. I'm keeping an eye on the build.");
        assert_eq!(sanitize("Fixed `parse()` in src/ui/home.rs on branch task/fix-login (a1b2c3d4)."), "Fixed in on branch.");
        assert_eq!(sanitize("See [the PR](https://github.com/x/y/pull/3) or https://example.com now"), "See the PR or now.");
        assert_eq!(sanitize("# Done\n- one\n- two\n```rust\nfn main() {}\n```\nAll good"), "Done one two All good.");
        assert_eq!(sanitize("One. Two! Three? Four."), "One. Two! Three?");
        assert_eq!(sanitize("main.rs rev-4f2a9c"), "");
        assert_eq!(sanitize("`code` only"), "only.");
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
        assert_eq!(template(&many, "de"), "Es gibt 5 neue Updates, und eins braucht dich.");
        let reminder = |d: &str| Event { kind: Kind::Reminder, source: "r".into(), agent: None, pane: None, task: None, detail: Some(d.into()) };
        assert_eq!(template(&[reminder("Check the build of src/main.rs at 5.")], "en"), "Reminder: Check the build of at 5.");
        assert_eq!(template(&[reminder("`x`")], "de"), "Du hast eine Erinnerung.");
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

    /// The real Fish Audio call. Needs the key in the environment:
    /// `FISHAUDIO_API_KEY=… cargo test -p winfer-app fish_live -- --ignored --nocapture`
    /// Writes the mp3 to `$TMPDIR/winfer-fish-test.mp3`.
    #[test]
    #[ignore]
    fn fish_live() {
        let key = std::env::var(KEY_NAME).expect("set FISHAUDIO_API_KEY");
        let mp3 = fish_tts(&key, DEFAULT_VOICE, "Task 4 is merged and pushed. I'm keeping an eye on the build.").expect("Fish Audio call");
        assert!(mp3.len() > 1000, "only {} bytes", mp3.len());
        let path = std::env::temp_dir().join("winfer-fish-test.mp3");
        std::fs::write(&path, &mp3).unwrap();
        let (samples, rate) = decode_mp3(&mp3).expect("decodes");
        println!("wrote {} bytes to {}: {:.1} s at {rate} Hz", mp3.len(), path.display(), samples.len() as f64 / rate as f64);
        assert!(samples.len() as f64 / rate as f64 > 1.0);
    }
}
