//! The backends behind `winfer code`. Each runs on its own thread and owns its process
//! or HTTP stream; the TUI talks to it through a [`Handle`].

pub mod acp;
pub mod agy;
pub mod chatgpt;
pub mod claude;
pub mod codex;
pub mod cursor;
pub mod grok;
pub mod local;
pub mod microcompact;
pub mod muse;
pub mod opencode;
pub(super) mod partial_json;
pub mod pi;
pub mod screenshots;

use std::io::{BufRead, BufReader, Read};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};

use serde_json::Value;

use super::claude_skills;
use super::event::{Cmd, Ev, Events, Mode, ModelInfo, Skill, UserMsg};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    ChatGpt,
    Claude,
    Codex,
    /// Google Antigravity's CLI, over ACP (`agy acp`).
    Agy,
    /// Grok Build, over ACP (`grok agent stdio`).
    Grok,
    /// Cursor's CLI (`cursor-agent`), over ACP since it's Grok Build too.
    Cursor,
    /// OpenCode, over ACP (`opencode acp`).
    OpenCode,
    /// The pi coding agent (`pi`).
    Pi,
    /// Meta's Muse (`muse`).
    Muse,
    /// A local OpenAI-compatible server, run with winfer's own tools (local.rs, on the ChatGPT backend's loop).
    Local,
}

impl Kind {
    pub fn id(self) -> &'static str {
        match self {
            Kind::ChatGpt => "chatgpt",
            Kind::Claude => "claude",
            Kind::Codex => "codex",
            Kind::Agy => "agy",
            Kind::Grok => "grok",
            Kind::Cursor => "cursor",
            Kind::OpenCode => "opencode",
            Kind::Pi => "pi",
            Kind::Muse => "muse",
            Kind::Local => "local",
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Kind::ChatGpt => "ChatGPT",
            Kind::Claude => "Claude Code",
            Kind::Codex => "Codex",
            Kind::Agy => "Antigravity",
            Kind::Grok => "Grok Build",
            Kind::Cursor => "Cursor",
            Kind::OpenCode => "OpenCode",
            Kind::Pi => "Pi",
            Kind::Muse => "Muse Code",
            Kind::Local => "Custom / local API",
        }
    }
    /// Runs winfer's own agent loop and tools (not a CLI bridge).
    pub fn native(self) -> bool {
        matches!(self, Kind::ChatGpt | Kind::Local)
    }
    /// Can be told to compact its context (the others only do it on their own).
    pub fn compacts(self) -> bool {
        match self {
            Kind::Agy | Kind::Muse => false,
            Kind::Cursor => grok::known_unified(),
            _ => true,
        }
    }
    pub fn from_id(id: &str) -> Option<Kind> {
        match id {
            "chatgpt" | "openai" => Some(Kind::ChatGpt),
            "claude" | "anthropic" => Some(Kind::Claude),
            "codex" => Some(Kind::Codex),
            "agy" | "antigravity" => Some(Kind::Agy),
            "grok" => Some(Kind::Grok),
            "cursor" | "cursor-agent" => Some(Kind::Cursor),
            "opencode" => Some(Kind::OpenCode),
            "pi" => Some(Kind::Pi),
            "muse" => Some(Kind::Muse),
            "local" => Some(Kind::Local),
            _ => None,
        }
    }
}

/// Splits `backend/model` (or a bare model, guessed from its name) into its parts.
pub fn parse_spec(spec: &str) -> (Kind, String) {
    if let Some((backend, model)) = spec.split_once('/') {
        if let Some(kind) = Kind::from_id(backend) {
            return (kind, model.to_string());
        }
    }
    let lower = spec.to_ascii_lowercase();
    // `local` alone: the server's first model.
    if lower == "local" {
        return (Kind::Local, String::new());
    }
    if lower.starts_with("muse-") || lower == "muse" {
        return (Kind::Muse, spec.to_string());
    }
    // `grok` alone: its default model.
    if lower == "grok" {
        return (Kind::Grok, String::new());
    }
    if lower.starts_with("grok-") {
        return (Kind::Grok, spec.to_string());
    }
    let claude = ["claude", "opus", "sonnet", "haiku", "fable"].iter().any(|m| lower.contains(m));
    if claude {
        (Kind::Claude, spec.to_string())
    } else if spec.is_empty() {
        (default_kind(), String::new())
    } else if crate::chatgpt::signed_in() {
        (Kind::ChatGpt, spec.to_string())
    } else {
        (Kind::Codex, spec.to_string())
    }
}

/// The backend to use when nothing is configured: the ChatGPT account, else whichever CLI exists.
pub fn default_kind() -> Kind {
    if crate::chatgpt::signed_in() {
        Kind::ChatGpt
    } else if crate::env::find_command("claude").is_some() {
        Kind::Claude
    } else {
        Kind::Codex
    }
}

pub struct Opts {
    pub cwd: PathBuf,
    pub model: String,
    pub effort: Option<String>,
    /// Ultracode multi-agent mode (Claude Code's `ultracode` flag, Codex's multi-agent + ultra effort, Antigravity's `/swarm`).
    pub ultracode: bool,
    pub mode: Mode,
    /// The backend's session to continue.
    pub resume: Option<String>,
    /// Extra system prompt (winfer's `systemPromptArgs`).
    pub system: Option<String>,
    pub mcp: serde_json::Map<String, Value>,
    pub allowed_commands: Vec<String>,
    /// Context fill (%) that triggers trimming / full compaction; 0 = off.
    pub trim_at: u8,
    pub compact_at: u8,
    /// Who the CLI's `bg` tasks belong to (set by [`start`]); the backend tells `bg` its mode.
    pub bg_owner: String,
    /// The model subagents run on (None: the main one) and their effort.
    pub sub_model: Option<String>,
    pub sub_effort: Option<String>,
    /// The Claude Code / Codex / Antigravity account to run on (see accounts.rs); None = the default sign-in.
    pub account: Option<String>,
}

impl Opts {
    /// The environment that runs the CLI on [`Opts::account`].
    pub fn account_env(&self) -> Vec<(String, String)> {
        crate::accounts::env_for(self.account.as_deref())
    }
}

/// The account a new Claude Code / Codex / Antigravity bridge runs `model` on: the session's own
/// while it has usage, else the first with usage left (None: the default sign-in, or another kind
/// of backend).
pub fn account_for(kind: Kind, model: &str, saved: Option<&str>) -> Option<String> {
    let (provider, pool) = match kind {
        Kind::Claude => ("claude", None),
        Kind::Codex => ("codex", None),
        Kind::Agy => ("agy", crate::accounts::agy_pool(model)),
        _ => return None,
    };
    let saved = saved.filter(|s| crate::accounts::provider_of(s) == provider);
    if let Some(saved) = saved {
        if crate::accounts::usable_in(saved, pool) {
            return Some(saved.to_string());
        }
    }
    crate::accounts::pick_in(provider, pool, &[]).or_else(|| saved.map(String::from))
}

/// Borrowed pairs of an owned environment, for [`LineProcess::spawn`].
pub fn env_pairs(env: &[(String, String)]) -> Vec<(&str, &str)> {
    env.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect()
}

// Accounts --------------------------------------------------------------------------------------

/// What a bridge sends to carry on after moving to another account. The failed request is
/// already in the session, so it asks to continue rather than repeating it.
pub const CONTINUE_PROMPT: &str = "[winfer] The previous request stopped because the account ran out of usage. winfer switched to another account: continue where you left off.";

