//! One winfer code pane's transcript and session state (port of `features/code/store.ts`).
//! `apply` is the reducer the events go through.

use super::compaction::{Compaction, Phase, Report};
use super::names::{is_spec, remember_resolved};
use serde_json::Value;
use super::protocol::*;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

pub fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

static SEQ: AtomicU64 = AtomicU64::new(0);

fn key() -> String {
    format!("k{}", SEQ.fetch_add(1, Ordering::Relaxed) + 1)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Attachment {
    /// Base64 data (no `data:` prefix); empty for a desktop path.
    pub data: String,
    pub mime: String,
    pub name: String,
    /// Local drop: the backend can read the original file directly.
    pub path: Option<String>,
}

/// Splits attachments into inline base64 images and file entries for `Cmd::Send`.
pub fn pack_attachments(attachments: &[Attachment]) -> (Vec<ImageData>, Vec<FileData>) {
    let is_image = |a: &&Attachment| a.path.is_none() && a.mime.starts_with("image/");
    let images = attachments
        .iter()
        .filter(is_image)
        .map(|a| ImageData { mime: a.mime.clone(), data: a.data.clone() })
        .collect();
    let files = attachments
        .iter()
        .filter(|a| !is_image(a))
        .map(|a| FileData { name: a.name.clone(), data: a.path.is_none().then(|| a.data.clone()), path: a.path.clone() })
        .collect();
    (images, files)
}

/// The picture files among a message's `files` (their paths), for its `Item::User::images`.
pub fn picture_paths<'a>(paths: impl Iterator<Item = &'a str>) -> impl Iterator<Item = String> {
    let is_picture = |p: &&str| p.rsplit_once('.').is_some_and(|(_, ext)| ["png", "jpg", "jpeg", "gif", "webp"].iter().any(|e| ext.eq_ignore_ascii_case(e)));
    paths.filter(is_picture).map(str::to_string)
}

/// Serializes attachments for Connect requests (`pane.new`, `send`).
pub fn attachments_to_json(attachments: &[Attachment]) -> Value {
    Value::Array(
        attachments
            .iter()
            .map(|a| {
                let mut obj = serde_json::json!({
                    "name": a.name,
                    "mime": a.mime,
                });
                if let Some(path) = a.path.as_deref().filter(|p| !p.is_empty()) {
                    obj["path"] = Value::String(path.to_string());
                } else if !a.data.is_empty() {
                    obj["data"] = Value::String(a.data.clone());
                }
                obj
            })
            .collect(),
    )
}

/// Parses attachments sent over Connect (`pane.new`, `send`), ignoring malformed entries.
pub fn attachments_from_json(value: &Value) -> Vec<Attachment> {
    value
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|item| {
            let path = item["path"].as_str().map(str::trim).filter(|p| !p.is_empty()).map(str::to_string);
            let data = item["data"].as_str().unwrap_or_default().to_string();
            if path.is_none() && data.is_empty() {
                return None;
            }
            let mime = item["mime"].as_str().unwrap_or_default().to_string();
            let name = item["name"]
                .as_str()
                .map(str::trim)
                .filter(|n| !n.is_empty())
                .map(str::to_string)
                .or_else(|| {
                    path.as_deref()
                        .and_then(|p| std::path::Path::new(p).file_name())
                        .map(|n| n.to_string_lossy().into_owned())
                })
                .unwrap_or_else(|| "attachment".to_string());
            Some(Attachment { data: if path.is_some() { String::new() } else { data }, mime, name, path })
        })
        .collect()
}

/// How long the subagent tree stays after the last subagent finished.
pub const TREE_LINGER_MS: u64 = 5000;

/// Maximum plausible generation rate (tok/s), matching `harness::event::TurnTokens::MAX_RATE`.
const MAX_RATE: f32 = 1000.0;

/// Session-local task activity, recorded even while its popover is closed.
#[derive(Clone, Debug, Default)]
pub struct CodeTask {
    pub ev: TaskEv,
    pub started_at: u64,
    /// When it left `running` (done, failed or stopped), so its time stops counting.
    pub ended_at: Option<u64>,
    pub recent_lines: Vec<String>,
}

/// What one subagent did, shown when it's opened.
#[derive(Clone, Debug, Default)]
pub struct Sub {
    pub items: Vec<Item>,
    /// The user message (by item key) it was started under.
    pub turn: Option<String>,
    /// The item (by key) of the chat that started it after which it started, where its row shows.
    pub after: Option<String>,
    /// Known from a saved conversation only: its transcript is still to be asked for.
    pub unloaded: bool,
}

impl CodeTask {
    /// A subagent's task: not a background shell, workflow, monitor or the board of a swarm.
    pub fn is_subagent(&self) -> bool {
        self.ev.agent.as_deref().is_some_and(|a| !matches!(a, "workflow" | "monitor" | "swarm-board"))
    }

    pub fn running(&self) -> bool {
        self.ev.status.as_deref().is_none_or(|s| s == "running")
    }

    pub fn waiting(&self) -> bool {
        self.ev.status.as_deref() == Some("waiting")
    }

    pub fn active(&self) -> bool {
        self.running() || self.waiting()
    }

    pub fn is_swarm_board(&self) -> bool {
        self.ev.agent.as_deref() == Some("swarm-board")
    }

    /// Agents at work for the chat: a subagent, workflow or swarm, not a shell or monitor.
    pub fn is_agent_work(&self) -> bool {
        self.ev.agent.as_deref().is_some_and(|a| a != "monitor")
    }

    /// How long it ran, or has been running so far.
    pub fn elapsed_ms(&self, now: u64) -> u64 {
        self.ended_at.unwrap_or(now).saturating_sub(self.started_at)
    }
}