/// Short note injected into the conversation when the user changes permission mode, so the
/// model doesn't keep acting on an earlier read-only/plan refusal or stale sandbox state.
pub fn mode_change_note(from: Mode, to: Mode) -> String {
    let summary = match to {
        Mode::Yolo => "Full write access is now enabled; file edits and commands run without asking.",
        Mode::AutoEdit => "Workspace file edits are now enabled without asking; commands still ask for approval.",
        Mode::Ask => "File edits and commands are now allowed with user approval.",
        Mode::Plan => "Read-only planning mode is active: do not edit files.",
        Mode::YoloPlan => "Read-only planning mode is active: do not edit files; read-only tools and commands run without asking.",
    };
    format!("[winfer] Session mode changed from {} to {}. {summary}", from.label(), to.label())
}

/// Whether a CLI's error is its plan's usage limit, with the reset time (unix ms) if it says.
/// Claude Code: "Claude AI usage limit reached|<unix seconds>", "You've hit your limit · resets
/// 3pm", "You've hit your 5-hour limit · resets 1:30am", "…weekly limit…"; Codex: "You've hit
/// your usage limit…".
pub fn usage_limit(text: &str) -> Option<Option<i64>> {
    let lower = text.to_lowercase();
    // "hit your <a few words> limit": 5-hour, weekly, Opus, session…
    let hit_your = lower.split("hit your ").skip(1).any(|rest| rest.split_whitespace().take(4).any(|w| w.trim_matches(|c: char| !c.is_alphanumeric()) == "limit"));
    let hit = hit_your
        || ["usage limit", "limit reached", "out of extra usage", "usagelimitexceeded", "usage_limit_reached"].iter().any(|p| lower.contains(p));
    let hit = hit && !lower.contains("context");
    hit.then(|| {
        text.rsplit_once('|')
            .and_then(|(_, t)| t.trim().parse::<i64>().ok())
            .map(|t| if t < 100_000_000_000 { t * 1000 } else { t })
    })
}

/// [`usage_limit`] for Antigravity: "Individual quota reached. … Resets in 73h57m49s.",
/// "Third-party quota reached", Google's 429 `RESOURCE_EXHAUSTED` (winfer-core's `quota` knows the
/// same texts).
pub fn quota_reached(text: &str) -> Option<Option<i64>> {
    let lower = text.to_lowercase();
    let hit = ["quota reached", "quota exceeded", "quota exhausted", "quota limit reached"].iter().any(|p| lower.contains(p)) || lower.contains("resource_exhausted") && lower.contains("429");
    hit.then(|| {
        let said = ["resets in ", "reset in ", "try again in ", "retry in ", "retry after "].iter().find_map(|p| lower.split_once(p)).map(|(_, rest)| span_ms(rest))?;
        (said > 0).then(|| now_ms() + said)
    })
}

/// The time span `text` starts with ("73h57m49s", "2 hours 5 min") in ms; 0 when there's none.
fn span_ms(text: &str) -> i64 {
    let (mut total, mut rest) = (0.0, text.trim_start());
    loop {
        let digits = rest.find(|c: char| !c.is_ascii_digit() && c != '.').unwrap_or(rest.len());
        let Ok(n) = rest[..digits].parse::<f64>() else { break };
        let unit = rest[digits..].trim_start();
        let len = unit.find(|c: char| !c.is_ascii_alphabetic()).unwrap_or(unit.len());
        total += n * match unit.chars().next().filter(|_| len > 0) {
            Some('d') => 86_400_000.0,
            Some('h') => 3_600_000.0,
            Some('m') if !unit.starts_with("ms") => 60_000.0,
            Some('s') => 1000.0,
            _ => break,
        };
        rest = unit[len..].trim_start_matches([' ', ',']);
    }
    total as i64
}

/// Whether an Antigravity error says its account isn't signed in (or no longer).
pub fn needs_sign_in(text: &str) -> bool {
    let lower = text.to_lowercase();
    ["authentication required", "not signed in", "credentials are expired or revoked", "please sign in"].iter().any(|p| lower.contains(p))
}

/// Usage left this low (%) on the account counts as out, so the next turn starts on another.
pub const LOW_LEFT: f64 = 2.0;

/// Moves an agent off its account (out of usage until `reset_at`): the next one to use, or None
/// when there's no other account with usage left.
pub fn next_account(provider: &str, current: Option<&str>, reset_at: Option<i64>) -> Option<String> {
    next_account_in(provider, None, current, reset_at)
}

/// [`next_account`], when only the account's quota `pool` is out.
pub fn next_account_in(provider: &str, pool: Option<&str>, current: Option<&str>, reset_at: Option<i64>) -> Option<String> {
    let current = current.map_or_else(|| crate::accounts::default_id(provider), String::from);
    let out = crate::accounts::pool_key(&current, pool);
    if !crate::accounts::auto_switch() {
        // A real limit is still recorded, so new agents start elsewhere; a merely low one isn't.
        if reset_at.is_some() {
            crate::accounts::mark_exhausted(&out, reset_at);
        }
        return None;
    }
    crate::accounts::mark_exhausted(&out, reset_at);
    crate::accounts::pick_in(provider, pool, &[current.as_str()])
}

/// What a bridge sends to carry on after moving off an account that wasn't signed in, when the
/// session already had turns (a first message is sent again instead).
pub const SIGNED_IN_PROMPT: &str = "[winfer] The previous request stopped because the account wasn't signed in. winfer switched to another account: continue where you left off.";

/// Whether a CLI's error says its account isn't signed in. Claude Code: "Not logged in · Please
/// run /login", "Invalid API key · Please run /login", "OAuth token revoked · Please run /login".
pub fn signed_out(text: &str) -> bool {
    let lower = text.to_lowercase();
    ["not logged in", "please run /login"].iter().any(|p| lower.contains(p))
}

/// Moves an agent off an account that isn't signed in: the next signed-in one, or None.
pub fn next_signed_in(provider: &str, current: Option<&str>) -> Option<String> {
    let current = current.map_or_else(|| crate::accounts::default_id(provider), String::from);
    crate::accounts::mark_signed_out(&current);
    crate::accounts::pick(provider, &[current.as_str()])
}

/// The notice for a move off an account that isn't signed in.
pub fn signed_out_notice(from: Option<&str>, to: &str, provider: &str) -> String {
    let from = crate::accounts::label(&from.map_or_else(|| crate::accounts::default_id(provider), String::from));
    format!("Account \"{from}\" isn't signed in here; continuing on \"{}\".", crate::accounts::label(to))
}

/// The notice for a move between accounts.
pub fn switched_notice(from: Option<&str>, to: &str, reset_at: Option<i64>, provider: &str) -> String {
    let from = crate::accounts::label(&from.map_or_else(|| crate::accounts::default_id(provider), String::from));
    let until = reset_at.map(|t| format!(" for {}", in_time(t))).unwrap_or_default();
    format!("Account \"{from}\" is out of usage{until}; continuing on \"{}\".", crate::accounts::label(to))
}

/// The account an agent is on: `current`, else the default sign-in.
pub fn account_id(provider: &str, current: Option<&str>) -> String {
    current.map_or_else(|| crate::accounts::default_id(provider), String::from)
}

/// The event for a move to `to` off `from`, which is out of usage.
pub fn ran_out(provider: &str, from: Option<&str>, to: &str) -> Ev {
    Ev::Account { id: to.to_string(), from: Some(account_id(provider, from)) }
}

fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

/// How long until `at` (unix ms): "2h 15m", "40m".
fn in_time(at: i64) -> String {
    let minutes = ((at - now_ms()).max(0) + 59_999) / 60_000;
    match (minutes / 60, minutes % 60) {
        (0, m) => format!("{m}m"),
        (h, 0) => format!("{h}h"),
        (h, m) => format!("{h}h {m}m"),
    }
}

// Waiting out a usage limit ---------------------------------------------------------------------

/// What a bridge sends once the usage limit it waited out has reset. The failed request is
/// already in the session, so it asks to continue rather than repeating it.
pub const RESUME_PROMPT: &str = "[winfer] The previous request stopped because the account ran out of usage. The usage limit has reset now: continue where you left off.";

/// After the reset time, this much longer before continuing (the provider's clock and ours differ).
const RESUME_MARGIN_MS: i64 = 60_000;
/// When the CLI doesn't say when its limit resets: try again after this long.
const UNKNOWN_RESET_WAIT_MS: i64 = 30 * 60_000;

/// While waiting, how often to look for another account with usage left again: one may have
/// reset (or been added) long before the one the session is on.
pub const RECHECK_MS: i64 = 30_000;

/// Every account is out of usage (Settings → WinferCode → Resume after usage limits): the session
/// waits for the limit to reset, holding the messages sent meanwhile, then continues and sends
/// them one at a time, each once the agent is done with the one before. It stops waiting as soon
/// as another account has usage (see [`RECHECK_MS`]).
#[derive(Default)]
pub struct LimitWait {
    /// When to continue (unix ms), while waiting.
    until: Option<i64>,
    /// Messages to send, oldest first.
    held: std::collections::VecDeque<UserMsg>,
    /// When the other accounts were last looked at (unix ms).
    checked: i64,
}

impl LimitWait {
    /// Whether the setting is on (read each time, so a change applies to running sessions).
    pub fn enabled() -> bool {
        super::config::Config::load().auto_resume
    }

    pub fn waiting(&self) -> bool {
        self.until.is_some()
    }

    /// Starts waiting for the limit to reset at `reset` (unix ms), if the CLI said when.
    pub fn start(&mut self, reset: Option<i64>, events: &Events) {
        let now = now_ms();
        let known = reset.filter(|&r| r > now);
        let until = known.map_or(now + UNKNOWN_RESET_WAIT_MS, |r| r + RESUME_MARGIN_MS);
        self.until = Some(until);
        self.checked = now;
        let when = match known {
            Some(_) => format!("the limit resets in {}", in_time(until)),
            None => format!("the limit's reset time isn't known, so winfer tries again in {}", in_time(until)),
        };
        let _ = events.send(Ev::Notice(format!("Out of usage. Paused: {when}, then this session continues. Messages sent meanwhile are queued; Esc stops waiting.")));
        self.emit(events);
    }

    fn emit(&self, events: &Events) {
        let _ = events.send(Ev::LimitWait { until: self.until, queued: self.held.len() });
    }

    /// How long the bridge may wait for its next message before it's time to continue.
    pub fn timeout(&self) -> Option<std::time::Duration> {
        let now = now_ms();
        self.until.map(|u| std::time::Duration::from_millis((u.min(self.checked + RECHECK_MS) - now).max(0) as u64))
    }

    /// Whether it's time to look for another account again (true once per [`RECHECK_MS`]).
    pub fn recheck(&mut self, now: i64) -> bool {
        let due = self.waiting() && now - self.checked >= RECHECK_MS;
        if due {
            self.checked = now;
        }
        due
    }

    /// Stops waiting because the session moves to another account; held messages still follow.
    pub fn cancel(&mut self, events: &Events) {
        if self.until.take().is_some() {
            self.emit(events);
        }
    }

    /// Whether it's time to continue.
    pub fn due(&self) -> bool {
        self.until.is_some_and(|u| u <= now_ms())
    }

    /// Takes the commands that have to wait: messages while paused (or sent behind queued ones).
    /// Esc stops waiting and drops the queue. Everything else comes back to run.
    pub fn intercept(&mut self, cmd: Cmd, events: &Events) -> Option<Cmd> {
        match cmd {
            Cmd::Send(msg) | Cmd::Steer(msg) if self.waiting() => {
                self.held.push_back(msg);
                let _ = events.send(Ev::Notice(format!("Queued until the usage limit resets ({} waiting).", self.held.len())));
                self.emit(events);
                None
            }
            Cmd::Send(msg) if !self.held.is_empty() => {
                self.held.push_back(msg);
                let _ = events.send(Ev::Notice(format!("Queued behind the messages sent while out of usage ({} waiting).", self.held.len())));
                self.emit(events);
                None
            }
            Cmd::Interrupt if self.waiting() || !self.held.is_empty() => {
                let was_waiting = self.until.take().is_some();
                let dropped = std::mem::take(&mut self.held).len();
                let dropped_text = match dropped {
                    0 => String::new(),
                    1 => " Dropped 1 queued message.".to_string(),
                    n => format!(" Dropped {n} queued messages."),
                };
                let text = if was_waiting { format!("Stopped waiting for the usage limit to reset.{dropped_text}") } else { dropped_text.trim().to_string() };
                let _ = events.send(Ev::Notice(text));
                self.emit(events);
                (!was_waiting).then_some(Cmd::Interrupt)
            }
            cmd => Some(cmd),
        }
    }

    /// Stops waiting: the message that continues the session.
    pub fn resume(&mut self, events: &Events) -> UserMsg {
        self.until = None;
        let _ = events.send(Ev::Notice("The usage limit has reset: continuing.".into()));
        self.emit(events);
        UserMsg { text: RESUME_PROMPT.into(), ..Default::default() }
    }

    /// The next queued message to send (none while paused).
    pub fn next(&mut self, events: &Events) -> Option<UserMsg> {
        if self.waiting() {
            return None;
        }
        let msg = self.held.pop_front()?;
        self.emit(events);
        Some(msg)
    }
}

/// The account to continue on after waiting out a limit, when it isn't the current one (which
/// stays while it has usage): the first other one with usage left.
pub fn resume_account(provider: &str, current: Option<&str>) -> Option<String> {
    let current = current.map_or_else(|| crate::accounts::default_id(provider), String::from);
    if !crate::accounts::auto_switch() || !crate::accounts::has_alternatives(provider) || crate::accounts::usable(&current) {
        return None;
    }
    crate::accounts::pick(provider, &[current.as_str()])
}

/// Added to the system prompt when subagents run on a model of their own: the main model
/// orchestrates and checks their work.
pub const ORCHESTRATE_PROMPT: &str = "Subagents run on a smaller, faster model than yours. Delegate codebase exploration, web lookups and small, well-specified fixes to them (give each the full context it needs); keep the hard reasoning and the decisions yourself. Treat a subagent's report as unverified: before relying on it or calling the work done, read the files it changed and rerun the relevant checks.";

/// The extra system prompt for a session: the app's own (`Opts::system`) plus
/// [`ORCHESTRATE_PROMPT`] when subagents have a model of their own.
pub fn extra_system(opts: &Opts) -> Option<String> {
    let parts: Vec<&str> = opts.system.as_deref().into_iter().chain(opts.sub_model.as_ref().map(|_| ORCHESTRATE_PROMPT)).collect();
    (!parts.is_empty()).then(|| parts.join("\n\n"))
}

/// What a backend thread receives: the TUI's commands and its own process's output.
pub enum In {
    Cmd(Cmd),
    Line(String),
    Closed,
}

#[derive(Clone)]
pub struct Handle {
    tx: Sender<In>,
}

impl Handle {
    pub fn send(&self, cmd: Cmd) {
        let _ = self.tx.send(In::Cmd(cmd));
    }

    /// A stand-in backend for tests: `run` is its thread.
    #[cfg(test)]
    pub fn fake(run: impl FnOnce(Receiver<In>) + Send + 'static) -> Handle {
        let (tx, rx) = channel();
        std::thread::spawn(move || run(rx));
        Handle { tx }
    }
}