/// The swarm view: its timeline or all its messages, and what the inspector shows.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SwarmView {
    pub messages: bool,
    pub pick: Option<SwarmPick>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SwarmPick {
    Post(u64),
    Member(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sheet {
    TaskLog,
    Usage,
    Status,
    Help,
    Mcp,
    Login,
    Agents,
    Sessions,
    Btw,
    Compaction,
    Model,
    Effort,
    Mode,
    SubagentModel,
}

#[derive(Clone, Debug)]
pub struct Btw {
    pub id: String,
    pub question: String,
    pub answer: Option<String>,
    pub error: Option<String>,
}

#[derive(Clone, Debug)]
pub enum Item {
    /// `images`: pasted pictures as data URLs, then attached picture files by path (phones show those).
    User { key: String, text: String, at: u64, images: Vec<String> },
    Text { key: String, text: String, streaming: bool },
    Reasoning { key: String, text: String, streaming: bool, started: u64, ended: Option<u64> },
    Tool { key: String, name: String, title: String, input: Value, output: String, ok: Option<bool>, diff: Option<String>, started: u64, ended: Option<u64> },
    Notice { key: String, text: String, error: bool },
    Compaction { key: String, c: Compaction },
    /// Context handed off from one model/backend to another within the same conversation.
    Handoff { key: String, from_model: String, from_actual: Option<String>, to_model: String },
}

impl Item {
    pub fn key(&self) -> &str {
        match self {
            Item::User { key, .. } | Item::Text { key, .. } | Item::Reasoning { key, .. } | Item::Tool { key, .. } | Item::Notice { key, .. } | Item::Compaction { key, .. } | Item::Handoff { key, .. } => key,
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct Rate {
    pub last_tokens: u64,
    pub last_at: u64,
    pub tokens: u64,
    pub active_ms: u64,
    /// True right after the initial sample, an idle gap (`> IDLE_MS`), or a rebase (`count < last_tokens`):
    /// additional lines drained in the same millisecond PTY batch advance the baseline without adding
    /// tokens over `0ms`.
    resumed: bool,
}

impl Rate {
    /// Gaps longer than this between streamed counts (tool runs, waiting on the next request)
    /// don't count as generation time, matching `harness::event::Tps::IDLE`.
    const IDLE_MS: u64 = 3_000;

    pub fn sample(&mut self, at: u64, count: u64) {
        if self.last_at == 0 {
            self.last_at = at;
            self.last_tokens = count;
            self.resumed = true;
            return;
        }
        // Unchanged counts (e.g. context/cost-only or thought-only usage emits) must not move
        // `last_at`, otherwise elapsed generation time before the next token step is lost.
        if count == self.last_tokens {
            return;
        }
        if count < self.last_tokens {
            self.last_at = self.last_at.max(at);
            self.last_tokens = count;
            self.resumed = true;
            return;
        }
        let gap = at.saturating_sub(self.last_at);
        if gap > Self::IDLE_MS {
            self.last_at = at;
            self.last_tokens = count;
            self.resumed = true;
            return;
        }
        if gap == 0 && self.resumed {
            // Same-millisecond burst right after initial/idle/rebase: advance baseline only.
            self.last_tokens = count;
            return;
        }
        self.tokens += count - self.last_tokens;
        self.active_ms += gap;
        self.last_at = self.last_at.max(at);
        self.last_tokens = count;
        self.resumed = false;
    }

    pub fn rate(&self) -> Option<f32> {
        (self.tokens > 0 && self.active_ms >= 500)
            .then(|| self.tokens as f32 / (self.active_ms as f32 / 1000.0))
    }
}

pub struct CodeState {
    /// How often the transcript was thrown away (/clear, /new, resuming another chat).
    pub clears: u32,
    pub session: Option<String>,
    pub model: String,
    /// The model actually answering, when the backend resolved an alias.
    pub actual_model: Option<String>,
    pub models: Vec<ModelInfo>,
    /// The session has sent its model list (which may be empty).
    pub models_listed: bool,
    /// The `@` mention list; None until the composer first asks for it.
    pub files: Option<Vec<String>>,
    pub cwd: Option<String>,
    pub backend_session: Option<String>,
    pub title: Option<String>,
    pub branch: Option<String>,
    pub trim_at: u64,
    pub compact_at: u64,
    pub mcp: Vec<String>,
    pub sessions: Option<Vec<SessionInfo>>,
    /// The `/cost` sheet's context breakdown: None while it's read.
    pub breakdown: Option<(u64, Option<Vec<ContextPart>>)>,
    pub btw: Vec<Btw>,
    pub sheet: Option<Sheet>,
    pub rate: Option<Rate>,
    pub last_rate: Option<f32>,
    /// True once the backend has reported `turn_active_ms > 0` in this turn, so we never fall
    /// through to the legacy client-side `Rate` sampler for this turn.
    pub backend_timed: bool,
    pub turn_out_base: u64,
    pub log_task: Option<String>,
    pub task_log: Option<(String, Option<String>, Option<String>)>,
    /// The end of running tasks' logs by id, from `task_log` answers: the preview of a chat that
    /// runs on another machine, whose log files can't be read here.
    pub bg_tails: std::collections::HashMap<String, String>,
    /// The swarm board's posts, read, and the board (id, post count) they were last asked for.
    pub swarm_posts: Vec<super::swarm::Post>,
    pub swarm_asked: Option<(String, u64)>,
    /// The swarm's timeline, open in a window over the chat.
    pub swarm_view: Option<SwarmView>,
    pub mode: Mode,
    pub effort: String,
    pub ultracode: bool,
    pub sub_model: Option<String>,
    pub sub_effort: Option<String>,
    pub items: Vec<Item>,
    pub approvals: Vec<Approval>,
    pub tasks: Vec<CodeTask>,
    /// Subagent transcripts by task id.
    pub subs: std::collections::HashMap<String, Sub>,
    /// The thread's sub-agents that are panes, by pane id: the item (by key) they started after.
    pub pane_spots: std::collections::HashMap<String, String>,
    pub todos: Vec<Todo>,
    pub plan_done_at: Option<u64>,
    pub skills: Vec<String>,
    pub usage: Usage,
    pub busy: bool,
    pub turn_started: Option<u64>,
    /// Finished turns by their user message's item key: how long each worked (ms), if known.
    pub turn_times: std::collections::HashMap<String, Option<u64>>,
    /// Since when the running turn's time counts, and what each user message's turn has so far.
    turn_from: Option<u64>,
    spent: std::collections::HashMap<String, u64>,
    pub exited: Option<String>,
    /// Out of usage: when the session continues by itself (unix ms).
    pub paused_until: Option<u64>,
    /// Messages sent while out of usage that wait to go.
    pub queued: usize,
    /// The Claude Code / Codex account the session runs on, and its label.
    pub account: Option<String>,
    pub account_label: String,
    /// Commands queued for the transport (drained by the view).
    pub outbox: Vec<Cmd>,
    /// A plan handed over for approval, to open in the file viewer (taken by the app).
    pub show_plan: Option<String>,
    /// Which chat this is, for the hooks.
    pub surface: crate::hooks::Surface,
    /// A message was sent from here and its turn hasn't started yet: that turn gets timed.
    speed_armed: bool,
    /// The timed turn: when it started and when the first output arrived (unix ms). Only turns
    /// sent from here, so a remote pane's replayed history isn't reported.
    speed: Option<(u64, Option<u64>)>,
    /// True if the running turn emitted an error, suppressing bogus `turn_speed` telemetry.
    turn_errored: bool,
}

impl Default for CodeState {
    fn default() -> Self {
        Self {
            clears: 0,
            session: None, model: String::new(), actual_model: None, models: Vec::new(), models_listed: false, files: None, cwd: None, backend_session: None,
            title: None, branch: None, trim_at: 0, compact_at: 0, mcp: Vec::new(), sessions: None, breakdown: None, btw: Vec::new(),
            sheet: None, rate: None, last_rate: None, backend_timed: false, turn_out_base: 0, log_task: None, task_log: None, bg_tails: Default::default(), swarm_posts: Vec::new(), swarm_asked: None, swarm_view: None, mode: Mode::Ask, effort: "high".into(), ultracode: false, sub_model: None, sub_effort: None,
            items: Vec::new(), approvals: Vec::new(), tasks: Vec::new(), subs: Default::default(), pane_spots: Default::default(), todos: Vec::new(), plan_done_at: None, skills: Vec::new(),
            usage: Usage { window: 200_000, ..Default::default() }, busy: false, turn_started: None, turn_times: Default::default(), turn_from: None, spent: Default::default(), exited: None, paused_until: None, queued: 0,
            account: None,
            account_label: String::new(), outbox: Vec::new(),
            show_plan: None, surface: Default::default(), speed_armed: false, speed: None, turn_errored: false,
        }
    }
}

/// One event that adds to or changes a transcript: the conversation's or a subagent's.
fn apply_item(items: &mut Vec<Item>, ev: Ev) {
    match ev {
        Ev::TextDelta { id, text } => match find_last(items, |i| matches!(i, Item::Text { key, .. } if *key == id)) {
            Some(i) => {
                if let Item::Text { text: t, .. } = &mut items[i] {
                    t.push_str(&text);
                }
            }
            None => {
                close_reasoning(items);
                items.push(Item::Text { key: id, text, streaming: true });
            }
        },
        Ev::Text { id, text } => match find_last(items, |i| matches!(i, Item::Text { key, .. } if *key == id)) {
            Some(i) => items[i] = Item::Text { key: id, text, streaming: false },
            None => {
                close_reasoning(items);
                items.push(Item::Text { key: id, text, streaming: false });
            }
        },
        Ev::ReasoningDelta { id, text } => match find_last(items, |i| matches!(i, Item::Reasoning { key, .. } if *key == id)) {
            Some(i) => {
                if let Item::Reasoning { text: t, .. } = &mut items[i] {
                    t.push_str(&text);
                }
            }
            None => items.push(Item::Reasoning { key: id, text, streaming: true, started: now_ms(), ended: None }),
        },
        Ev::ReasoningEnd { id } => {
            if !id.is_empty() {
                if let Some(i) = find_last(items, |i| matches!(i, Item::Reasoning { key, .. } if *key == id)) {
                    if let Item::Reasoning { text, streaming, ended, .. } = &mut items[i] {
                        // Nothing to show (thinking the provider left out): no empty "Thought" row.
                        if text.trim().is_empty() {
                            items.remove(i);
                            return;
                        }
                        *streaming = false;
                        if ended.is_none() {
                            *ended = Some(now_ms());
                        }
                    }
                    return;
                }
            }
            close_reasoning(items);
        }
        Ev::ToolStart { id, name, title, input } => {
            // Upsert so early streaming tool starts refine their name/title/input in place
            // without duplicating the card when a second reporting path or final payload arrives.
            if let Some(i) = find_last(items, |i| matches!(i, Item::Tool { key, .. } if *key == id)) {
                if let Item::Tool { name: n, title: t, input: inp, .. } = &mut items[i] {
                    if !name.is_empty() {
                        *n = name;
                    }
                    if !title.is_empty() {
                        *t = title;
                    }
                    let has_input = !input.is_null() && !input.as_object().is_some_and(serde_json::Map::is_empty);
                    if has_input {
                        *inp = input;
                    }
                }
                return;
            }
            close_reasoning(items);
            items.push(Item::Tool { key: id, name, title, input, output: String::new(), ok: None, diff: None, started: now_ms(), ended: None });
        }
        Ev::ToolOutput { id, chunk } => {
            if let Some(i) = find_last(items, |i| matches!(i, Item::Tool { key, .. } if *key == id)) {
                if let Item::Tool { output, .. } = &mut items[i] {
                    output.push_str(&chunk);
                }
            }
        }
        Ev::ToolEnd { id, ok, output, diff } => {
            if let Some(i) = find_last(items, |i| matches!(i, Item::Tool { key, .. } if *key == id)) {
                if let Item::Tool { output: o, ok: k, diff: d, ended, .. } = &mut items[i] {
                    *k = Some(ok);
                    if !output.is_empty() {
                        *o = output;
                    }
                    *d = diff;
                    *ended = Some(now_ms());
                }
            }
        }
        _ => {}
    }
}

/// A saved transcript entry as the item it was.
fn restored_item(e: Restored) -> Item {
    if let Some(report) = e.compaction {
        return Item::Compaction { key: key(), c: Compaction::new(report) };
    }
    match e.role.as_str() {
        "user" => Item::User { key: key(), text: without_note(e.text), at: 0, images: Vec::new() },
        "assistant" => Item::Text { key: key(), text: e.text, streaming: false },
        "tool" => {
            let (name, title) = e.text.split_once('\t').unwrap_or((&e.text, ""));
            let input = if e.input.is_null() { input_from_title(name, title) } else { e.input };
            Item::Tool { key: key(), name: name.to_string(), title: title.to_string(), input, output: e.output.unwrap_or_default(), ok: Some(e.state.as_deref() != Some("failed")), diff: None, started: 0, ended: Some(0) }
        }
        "handoff" => match (e.from_model, e.to_model) {
            (Some(from_model), Some(to_model)) => Item::Handoff { key: key(), from_model, from_actual: e.from_actual, to_model },
            _ => Item::Notice { key: key(), text: e.text, error: false },
        },
        _ => Item::Notice { key: key(), text: e.text, error: false },
    }
}

/// Chats saved without tool inputs: a `show_image` row titled by its picture still shows it.
fn input_from_title(name: &str, title: &str) -> Value {
    let picture = [".png", ".jpg", ".jpeg", ".gif", ".webp"].iter().any(|ext| title.to_ascii_lowercase().ends_with(ext));
    if picture && winfer_backend::media::is_show_image(name) { serde_json::json!({ "path": title }) } else { Value::Null }
}

fn close_reasoning(items: &mut [Item]) {
    let now = now_ms();
    for i in items {
        if let Item::Reasoning { streaming, ended, .. } = i {
            if *streaming {
                *streaming = false;
                *ended = Some(now);
            }
        }
    }
}

/// Where something starting now belongs in a transcript: after the call that started it, else
/// after the last item. Thinking is skipped, an empty one is removed when it ends.
fn spot(items: &[Item], tool_id: Option<&str>) -> Option<String> {
    let call = tool_id.filter(|id| items.iter().any(|i| i.key() == *id)).map(str::to_string);
    call.or_else(|| items.iter().rev().find(|i| !matches!(i, Item::Reasoning { .. })).map(|i| i.key().to_string()))
}

fn find_last(items: &[Item], f: impl Fn(&Item) -> bool) -> Option<usize> {
    items.iter().rposition(f)
}

/// How a sent message shows in the transcript: the skill as `/name`, then attached files' names.
/// How the note `submit_noted` adds starts; a restored transcript shows the text without it.
pub const MENTION_NOTE: &str = "\n\n[winfer] The user mentioned these workspaces";

/// The same for the models the user mentioned.
pub const MODEL_NOTE: &str = "\n\n[winfer] The user mentioned these models";

/// The same for the paired machines the user mentioned.
pub const MACHINE_NOTE: &str = "\n\n[winfer] The user mentioned these machines";

/// How the note carrying Jarvis's memory excerpt starts (see `memory::tools::prompt_note`).
pub const MEMORY_NOTE: &str = "\n\n[winfer] Memory";

/// How the note on the user's own words in a thread a Teams message started begins
/// (`teams::desk::OWN_WORDS`).
pub const TEAMS_NOTE: &str = "\n\n[winfer] Teams:";

/// How the note on a request overheard in continuous listening starts (`listen::gate::NOTE`).
pub const LISTEN_NOTE: &str = "\n\n[winfer] Overheard";

/// A user message as the transcript shows it: without the notes added for the model.
pub fn without_note(text: String) -> String {
    match [MENTION_NOTE, MODEL_NOTE, MACHINE_NOTE, MEMORY_NOTE, TEAMS_NOTE, LISTEN_NOTE].iter().filter_map(|n| text.find(n)).min() {
        Some(i) => text[..i].to_string(),
        None => text,
    }
}

pub fn shown_text<'a>(text: &str, skill: Option<&str>, files: impl Iterator<Item = &'a str>) -> String {
    let mut shown = match skill {
        Some(s) => format!("/{s}{}", if text.is_empty() { String::new() } else { format!(" {text}") }),
        None => text.to_string(),
    };
    for name in files {
        shown.push_str(&format!("\n[File: {name}]"));
    }
    shown
}

impl CodeState {
    /// Whether the session's model list is still to come.
    pub fn models_loading(&self) -> bool {
        !self.models_listed && self.models.is_empty() && self.exited.is_none()
    }

    pub fn notice(&mut self, text: impl Into<String>) {
        self.items.push(Item::Notice { key: key(), text: text.into(), error: false });
    }

    /// A notice shown as an error.
    pub fn error(&mut self, text: impl Into<String>) {
        self.items.push(Item::Notice { key: key(), text: text.into(), error: true });
    }

    fn last_user_key(&self) -> Option<String> {
        self.items.iter().rev().find(|i| matches!(i, Item::User { .. })).map(|i| i.key().to_string())
    }

    /// The subagents in the order they started, each after the one that started it, with how deep
    /// it is nested. None while a swarm runs: its board and tree show those.
    pub fn subagents(&self) -> Vec<(&CodeTask, usize)> {
        if self.swarm_board().is_some() {
            return Vec::new();
        }
        let mut all: Vec<&CodeTask> = self.tasks.iter().filter(|t| t.is_subagent()).collect();
        all.sort_by_key(|t| t.started_at);
        let known: std::collections::HashSet<&str> = all.iter().map(|t| t.ev.id.as_str()).collect();
        let parent = |t: &CodeTask| t.ev.parent.as_deref().filter(|p| *p != t.ev.id && known.contains(p)).map(str::to_string);
        let mut out = Vec::with_capacity(all.len());
        let mut stack: Vec<(&CodeTask, usize)> = all.iter().rev().filter(|t| parent(t).is_none()).map(|t| (*t, 0)).collect();
        while let Some((task, depth)) = stack.pop() {
            out.push((task, depth));
            stack.extend(all.iter().rev().filter(|t| parent(t).as_deref() == Some(task.ev.id.as_str())).map(|t| (*t, depth + 1)));
        }
        out
    }

    /// A sub-agent pane of this chat just started: its row stays at this point of the transcript.
    pub fn pane_started(&mut self, pane_id: &str) {
        if let Some(after) = spot(&self.items, None) {
            self.pane_spots.insert(pane_id.to_string(), after);
        }
    }

    /// Panes whose start wasn't seen (a resumed chat, an undone turn) start here, so their row
    /// moves up with the transcript from now on.
    pub fn place_panes<'a>(&mut self, panes: impl Iterator<Item = &'a str>) {
        if !self.items.iter().any(|i| matches!(i, Item::User { .. })) {
            return;
        }
        for id in panes {
            if !self.pane_spots.get(id).is_some_and(|k| self.items.iter().any(|i| i.key() == k)) {
                self.pane_started(id);
            }
        }
    }

    /// The user message (by item key) whose turn a subagent belongs to: its outermost parent's.
    pub fn sub_turn(&self, id: &str) -> Option<&str> {
        let mut id = id;
        for _ in 0..self.tasks.len() {
            match self.tasks.iter().find(|t| t.ev.id == id).and_then(|t| t.ev.parent.as_deref()) {
                Some(p) if p != id && self.subs.contains_key(p) => id = p,
                _ => break,
            }
        }
        self.subs.get(id)?.turn.as_deref()
    }

    /// A subagent's transcript as its read-only chat shows it. One that sent nothing of its own
    /// (an agent winfer only hears about) shows what the call that started it returned.
    pub fn sub_transcript(&self, id: &str) -> Vec<Item> {
        let mut items = self.subs.get(id).map(|s| s.items.clone()).unwrap_or_default();
        if items.iter().any(|i| !matches!(i, Item::User { .. })) {
            return items;
        }
        let note = |text: &str| Item::Notice { key: format!("sub-note-{id}"), text: text.to_string(), error: false };
        if self.tasks.iter().any(|t| t.ev.id == id && t.active()) {
            items.push(note("Nothing from it yet."));
        } else if let Some(text) = self.task_output(id).filter(|t| !t.trim().is_empty()) {
            items.push(Item::Text { key: format!("sub-out-{id}"), text, streaming: false });
        } else {
            items.push(note("No transcript of this sub-agent was kept."));
        }
        items
    }

    /// What a subagent waits for the user to answer.
    pub fn sub_approval(&self, id: &str) -> Option<&Approval> {
        self.approvals.iter().find(|a| a.task.as_deref() == Some(id))
    }

    /// The request the chat on screen shows and its y / a / n keys answer: in a subagent's chat
    /// its own first, else the oldest.
    pub fn shown_approval(&self, sub: Option<&str>) -> Option<&Approval> {
        sub.and_then(|id| self.sub_approval(id)).or_else(|| self.approvals.first())
    }

    /// The model the session runs on right now, as a spec: what the backend resolved it to (on the
    /// asked model's backend), else what was asked. None while neither is known.
    pub fn running_model(&self) -> Option<String> {
        let asked = Some(self.model.as_str()).filter(|m| !m.is_empty());
        Some(match self.actual_model.as_deref().filter(|a| !a.is_empty()) {
            Some(a) if super::names::is_spec(a) => a.to_string(),
            Some(a) => asked.and_then(super::names::backend_of).map_or_else(|| a.to_string(), |(id, _)| format!("{id}/{a}")),
            None => asked?.to_string(),
        })
    }

    /// Whether subagents (or a workflow or swarm) are still at it, whatever the chat's own turn does.
    pub fn has_active_agents(&self) -> bool {
        self.tasks.iter().any(|t| t.is_agent_work() && t.active())
    }

    /// The subagents a thread's counts include: those of the latest turn, and earlier ones still
    /// running or asking.
    pub fn current_subagents(&self) -> Vec<(&CodeTask, usize)> {
        let latest = self.last_user_key();
        self.subagents().into_iter().filter(|(t, _)| t.active() || self.sub_approval(&t.ev.id).is_some() || self.sub_turn(&t.ev.id) == latest.as_deref()).collect()
    }

    /// How long a subagent worked, for the fold of its own chat: its prompt's turn.
    pub fn sub_turn_times(&self, id: &str) -> std::collections::HashMap<String, Option<u64>> {
        let prompt = self.subs.get(id).and_then(|s| s.items.iter().find(|i| matches!(i, Item::User { .. })));
        let ms = self.tasks.iter().find(|t| t.ev.id == id && !t.active()).and_then(|t| Some(t.ended_at?.saturating_sub(t.started_at))).filter(|ms| *ms >= 1000);
        prompt.map(|p| (p.key().to_string(), ms)).into_iter().collect()
    }

    /// Asks for a restored subagent's transcript, once.
    pub fn load_sub(&mut self, id: &str) {
        if let Some(sub) = self.subs.get_mut(id)
            && std::mem::take(&mut sub.unloaded)
        {
            self.outbox.push(Cmd::SubLog(id.to_string()));
        }
    }

    pub fn set_sheet(&mut self, sheet: Option<Sheet>) {
        if sheet == Some(Sheet::Btw) {
            self.btw.clear();
        }
        self.sheet = sheet;
    }

    /// The synthetic task carrying Antigravity's live `/swarm` board metadata and log path.
    pub fn swarm_board(&self) -> Option<&CodeTask> {
        self.tasks.iter().rev().find(|t| t.is_swarm_board())
    }

    /// The subagents (and `/swarm` workers) the live tree above the composer shows, in the order
    /// they started: running/waiting ones, those started in the current turn, and the full roster
    /// while a swarm is active. Shells and the synthetic `swarm-board` entry aren't listed as rows.
    /// Once none is active, the tree lingers `TREE_LINGER_MS` after the last one finished, then hides.
    pub fn tree_agents(&self, now: u64) -> Vec<&CodeTask> {
        let turn = self.busy.then_some(self.turn_started).flatten();
        let board_active = self.swarm_board().is_some_and(CodeTask::active);
        let mut out: Vec<&CodeTask> = self
            .tasks
            .iter()
            .filter(|t| {
                t.ev.agent.is_some()
                    && !t.is_swarm_board()
                    && (t.active() || board_active || turn.is_some_and(|at| t.started_at >= at))
            })
            .collect();
        if !board_active && !out.iter().any(|t| t.active()) {
            let last_end = out.iter().filter_map(|t| t.ended_at).max().unwrap_or(0);
            if now.saturating_sub(last_end) >= TREE_LINGER_MS {
                out.clear();
            }
        }
        out.sort_by_key(|t| t.started_at);
        out
    }

    /// The task whose output sheet is open, while it still runs or waits (its log is polled then).
    pub fn live_log_task(&self) -> Option<&CodeTask> {
        let id = self.log_task.as_deref().filter(|_| self.sheet == Some(Sheet::TaskLog))?;
        self.tasks.iter().find(|t| t.ev.id == id && t.active())
    }

    /// What a task's output sheet shows: its log file's tail, or, for subagents (which have no log
    /// file), the output of the tool call that started it.
    pub fn task_output(&self, id: &str) -> Option<String> {
        let logged = self.task_log.as_ref().filter(|(i, ..)| i == id).and_then(|(_, text, _)| text.clone()).filter(|t| !t.trim().is_empty());
        logged.or_else(|| {
            let tool_id = self.tasks.iter().find(|t| t.ev.id == id)?.ev.tool_id.clone()?;
            self.items.iter().rev().find_map(|i| match i {
                Item::Tool { key, output, .. } if *key == tool_id && !output.trim().is_empty() => Some(output.clone()),
                _ => None,
            })
        })
    }

    /// Asks for the swarm board's posts when it has new ones (its post count changed).
    fn ask_swarm_posts(&mut self) {
        let Some(board) = self.swarm_board() else { return };
        let want = (board.ev.id.clone(), board.ev.tools.unwrap_or(0));
        if self.swarm_asked.as_ref() != Some(&want) {
            if self.swarm_asked.as_ref().is_none_or(|(id, _)| *id != want.0) {
                self.swarm_posts.clear();
            }
            self.outbox.push(Cmd::TaskLog(want.0.clone()));
            self.swarm_asked = Some(want);
        }
    }

    /// The swarm as the dock and its timeline show it, at `now`.
    pub fn swarm(&self, now: u64) -> Option<super::swarm::Swarm<'_>> {
        let board = self.swarm_board()?;
        Some(super::swarm::Swarm::build(board, &self.tasks, &self.swarm_posts, self.busy, now))
    }

    pub fn open_task_log(&mut self, id: &str) {
        self.log_task = Some(id.to_string());
        self.task_log = None;
        self.sheet = Some(Sheet::TaskLog);
        self.outbox.push(Cmd::TaskLog(id.to_string()));
    }

    /// Applies a command's local effect and queues it for the process.
    pub fn send(&mut self, cmd: Cmd) {
        match &cmd {
            Cmd::Send { steer, .. } => {
                // A steer joins the running turn, which keeps its own timing.
                self.speed_armed |= !*steer;
                if let Some(h) = crate::hooks::get() {
                    h.turn_sent(&self.model, &self.effort, self.ultracode, self.surface, *steer);
                }
            }
            Cmd::SetMode(m) | Cmd::SetModeOnce(m) | Cmd::SetRulesOnce { mode: m, .. } => self.mode = *m,
            Cmd::SetModel(m) => {
                self.model = m.clone();
                self.actual_model = None;
            }
            Cmd::SetEffort(e) => self.effort = e.clone().unwrap_or_else(|| "default".into()),
            Cmd::SetUltracode(on) => self.ultracode = *on,
            Cmd::SetSubagent { model, effort } => {
                self.sub_model = model.clone();
                self.sub_effort = if model.is_some() { effort.clone() } else { None };
            }
            Cmd::Undo { .. } | Cmd::New => self.approvals.clear(),
            Cmd::Btw { id, question } => {
                self.btw = vec![Btw { id: id.clone(), question: question.clone(), answer: None, error: None }];
                self.sheet = Some(Sheet::Btw);
            }
            Cmd::Sessions => self.sessions = None,
            Cmd::ContextBreakdown { .. } => self.breakdown = None,
            Cmd::SetCompaction { trim, compact } => {
                self.trim_at = trim.unwrap_or(self.trim_at);
                self.compact_at = compact.unwrap_or(self.compact_at);
            }
            Cmd::Approve { id, .. } | Cmd::Answer { id, .. } => self.approvals.retain(|a| a.id != *id),
            _ => {}
        }
        self.outbox.push(cmd);
    }

    /// Sends a message (or steers a running turn). `images` and `files` are the attachments.
    pub fn submit(&mut self, text: &str, attachments: &[Attachment], skill: Option<&str>) {
        self.submit_noted(text, None, attachments, skill);
    }

    /// `submit`, with a note for the model after the text that the transcript doesn't show (what
    /// the user's @mentions stand for).
    pub fn submit_noted(&mut self, text: &str, note: Option<&str>, attachments: &[Attachment], skill: Option<&str>) {
        let t = text.trim();
        if t.is_empty() && attachments.is_empty() && skill.is_none() {
            return;
        }
        let (images, files) = pack_attachments(attachments);
        let shown = shown_text(t, skill, files.iter().map(|f| f.name.as_str()));
        let paths = picture_paths(files.iter().filter_map(|f| f.path.as_deref()));
        let urls: Vec<String> = images.iter().map(|i| format!("data:{};base64,{}", i.mime, i.data)).chain(paths).collect();
        self.push_user(shown, urls);
        let steer = self.busy;
        let sent = match note.map(str::trim).filter(|n| !n.is_empty()) {
            Some(n) => format!("{t}\n\n{n}"),
            None => t.to_string(),
        };
        self.send(Cmd::Send { text: sent, images, files, skill: skill.map(str::to_string), steer });
    }

    /// Adds the time since the turn last started counting to the newest user message's turn.
    fn clock(&mut self) {
        if let Some(from) = self.turn_from.take()
            && let Some(key) = self.last_user_key()
        {
            *self.spent.entry(key).or_default() += now_ms().saturating_sub(from);
        }
    }

    /// A user message joins the chat; steered into a running turn, it takes the clock over.
    fn push_user(&mut self, text: String, images: Vec<String>) {
        if self.busy {
            self.clock();
        }
        self.items.push(Item::User { key: key(), text, at: now_ms(), images });
        if self.busy {
            self.turn_from = Some(now_ms());
        }
    }

    /// Records how long each not yet settled user message's turn worked (again after a follow-up
    /// turn). Only the time it was running counts, never the pauses between turns.
    fn settle_turns(&mut self) {
        self.clock();
        let mut last = true;
        for item in self.items.iter().rev() {
            if let Item::User { key, at, .. } = item {
                if *at == 0 || (!last && self.turn_times.contains_key(key)) {
                    break;
                }
                // Replayed history arrives all at once: no time is better than a wrong one.
                self.turn_times.insert(key.clone(), self.spent.get(key).copied().filter(|ms| *ms >= 1000));
                last = false;
            }
        }
    }

    /// Nothing from the chat yet, so what it runs as is unknown. A history without a `ready`
    /// (an older machine cut it off) doesn't count: its pickers stay usable.
    pub fn loading(&self) -> bool {
        self.session.is_none() && self.items.is_empty()
    }

    pub fn apply(&mut self, ev: Ev) {
        let has_output = match &ev {
            Ev::TextDelta { text, .. } | Ev::Text { text, .. } | Ev::ReasoningDelta { text, .. } => !text.is_empty(),
            Ev::ToolStart { .. } => true,
            _ => false,
        };
        if has_output && let Some((_, first @ None)) = &mut self.speed {
            *first = Some(now_ms());
        }
        match ev {
            Ev::Session { id } => self.backend_session = Some(id),
            Ev::Model { model } => {
                // `--serve` reports a switch as the `backend/model` spec; backends report the model
                // actually answering (an alias resolved: claude/opus → claude-opus-5-5).
                if is_spec(&model) {
                    self.model = model;
                    self.actual_model = None;
                } else {
                    if !self.model.is_empty() {
                        remember_resolved(&self.model, &model);
                    }
                    self.actual_model = Some(model);
                }
            }
            Ev::Mode { mode } => self.mode = mode,
            ev @ (Ev::TextDelta { .. } | Ev::Text { .. } | Ev::ReasoningDelta { .. } | Ev::ReasoningEnd { .. } | Ev::ToolStart { .. } | Ev::ToolOutput { .. } | Ev::ToolEnd { .. }) => apply_item(&mut self.items, ev),
            Ev::Sub { task, event } => {
                let turn = self.last_user_key();
                let after = spot(&self.items, None);
                let sub = self.subs.entry(task).or_insert_with(|| Sub { turn, after, ..Default::default() });
                match *event {
                    Ev::Notice { text, .. } => sub.items.push(Item::Notice { key: key(), text, error: false }),
                    event => apply_item(&mut sub.items, event),
                }
            }
            Ev::SubLog { id, entries } => {
                if let Some(sub) = self.subs.get_mut(&id) {
                    sub.unloaded = false;
                    sub.items = entries.into_iter().map(restored_item).collect();
                }
            }
            Ev::Approval(a) => {
                if let Some(file) = &a.plan_file {
                    self.show_plan = Some(file.clone());
                }
                self.approvals.push(a);
            }
            Ev::Task(t) => {
                let now = now_ms();
                let i = match self.tasks.iter().position(|x| x.ev.id == t.id) {
                    Some(i) => i,
                    None => {
                        self.tasks.push(CodeTask { ev: TaskEv { id: t.id.clone(), ..Default::default() }, started_at: now, ended_at: None, recent_lines: Vec::new() });
                        self.tasks.len() - 1
                    }
                };
                let task = &mut self.tasks[i];
                macro_rules! merge {
                    ($($f:ident),*) => { $( if t.$f.is_some() { task.ev.$f = t.$f.clone(); } )* };
                }
                merge!(tool_id, title, description, agent, tools, last, status, output_file, exit_code, model, parent);
                let subagent = task.is_subagent();
                if task.running() {
                    task.ended_at = None;
                } else if task.ended_at.is_none() {
                    task.ended_at = Some(now);
                }
                if let Some(last) = &t.last {
                    if task.recent_lines.last() != Some(last) {
                        task.recent_lines.push(last.clone());
                        let n = task.recent_lines.len();
                        if n > 8 {
                            task.recent_lines.drain(..n - 8);
                        }
                    }
                }
                if subagent {
                    let turn = self.last_user_key();
                    // Frozen at its start: a later call to it doesn't move its row.
                    let chat = t.parent.as_deref().filter(|p| *p != t.id).and_then(|p| self.subs.get(p)).map_or(&self.items, |p| &p.items);
                    let after = spot(chat, t.tool_id.as_deref());
                    let sub = self.subs.entry(t.id).or_insert_with(|| Sub { turn, after, ..Default::default() });
                    if let Some(prompt) = t.prompt
                        && !sub.items.iter().any(|i| matches!(i, Item::User { .. }))
                    {
                        sub.items.insert(0, Item::User { key: key(), text: prompt, at: now, images: Vec::new() });
                    }
                }
                self.ask_swarm_posts();
            }
            Ev::Todos { todos } => {
                let all_done = !todos.is_empty() && todos.iter().all(Todo::settled);
                self.plan_done_at = if all_done { self.plan_done_at.or(Some(now_ms())) } else { None };
                self.todos = todos;
            }
            Ev::Skills { skills } => self.skills = skills,
            Ev::Usage(u) => {
                if u.turn_active_ms.is_some_and(|ms| ms > 0) {
                    self.backend_timed = true;
                }
                let streamed = u.turn_streamed.unwrap_or(u.output);
                let now = now_ms();
                if self.busy && !self.backend_timed {
                    self.rate.get_or_insert_with(Rate::default).sample(now, streamed);
                }
                let prev = &self.usage;
                self.usage = Usage {
                    context: u.context,
                    window: super::names::context_window(&self.model).unwrap_or(if u.window > 0 { u.window } else { prev.window }),
                    input: u.input,
                    cached: u.cached,
                    output: u.output,
                    cost: u.cost.or(prev.cost),
                    turn: u.turn.or(prev.turn),
                    turn_input: u.turn_input.or(prev.turn_input),
                    turn_cached: u.turn_cached.or(prev.turn_cached),
                    turn_streamed: u.turn_streamed.or(prev.turn_streamed),
                    turn_active_ms: u.turn_active_ms.or(prev.turn_active_ms),
                };
                self.last_rate = self.tokens_per_second();
            }
            Ev::Notice { compaction: Some(report), .. } => {
                let running = report.state == Phase::Running;
                let after = report.after.filter(|_| report.state == Phase::Done);
                match self.compaction().filter(|c| c.running()) {
                    Some(c) if !running => c.end(report),
                    Some(_) => {}
                    None => self.items.push(Item::Compaction { key: key(), c: Compaction::new(report) }),
                }
                if let Some(after) = after {
                    self.usage.context = after;
                }
            }
            Ev::CompactionUpdate { text, summary, after } => {
                if let Some(c) = self.compaction() {
                    if let Some(summary) = summary {
                        c.summary = summary;
                    }
                    if let Some(text) = text {
                        c.write(&text);
                    }
                    c.after = after.or(c.after);
                }
                self.usage.context = after.unwrap_or(self.usage.context);
            }
            Ev::Notice { text, .. } | Ev::BgNote { text } => self.items.push(Item::Notice { key: key(), text, error: false }),
            Ev::Error { text } => {
                if self.busy {
                    self.turn_errored = true;
                }
                self.items.push(Item::Notice { key: key(), text, error: true });
            }
            Ev::TurnStart => {
                self.busy = true;
                self.turn_started = Some(now_ms());
                self.turn_from.get_or_insert_with(now_ms);
                self.speed = std::mem::take(&mut self.speed_armed).then(|| (now_ms(), None));
                self.turn_errored = false;
                self.rate = None;
                self.last_rate = None;
                self.backend_timed = false;
                self.turn_out_base = self.usage.output;
                self.usage.turn = Some(0);
                self.usage.turn_input = Some(0);
                self.usage.turn_cached = Some(0);
                self.usage.turn_streamed = Some(0);
                self.usage.turn_active_ms = Some(0);
            }
            Ev::TurnDone { ms } => {
                self.last_rate = self.tokens_per_second();
                if let Some(speed) = self.take_turn_speed()
                    && let Some(h) = crate::hooks::get()
                {
                    h.turn_speed(&speed);
                }
                close_reasoning(&mut self.items);
                for i in &mut self.items {
                    if let Item::Text { streaming, .. } = i {
                        *streaming = false;
                    }
                }
                self.stop_compaction();
                if self.only_compacting() {
                    self.turn_from = None;
                } else {
                    self.settle_turns();
                }
                if let Some(ms) = ms.filter(|ms| *ms >= 1000)
                    && let Some(key) = self.last_user_key()
                {
                    self.turn_times.insert(key, Some(ms));
                }
                self.busy = false;
                self.approvals.clear();
            }
            Ev::Exited { text } => {
                self.stop_compaction();
                if self.busy && !self.only_compacting() {
                    self.settle_turns();
                }
                (self.speed, self.speed_armed) = (None, false);
                self.busy = false;
                self.exited = Some(text);
                // Its agents ended with the process, and won't say so anymore.
                let now = now_ms();
                for task in self.tasks.iter_mut().filter(|t| t.is_agent_work() && t.active()) {
                    task.ev.status = Some("stopped".into());
                    task.ended_at.get_or_insert(now);
                }
                (self.paused_until, self.queued) = (None, 0);
            }
            Ev::LimitWait { until, queued } => {
                // Waiting for the usage limit isn't the model's speed.
                if until.is_some() {
                    (self.speed, self.speed_armed) = (None, false);
                    self.clock();
                } else if self.busy {
                    self.turn_from.get_or_insert_with(now_ms);
                }
                (self.paused_until, self.queued) = (until, queued);
            }
            Ev::Ready { session, backend_session, title, model, mode, effort, ultracode, subagent_model, subagent_effort, cwd, branch, trim_at, compact_at, mcp, again } => {
                self.actual_model = if model == self.model { self.actual_model.take() } else { None };
                // A new process: whatever the old one held for the usage limit is gone.
                if !again {
                    (self.paused_until, self.queued) = (None, 0);
                    self.exited = None;
                }
                self.session = Some(session);
                self.backend_session = backend_session;
                self.title = title;
                self.model = model;
                self.mode = mode;
                self.effort = effort.unwrap_or_else(|| "default".into());
                self.ultracode = ultracode;
                self.sub_model = subagent_model;
                self.sub_effort = subagent_effort;
                self.cwd = Some(cwd);
                self.branch = branch;
                self.trim_at = trim_at.unwrap_or(self.trim_at);
                self.compact_at = compact_at.unwrap_or(self.compact_at);
                self.mcp = mcp.unwrap_or_else(|| std::mem::take(&mut self.mcp));
            }
            Ev::Sessions { sessions } => self.sessions = Some(sessions),
            Ev::ContextBreakdown { tokens, parts } => self.breakdown = Some((tokens, parts)),
            Ev::TaskLog { id, text, file, posts, tail } => {
                if let Some(posts) = posts.filter(|_| self.swarm_board().is_some_and(|b| b.ev.id == id)) {
                    self.swarm_posts = super::swarm::Post::read(posts);
                }
                if self.tasks.iter().any(|t| t.ev.id == id && t.active()) {
                    let all = text.as_deref().unwrap_or_default();
                    let mut from = all.len().saturating_sub(super::protocol::TASK_TAIL_MAX);
                    while !all.is_char_boundary(from) {
                        from += 1;
                    }
                    self.bg_tails.insert(id.clone(), all[from..].to_string());
                }
                if !tail && self.log_task.as_deref() == Some(&id) {
                    self.task_log = Some((id, text, file));
                }
            }
            Ev::Btw { id, answer, error } => {
                for b in &mut self.btw {
                    if b.id == id {
                        b.answer = answer.clone();
                        b.error = error.clone();
                    }
                }
            }
            Ev::Models { models } => {
                self.models = models;
                self.models_listed = true;
            }
            Ev::Files { files } => self.files = Some(files),
            Ev::User { text, images } => self.push_user(without_note(text), images),
            Ev::Answered { id } => self.approvals.retain(|a| a.id != id),
            Ev::Cleared => {
                self.clears += 1;
                self.items.clear();
                self.turn_times.clear();
                self.spent.clear();
                self.turn_from = None;
                self.approvals.clear();
                self.tasks.clear();
                self.swarm_posts.clear();
                self.swarm_asked = None;
                self.swarm_view = None;
                self.subs.clear();
                self.pane_spots.clear();
                self.todos.clear();
                self.plan_done_at = None;
                self.busy = false;
                self.usage = Usage { window: self.usage.window, ..Default::default() };
                self.rate = None;
                self.last_rate = None;
                self.backend_timed = false;
                self.turn_out_base = 0;
                (self.speed, self.speed_armed) = (None, false);
                self.turn_errored = false;
            }
            Ev::Restore { transcript, subagents, quiet } => {
                let mut turns = Vec::new();
                for e in transcript {
                    let ms = e.ms.filter(|ms| *ms >= 1000);
                    let item = restored_item(e);
                    if matches!(item, Item::User { .. }) {
                        turns.push(item.key().to_string());
                        if let Some(ms) = ms {
                            self.turn_times.insert(item.key().to_string(), Some(ms));
                        }
                    }
                    self.items.push(item);
                }
                for r in subagents {
                    let turn = (r.turn as usize).checked_sub(1).and_then(|i| turns.get(i)).cloned();
                    self.subs.insert(r.id.clone(), Sub { turn, unloaded: true, ..Default::default() });
                    self.tasks.retain(|t| t.ev.id != r.id);
                    let ev = TaskEv { id: r.id, parent: r.parent, tool_id: r.tool_id, description: Some(r.title.clone()), title: Some(r.title), agent: Some(r.agent), model: r.model, status: Some(r.status), tools: Some(r.tools), ..Default::default() };
                    self.tasks.push(CodeTask { ev, started_at: r.started * 1000, ended_at: Some(r.ended.unwrap_or(r.started) * 1000), recent_lines: Vec::new() });
                }
                if !quiet {
                    self.notice("Resumed session");
                }
            }
            Ev::Handoff { from_model, from_actual, to_model, replace } => {
                if self.busy {
                    self.settle_turns();
                }
                self.busy = false;
                self.approvals.clear();
                self.usage.context = 0;
                close_reasoning(&mut self.items);
                for i in &mut self.items {
                    if let Item::Text { streaming, .. } = i {
                        *streaming = false;
                    }
                }
                if replace {
                    if let Some(Item::Handoff { from_model: f, from_actual: fa, to_model: t, .. }) = self.items.last_mut() {
                        *f = from_model;
                        *fa = from_actual;
                        *t = to_model;
                        return;
                    }
                }
                self.items.push(Item::Handoff { key: key(), from_model, from_actual, to_model });
            }
            Ev::HandoffCancel => {
                if matches!(self.items.last(), Some(Item::Handoff { .. })) {
                    self.items.pop();
                }
            }
            Ev::Undone { files, error } => {
                if let Some(i) = find_last(&self.items, |i| matches!(i, Item::User { .. })) {
                    self.items.truncate(i);
                    // That turn's subagents go with it.
                    let kept: std::collections::HashSet<&str> = self.items.iter().map(Item::key).collect();
                    let gone: Vec<String> = self.subs.iter().filter(|(_, s)| s.turn.as_deref().is_some_and(|t| !kept.contains(t))).map(|(id, _)| id.clone()).collect();
                    for id in gone {
                        self.subs.remove(&id);
                        self.tasks.retain(|t| t.ev.id != id);
                    }
                }
                let files = files.unwrap_or_default();
                match error {
                    Some(e) => self.items.push(Item::Notice { key: key(), text: format!("Undo failed: {e}"), error: true }),
                    None => {
                        let extra = if files.is_empty() { String::new() } else { format!(" · reverted {}", files.join(", ")) };
                        self.notice(format!("Undid last turn{extra}"));
                    }
                }
            }
            Ev::Account { id, label, .. } => {
                self.account = (!id.is_empty()).then_some(id);
                self.account_label = label;
            }
            Ev::Unknown => {}
        }
    }

    /// Context use as a fraction of the window.
    pub fn context_fraction(&self) -> f32 {
        if self.usage.window == 0 { 0.0 } else { (self.usage.context as f32 / self.usage.window as f32).clamp(0.0, 1.0) }
    }

    /// Input tokens for the running turn (0 if none reported yet).
    pub fn turn_input(&self) -> u64 {
        self.usage.turn_input.unwrap_or(0)
    }

    /// Cached input tokens for the running turn.
    pub fn turn_cached(&self) -> u64 {
        self.usage.turn_cached.unwrap_or(0)
    }

    /// Output tokens generated in the running turn.
    pub fn turn_output(&self) -> u64 {
        self.usage.turn.filter(|t| *t > 0).or(self.usage.turn_streamed.filter(|t| *t > 0)).unwrap_or_else(|| self.usage.output.saturating_sub(self.turn_out_base))
    }

    /// The finished turn's speed, when it was sent from here, succeeded, and the model answered at all.
    fn take_turn_speed(&mut self) -> Option<crate::hooks::TurnSpeed> {
        let (started, first) = self.speed.take()?;
        if self.turn_errored {
            return None;
        }
        let first = first?;
        Some(crate::hooks::TurnSpeed {
            model: self.model.clone(),
            actual_model: self.actual_model.clone(),
            effort: if self.ultracode { "ultracode".into() } else { self.effort.clone() },
            ttft_ms: first.saturating_sub(started),
            tokens_per_sec: self.last_rate.filter(|r| r.is_finite() && *r > 0.0 && *r <= MAX_RATE),
            output_tokens: self.usage.turn.unwrap_or(0),
            duration_ms: now_ms().saturating_sub(started),
            surface: self.surface,
        })
    }

    /// Tokens per second of the running turn (prefers backend-measured active time, else gap-filtered streamed rate).
    pub fn tokens_per_second(&self) -> Option<f32> {
        let rate = if self.backend_timed || self.usage.turn_active_ms.is_some_and(|ms| ms > 0) {
            let ms = self.usage.turn_active_ms.filter(|ms| *ms >= 500)?;
            let toks = self.usage.turn_streamed.filter(|t| *t > 0)?;
            toks as f32 / (ms as f32 / 1000.0)
        } else {
            self.rate.as_ref().and_then(Rate::rate)?
        };
        (rate.is_finite() && rate > 0.0 && rate <= MAX_RATE).then_some(rate)
    }

    /// The running or latest compaction.
    fn compaction(&mut self) -> Option<&mut Compaction> {
        self.items.iter_mut().rev().find_map(|i| if let Item::Compaction { c, .. } = i { Some(c) } else { None })
    }

    /// Whether the agent is at a compaction: it does nothing else meanwhile.
    pub fn compacting(&self) -> bool {
        self.busy && self.items.iter().rev().find_map(|i| if let Item::Compaction { c, .. } = i { Some(c.running()) } else { None }).unwrap_or(false)
    }

    /// Busy with nothing but a compaction, the last turn being over: that's no more work on it, and
    /// the compaction's row says it all.
    pub fn only_compacting(&self) -> bool {
        self.busy
            && matches!(self.items.last(), Some(Item::Compaction { c, .. }) if self.turn_started.is_none_or(|at| c.started >= at))
            && self.last_user_key().is_some_and(|k| self.turn_times.contains_key(&k))
    }

    /// The agent is gone or its turn over: a compaction still running ended with it.
    fn stop_compaction(&mut self) {
        if let Some(c) = self.compaction().filter(|c| c.running()) {
            c.end(Report { state: Phase::Failed, ..Default::default() });
        }
    }

    pub fn export_markdown(&self) -> String {
        let mut md = format!("# {}\n\n", self.title.as_deref().filter(|t| !t.is_empty()).unwrap_or("WinferCode session"));
        for it in &self.items {
            match it {
                Item::User { text, .. } => md.push_str(&format!("## You\n\n{text}\n\n")),
                Item::Text { text, .. } => md.push_str(&format!("## Assistant\n\n{text}\n\n")),
                Item::Tool { name, title, diff, output, .. } => {
                    md.push_str(&format!("**{name}** `{title}`\n\n"));
                    if let Some(d) = diff {
                        md.push_str(&format!("```diff\n{d}\n```\n\n"));
                    } else if !output.trim().is_empty() {
                        md.push_str(&format!("```\n{}\n```\n\n", output.trim().chars().take(4000).collect::<String>()));
                    }
                }
                Item::Handoff { from_model, from_actual, to_model, .. } => {
                    let from = super::names::model_name(from_model, from_actual.as_deref());
                    let to = super::names::model_name(to_model, None);
                    md.push_str(&format!("---\n\n_Context handoff: {from} → {to}_\n\n---\n\n"));
                }
                Item::Compaction { c, .. } if c.phase == Phase::Done => md.push_str(&format!("---\n\n_{}_\n\n---\n\n", c.text())),
                _ => {}
            }
        }
        md
    }
}

/// Completed and total tasks, for the strip above the composer.
pub fn plan_counts(todos: &[Todo]) -> (usize, usize) {
    (todos.iter().filter(|t| t.status == "completed").count(), todos.len())
}

/// The strip's count: "2 of 5", plus any steps that were skipped or failed.
pub fn plan_summary(todos: &[Todo]) -> String {
    let (done, total) = plan_counts(todos);
    let mut text = format!("{done} of {total}");
    for status in ["skipped", "failed"] {
        let n = todos.iter().filter(|t| t.status == status).count();
        if n > 0 {
            text.push_str(&format!(" · {n} {status}"));
        }
    }
    text
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_compaction_is_one_item_from_start_to_end() {
        let mut s = CodeState::default();
        let mut go = |v: serde_json::Value| {
            s.apply(serde_json::from_value(v).unwrap());
            let found: Vec<Compaction> = s.items.iter().filter_map(|i| if let Item::Compaction { c, .. } = i { Some(c.clone()) } else { None }).collect();
            (found, s.usage.context, s.compacting())
        };
        go(json!({ "type": "turn_start" }));
        go(json!({ "type": "usage", "context": 116_000, "window": 200_000, "input": 0, "cached": 0, "output": 0 }));
        go(json!({ "type": "notice", "text": "Compacting the conversation…", "compaction": { "state": "running", "before": 116_000 } }));
        go(json!({ "type": "compaction_update", "text": "Ha" }));
        go(json!({ "type": "compaction_update", "summary": "" }));
        go(json!({ "type": "compaction_update", "text": "The " }));
        let (c, _, compacting) = go(json!({ "type": "compaction_update", "text": "goal" }));
        assert_eq!((c.len(), c[0].summary.as_str(), c[0].running(), compacting), (1, "The goal", true, true));
        let (c, context, compacting) = go(json!({ "type": "notice", "text": "Context compacted.", "compaction": { "state": "done", "before": 116_000, "after": null, "ms": 9_000, "summary": "The goal." } }));
        assert_eq!((c.len(), c[0].phase, c[0].ms, c[0].summary.as_str(), context, compacting), (1, Phase::Done, Some(9_000), "The goal.", 116_000, false));
        // Claude Code's summary and others' new size come after it.
        go(json!({ "type": "compaction_update", "summary": "1. The goal" }));
        let (c, ..) = go(json!({ "type": "compaction_update", "after": 14_000 }));
        assert_eq!((c[0].summary.as_str(), c[0].after), ("1. The goal", Some(14_000)));
        // The next one is its own; a size that's known at once is the context's.
        go(json!({ "type": "notice", "text": "Compacting the conversation…", "compaction": { "state": "running", "before": 90_000 } }));
        let (c, context, _) = go(json!({ "type": "notice", "text": "Context compacted.", "compaction": { "state": "done", "before": 90_000, "after": 12_000 } }));
        assert_eq!((c.len(), c[1].after, context), (2, Some(12_000), 12_000));
        // One that never says how it went ends with its turn.
        go(json!({ "type": "notice", "text": "Compacting the conversation…", "compaction": { "state": "running" } }));
        let (c, ..) = go(json!({ "type": "turn_done" }));
        assert_eq!((c.len(), c[2].phase, &c[2].error), (3, Phase::Failed, &None));
        // Saved with the chat, and a notice of an older version stays one.
        let (c, ..) = go(json!({ "type": "restore", "transcript": [
            { "role": "notice", "text": "Context compacted.", "compaction": { "before": 116_000, "after": 14_000, "ms": 9_000, "summary": "The goal" } },
            { "role": "notice", "text": "Context compacted." },
        ] }));
        assert_eq!(c.len(), 4);
        assert_eq!((c[3].phase, c[3].summary.as_str(), c[3].started, c[3].ended), (Phase::Done, "The goal", 0, None));
    }

    #[test]
    fn attachments_round_trip_over_connect_and_split_into_images_and_files() {
        let atts = vec![
            Attachment { name: "a.png".into(), mime: "image/png".into(), data: "QUJD".into(), path: None },
            Attachment { name: "n.txt".into(), mime: "text/plain".into(), data: String::new(), path: Some("/up/n.txt".into()) },
            Attachment { name: "d.bin".into(), mime: "application/octet-stream".into(), data: "REVG".into(), path: None },
        ];
        let json = attachments_to_json(&atts);
        assert_eq!(json[1].get("data"), None, "a file on disk goes by path only");
        assert_eq!(attachments_from_json(&json), atts);
        let (images, files) = pack_attachments(&atts);
        assert_eq!(images.len(), 1);
        assert_eq!(files.iter().map(|f| f.name.as_str()).collect::<Vec<_>>(), ["n.txt", "d.bin"]);
        assert_eq!(files[1].data.as_deref(), Some("REVG"));
        assert_eq!(files[0].path.as_deref(), Some("/up/n.txt"));
    }

    #[test]
    fn malformed_connect_attachments_are_skipped_and_names_filled_in() {
        let parsed = attachments_from_json(&serde_json::json!([{"mime": "image/png"}, {"path": "/up/report.pdf"}, {"data": "QQ==", "name": "  "}, 7]));
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0].name, "report.pdf");
        assert_eq!(parsed[1].name, "attachment");
        assert!(attachments_from_json(&serde_json::json!("nope")).is_empty());
    }

    use super::*;
    use serde_json::{Value, json};

    impl CodeState {
        /// The pane status the agent bar shows: asking, working, or idle.
        fn status(&self) -> &'static str {
            if !self.approvals.is_empty() { "needs-input" } else if self.busy { "working" } else { "idle" }
        }
    }

    fn ev(v: Value) -> Ev {
        serde_json::from_value(v).unwrap()
    }

    #[test]
    fn models_load_until_the_session_lists_them_or_ends() {
        let mut s = CodeState::default();
        assert!(s.models_loading());
        feed(&mut s, serde_json::json!({ "type": "models", "models": [] }));
        assert!(!s.models_loading(), "an empty list is an answer, not a wait");
        let mut s = CodeState::default();
        feed(&mut s, serde_json::json!({ "type": "exited", "text": "gone" }));
        assert!(!s.models_loading(), "nothing more comes from an ended session");
    }

    fn feed(s: &mut CodeState, line: Value) {
        s.apply(parse_line(&line.to_string()).expect("an event"));
    }

    #[test]
    fn subagents_keep_their_own_transcript_under_their_turn() {
        use serde_json::json;
        let mut s = CodeState::default();
        feed(&mut s, json!({"type":"user","text":"go"}));
        let turn = s.items[0].key().to_string();
        feed(&mut s, json!({"type":"task","id":"a","agent":"Explore","title":"Find it","prompt":"Find the bug","status":"running"}));
        feed(&mut s, json!({"type":"task","id":"sh","title":"npm run dev","status":"running"}));
        feed(&mut s, json!({"type":"sub","task":"a","event":{"type":"text","id":"m1","text":"Looking"}}));
        feed(&mut s, json!({"type":"sub","task":"a","event":{"type":"tool_start","id":"t1","name":"Read","title":"a.rs"}}));
        feed(&mut s, json!({"type":"sub","task":"a","event":{"type":"tool_end","id":"t1","ok":true}}));
        assert_eq!(s.items.len(), 1, "the conversation itself is untouched");
        let items = &s.subs["a"].items;
        assert!(matches!(&items[..], [Item::User { text, .. }, Item::Text { .. }, Item::Tool { ok: Some(true), .. }] if text == "Find the bug"), "{items:?}");
        assert!(!s.subs.contains_key("sh"), "a background shell is not a subagent");

        feed(&mut s, json!({"type":"user","text":"again"}));
        feed(&mut s, json!({"type":"task","id":"b","agent":"general","status":"running"}));
        feed(&mut s, json!({"type":"task","id":"c","agent":"general","parent":"a","status":"running"}));
        let order: Vec<(&str, usize)> = s.subagents().iter().map(|(t, d)| (t.ev.id.as_str(), *d)).collect();
        assert_eq!(order, [("a", 0), ("c", 1), ("b", 0)]);
        assert_eq!(s.sub_turn("c"), Some(turn.as_str()), "a nested one belongs to its parent's turn");
        assert_ne!(s.sub_turn("b"), Some(turn.as_str()));

        feed(&mut s, json!({"type":"undone"}));
        assert!(s.subs.contains_key("a") && !s.subs.contains_key("b"), "the undone turn's subagents go");
        assert!(!s.tasks.iter().any(|t| t.ev.id == "b"));
        feed(&mut s, json!({"type":"cleared"}));
        assert!(s.subs.is_empty() && s.subagents().is_empty());
    }

    #[test]
    fn subagent_requests_show_in_their_own_chat_and_counts_stay_current() {
        use serde_json::json;
        let mut s = CodeState::default();
        feed(&mut s, json!({"type":"user","text":"one"}));
        feed(&mut s, json!({"type":"task","id":"old","agent":"Explore","status":"done"}));
        feed(&mut s, json!({"type":"task","id":"bg","agent":"Explore","status":"running"}));
        feed(&mut s, json!({"type":"user","text":"two"}));
        feed(&mut s, json!({"type":"task","id":"new","agent":"Explore","status":"done"}));
        let ids = |s: &CodeState| s.current_subagents().iter().map(|(t, _)| t.ev.id.clone()).collect::<Vec<_>>();
        assert_eq!(ids(&s), ["bg", "new"], "finished ones of earlier turns drop out");

        feed(&mut s, json!({"type":"approval","id":"p1","tool":"Bash","title":"ls"}));
        feed(&mut s, json!({"type":"approval","id":"p2","tool":"Bash","title":"pwd","task":"old"}));
        assert_eq!(s.shown_approval(None).map(|a| a.id.as_str()), Some("p1"));
        assert_eq!(s.shown_approval(Some("old")).map(|a| a.id.as_str()), Some("p2"));
        assert_eq!(s.shown_approval(Some("bg")).map(|a| a.id.as_str()), Some("p1"), "one that asks nothing still shows what waits");
        assert_eq!(ids(&s), ["old", "bg", "new"], "one that asks counts again");
    }

    #[test]
    fn restored_subagents_ask_for_their_transcript_once() {
        use serde_json::json;
        let mut s = CodeState::default();
        feed(&mut s, json!({"type":"restore",
            "transcript":[{"role":"user","text":"one"},{"role":"assistant","text":"ok"},{"role":"user","text":"two"}],
            "subagents":[{"id":"a","title":"Find it","agent":"Explore","status":"done","tools":3,"started":100,"ended":160,"turn":2,"toolId":"tu1","parent":null,"model":null}]}));
        let second = s.items[2].key().to_string();
        assert_eq!(s.sub_turn("a"), Some(second.as_str()));
        let (task, depth) = s.subagents()[0];
        assert_eq!((task.elapsed_ms(now_ms()), depth, task.running()), (60_000, 0, false));
        s.outbox.clear();
        s.load_sub("a");
        s.load_sub("a");
        assert!(matches!(&s.outbox[..], [Cmd::SubLog(id)] if id == "a"));
        feed(&mut s, json!({"type":"sub_log","id":"a","entries":[{"role":"user","text":"Find the bug"},{"role":"tool","text":"Read\ta.rs","state":"done"}]}));
        assert!(matches!(&s.subs["a"].items[..], [Item::User { .. }, Item::Tool { name, .. }] if name == "Read"));
    }

    #[test]
    fn unknown_events_keep_the_state() {
        let mut s = CodeState::default();
        s.apply(ev(json!({ "type": "account", "id": "claude:work", "label": "Work", "from": "Default" })));
        assert_eq!((s.account.as_deref(), s.account_label.as_str()), (Some("claude:work"), "Work"));
        s.apply(ev(json!({ "type": "account", "id": "", "label": "" })));
        assert_eq!(s.account, None);
        s.apply(ev(json!({ "type": "from_a_newer_harness" })));
        assert!(s.tasks.is_empty() && s.items.is_empty());
    }

    #[test]
    fn limit_wait_shows_until_it_resumes_and_the_queue_is_sent() {
        let mut s = CodeState::default();
        s.apply(ev(json!({ "type": "limit_wait", "until": 1_800_000_000_000u64, "queued": 0 })));
        assert_eq!((s.paused_until, s.queued), (Some(1_800_000_000_000), 0));
        s.apply(ev(json!({ "type": "limit_wait", "until": 1_800_000_000_000u64, "queued": 2 })));
        assert_eq!(s.queued, 2);
        s.apply(ev(json!({ "type": "limit_wait", "until": null, "queued": 1 })));
        assert_eq!((s.paused_until, s.queued), (None, 1));
        s.apply(ev(json!({ "type": "exited", "text": "Claude Code stopped" })));
        assert_eq!((s.paused_until, s.queued), (None, 0));
    }

    #[test]
    fn deltas_stream_into_one_row_and_the_final_text_replaces_them() {
        let mut s = CodeState::default();
        s.apply(ev(json!({ "type": "text_delta", "id": "a", "text": "par" })));
        s.apply(ev(json!({ "type": "text_delta", "id": "a", "text": "tial" })));
        assert!(matches!(&s.items[0], Item::Text { text, streaming: true, .. } if text == "partial"));
        s.apply(ev(json!({ "type": "text", "id": "a", "text": "complete" })));
        assert_eq!(s.items.len(), 1);
        assert!(matches!(&s.items[0], Item::Text { text, streaming: false, .. } if text == "complete"));
    }

    #[test]
    fn reasoning_ends_when_text_starts() {
        let mut s = CodeState::default();
        s.apply(ev(json!({ "type": "reasoning_delta", "id": "r", "text": "hmm" })));
        s.apply(ev(json!({ "type": "text_delta", "id": "t", "text": "ok" })));
        assert!(matches!(&s.items[0], Item::Reasoning { streaming: false, ended: Some(_), .. }));
    }

    #[test]
    fn empty_reasoning_is_dropped_and_late_thoughts_fill_their_row_above_the_text() {
        let mut s = CodeState::default();
        // Thinking the provider omitted: no empty "Thought" row stays.
        s.apply(ev(json!({ "type": "reasoning_delta", "id": "r0", "text": "" })));
        s.apply(ev(json!({ "type": "reasoning_end", "id": "r0" })));
        assert!(s.items.is_empty());
        // Antigravity: the row opens empty, closes as text starts, gets its thoughts once the step is done.
        s.apply(ev(json!({ "type": "reasoning_delta", "id": "r1", "text": "" })));
        s.apply(ev(json!({ "type": "text_delta", "id": "t1", "text": "ok" })));
        s.apply(ev(json!({ "type": "reasoning_delta", "id": "r1", "text": "checking" })));
        s.apply(ev(json!({ "type": "reasoning_end", "id": "r1" })));
        assert!(matches!(&s.items[0], Item::Reasoning { text, streaming: false, .. } if text == "checking"));
        assert!(matches!(&s.items[1], Item::Text { .. }));
    }

    #[test]
    fn reasoning_end_closes_thinking_and_tool_start_upserts_in_place() {
        let mut s = CodeState::default();
        s.apply(ev(json!({ "type": "reasoning_delta", "id": "r1", "text": "planning" })));
        s.apply(ev(json!({ "type": "reasoning_end", "id": "r1" })));
        assert!(matches!(&s.items[0], Item::Reasoning { streaming: false, ended: Some(_), .. }));

        // Streaming tool start with empty title, refined once path streams in, then finalized with full input.
        s.apply(ev(json!({ "type": "tool_start", "id": "w1", "name": "Write", "title": "", "input": {} })));
        let Item::Tool { started, .. } = &s.items[1] else { panic!("expected tool") };
        let orig_started = *started;
        s.apply(ev(json!({ "type": "tool_start", "id": "w1", "name": "Write", "title": "src/big.rs", "input": { "file_path": "src/big.rs" } })));
        s.apply(ev(json!({ "type": "tool_start", "id": "w1", "name": "Write", "title": "src/big.rs", "input": { "file_path": "src/big.rs", "content": "fn main() {}" } })));
        assert_eq!(s.items.len(), 2);
        assert!(matches!(
            &s.items[1],
            Item::Tool { name, title, input, started, .. }
                if name == "Write" && title == "src/big.rs" && input["content"] == "fn main() {}" && *started == orig_started
        ));
    }

    #[test]
    fn tools_run_and_finish_once() {
        let mut s = CodeState::default();
        s.apply(ev(json!({ "type": "tool_start", "id": "t1", "name": "Bash", "title": "ls", "input": {} })));
        s.apply(ev(json!({ "type": "tool_start", "id": "t1", "name": "Bash", "title": "ls", "input": {} })));
        s.apply(ev(json!({ "type": "tool_output", "id": "t1", "chunk": "a\n" })));
        s.apply(ev(json!({ "type": "tool_end", "id": "t1", "ok": true, "output": "", "diff": null })));
        assert_eq!(s.items.len(), 1);
        assert!(matches!(&s.items[0], Item::Tool { output, ok: Some(true), ended: Some(_), .. } if output == "a\n"));
    }

    #[test]
    fn a_note_goes_to_the_model_but_not_the_transcript() {
        let mut s = CodeState::default();
        s.submit_noted("fix @api", Some("[winfer] @api = workspace api"), &[], None);
        assert!(matches!(&s.items[0], Item::User { text, .. } if text == "fix @api"));
        assert_eq!(s.outbox.last().unwrap().json()["text"], "fix @api\n\n[winfer] @api = workspace api");
        assert_eq!(without_note("fix @api\n\n[winfer] The user mentioned these workspaces (…):\n- @api = x".into()), "fix @api");
        assert_eq!(without_note("use @opus\n\n[winfer] The user mentioned these models (…):\n- @opus = x".into()), "use @opus");
        assert_eq!(without_note("@opus @api\n\n[winfer] The user mentioned these workspaces (…):\n- @api = x\n\n[winfer] The user mentioned these models (…):\n- @opus = y".into()), "@opus @api");
        assert_eq!(without_note("on @mini\n\n[winfer] The user mentioned these machines (…):\n- @mini = x".into()), "on @mini");
        assert_eq!(without_note("plain".into()), "plain");
    }

    #[test]
    fn submit_steers_while_busy_and_sends_attachments() {
        let mut s = CodeState::default();
        let att = vec![
            Attachment { name: "shot.png".into(), mime: "image/png".into(), data: "aW1hZ2U=".into(), path: None },
            Attachment { name: "notes.txt".into(), mime: "text/plain".into(), data: "aGVsbG8=".into(), path: None },
            Attachment { name: "local.png".into(), mime: String::new(), data: String::new(), path: Some("C:\\My Files\\local.png".into()) },
        ];
        s.submit("review", &att, None);
        let v = s.outbox.last().unwrap().json();
        assert_eq!(v["type"], "send");
        assert_eq!(v["images"], json!([{ "mime": "image/png", "data": "aW1hZ2U=" }]));
        assert_eq!(v["files"], json!([{ "name": "notes.txt", "data": "aGVsbG8=" }, { "name": "local.png", "path": "C:\\My Files\\local.png" }]));
        assert!(matches!(&s.items[0], Item::User { text, images, .. } if text == "review\n[File: notes.txt]\n[File: local.png]" && images.len() == 2 && images[1] == "C:\\My Files\\local.png"));
        s.busy = true;
        s.submit("also", &[], None);
        assert_eq!(s.outbox.last().unwrap().json()["type"], "steer");
        s.submit("  ", &[], None);
        assert_eq!(s.outbox.len(), 2);
    }

    #[test]
    fn turn_times_count_only_the_time_spent_working() {
        let mut s = CodeState::default();
        let users = |s: &CodeState| s.items.iter().filter(|i| matches!(i, Item::User { .. })).map(|i| i.key().to_string()).collect::<Vec<_>>();
        // `ago` stands in for time passing since the clock last started.
        let ago = |s: &mut CodeState, ms: u64| s.turn_from = s.turn_from.map(|_| now_ms() - ms);
        let about = |ms: Option<u64>, want: u64| ms.is_some_and(|ms| (want..want + 500).contains(&ms));
        s.submit("one", &[], None);
        s.apply(Ev::TurnStart);
        ago(&mut s, 5_000);
        s.submit("steer", &[], None);
        assert!(s.turn_times.is_empty(), "a running turn has no time yet");
        ago(&mut s, 2_000);
        s.apply(Ev::TurnDone { ms: None });
        let u = users(&s);
        assert!(about(s.turn_times[&u[0]], 5_000) && about(s.turn_times[&u[1]], 2_000), "{:?}", s.turn_times);

        // A follow-up turn long after adds what it worked, not the pause before it.
        s.apply(Ev::TurnStart);
        ago(&mut s, 3_000);
        s.apply(Ev::TurnDone { ms: None });
        assert!(about(s.turn_times[&u[1]], 5_000), "{:?}", s.turn_times);

        // What winfer code counted wins; history replayed at once has no time rather than zero.
        s.submit("replayed", &[], None);
        s.apply(Ev::TurnStart);
        s.apply(Ev::TurnDone { ms: None });
        assert_eq!(s.turn_times[&users(&s)[2]], None);
        s.apply(parse_line(r#"{"type":"turn_done","ms":252000}"#).expect("an event"));
        assert_eq!(s.turn_times[&users(&s)[2]], Some(252_000));
    }

    #[test]
    fn a_compaction_after_the_turn_is_no_work_on_it() {
        let mut s = CodeState::default();
        let go = |s: &mut CodeState, lines: &[&str]| lines.iter().for_each(|l| s.apply(parse_line(l).expect("an event")));
        let (start, done) = (r#"{"type":"notice","text":"","compaction":{"state":"running"}}"#, r#"{"type":"notice","text":"","compaction":{"state":"done"}}"#);
        let ago = |s: &mut CodeState, ms: u64| s.turn_from = s.turn_from.map(|_| now_ms() - ms);
        s.submit("one", &[], None);
        go(&mut s, &[r#"{"type":"turn_start"}"#, start]);
        assert!(s.compacting() && !s.only_compacting(), "in the middle of the turn");
        ago(&mut s, 5_000);
        go(&mut s, &[done, r#"{"type":"text","id":"a","text":"Done."}"#, r#"{"type":"turn_done"}"#, r#"{"type":"turn_start"}"#, start]);
        assert!(s.only_compacting());
        ago(&mut s, 9_000);
        go(&mut s, &[done]);
        assert!(s.only_compacting() && !s.compacting(), "until the agent says it's free");
        go(&mut s, &[r#"{"type":"turn_done"}"#]);
        assert!(!s.busy && s.turn_times.values().all(|ms| ms.is_some_and(|ms| (5_000..6_000).contains(&ms))), "{:?}", s.turn_times);
    }

    #[test]
    fn restored_pictures_keep_what_they_are_drawn_from() {
        let mut s = CodeState::default();
        s.apply(ev(json!({ "type": "restore", "transcript": [
            { "role": "tool", "text": "winfer · show_image\tA", "input": { "path": "a.png" }, "output": "Stored at: /data/a.png" },
            { "role": "tool", "text": "winfer · show_image\t/tmp/old.png", "input": null, "output": null },
            { "role": "tool", "text": "Read\t/tmp/old.png" }
        ] })));
        let drawn: Vec<(Value, &str)> = s.items.iter().filter_map(|i| match i { Item::Tool { input, output, .. } => Some((input.clone(), output.as_str())), _ => None }).collect();
        assert_eq!(drawn, [(json!({ "path": "a.png" }), "Stored at: /data/a.png"), (json!({ "path": "/tmp/old.png" }), ""), (Value::Null, "")]);
    }

    #[test]
    fn restored_turns_keep_a_recorded_time_and_never_invent_one() {
        let mut s = CodeState::default();
        s.apply(parse_line(r#"{"type":"restore","transcript":[{"role":"user","text":"a","ms":8000},{"role":"assistant","text":"x"},{"role":"user","text":"b"},{"role":"user","text":"c","ms":0}]}"#).expect("an event"));
        assert_eq!(s.turn_times.values().collect::<Vec<_>>(), [&Some(8_000)]);
        assert_eq!(s.turn_times.get(s.items[0].key()), Some(&Some(8_000)));

        s.apply(parse_line(r#"{"type":"task","id":"live","agent":"Explore","status":"running"}"#).expect("an event"));
        assert!(s.has_active_agents());
        s.apply(parse_line(r#"{"type":"exited","text":"gone"}"#).expect("an event"));
        assert!(!s.has_active_agents(), "its process took them with it");
        s.apply(parse_line(r#"{"type":"restore","transcript":[],"subagents":[{"id":"cut","agent":"Explore","status":"stopped","started":100,"turn":0}]}"#).expect("an event"));
        s.apply(parse_line(r#"{"type":"sub_log","id":"cut","entries":[{"role":"user","text":"p"}]}"#).expect("an event"));
        assert_eq!(s.sub_turn_times("cut").values().collect::<Vec<_>>(), [&None], "one cut off by a restart has no known end");
    }

    #[test]
    fn approvals_come_and_go() {
        let mut s = CodeState::default();
        s.apply(ev(json!({ "type": "approval", "id": "x", "tool": "Bash", "title": "rm", "detail": "", "questions": [] })));
        assert_eq!(s.status(), "needs-input");
        s.send(Cmd::Approve { id: "x".into(), decision: Decision::Allow });
        assert!(s.approvals.is_empty());
        assert_eq!(s.status(), "idle");
        s.apply(ev(json!({ "type": "approval", "id": "y", "tool": "Bash", "title": "", "detail": "", "questions": [] })));
        s.apply(ev(json!({ "type": "answered", "id": "y" })));
        assert!(s.approvals.is_empty());
    }

    #[test]
    fn tasks_merge_and_keep_recent_lines() {
        let mut s = CodeState::default();
        s.apply(ev(json!({ "type": "task", "id": "a", "title": "build", "status": "running", "last": "one" })));
        s.apply(ev(json!({ "type": "task", "id": "a", "last": "two" })));
        s.apply(ev(json!({ "type": "task", "id": "a", "last": "two", "status": "done" })));
        assert_eq!(s.tasks.len(), 1);
        let t = &s.tasks[0];
        assert_eq!(t.ev.title.as_deref(), Some("build"));
        assert_eq!(t.ev.status.as_deref(), Some("done"));
        assert_eq!(t.recent_lines, ["one", "two"]);
    }

    #[test]
    fn task_log_answers_keep_a_running_tasks_tail_for_previews() {
        let mut s = CodeState::default();
        s.apply(ev(json!({ "type": "task", "id": "bg1", "title": "watch", "status": "running" })));
        s.open_task_log("bg1");
        s.apply(ev(json!({ "type": "task_log", "id": "bg1", "text": "one\ntwo\n" })));
        // A preview's answer leaves the open sheet's log alone.
        s.apply(ev(json!({ "type": "task_log", "id": "bg1", "text": "two\n", "tail": true })));
        assert_eq!(s.bg_tails["bg1"], "two\n");
        assert_eq!(s.task_output("bg1").as_deref(), Some("one\ntwo\n"));
        // An older machine sends everything: only the end is kept.
        let long = "é".repeat(crate::code::protocol::TASK_TAIL_MAX);
        s.apply(ev(json!({ "type": "task_log", "id": "bg1", "text": long })));
        assert!(s.bg_tails["bg1"].len() <= crate::code::protocol::TASK_TAIL_MAX);
        assert_eq!(Cmd::TaskTail("bg1".into()).json(), json!({ "type": "task_log", "id": "bg1", "max": 16384 }));
    }

    #[test]
    fn tree_shows_running_subagents_and_this_turns_finished_ones() {
        let mut s = CodeState::default();
        s.apply(ev(json!({ "type": "task", "id": "old", "agent": "Explore", "status": "done" })));
        s.apply(ev(json!({ "type": "task", "id": "sh", "title": "npm test", "status": "running" })));
        assert!(s.tree_agents(now_ms()).is_empty(), "a finished subagent from an earlier turn and a shell stay out");
        s.tasks[0].started_at -= 1000;
        s.busy = true;
        s.turn_started = Some(now_ms());
        s.apply(ev(json!({ "type": "task", "id": "a", "agent": "Explore", "status": "running" })));
        s.apply(ev(json!({ "type": "task", "id": "b", "agent": "general", "status": "running" })));
        s.apply(ev(json!({ "type": "task", "id": "a", "status": "done" })));
        let ids: Vec<&str> = s.tree_agents(now_ms()).iter().map(|t| t.ev.id.as_str()).collect();
        assert_eq!(ids, ["a", "b"]);
        let a = s.tasks.iter().find(|t| t.ev.id == "a").unwrap();
        assert!(!a.running() && a.ended_at.is_some());
        s.busy = false;
        let ids: Vec<&str> = s.tree_agents(now_ms()).iter().map(|t| t.ev.id.as_str()).collect();
        assert_eq!(ids, ["b"], "once the turn ends only running ones stay");
    }

    #[test]
    fn tree_hides_five_seconds_after_the_last_subagent_finished() {
        let mut s = CodeState::default();
        s.busy = true;
        s.turn_started = Some(now_ms());
        s.apply(ev(json!({ "type": "task", "id": "a", "agent": "Explore", "status": "running" })));
        s.apply(ev(json!({ "type": "task", "id": "a", "status": "completed" })));
        let ended = s.tasks[0].ended_at.unwrap();
        assert_eq!(s.tree_agents(ended + TREE_LINGER_MS - 1).len(), 1);
        assert!(s.tree_agents(ended + TREE_LINGER_MS).is_empty());
        s.apply(ev(json!({ "type": "task", "id": "b", "agent": "Explore", "status": "running" })));
        assert_eq!(s.tree_agents(ended + TREE_LINGER_MS + 1000).len(), 2, "a running one keeps the tree up");
    }

    #[test]
    fn subagent_output_falls_back_to_its_tool_card() {
        let mut s = CodeState::default();
        s.apply(ev(json!({ "type": "tool_start", "id": "call1", "name": "Agent", "title": "Explore auth", "input": {} })));
        s.apply(ev(json!({ "type": "task", "id": "a", "tool_id": "call1", "agent": "Explore", "status": "running" })));
        assert_eq!(s.task_output("a"), None);
        s.apply(ev(json!({ "type": "tool_end", "id": "call1", "ok": true, "output": "Found 3 call sites" })));
        assert_eq!(s.task_output("a").as_deref(), Some("Found 3 call sites"));
        s.open_task_log("a");
        assert_eq!(s.live_log_task().map(|t| t.ev.id.as_str()), Some("a"));
        s.apply(ev(json!({ "type": "task_log", "id": "a", "text": "log tail" })));
        assert_eq!(s.task_output("a").as_deref(), Some("log tail"), "a log file wins");
        s.apply(ev(json!({ "type": "task", "id": "a", "status": "done" })));
        assert!(s.live_log_task().is_none());
    }

    #[test]
    fn plan_completion_time_sticks() {
        let mut s = CodeState::default();
        s.apply(ev(json!({ "type": "todos", "todos": [{ "content": "a", "status": "completed" }] })));
        let at = s.plan_done_at;
        assert!(at.is_some());
        s.apply(ev(json!({ "type": "todos", "todos": [{ "content": "a", "status": "completed" }] })));
        assert_eq!(s.plan_done_at, at);
        s.apply(ev(json!({ "type": "todos", "todos": [{ "content": "a", "status": "pending" }] })));
        assert_eq!(s.plan_done_at, None);
        assert_eq!(plan_counts(&s.todos), (0, 1));
        // Skipped and failed steps leave nothing to do, but don't count as completed.
        s.apply(ev(json!({ "type": "todos", "todos": [{ "content": "a", "status": "completed" }, { "content": "b", "status": "skipped" }, { "content": "c", "status": "failed" }] })));
        assert!(s.plan_done_at.is_some());
        assert_eq!(plan_summary(&s.todos), "1 of 3 · 1 skipped · 1 failed");
    }

    #[test]
    fn the_running_model_follows_every_switch() {
        let mut s = CodeState::default();
        assert_eq!(s.running_model(), None);
        let mut runs = |m: &str| {
            s.apply(Ev::Model { model: m.into() });
            s.running_model().unwrap()
        };
        assert_eq!(runs("claude/haiku"), "claude/haiku");
        assert_eq!(runs("claude-haiku-5-5"), "claude/claude-haiku-5-5", "what the alias resolved to, on its backend");
        assert_eq!(runs("codex/gpt-6.1-sol"), "codex/gpt-6.1-sol", "a handoff drops the old answer");
        assert_eq!(runs("opencode"), "opencode");
        assert_eq!(runs("anthropic/claude-sonnet"), "opencode/anthropic/claude-sonnet");
    }

    #[test]
    fn a_repeated_ready_updates_settings_without_restarting() {
        let mut s = CodeState::default();
        assert!(s.loading());
        let ready = |mode: &str, again: bool| serde_json::from_value::<Ev>(serde_json::json!({ "type": "ready", "session": "s1", "model": "claude/opus", "mode": mode, "again": again })).unwrap();
        s.apply(ready("ask", false));
        assert!(!s.loading());
        (s.paused_until, s.queued) = (Some(1), 2);
        s.apply(ready("plan", true));
        assert_eq!((s.mode, s.paused_until, s.queued), (Mode::Plan, Some(1), 2));
        s.apply(ready("plan", false));
        assert_eq!((s.paused_until, s.queued), (None, 0));
    }

    #[test]
    fn a_history_without_ready_is_not_loading() {
        let mut s = CodeState::default();
        s.apply(Ev::User { text: "hi".into(), images: Vec::new() });
        assert!(!s.loading());
    }

    #[test]
    fn model_events_tell_specs_from_resolved_ids() {
        let mut s = CodeState::default();
        s.apply(Ev::Model { model: "claude/opus".into() });
        s.apply(Ev::Model { model: "claude-opus-5-6".into() });
        assert_eq!(s.model, "claude/opus");
        assert_eq!(s.actual_model.as_deref(), Some("claude-opus-5-6"));
        s.apply(Ev::Model { model: "claude/sonnet".into() });
        assert_eq!(s.actual_model, None);
    }

    #[test]
    fn undo_drops_the_last_turn() {
        let mut s = CodeState::default();
        s.submit("one", &[], None);
        s.apply(ev(json!({ "type": "text", "id": "a", "text": "r1" })));
        s.submit("two", &[], None);
        s.apply(ev(json!({ "type": "text", "id": "b", "text": "r2" })));
        s.apply(ev(json!({ "type": "undone", "files": ["a.rs"] })));
        assert_eq!(s.items.len(), 3);
        assert!(matches!(s.items.last(), Some(Item::Notice { text, error: false, .. }) if text == "Undid last turn · reverted a.rs"));
    }

    #[test]
    fn clearing_resets_the_session_but_not_the_window() {
        let mut s = CodeState::default();
        s.apply(ev(json!({ "type": "usage", "context": 5000, "window": 100000, "input": 10, "cached": 0, "output": 5, "cost": 0.5 })));
        s.submit("x", &[], None);
        s.apply(Ev::Cleared);
        assert!(s.items.is_empty());
        assert_eq!(s.usage.window, 100_000);
        assert_eq!(s.usage.context, 0);
        assert_eq!(s.usage.cost, None);
    }

    #[test]
    fn ready_and_restore() {
        let mut s = CodeState::default();
        s.apply(ev(json!({ "type": "ready", "session": "s", "model": "claude/opus", "mode": "plan", "cwd": "/x", "effort": "high", "trim_at": 60 })));
        assert_eq!((s.mode, s.trim_at, s.effort.as_str()), (Mode::Plan, 60, "high"));
        s.apply(ev(json!({ "type": "restore", "transcript": [{ "role": "user", "text": "hi" }, { "role": "assistant", "text": "yo" }, { "role": "tool", "text": "Bash\tls", "state": "failed" }] })));
        assert_eq!(s.items.len(), 4);
        assert!(matches!(&s.items[2], Item::Tool { name, title, ok: Some(false), .. } if name == "Bash" && title == "ls"));
    }

    #[test]
    fn sending_commands_updates_the_state_at_once() {
        let mut s = CodeState::default();
        s.send(Cmd::SetMode(Mode::Autopilot));
        s.send(Cmd::SetEffort(None));
        s.send(Cmd::SetSubagent { model: None, effort: Some("low".into()) });
        s.send(Cmd::SetCompaction { trim: Some(50), compact: None });
        assert_eq!((s.mode, s.effort.as_str(), s.sub_effort.clone(), s.trim_at), (Mode::Autopilot, "default", None, 50));
        assert_eq!(s.outbox.len(), 4);
    }

    #[test]
    fn token_metrics_track_in_out_and_rate() {
        let mut s = CodeState::default();
        s.apply(Ev::TurnStart);
        s.apply(ev(json!({
            "type": "usage",
            "context": 12000,
            "window": 200000,
            "input": 10000,
            "cached": 4000,
            "output": 600,
            "turn": 600,
            "turn_input": 10000,
            "turn_cached": 4000,
            "turn_streamed": 600,
            "turn_active_ms": 10000
        })));
        assert_eq!(s.turn_input(), 10_000);
        assert_eq!(s.turn_cached(), 4_000);
        assert_eq!(s.turn_output(), 600);
        let rate = s.tokens_per_second().expect("rate from turn_active_ms");
        assert!((rate - 60.0).abs() < 0.01, "expected ~60 tok/s, got {rate}");
        s.apply(Ev::TurnDone { ms: None });
        assert!((s.last_rate.expect("preserved after turn") - 60.0).abs() < 0.01);
        s.apply(Ev::Cleared);
        assert_eq!(s.last_rate, None);

        // Untimed backends skip tool-run gaps (>3s) instead of averaging over wall time.
        let mut r = Rate::default();
        r.sample(1_000, 0);
        r.sample(1_500, 50);
        r.sample(2_000, 100);
        assert!((r.rate().unwrap() - 100.0).abs() < 0.01);
        // 15s tool run: gap is ignored.
        r.sample(17_000, 125);
        r.sample(17_500, 175);
        assert!((r.rate().unwrap() - 100.0).abs() < 0.01);

        // Subagent-only `turn` tokens must not divide by main-agent `turn_active_ms`.
        s.apply(Ev::TurnStart);
        s.apply(ev(json!({
            "type": "usage",
            "context": 12000,
            "window": 200000,
            "input": 10000,
            "cached": 0,
            "output": 500,
            "turn": 500,
            "turn_streamed": 0,
            "turn_active_ms": 1000
        })));
        assert_eq!(s.tokens_per_second(), None);
    }

    #[test]
    fn rate_sample_ignores_zero_delta_clock_resets_and_post_idle_zero_ms_bursts() {
        // Zero-delta usage emits between token steps must not erase elapsed generation time.
        let mut r = Rate::default();
        r.sample(1_000, 25);
        r.sample(1_900, 25); // unchanged count (e.g. context/thought-only update)
        r.sample(1_950, 50); // 25 tokens over the full 950ms, not 50ms
        let expected = 25.0 / 0.95;
        let got = r.rate().expect("rate after 950ms");
        assert!((got - expected).abs() < 0.05, "expected ~{expected:.2} tok/s, got {got:.2}");

        // Post-idle (>3s) PTY batch with identical timestamps must not add tokens over 0ms.
        let mut r = Rate::default();
        r.sample(1_000, 25);
        r.sample(1_500, 50); // 25 tok / 500ms = 50 tok/s
        assert!((r.rate().unwrap() - 50.0).abs() < 0.01);
        // 3.5s stall followed by 4 lines drained in the same millisecond PTY batch.
        r.sample(5_000, 100);
        r.sample(5_000, 150);
        r.sample(5_000, 200);
        r.sample(5_000, 225);
        assert!((r.rate().unwrap() - 50.0).abs() < 0.01, "post-idle 0ms batch must not inflate rate");
        // Next genuine active interval (500ms) resumes normally, including a second line in that active batch.
        r.sample(5_500, 250); // +25 tok / +500ms -> 50 / 1.0s = 50 tok/s
        assert!((r.rate().unwrap() - 50.0).abs() < 0.01);
        r.sample(5_500, 275); // genuine active sub-burst: +25 tok / +0ms -> 75 / 1.0s = 75 tok/s
        assert!((r.rate().unwrap() - 75.0).abs() < 0.01);

        // Initial same-ms burst also advances baseline without inflating.
        let mut r = Rate::default();
        r.sample(1_000, 25);
        r.sample(1_000, 75);
        r.sample(1_500, 100); // 25 tok / 500ms = 50 tok/s
        assert!((r.rate().unwrap() - 50.0).abs() < 0.01);
    }

    /// Records what this thread's chats report (the hooks are global to the test process).
    struct Recorder;

    thread_local! {
        static SENT: std::cell::RefCell<Vec<(crate::hooks::Surface, bool)>> = Default::default();
        static TIMED: std::cell::RefCell<Vec<crate::hooks::TurnSpeed>> = Default::default();
    }

    impl crate::hooks::Hooks for Recorder {
        fn turn_sent(&self, _model: &str, _effort: &str, _ultracode: bool, surface: crate::hooks::Surface, steer: bool) {
            SENT.with_borrow_mut(|v| v.push((surface, steer)));
        }
        fn turn_speed(&self, speed: &crate::hooks::TurnSpeed) {
            TIMED.with_borrow_mut(|v| v.push(speed.clone()));
        }
    }

    #[test]
    fn orchestrator_turns_report_sends_steers_and_speed() {
        use crate::hooks::Surface;
        crate::hooks::install(Box::new(Recorder));
        let mut s = CodeState { surface: Surface::Home, model: "claude/opus".into(), ..Default::default() };
        s.submit("hello", &[], None);
        s.apply(Ev::TurnStart);
        s.apply(Ev::TextDelta { id: "a".into(), text: "hi".into() });
        // Typed while it works: counted, and the running turn is still timed once.
        s.submit("and this", &[], None);
        s.apply(Ev::TurnDone { ms: None });
        assert_eq!(SENT.take(), [(Surface::Home, false), (Surface::Home, true)]);
        let timed = TIMED.take();
        assert_eq!(timed.len(), 1);
        assert_eq!(timed[0].surface, Surface::Home);
    }

    #[test]
    fn times_only_turns_sent_from_here_until_their_first_output() {
        let mut s = CodeState::default();
        s.model = "claude/opus".into();
        // A replayed turn (no local send) isn't timed.
        s.apply(Ev::TurnStart);
        s.apply(Ev::TextDelta { id: "a".into(), text: "hi".into() });
        assert!(s.speed.is_none());
        s.apply(Ev::TurnDone { ms: None });

        s.submit("hello", &[], None);
        s.apply(Ev::TurnStart);
        s.speed = s.speed.map(|(at, first)| (at - 1500, first));
        s.apply(Ev::ReasoningDelta { id: "r".into(), text: "hmm".into() });
        s.apply(Ev::TextDelta { id: "b".into(), text: "later".into() });
        s.apply(ev(json!({ "type": "usage", "context": 0, "window": 200000, "input": 0, "cached": 0, "output": 400, "turn": 400, "turn_streamed": 400, "turn_active_ms": 4000 })));
        let speed = s.take_turn_speed().unwrap();
        assert!((1500..1600).contains(&speed.ttft_ms));
        assert_eq!((speed.model.as_str(), speed.output_tokens), ("claude/opus", 400));
        assert!((speed.tokens_per_sec.unwrap() - 100.0).abs() < 0.01);

        // Waiting out the usage limit drops the measurement.
        s.submit("again", &[], None);
        s.apply(Ev::TurnStart);
        s.apply(Ev::LimitWait { until: Some(now_ms() + 60_000), queued: 1 });
        s.apply(Ev::TextDelta { id: "c".into(), text: "x".into() });
        assert!(s.take_turn_speed().is_none());
    }

    #[test]
    fn error_turn_and_implausible_rate_do_not_emit_bogus_turn_speed() {
        let mut s = CodeState::default();
        s.model = "agy/claude-opus-5-5".into();
        // Error-only turn with an empty placeholder reasoning row (agy's open_thinking) must not emit turn_speed.
        s.submit("hello", &[], None);
        s.apply(Ev::TurnStart);
        s.apply(Ev::ReasoningDelta { id: "r1".into(), text: String::new() });
        s.apply(Ev::Error { text: "Third-party quota reached".into() });
        s.apply(Ev::ReasoningEnd { id: "r1".into() });
        assert!(s.take_turn_speed().is_none());
        s.apply(Ev::TurnDone { ms: None });

        // Error turn even after partial text must not emit turn_speed.
        s.submit("retry", &[], None);
        s.apply(Ev::TurnStart);
        s.apply(Ev::TextDelta { id: "t1".into(), text: "partial".into() });
        s.apply(Ev::Error { text: "stream interrupted".into() });
        assert!(s.take_turn_speed().is_none());
        s.apply(Ev::TurnDone { ms: None });

        // A turn reporting an implausible tok/s (> 1000) drops the rate from both UI and telemetry.
        s.submit("ok", &[], None);
        s.apply(Ev::TurnStart);
        s.apply(Ev::TextDelta { id: "t2".into(), text: "answer".into() });
        s.apply(ev(json!({
            "type": "usage", "context": 3_804_111, "window": 200_000, "input": 3_756_677, "cached": 0, "output": 47_434,
            "turn": 47_434, "turn_streamed": 47_434, "turn_active_ms": 1_279
        })));
        assert_eq!(s.tokens_per_second(), None);
        assert_eq!(s.last_rate, None);
        let speed = s.take_turn_speed().unwrap();
        assert_eq!(speed.tokens_per_sec, None);
    }

    #[test]
    fn last_rate_clears_on_turn_start_tracks_corrections_and_respects_backend_timing() {
        let mut s = CodeState::default();
        // Turn 1 establishes a valid rate.
        s.apply(Ev::TurnStart);
        s.apply(ev(json!({
            "type": "usage", "context": 1000, "window": 200000, "input": 1000, "cached": 0, "output": 200,
            "turn": 200, "turn_streamed": 200, "turn_active_ms": 2000
        })));
        s.apply(Ev::TurnDone { ms: None });
        assert!((s.last_rate.unwrap() - 100.0).abs() < 0.01);

        // Turn 2 clears `last_rate` immediately and a short (<500ms) turn does not keep Turn 1's rate.
        s.apply(Ev::TurnStart);
        assert_eq!(s.last_rate, None);
        s.apply(ev(json!({
            "type": "usage", "context": 1200, "window": 200000, "input": 1200, "cached": 0, "output": 220,
            "turn": 20, "turn_streamed": 20, "turn_active_ms": 200
        })));
        assert_eq!(s.tokens_per_second(), None);
        assert_eq!(s.last_rate, None);
        s.apply(Ev::TurnDone { ms: None });
        assert_eq!(s.last_rate, None);

        // Mid-turn correction overwrites an earlier spike cleanly (and dropping below 500ms clears it).
        s.apply(Ev::TurnStart);
        s.apply(ev(json!({
            "type": "usage", "context": 1500, "window": 200000, "input": 1500, "cached": 0, "output": 500,
            "turn": 300, "turn_streamed": 300, "turn_active_ms": 1000
        })));
        assert!((s.last_rate.unwrap() - 300.0).abs() < 0.01);
        s.apply(ev(json!({
            "type": "usage", "context": 1500, "window": 200000, "input": 1500, "cached": 0, "output": 500,
            "turn": 300, "turn_streamed": 300, "turn_active_ms": 5000
        })));
        assert!((s.last_rate.unwrap() - 60.0).abs() < 0.01);

        // Once a turn is backend-timed, even if a later Usage reports `turn_active_ms: 0`
        // (and even if `self.rate` happened to hold samples), it never falls through to `Rate`.
        s.rate = Some(Rate { last_tokens: 100, last_at: 2_000, tokens: 500, active_ms: 1_000, resumed: false });
        s.apply(ev(json!({
            "type": "usage", "context": 1500, "window": 200000, "input": 1500, "cached": 0, "output": 500,
            "turn": 300, "turn_streamed": 300, "turn_active_ms": 0
        })));
        assert!(s.backend_timed);
        assert_eq!(s.tokens_per_second(), None);
        assert_eq!(s.last_rate, None);
    }

    #[test]
    fn handoff_events_replace_cancel_restore_and_export() {
        let mut s = CodeState::default();
        s.apply(Ev::TurnStart);
        s.apply(ev(json!({ "type": "usage", "context": 45000, "window": 200000, "input": 45000, "cached": 0, "output": 500, "cost": 0.42 })));
        s.apply(ev(json!({ "type": "text_delta", "id": "a1", "text": "Working on it" })));
        s.apply(ev(json!({ "type": "handoff", "from_model": "claude/fable", "from_actual": "claude-fable-5-2", "to_model": "codex/gpt-6.1-sol", "replace": false })));
        assert!(!s.busy);
        assert_eq!(s.usage.context, 0);
        assert_eq!(s.usage.cost, Some(0.42));
        assert!(matches!(&s.items[0], Item::Text { streaming: false, .. }));
        assert!(matches!(&s.items[1], Item::Handoff { from_model, from_actual, to_model, .. }
            if from_model == "claude/fable" && from_actual.as_deref() == Some("claude-fable-5-2") && to_model == "codex/gpt-6.1-sol"));

        // Consecutive switch before sending replaces the trailing handoff in place.
        s.apply(ev(json!({ "type": "handoff", "from_model": "claude/fable", "from_actual": "claude-fable-5-2", "to_model": "agy/gemini-4-neon", "replace": true })));
        assert_eq!(s.items.len(), 2);
        assert!(matches!(&s.items[1], Item::Handoff { to_model, .. } if to_model == "agy/gemini-4-neon"));

        let md = s.export_markdown();
        assert!(md.contains("Context handoff: Fable 5.2 → Gemini 4 Neon"));

        // Canceling drops the trailing uncommitted handoff divider.
        s.apply(ev(json!({ "type": "handoff_cancel" })));
        assert_eq!(s.items.len(), 1);

        // Restoring a saved transcript rebuilds Handoff items.
        s.apply(Ev::Cleared);
        s.apply(ev(json!({
            "type": "restore",
            "transcript": [
                { "role": "user", "text": "hi" },
                { "role": "handoff", "text": "Context handoff", "from_model": "claude/fable", "from_actual": "claude-fable-5-2", "to_model": "agy/gemini-4-neon" }
            ]
        })));
        assert!(matches!(&s.items[1], Item::Handoff { from_model, to_model, .. } if from_model == "claude/fable" && to_model == "agy/gemini-4-neon"));
    }

    #[test]
    fn swarm_tree_keeps_workers_visible_and_polls_board_log() {
        let mut s = CodeState::default();
        s.apply(ev(json!({ "type": "task", "id": "swarm-board:s1", "agent": "swarm-board", "title": "Web OS", "tools": 4, "last": "#4 dev: ready", "status": "running", "output_file": "/tmp/board.jsonl" })));
        s.apply(ev(json!({ "type": "task", "id": "w1", "agent": "shell", "title": "shell", "status": "running" })));
        s.apply(ev(json!({ "type": "task", "id": "w2", "agent": "verifier", "title": "verifier", "status": "waiting" })));
        s.apply(ev(json!({ "type": "task", "id": "w3", "agent": "docs", "title": "docs", "status": "completed" })));

        // Coordinator is idle (`busy == false`), yet all swarm workers stay visible and `swarm-board` is separate.
        let now = now_ms() + TREE_LINGER_MS + 1000;
        let ids: Vec<&str> = s.tree_agents(now).iter().map(|t| t.ev.id.as_str()).collect();
        assert_eq!(ids, vec!["w1", "w2", "w3"]);
        assert_eq!(s.swarm_board().and_then(|b| b.ev.title.as_deref()), Some("Web OS"));

        // Opening the board or a waiting worker keeps live log polling active.
        s.open_task_log("swarm-board:s1");
        assert_eq!(s.live_log_task().map(|t| t.ev.id.as_str()), Some("swarm-board:s1"));
        s.open_task_log("w2");
        assert_eq!(s.live_log_task().map(|t| t.ev.id.as_str()), Some("w2"));

        // Once the board and all workers complete, the tree lingers then hides.
        s.apply(ev(json!({ "type": "task", "id": "w1", "status": "completed" })));
        s.apply(ev(json!({ "type": "task", "id": "w2", "status": "completed" })));
        s.apply(ev(json!({ "type": "task", "id": "swarm-board:s1", "status": "completed" })));
        let later = now_ms() + TREE_LINGER_MS + 1000;
        assert!(s.tree_agents(later).is_empty());
    }

    #[test]
    fn swarm_board_posts_are_asked_for_when_new_ones_land() {
        let mut s = CodeState::default();
        let asks = |s: &mut CodeState| std::mem::take(&mut s.outbox).into_iter().filter(|c| matches!(c, Cmd::TaskLog(id) if id == "swarm-board:s1")).count();
        s.apply(ev(json!({ "type": "task", "id": "swarm-board:s1", "agent": "swarm-board", "title": "Web OS", "description": "Build it.", "tools": 2, "status": "running" })));
        assert_eq!(asks(&mut s), 1);
        s.apply(ev(json!({ "type": "task", "id": "w1", "agent": "shell", "title": "shell", "status": "running" })));
        assert_eq!(asks(&mut s), 0, "no new posts, no ask");
        // Posts arrive with the board's log even while another task's sheet is open.
        s.open_task_log("w1");
        s.apply(ev(json!({ "type": "task_log", "id": "swarm-board:s1", "text": "…", "posts": [
            { "seq": 1, "agent": "coordinator", "kind": "brief", "text": "@shell You own it.", "time": "12:30:24", "at": 1_800_000_000_000i64 },
            { "seq": 2, "agent": "shell", "text": "@coordinator [done] Built.", "time": "12:32:26", "at": 1_800_000_120_000i64 },
        ] })));
        assert_eq!(s.swarm_posts.len(), 2);
        assert_eq!(s.swarm_posts[1].tag.as_deref(), Some("done"));
        assert!(s.task_log.is_none(), "the open sheet is another task's");
        s.apply(ev(json!({ "type": "task", "id": "swarm-board:s1", "tools": 3 })));
        assert_eq!(asks(&mut s), 1);
        let swarm = s.swarm(1_800_000_200_000).unwrap();
        assert_eq!((swarm.title.as_str(), swarm.goal.as_deref()), ("Web OS", Some("Build it.")));
        assert_eq!(swarm.members.iter().map(|m| m.name.as_str()).collect::<Vec<_>>(), ["coordinator", "shell"]);
    }
}