/// Skills `/name` can run, read from disk so they're offered from the moment a session
/// opens — not only once the backend's own session init reports them. The backend still
/// sends its authoritative list when it starts, which replaces this one.
fn preloaded_skills(kind: Kind, home: &std::path::Path, cwd: &std::path::Path) -> Vec<Skill> {
    let mut out: Vec<Skill> = Vec::new();
    let mut push = |name: String, description: String| {
        if !name.is_empty() && !out.iter().any(|s: &Skill| s.name == name) {
            out.push(Skill { name, description });
        }
    };
    match kind {
        // winfer's own loop: `chatgpt::turn` inlines the SKILL.md (see `claude_skills::expand_in`).
        Kind::ChatGpt | Kind::Local => {
            for s in claude_skills::harness_in(home, cwd) {
                push(s.name, s.description);
            }
        }
        Kind::Claude => {
            let available = claude_skills::available_in(home);
            for s in available {
                push(s.name, s.description);
            }
            for s in claude_skills::in_dir(&cwd.join(".claude/skills"), "project") {
                push(s.name, s.description);
            }
        }
        Kind::Codex => {
            for s in claude_skills::codex_in(home) {
                push(s.name, s.description);
            }
            for dir in [".codex/skills", ".agents/skills"] {
                for s in claude_skills::in_dir(&cwd.join(dir), "project") {
                    push(s.name, s.description);
                }
            }
        }
        Kind::Muse => {
            for s in claude_skills::pickable_in(home) {
                push(s.name, s.description);
            }
            for dir in [".claude/skills", ".agents/skills"] {
                for s in claude_skills::in_dir(&cwd.join(dir), "project") {
                    push(s.name, s.description);
                }
            }
        }
        Kind::Agy | Kind::Grok | Kind::Cursor | Kind::OpenCode | Kind::Pi => {
            let targets: &[&str] = match kind {
                Kind::Agy => &["gemini", "agents"],
                // It reads the others' folders too.
                Kind::Grok => &["claude", "cursor", "agents"],
                Kind::Cursor => &["cursor", "agents"],
                Kind::OpenCode => &["opencode", "agents"],
                _ => &["pi", "agents"],
            };
            for s in crate::skills::list_installed(home, &[cwd.to_path_buf()]) {
                if s.copies.iter().any(|c| c.kind == crate::skills::Kind::Skill && targets.contains(&c.target.as_str())) {
                    push(s.name, s.description);
                }
            }
        }
    }
    out
}

pub fn start(kind: Kind, mut opts: Opts, events: Events) -> Handle {
    let (tx, rx) = channel();
    let me = tx.clone();
    std::thread::spawn(move || {
        // Offer the disk's skills at once; the backend's own list follows on session init.
        if let Some(home) = dirs::home_dir() {
            let preloaded = preloaded_skills(kind, &home, &opts.cwd);
            if !preloaded.is_empty() {
                let _ = events.send(super::event::Ev::Skills(preloaded));
            }
        }
        // The one place every backend starts: while "Alles lokal" is on, only the local one.
        if kind != Kind::Local && crate::net_lock::locked() {
            let _ = events.send(super::event::Ev::Exited(format!("“Alles lokal” is on: {} isn't started, only a local model (local/…).", kind.id())));
            return;
        }
        // Only Claude Code can be held to reading files (see `claude::restrict`).
        let outside = super::config::outside();
        if outside && kind != Kind::Claude {
            let _ = events.send(super::event::Ev::Exited(format!("Someone else's message started this chat, so it only runs on Claude, not on {}.", kind.id())));
            return;
        }
        match kind {
        Kind::ChatGpt => chatgpt::run(opts, rx, events),
        Kind::Local => local::run(opts, rx, events),
        _ => {
            // The CLIs reach `bg` through winfer's MCP server; send those calls here, so the
            // tasks show in winfer code's task list and end with this backend.
            let owner = format!("code-{:016x}", rand::random::<u64>());
            // `bg` and `edit` run right here, past the app's check of what such a chat may use.
            if crate::harness::tools::bg_enabled() && !outside {
                crate::harness::bg::route_mcp(&mut opts.mcp, &owner);
                opts.bg_owner = owner.clone();
                let sink = events.clone();
                let mine = owner.clone();
                crate::harness::bg::listen(move |u| {
                    if u.owner() != mine {
                        return;
                    }
                    let (task, note) = u.task_event();
                    let _ = sink.send(super::event::Ev::Task(task));
                    if let Some(note) = note {
                        let _ = sink.send(super::event::Ev::BgNote(note));
                    }
                });
            }
            match kind {
                Kind::Claude => claude::run(opts, rx, me, events),
                Kind::Agy => agy::run(opts, rx, me, events),
                Kind::Grok => grok::run(kind, opts, rx, me, events),
                Kind::Cursor => cursor::run(opts, rx, me, events),
                Kind::OpenCode => opencode::run(opts, rx, me, events),
                Kind::Pi => pi::run(opts, rx, me, events),
                Kind::Muse => muse::run(opts, rx, me, events),
                _ => codex::run(opts, rx, me, events),
            }
            crate::harness::bg::stop_owner(&owner);
            crate::harness::bg::remove_asker(&owner);
            crate::harness::edits::forget(&owner, 0);
        }
        }
    });
    Handle { tx }
}

/// A child process speaking JSON lines: stdout lines arrive on the backend's channel as
/// [`In::Line`], stderr is kept for error messages.
pub struct LineProcess {
    pub child: Child,
    pub stdin: Option<ChildStdin>,
    pub stderr: Arc<Mutex<String>>,
    reaped: bool,
}

impl LineProcess {
    pub fn spawn(program: &str, args: &[String], envs: &[(&str, &str)], cwd: &std::path::Path, tx: Sender<In>) -> Result<Self, String> {
        let launcher = crate::env::launcher(program).ok_or_else(|| format!("`{program}` isn't installed (not on PATH)"))?;
        let mut cmd = Command::new(&launcher.program);
        cmd.args(&launcher.args).args(args).envs(envs.iter().copied()).current_dir(cwd);
        cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
        crate::env::no_window(&mut cmd);
        let mut child = cmd.spawn().map_err(|e| format!("couldn't start {program}: {e}"))?;
        let stdin = child.stdin.take().ok_or("no stdin")?;
        let stdout = child.stdout.take().ok_or("no stdout")?;
        let mut err = child.stderr.take().ok_or("no stderr")?;
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                let Ok(line) = line else { break };
                if tx.send(In::Line(line)).is_err() {
                    return;
                }
            }
            let _ = tx.send(In::Closed);
        });
        let stderr = Arc::new(Mutex::new(String::new()));
        let sink = stderr.clone();
        std::thread::spawn(move || {
            let mut buf = [0u8; 4096];
            while let Ok(n) = err.read(&mut buf) {
                if n == 0 {
                    break;
                }
                let mut s = sink.lock().unwrap();
                s.push_str(&String::from_utf8_lossy(&buf[..n]));
                let extra = s.len().saturating_sub(8000);
                if extra > 0 {
                    let cut = s.ceil_char_boundary(extra);
                    s.drain(..cut);
                }
            }
        });
        Ok(LineProcess { child, stdin: Some(stdin), stderr, reaped: false })
    }

    pub fn write(&mut self, value: &Value) -> Result<(), String> {
        use std::io::Write;
        let stdin = self.stdin.as_mut().ok_or_else(|| "stdin closed".to_string())?;
        let mut line = value.to_string();
        line.push('\n');
        stdin.write_all(line.as_bytes()).and_then(|_| stdin.flush()).map_err(|e| e.to_string())
    }

    fn wait_exit(&mut self, max: std::time::Duration) -> bool {
        let deadline = std::time::Instant::now() + max;
        loop {
            match self.child.try_wait() {
                Ok(Some(_)) | Err(_) => {
                    self.reaped = true;
                    return true;
                }
                Ok(None) => {}
            }
            let now = std::time::Instant::now();
            if now >= deadline {
                return false;
            }
            std::thread::sleep((deadline - now).min(std::time::Duration::from_millis(20)));
        }
    }

    /// Force-kills the child and all of its descendants (MCP servers, subshells) and reaps it.
    pub fn kill_tree(&mut self) {
        self.stdin.take();
        if self.reaped {
            return;
        }
        #[cfg(unix)]
        kill_pids(&descendants(self.child.id()));
        #[cfg(windows)]
        {
            let mut cmd = std::process::Command::new("taskkill");
            cmd.args(["/T", "/F", "/PID", &self.child.id().to_string()]);
            let _ = crate::env::no_window(&mut cmd).output();
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
        self.reaped = true;
    }

    /// Gracefully shuts down the child (closing stdin for EOF, then `SIGTERM` on Unix) and
    /// falls back to [`Self::kill_tree`]. Descendants are listed before the child is asked to go:
    /// once it exits they're reparented and can no longer be found from its pid, so whatever of
    /// them outlives it (an MCP server that ignores EOF) is killed by that list.
    pub fn terminate(&mut self) {
        if self.reaped {
            return;
        }
        #[cfg(unix)]
        let tree = descendants(self.child.id());
        self.stdin.take();
        if self.wait_exit(std::time::Duration::from_millis(400)) {
            #[cfg(unix)]
            kill_pids(&tree);
            return;
        }
        #[cfg(unix)]
        {
            let pid = self.child.id() as i32;
            // SAFETY: `self.child` has not been reaped yet (`wait_exit` returned false).
            unsafe { libc::kill(pid, libc::SIGTERM) };
            if self.wait_exit(std::time::Duration::from_secs(1)) {
                kill_pids(&tree);
                return;
            }
            // Children it started since the listing go with `kill_tree`'s own.
            kill_pids(&tree);
        }
        self.kill_tree();
    }

    /// Everything the process has written to stderr so far.
    pub fn stderr_text(&self) -> String {
        self.stderr.lock().unwrap().to_string()
    }

    /// Why the process ended, from the tail of its stderr (warnings don't count).
    pub fn exit_reason(&mut self) -> String {
        let status = if self.reaped { None } else { self.child.try_wait().ok().flatten() };
        if status.is_some() {
            self.reaped = true;
        }
        let err = self.stderr.lock().unwrap();
        if let Some(why) = disk_full_reason(&err) {
            return why;
        }
        let tail = failure_tail(&err);
        match (status, tail.is_empty()) {
            (_, false) => tail.join("\n"),
            (Some(s), true) => format!("exited ({s})"),
            (None, true) => "stopped responding".into(),
        }
    }
}

/// A `warning: ...` line on stderr: the CLI carries on, so it is no reason for a stop.
pub(crate) fn is_warning_line(line: &str) -> bool {
    line.trim_start().to_ascii_lowercase().starts_with("warning:")
}

/// A clear message when the process died because the disk is full (the Go runtime of agy then
/// aborts with a goroutine dump, whose tail says nothing about the cause).
pub(crate) fn disk_full_reason(stderr: &str) -> Option<String> {
    let low = stderr.to_ascii_lowercase();
    if !(low.contains("no space left on device") || low.contains("enospc")) {
        return None;
    }
    let first = stderr.lines().find(|l| l.to_ascii_lowercase().contains("no space left on device"));
    let path = first.and_then(|l| l.split("mkdir ").nth(1).or_else(|| l.split("open ").nth(1))).and_then(|r| r.split(": no space").next()).unwrap_or("");
    Some(if path.is_empty() {
        "The disk is full (no space left on device). Free up disk space and send the task again.".into()
    } else {
        format!("The disk is full (no space left on device, writing {path}). Free up disk space and send the task again.")
    })
}

/// The last non-blank, non-warning stderr lines (at most 6), the real reason a process failed.
pub(crate) fn failure_tail(stderr: &str) -> Vec<&str> {
    let mut tail: Vec<&str> = stderr.lines().filter(|l| !l.trim().is_empty() && !is_warning_line(l)).rev().take(6).collect();
    tail.reverse();
    tail
}

impl Drop for LineProcess {
    fn drop(&mut self) {
        self.stdin.take();
        if self.reaped {
            return;
        }
        if matches!(self.child.try_wait(), Ok(Some(_))) {
            self.reaped = true;
            return;
        }
        self.kill_tree();
    }
}

/// `(pid, ppid)` of every process, from `ps`.
#[cfg(unix)]
fn process_table() -> Vec<(u32, u32)> {
    let out = Command::new("ps").args(["-A", "-o", "pid=,ppid="]).output().map(|o| String::from_utf8_lossy(&o.stdout).into_owned()).unwrap_or_default();
    out.lines()
        .filter_map(|l| {
            let mut it = l.split_whitespace().map(|n| n.parse::<u32>().ok());
            Some((it.next()??, it.next()??))
        })
        .collect()
}

/// `root`'s descendants in `table`, parents before their children (`root` itself excluded).
#[cfg(any(unix, test))]
fn descendants_in(root: u32, table: &[(u32, u32)]) -> Vec<u32> {
    let mut tree = vec![root];
    let mut i = 0;
    while i < tree.len() {
        let parent = tree[i];
        for &(p, pp) in table {
            if pp == parent && p != root && !tree.contains(&p) {
                tree.push(p);
            }
        }
        i += 1;
    }
    tree.remove(0);
    tree
}

/// The running descendants of `root` (MCP servers, shells and what they started).
#[cfg(unix)]
pub(crate) fn descendants(root: u32) -> Vec<u32> {
    descendants_in(root, &process_table())
}

/// SIGKILLs `pids`, deepest first so nothing gets to respawn a child that's already gone.
#[cfg(unix)]
pub(crate) fn kill_pids(pids: &[u32]) {
    for &pid in pids.iter().rev() {
        // SAFETY: plain kill(2); a pid that's gone already just returns ESRCH.
        unsafe { libc::kill(pid as i32, libc::SIGKILL) };
    }
}

/// Every model the picker offers, from all backends that are available (slow: run off-thread).
pub fn all_models() -> Vec<ModelInfo> {
    // Each backend lists its own (asking its CLI, so some take seconds); one that isn't
    // installed lists nothing, so it doesn't show in the picker.
    let listers: [fn() -> Vec<ModelInfo>; 10] = [chatgpt::models, local::models, claude::models, codex::models, agy::models, grok::models, cursor::models, opencode::models, pi::models, muse::models];
    let (tx, rx) = channel::<Vec<ModelInfo>>();
    for list in listers {
        let tx = tx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(list());
        });
    }
    drop(tx);
    let mut all: Vec<ModelInfo> = rx.iter().flatten().collect();
    let order = |m: &ModelInfo| match m.spec.split('/').next() {
        Some("chatgpt") => 0,
        Some("claude") => 1,
        Some("codex") => 2,
        Some("agy") => 3,
        Some("grok") => 4,
        Some("cursor") => 5,
        Some("opencode") => 6,
        Some("muse") => 7,
        Some("local") => 8,
        _ => 9,
    };
    all.sort_by_key(order);
    all
}

/// After killing a CLI for a restart: waits (briefly) for its output to end, holding on to the
/// commands that come meanwhile. Returns false if it didn't end in time, so its late
/// [`In::Closed`] is to be ignored.
pub fn drain_closed(rx: &Receiver<In>, held: &mut Vec<Cmd>) -> bool {
    let until = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        match rx.recv_timeout(until.saturating_duration_since(std::time::Instant::now())) {
            Ok(In::Closed) => return true,
            Ok(In::Cmd(cmd)) => held.push(cmd),
            Ok(In::Line(_)) => {}
            Err(_) => return false,
        }
    }
}

/// Default idle duration before a long-lived backend CLI process is put to sleep and later
/// seamlessly resumed on the next turn. Overridable via `WINFER_IDLE_SLEEP_SECS` (`0` disables).
pub const DEFAULT_IDLE_SLEEP_SECS: u64 = 180;

fn parse_idle_sleep_secs(raw: Option<&str>) -> Option<std::time::Duration> {
    match raw.and_then(|v| v.trim().parse::<u64>().ok()) {
        Some(0) => None,
        Some(secs) => Some(std::time::Duration::from_secs(secs)),
        None => Some(std::time::Duration::from_secs(DEFAULT_IDLE_SLEEP_SECS)),
    }
}

/// Idle auto-sleep timer for long-lived CLI backends (`claude`, `agy`, `codex`).
///
/// Tracks `idle_since` only while the child process is awake and eligible to sleep (`can_sleep`),
/// so busy, sleeping, or non-resumable bridges incur zero polling.
pub struct IdleSleep {
    timeout: Option<std::time::Duration>,
    idle_since: Option<std::time::Instant>,
}

impl IdleSleep {
    pub fn from_env() -> Self {
        let raw = std::env::var("WINFER_IDLE_SLEEP_SECS").ok();
        Self::new(parse_idle_sleep_secs(raw.as_deref()))
    }

    pub fn new(timeout: Option<std::time::Duration>) -> Self {
        Self { timeout, idle_since: None }
    }

    /// Updates `idle_since` for the current state: arms it when awake and eligible to sleep,
    /// clears it otherwise.
    pub fn sync(&mut self, awake: bool, can_sleep: bool, now: std::time::Instant) {
        if self.timeout.is_none() || !awake || !can_sleep {
            self.idle_since = None;
        } else {
            self.idle_since.get_or_insert(now);
        }
    }

    /// Resets the idle countdown on activity (commands, output) if currently armed.
    pub fn touch(&mut self, now: std::time::Instant) {
        if self.idle_since.is_some() {
            self.idle_since = Some(now);
        }
    }

    /// Clears the idle timer when transitioning to sleep.
    pub fn on_sleep(&mut self) {
        self.idle_since = None;
    }

    /// Clears the idle timer when waking the child process.
    pub fn on_wake(&mut self) {
        self.idle_since = None;
    }

    /// Remaining wait before auto-sleep triggers, or `None` when disabled, sleeping, or ineligible.
    pub fn remaining(&self, now: std::time::Instant) -> Option<std::time::Duration> {
        let timeout = self.timeout?;
        let since = self.idle_since?;
        Some(timeout.saturating_sub(now.saturating_duration_since(since)))
    }

    /// Whether the child process has been continuously idle long enough to sleep.
    pub fn due(&self, now: std::time::Instant) -> bool {
        self.remaining(now).is_some_and(|d| d.is_zero())
    }
}

/// Waits for the next message, giving up once the receiver closes.
pub fn recv(rx: &Receiver<In>) -> Option<In> {
    rx.recv().ok()
}

/// Waits for the next message, or at most `timeout` if set (`Some(None)` on timeout, `None` when
/// the receiver closes). With `timeout == None`, blocks indefinitely with zero polling.
pub fn recv_until(rx: &Receiver<In>, timeout: Option<std::time::Duration>) -> Option<Option<In>> {
    match timeout {
        None => rx.recv().ok().map(Some),
        Some(t) => match rx.recv_timeout(t) {
            Ok(msg) => Some(Some(msg)),
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => Some(None),
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => None,
        },
    }
}

/// [`recv`] for a bridge that may be waiting out a usage limit or an idle-sleep timer:
/// `Some(None)` when either timer fires.
pub fn recv_or_wake(rx: &Receiver<In>, wait: &LimitWait, idle: &IdleSleep, now: std::time::Instant) -> Option<Option<In>> {
    let timeout = match (wait.timeout(), idle.remaining(now)) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (Some(a), None) => Some(a),
        (None, Some(b)) => Some(b),
        (None, None) => None,
    };
    recv_until(rx, timeout)
}

#[cfg(test)]
mod limit_wait_tests {
    use super::{Cmd, Ev, LimitWait, UserMsg, now_ms};

    fn msg(text: &str) -> UserMsg {
        UserMsg { text: text.into(), ..Default::default() }
    }

    fn states(rx: &std::sync::mpsc::Receiver<Ev>) -> Vec<(Option<i64>, usize)> {
        rx.try_iter().filter_map(|e| match e { Ev::LimitWait { until, queued } => Some((until, queued)), _ => None }).collect()
    }

    #[test]
    fn a_wait_looks_for_another_account_and_can_be_cancelled() {
        let (tx, rx) = std::sync::mpsc::channel();
        let mut w = LimitWait::default();
        assert!(!w.recheck(now_ms() + 3_600_000), "nothing to look for while not waiting");
        w.start(Some(now_ms() + 3_600_000), &tx);
        // The bridge wakes for the next look long before the reset.
        assert!(w.timeout().unwrap() <= std::time::Duration::from_millis(super::RECHECK_MS as u64));
        let now = now_ms();
        assert!(!w.recheck(now));
        assert!(w.recheck(now + super::RECHECK_MS));
        assert!(!w.recheck(now + super::RECHECK_MS + 1), "once per interval");
        // A move away keeps the queued messages for after it.
        assert!(w.intercept(Cmd::Send(msg("later")), &tx).is_none());
        // A move asked for reaches the bridge even while waiting.
        assert!(matches!(w.intercept(Cmd::Failover("claude:default".into()), &tx), Some(Cmd::Failover(_))));
        states(&rx);
        w.cancel(&tx);
        assert!(!w.waiting() && !w.due());
        assert_eq!(states(&rx), vec![(None, 1)]);
        assert_eq!(w.next(&tx).map(|m| m.text), Some("later".to_string()));
    }

    #[test]
    fn holds_messages_until_the_reset_then_sends_them_in_order() {
        let (tx, rx) = std::sync::mpsc::channel();
        let mut w = LimitWait::default();
        assert!(w.timeout().is_none());
        let reset = now_ms() + 3_600_000;
        w.start(Some(reset), &tx);
        assert!(w.waiting() && !w.due());
        assert_eq!(states(&rx), vec![(Some(reset + 60_000), 0)]);
        // Messages and steers wait; other commands go through.
        assert!(w.intercept(Cmd::Send(msg("a")), &tx).is_none());
        assert!(w.intercept(Cmd::Steer(msg("b")), &tx).is_none());
        assert!(matches!(w.intercept(Cmd::Compact, &tx), Some(Cmd::Compact)));
        assert_eq!(states(&rx).last(), Some(&(Some(reset + 60_000), 2)));
        assert!(w.next(&tx).is_none(), "nothing goes while waiting");
        // Due: continue, then the queue one at a time; a new message goes behind it.
        w.until = Some(now_ms() - 1);
        assert!(w.due());
        assert_eq!(w.resume(&tx).text, super::RESUME_PROMPT);
        assert!(w.timeout().is_none());
        assert!(w.intercept(Cmd::Send(msg("c")), &tx).is_none());
        let sent: Vec<String> = std::iter::from_fn(|| w.next(&tx)).map(|m| m.text).collect();
        assert_eq!(sent, ["a", "b", "c"]);
        assert_eq!(states(&rx).last(), Some(&(None, 0)));
        assert!(matches!(w.intercept(Cmd::Send(msg("d")), &tx), Some(Cmd::Send(_))));
    }

    #[test]
    fn esc_stops_waiting_and_drops_the_queue() {
        let (tx, rx) = std::sync::mpsc::channel();
        let mut w = LimitWait::default();
        w.start(None, &tx);
        // An unknown reset tries again in a while.
        assert!(w.until.is_some_and(|u| u - now_ms() > 25 * 60_000));
        let _ = w.intercept(Cmd::Send(msg("a")), &tx);
        assert!(w.intercept(Cmd::Interrupt, &tx).is_none(), "nothing runs to interrupt");
        assert!(!w.waiting() && w.next(&tx).is_none());
        assert_eq!(states(&rx).last(), Some(&(None, 0)));
        // Not waiting: Esc is for the running turn.
        assert!(matches!(w.intercept(Cmd::Interrupt, &tx), Some(Cmd::Interrupt)));
    }
}

#[cfg(test)]
mod preload_tests {
    use super::{preloaded_skills, Kind};
    use std::path::Path;

    fn skill(dir: &Path, desc: &str) {
        std::fs::create_dir_all(dir).unwrap();
        std::fs::write(dir.join("SKILL.md"), format!("---\nname: x\ndescription: {desc}\n---\nbody")).unwrap();
    }

    #[test]
    fn skills_are_available_before_the_session_starts() {
        let root = std::env::temp_dir().join(format!("winfer-preload-skills-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let (home, cwd) = (root.join("home"), root.join("proj"));
        skill(&home.join(".claude/skills/graphify"), "Graphs");
        skill(&home.join(".codex/skills/wrangler"), "Workers");
        skill(&cwd.join(".claude/skills/projskill"), "Project");
        let names = |v: Vec<super::Skill>| v.iter().map(|s| s.name.clone()).collect::<Vec<_>>();
        // Claude sees its user + project skills, Codex its own; winfer's own loop (ChatGPT,
        // local/OpenAI-compatible models) and Muse all of them, so `/name` is a skill call there too.
        assert_eq!(names(preloaded_skills(Kind::Claude, &home, &cwd)), ["graphify", "projskill"]);
        assert_eq!(names(preloaded_skills(Kind::Codex, &home, &cwd)), ["wrangler"]);
        for kind in [Kind::ChatGpt, Kind::Local, Kind::Muse] {
            assert_eq!(names(preloaded_skills(kind, &home, &cwd)), ["graphify", "wrangler", "projskill"], "{kind:?}");
        }
        let _ = std::fs::remove_dir_all(&root);
    }
}

#[cfg(test)]
mod account_tests {
    use super::{needs_sign_in, now_ms, quota_reached, signed_out, span_ms, usage_limit};

    #[test]
    fn recognizes_antigravitys_stops() {
        let at = quota_reached("error: Individual quota reached. Contact your administrator to enable overages. Resets in 73h57m49s.\nAGY_ERROR: {}").unwrap().unwrap();
        assert!((at - now_ms() - 266_269_000).abs() < 5_000);
        assert_eq!(quota_reached("Third-party quota reached."), Some(None));
        assert_eq!(quota_reached("429 RESOURCE_EXHAUSTED"), Some(None));
        assert_eq!(quota_reached("no space left on device"), None);
        assert_eq!((span_ms("2 hours, 5 min"), span_ms("1d 2h"), span_ms("soon"), span_ms("5")), (7_500_000, 93_600_000, 0, 0));
        assert!(needs_sign_in("Authentication required") && needs_sign_in("Error: not signed in (saved credentials are expired or revoked); run 'agy login' to sign in"));
        assert!(!needs_sign_in("Third-party quota reached."));
    }

    #[test]
    fn recognizes_usage_limits() {
        assert_eq!(usage_limit("Claude AI usage limit reached|1730000000"), Some(Some(1_730_000_000_000)));
        assert_eq!(usage_limit("You've hit your limit · resets 3pm (Europe/Berlin)"), Some(None));
        assert_eq!(usage_limit("You've hit your usage limit. Upgrade to Pro or try again later."), Some(None));
        assert_eq!(usage_limit("You've hit your 5-hour limit · resets 1:30am (Europe/Berlin)"), Some(None));
        assert_eq!(usage_limit("You've hit your weekly limit · resets Mon 9am"), Some(None));
        assert_eq!(usage_limit("You've hit your Opus limit."), Some(None));
        assert_eq!(usage_limit("You hit your stride, no limits here"), None);
        assert_eq!(usage_limit("Prompt is too long"), None);
        assert_eq!(usage_limit("context limit reached"), None);
    }

    #[test]
    fn recognizes_signed_out_accounts() {
        assert!(signed_out("Not logged in · Please run /login"));
        assert!(signed_out("Invalid API key · Please run /login"));
        assert!(signed_out("OAuth token revoked · Please run /login"));
        assert!(!signed_out("Claude AI usage limit reached|1730000000"));
        assert!(!signed_out("API Error: 500 Internal server error"));
        assert_eq!(usage_limit("Not logged in · Please run /login"), None);
    }
}

#[cfg(test)]
mod idle_sleep_tests {
    use super::{DEFAULT_IDLE_SLEEP_SECS, IdleSleep, In, LimitWait, descendants_in, now_ms, parse_idle_sleep_secs, recv_or_wake, recv_until};
    #[cfg(unix)]
    use super::LineProcess;
    use std::sync::mpsc::channel;
    use std::time::{Duration, Instant};

    const SEC: Duration = Duration::from_secs(1);

    #[test]
    fn env_value_sets_or_disables_the_timeout() {
        let default = Some(Duration::from_secs(DEFAULT_IDLE_SLEEP_SECS));
        assert_eq!(parse_idle_sleep_secs(None), default);
        assert_eq!(parse_idle_sleep_secs(Some("")), default);
        assert_eq!(parse_idle_sleep_secs(Some("soon")), default);
        assert_eq!(parse_idle_sleep_secs(Some("-5")), default);
        assert_eq!(parse_idle_sleep_secs(Some("0")), None, "0 turns idle sleep off");
        assert_eq!(parse_idle_sleep_secs(Some(" 45 ")), Some(Duration::from_secs(45)));
    }

    #[test]
    fn arms_only_while_awake_and_eligible() {
        let t0 = Instant::now();
        let mut idle = IdleSleep::new(Some(10 * SEC));
        idle.sync(true, false, t0);
        assert_eq!(idle.remaining(t0), None, "busy: no timer");
        idle.sync(false, true, t0);
        assert_eq!(idle.remaining(t0), None, "asleep: no timer");
        idle.sync(true, true, t0);
        assert_eq!(idle.remaining(t0), Some(10 * SEC));
        // Staying eligible keeps the original start instead of restarting the countdown.
        idle.sync(true, true, t0 + 4 * SEC);
        assert_eq!(idle.remaining(t0 + 4 * SEC), Some(6 * SEC));
        // Becoming ineligible (a turn starts) clears it.
        idle.sync(true, false, t0 + 5 * SEC);
        assert_eq!(idle.remaining(t0 + 5 * SEC), None);
        assert!(!idle.due(t0 + 100 * SEC));
    }

    #[test]
    fn disabled_timer_never_arms_or_fires() {
        let t0 = Instant::now();
        let mut idle = IdleSleep::new(None);
        idle.sync(true, true, t0);
        idle.touch(t0);
        assert_eq!(idle.remaining(t0), None);
        assert!(!idle.due(t0 + 1_000_000 * SEC));
    }

    #[test]
    fn activity_restarts_the_countdown_and_fires_after_the_timeout() {
        let t0 = Instant::now();
        let mut idle = IdleSleep::new(Some(10 * SEC));
        // Touching an unarmed timer doesn't arm it.
        idle.touch(t0);
        assert_eq!(idle.remaining(t0), None);
        idle.sync(true, true, t0);
        assert!(!idle.due(t0 + 9 * SEC));
        idle.touch(t0 + 9 * SEC);
        assert!(!idle.due(t0 + 18 * SEC), "output/commands restart it");
        assert!(idle.due(t0 + 19 * SEC));
        assert_eq!(idle.remaining(t0 + 30 * SEC), Some(Duration::ZERO));
    }

    #[test]
    fn sleeping_and_waking_clear_the_timer() {
        let t0 = Instant::now();
        let mut idle = IdleSleep::new(Some(SEC));
        idle.sync(true, true, t0);
        assert!(idle.due(t0 + SEC));
        idle.on_sleep();
        assert!(!idle.due(t0 + SEC));
        idle.sync(true, true, t0 + 2 * SEC);
        idle.on_wake();
        assert_eq!(idle.remaining(t0 + 2 * SEC), None);
        // Re-armed from the next idle moment, not from before the wake.
        idle.sync(true, true, t0 + 3 * SEC);
        assert!(!idle.due(t0 + 3 * SEC + SEC / 2));
    }

    #[test]
    fn recv_until_times_out_delivers_and_ends() {
        let (tx, rx) = channel();
        assert!(matches!(recv_until(&rx, Some(Duration::from_millis(10))), Some(None)));
        tx.send(In::Closed).unwrap();
        assert!(matches!(recv_until(&rx, Some(SEC)), Some(Some(In::Closed))));
        tx.send(In::Line("x".into())).unwrap();
        assert!(matches!(recv_until(&rx, None), Some(Some(In::Line(l))) if l == "x"));
        drop(tx);
        assert!(recv_until(&rx, None).is_none());
        assert!(recv_until(&rx, Some(SEC)).is_none());
    }

    #[test]
    fn recv_or_wake_wakes_for_the_earlier_timer() {
        let (_tx, rx) = channel::<In>();
        let (events, _ev) = channel();
        let now = Instant::now();
        // An armed idle timer wakes the loop even without a usage-limit wait.
        let mut idle = IdleSleep::new(Some(Duration::from_millis(30)));
        idle.sync(true, true, now);
        let start = Instant::now();
        assert!(matches!(recv_or_wake(&rx, &LimitWait::default(), &idle, now), Some(None)));
        assert!(start.elapsed() < 5 * SEC);
        // A usage-limit wait that's further off doesn't delay the idle timer.
        let mut wait = LimitWait::default();
        wait.start(Some(now_ms() + 3_600_000), &events);
        let start = Instant::now();
        assert!(matches!(recv_or_wake(&rx, &wait, &idle, Instant::now()), Some(None)));
        assert!(start.elapsed() < 5 * SEC);
        // A sooner usage-limit reset wins over a long idle timer.
        let mut long = IdleSleep::new(Some(3600 * SEC));
        long.sync(true, true, Instant::now());
        wait.until = Some(now_ms() + 20);
        let start = Instant::now();
        assert!(matches!(recv_or_wake(&rx, &wait, &long, Instant::now()), Some(None)));
        assert!(start.elapsed() < 5 * SEC);
    }

    #[test]
    fn recv_or_wake_blocks_without_timers() {
        let (tx, rx) = channel();
        let idle = IdleSleep::new(Some(SEC)); // never synced: unarmed
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(50));
            let _ = tx.send(In::Line("late".into()));
        });
        assert!(matches!(recv_or_wake(&rx, &LimitWait::default(), &idle, Instant::now()), Some(Some(In::Line(l))) if l == "late"));
        assert!(recv_or_wake(&rx, &LimitWait::default(), &idle, Instant::now()).is_none(), "sender gone");
    }

    #[test]
    fn descendants_walk_the_whole_tree_without_the_root_or_strangers() {
        // 10 → 11 → 13, 10 → 12; 20 is unrelated; 1 → 10 is the root's own parent.
        let table = [(1, 0), (10, 1), (11, 10), (12, 10), (13, 11), (20, 1), (21, 20)];
        assert_eq!(descendants_in(10, &table), vec![11, 12, 13]);
        assert_eq!(descendants_in(13, &table), Vec::<u32>::new());
        // A pid-reuse cycle can't loop forever.
        assert_eq!(descendants_in(5, &[(5, 6), (6, 5)]), vec![6]);
    }

    #[cfg(unix)]
    fn alive(pid: u32) -> bool {
        // SAFETY: signal 0 only checks that the pid exists.
        unsafe { libc::kill(pid as i32, 0) == 0 }
    }

    #[cfg(unix)]
    fn gone_soon(pid: u32) -> bool {
        let until = Instant::now() + 5 * SEC;
        while Instant::now() < until {
            if !alive(pid) {
                return true;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        false
    }

    /// A shell standing in for an agent CLI: it starts a long-lived helper (an MCP server that
    /// ignores stdin EOF), reports its pid and exits once stdin closes.
    #[cfg(unix)]
    fn agent_with_helper() -> (LineProcess, u32, std::sync::mpsc::Receiver<In>) {
        let (tx, rx) = channel();
        let script = "sleep 300 </dev/null >/dev/null 2>&1 & echo $!; cat >/dev/null".to_string();
        let proc = LineProcess::spawn("sh", &["-c".into(), script], &[], &std::env::temp_dir(), tx).unwrap();
        let helper = match rx.recv_timeout(5 * SEC) {
            Ok(In::Line(l)) => l.trim().parse().unwrap(),
            _ => panic!("no helper pid"),
        };
        assert!(alive(helper));
        (proc, helper, rx)
    }

    #[cfg(unix)]
    #[test]
    fn terminate_lets_the_cli_exit_and_kills_helpers_it_leaves_behind() {
        let (mut proc, helper, rx) = agent_with_helper();
        let root = proc.child.id();
        let start = Instant::now();
        proc.terminate();
        assert!(start.elapsed() < Duration::from_millis(1500), "EOF was enough: no SIGTERM/SIGKILL wait");
        assert!(proc.write(&serde_json::json!({})).is_err(), "stdin is closed");
        assert!(gone_soon(helper), "orphaned helper killed");
        assert!(!alive(root), "child reaped (no zombie)");
        assert!(matches!(rx.recv_timeout(5 * SEC), Ok(In::Closed)));
        // Idempotent, and Drop after terminate does nothing more.
        proc.terminate();
        proc.kill_tree();
    }

    #[cfg(unix)]
    #[test]
    fn terminate_escalates_when_the_cli_ignores_eof_and_sigterm() {
        let (tx, rx) = channel();
        let script = "trap '' TERM; sleep 300 </dev/null >/dev/null 2>&1 & echo $!; while :; do sleep 1; done".to_string();
        let mut proc = LineProcess::spawn("sh", &["-c".into(), script], &[], &std::env::temp_dir(), tx).unwrap();
        let helper: u32 = match rx.recv_timeout(5 * SEC) {
            Ok(In::Line(l)) => l.trim().parse().unwrap(),
            _ => panic!("no helper pid"),
        };
        let root = proc.child.id();
        proc.terminate();
        assert!(!alive(root));
        assert!(gone_soon(helper));
    }

    #[cfg(unix)]
    #[test]
    fn dropping_a_running_process_kills_its_tree() {
        let (proc, helper, _rx) = agent_with_helper();
        let root = proc.child.id();
        drop(proc);
        assert!(!alive(root), "child killed and reaped");
        assert!(gone_soon(helper));
    }
}

#[cfg(test)]
mod stderr_tests {
    use super::*;

    #[test]
    fn warnings_are_not_failures() {
        let w = "warning: --mode auto is not available for this account; continuing in the default mode.";
        assert!(is_warning_line(w));
        assert!(is_warning_line("  Warning: x"));
        assert!(!is_warning_line("error: Individual quota reached."));
        assert!(failure_tail(w).is_empty());
        let go = "E1202 14:39 errorreport.go: run_command: failed to log: open /Users/x/.gemini/antigravity-cli/brain/b/tasks/task-82.log: no space left on device\nSIGABRT: abort\nPC=0x1 m=0";
        let why = disk_full_reason(go).unwrap();
        assert!(why.starts_with("The disk is full") && why.contains("task-82.log"), "{why}");
        assert!(disk_full_reason(w).is_none());
        assert_eq!(failure_tail(&format!("{w}\nerror: boom\n\n")), vec!["error: boom"]);
    }
}
