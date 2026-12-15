//! ChatGPT backend: the Responses API with the account from Settings → AI (Sign in with
//! ChatGPT), and winfer's own tools. History is kept locally (`store: false`) and saved per
//! session so it can be resumed.

use std::collections::{HashMap, HashSet};
use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{Value, json};

use super::microcompact::over;
use super::{In, Opts};
use crate::harness::event::{Approval, Cmd, Compacted, Compaction, Decision, Ev, Events, Mode, ModelInfo, Question, TaskEv, TurnTokens, Usage, UserMsg};
use crate::harness::mcp_client;
use crate::harness::bg;
use crate::harness::tools::{self, Risk};

pub const DEFAULT_MODEL: &str = "gpt-6.1-sol";

pub fn models() -> Vec<ModelInfo> {
    if !crate::chatgpt::signed_in() {
        return Vec::new();
    }
    let mut list = crate::chatgpt::models().unwrap_or_default();
    if list.is_empty() {
        list.push(DEFAULT_MODEL.to_string());
    }
    list.into_iter()
        .map(|m| ModelInfo { spec: format!("chatgpt/{m}"), label: m.clone(), detail: detail(&m), efforts: efforts(&m) })
        .collect()
}

/// The picker's description: the task tier for Luna, Terra, Sol and Astra (see codex::task_role).
fn detail(model: &str) -> String {
    match super::codex::task_role(model) {
        Some(role) => format!("ChatGPT account · {role}"),
        None => "ChatGPT account · winfer tools".into(),
    }
}

/// The `reasoning.effort` values the Responses API takes for `model`, per OpenAI's model pages
/// (developers.openai.com/api/docs/models). `ultra` is Codex's own level, not an API value.
fn efforts(model: &str) -> Option<Vec<String>> {
    let list: &[&str] = if model.starts_with("gpt-6.1-sol") || model.starts_with("gpt-6-astra") {
        &["low", "medium", "high", "xhigh", "max"]
    } else if model.starts_with("gpt-6") || model.starts_with("gpt-5.6") {
        &["none", "low", "medium", "high", "xhigh", "max"]
    } else if ["gpt-5.5", "gpt-5.4", "gpt-5.2"].iter().any(|p| model.starts_with(p)) {
        &["none", "low", "medium", "high", "xhigh"]
    } else if model == "gpt-5" || model.starts_with("gpt-5-") {
        &["minimal", "low", "medium", "high"]
    } else {
        return None;
    };
    Some(list.iter().map(|s| s.to_string()).collect())
}

const SYSTEM: &str = "You are winfer code, a terminal coding agent. Explore with grep/glob/read; read before edit; verify with bash. Put every tool call you can already make into one response (e.g. read all relevant files at once); chain shell steps in one bash call. Use todo only for long multi-step work, never just to tick off the last item. Hand broad searches, web lookups, independent subtasks and small well-specified fixes to agent (several in one response run in parallel; background: true keeps you working meanwhile); you orchestrate: check a subagent's report before relying on it (read the files it changed, rerun the checks). If a call is declined, ask. Reply tersely in Markdown; cite path:line.";

/// Steers long-running processes to the `bg` tool when it's on.
const BG_HINT: &str = " Run dev servers, watchers and loops with bg (not bash with &/nohup); wait on them with bg read until (not sleep loops) and stop them when done.";

/// A subagent's instructions, in place of `SYSTEM`.
const SUB_SYSTEM: &str = "You are a winfer code subagent: another agent handed you one task. Work on it alone with your tools (explore with grep/glob/read; read before edit; verify with bash; batch independent calls in one response). You can't ask questions: if something is ambiguous, pick the sensible reading and say so. End with a compact report of what you found or did (paths as path:line, what changed, anything left open); that report is all the other agent sees.";

/// Tool steps a subagent gets before it has to report.
const SUB_STEPS: usize = 100;

/// winfer's tools plus `agent` and `ask_user`, which subagents don't get.
pub fn tool_definitions() -> Vec<Value> {
    let mut tools = tools::definitions();
    tools.push(tools::ask_user_definition());
    tools.push(json!({
        "type": "function",
        "name": "agent",
        "description": "Hand a self-contained task to a subagent with a fresh context and the same tools; returns its final report. background: true returns at once and the report arrives in a later message (don't poll).",
        "parameters": {
            "type": "object",
            "properties": {
                "description": { "type": "string", "description": "3-5 word title" },
                "prompt": { "type": "string", "description": "The whole task: goal, context, paths, what to report" },
                "background": { "type": "boolean" },
                "model": { "type": "string", "enum": ["sub", "main"], "description": "sub (default): the subagent model the user picked, for exploring, searching and small edits; main: your own model, for hard or risky tasks" },
            },
            "required": ["description", "prompt"],
        },
    }));
    tools
}

/// What a turn shares with the backend thread.
struct State {
    items: Vec<Value>,
    model: String,
    effort: Option<String>,
    /// What subagents run on (None: the main model and effort).
    sub_model: Option<String>,
    sub_effort: Option<String>,
    mode: Mode,
    /// Last mode the model has been told about (starts equal to the initial mode).
    reported_mode: Mode,
    allowed: HashSet<String>,
    usage: Usage,
    /// The running turn's output tokens, and the session's output total when it started.
    turn: TurnTokens,
    turn_base: u64,
    /// The session's input total when the running turn started.
    turn_input_base: u64,
    turn_cached_base: u64,
    trim_at: u8,
    compact_at: u8,
    /// Whether the account's route caches prompts (None until seen): without a cache, resending
    /// big old tool output costs full price every request, so it's trimmed as the turn goes on.
    cache: Option<bool>,
    cache_misses: u8,
    /// The main agent's last answer hit the output limit (`max_output_tokens`).
    cut: bool,
    /// The running request is the summary of a compaction: what it streams isn't an answer.
    summarizing: bool,
    /// The user turns, newest last, for /undo.
    undo: Vec<UndoTurn>,
}

/// Where a user turn starts in the conversation, and the files its tools changed.
#[derive(Default)]
struct UndoTurn {
    /// User items before the turn's message (trimming drops reasoning items, never user ones).
    users: usize,
    /// Original contents (None: didn't exist).
    files: HashMap<PathBuf, Option<String>>,
}

struct Shared {
    state: Mutex<State>,
    events: Events,
    stop: Arc<AtomicBool>,
    cwd: PathBuf,
    instructions: String,
    session: String,
    mcp: Mutex<Vec<mcp_client::Server>>,
    /// Starts the MCP servers; joined before the first request so the tool list never changes
    /// mid-session (that would break the prompt cache).
    mcp_start: Mutex<Option<std::thread::JoinHandle<()>>>,
    reads: tools::ReadCache,
    /// Answers to approval requests, by request id, until the asker takes them.
    decisions: Mutex<HashMap<String, Decision>>,
    /// Approval requests still waiting for an answer.
    asking: Mutex<HashSet<String>>,
    /// Answers to `ask_user` questions, by request id, until the asker takes them.
    answers: Mutex<HashMap<String, Vec<String>>>,
    /// Stop flags of running subagents, by task id.
    agents: Mutex<HashMap<String, Arc<AtomicBool>>>,
    next_agent: AtomicU64,
    /// Reports of background subagents not yet seen by the main conversation.
    notes: Mutex<Vec<String>>,
    /// Messages the user sent into the running turn, for its next step.
    steer: Mutex<Vec<UserMsg>>,
    /// Owner of this backend's `bg` tasks (a backend started after it has its own).
    bg_owner: String,
    /// Talks to the local model server (local.rs), not OpenAI.
    local: Option<Mutex<super::local::Local>>,
    /// Pictures MCP tools returned (a `computer_screenshot`), by call id, until their output is
    /// built; then when each output got its picture, so it goes after [`PICTURE_TTL`].
    pictures: Mutex<HashMap<String, Vec<mcp_client::Image>>>,
    picture_times: Mutex<Vec<(String, std::time::Instant)>>,
}

/// How long a picture from a tool stays in the conversation (plan 4.3: screen pictures live in
/// memory only, at most 60 s). It is never saved with the session.
const PICTURE_TTL: Duration = Duration::from_secs(60);
const PICTURE_GONE: &str = "[The picture was here; screen pictures are dropped after 60 s and never saved. Take a new one if needed.]";

/// A tool call's output item: text, or with pictures (Responses API `input_image` parts) when
/// the model takes them.
fn call_output(call_id: &Value, text: String, images: &[mcp_client::Image], pictures: bool) -> Value {
    if images.is_empty() {
        return json!({ "type": "function_call_output", "call_id": call_id, "output": text });
    }
    if !pictures {
        let note = format!("{text}\n[{} picture(s) left out: this model takes text only.]", images.len());
        return json!({ "type": "function_call_output", "call_id": call_id, "output": note });
    }
    let mut parts = vec![json!({ "type": "input_text", "text": text })];
    parts.extend(images.iter().map(|i| json!({ "type": "input_image", "image_url": format!("data:{};base64,{}", i.mime, i.data) })));
    json!({ "type": "function_call_output", "call_id": call_id, "output": parts })
}

/// Drops the pictures of tool outputs (`only`: of these call ids; else all), leaving a note.
fn drop_pictures(items: &mut [Value], only: Option<&HashSet<String>>) {
    for item in items.iter_mut().filter(|i| i["type"] == "function_call_output") {
        if only.is_some_and(|ids| !ids.contains(item["call_id"].as_str().unwrap_or_default())) {
            continue;
        }
        if let Some(parts) = item["output"].as_array_mut()
            && parts.iter().any(|p| p["type"] == "input_image")
        {
            parts.retain(|p| p["type"] != "input_image");
            parts.push(json!({ "type": "input_text", "text": PICTURE_GONE }));
        }
    }
}

/// How winfer marks screen content and observations in a tool's result (the app's
/// `desktop::control::UNTRUSTED` starts with it).
const SCREEN_MARK: &str = "[Untrusted screen content";
const SCREEN_GONE: &str = "(Screen content: not kept in the saved chat.)";

/// Replaces tool outputs carrying screen content with a note (plan 4.3: never in saved chats).
fn drop_screen_text(items: &mut [Value]) {
    for item in items.iter_mut().filter(|i| i["type"] == "function_call_output") {
        let marked = |v: &Value| v.as_str().is_some_and(|s| s.contains(SCREEN_MARK));
        let output = &item["output"];
        if marked(output) || output.as_array().is_some_and(|parts| parts.iter().any(|p| marked(&p["text"]))) {
            item["output"] = json!(SCREEN_GONE);
        }
    }
}

/// Pictures older than [`PICTURE_TTL`] leave the conversation (and their time entries go).
fn expire_pictures(shared: &Shared, items: &mut [Value]) {
    let now = std::time::Instant::now();
    let mut times = shared.picture_times.lock().unwrap();
    let old: HashSet<String> = times.iter().filter(|(_, t)| now.duration_since(*t) >= PICTURE_TTL).map(|(id, _)| id.clone()).collect();
    if !old.is_empty() {
        drop_pictures(items, Some(&old));
        times.retain(|(id, _)| !old.contains(id));
    }
}

/// A subagent's own conversation.
struct Sub {
    id: String,
    title: String,
    items: Mutex<Vec<Value>>,
    stop: Arc<AtomicBool>,
    /// Background agents outlive the turn; foreground ones stop with it.
    background: bool,
    reads: tools::ReadCache,
    instructions: String,
    tools: AtomicU64,
    /// The model and effort it runs on, fixed when it starts.
    model: String,
    effort: Option<String>,
}

/// Whether the work of `sub` (or the main turn) should stop.
fn stopped(shared: &Shared, sub: Option<&Sub>) -> bool {
    match sub {
        Some(s) => s.stop.load(Ordering::Relaxed) || (!s.background && shared.stop.load(Ordering::Relaxed)),
        None => shared.stop.load(Ordering::Relaxed),
    }
}

/// Adds items to the conversation of `sub`, or the main one.
fn push_items(shared: &Shared, sub: Option<&Sub>, items: impl IntoIterator<Item = Value>) {
    let raw: Vec<Value> = items.into_iter().collect();
    let clean = crate::local_llm::sanitize_responses_input(&raw);
    match sub {
        Some(s) => s.items.lock().unwrap().extend(clean),
        None => shared.state.lock().unwrap().items.extend(clean),
    }
}

pub fn run(opts: Opts, rx: Receiver<In>, events: Events) {
    if !crate::chatgpt::signed_in() {
        let _ = events.send(Ev::Exited(
            "Not signed in with ChatGPT. Open winfer → Settings → AI → Sign in with ChatGPT, or pick a Codex/Claude model with /model.".into(),
        ));
        return;
    }
    run_with(opts, rx, events, None);
}

pub(super) fn run_with(opts: Opts, rx: Receiver<In>, events: Events, local: Option<super::local::Local>) {
    let window = if let Some(l) = &local {
        match &l.server {
            Some(server) => crate::local_llm::window_for(server, &opts.model),
            None => crate::local_llm::window(&opts.model),
        }
    } else {
        272_000
    };
    let session = opts.resume.clone().unwrap_or_else(new_id);
    let items = opts.resume.as_ref().map(|id| load_items(id)).unwrap_or_default();
    let shared = Arc::new(Shared {
        state: Mutex::new(State {
            items,
            model: if opts.model.is_empty() { DEFAULT_MODEL.to_string() } else { opts.model.clone() },
            effort: opts.effort.clone(),
            sub_model: opts.sub_model.clone(),
            sub_effort: opts.sub_effort.clone(),
            mode: opts.mode,
            reported_mode: opts.mode,
            allowed: opts.allowed_commands.iter().map(|c| format!("bash:{c}")).collect(),
            usage: Usage { window, ..Default::default() },
            trim_at: opts.trim_at,
            compact_at: opts.compact_at,
            cache: None,
            cache_misses: 0,
            cut: false,
            summarizing: false,
            turn: TurnTokens::default(),
            turn_base: 0,
            turn_input_base: 0,
            turn_cached_base: 0,
            undo: Vec::new(),
        }),
        events: events.clone(),
        stop: Arc::new(AtomicBool::new(false)),
        cwd: opts.cwd.clone(),
        instructions: instructions(&opts),
        session: session.clone(),
        mcp: Mutex::new(Vec::new()),
        mcp_start: Mutex::new(None),
        reads: Default::default(),
        decisions: Mutex::new(HashMap::new()),
        asking: Mutex::new(HashSet::new()),
        answers: Mutex::new(HashMap::new()),
        agents: Mutex::new(HashMap::new()),
        next_agent: AtomicU64::new(0),
        notes: Mutex::new(Vec::new()),
        steer: Mutex::new(Vec::new()),
        bg_owner: format!("code-{}", new_id()),
        local: local.map(Mutex::new),
        pictures: Mutex::new(HashMap::new()),
        picture_times: Mutex::new(Vec::new()),
    });
    let _ = events.send(Ev::Session(session));
    let _ = events.send(Ev::Model(shared.state.lock().unwrap().model.clone()));
    bg::set_mode(&shared.bg_owner, opts.mode);
    {
        let me = Arc::downgrade(&shared);
        bg::listen(move |u| {
            if let Some(shared) = me.upgrade() {
                on_bg(&shared, u);
            }
        });
    }

    // MCP servers start in the background while the user types.
    {
        let me = shared.clone();
        let servers = opts.mcp.clone();
        *shared.mcp_start.lock().unwrap() = Some(std::thread::spawn(move || {
            let shared = me;
            for (name, mut spec) in servers {
                if tools::bg_enabled() {
                    hide_mcp_bg(&mut spec);
                }
                match mcp_client::Server::start(&name, &spec, &shared.cwd) {
                    Ok(s) => shared.mcp.lock().unwrap().push(s),
                    Err(e) => {
                        let _ = shared.events.send(Ev::Notice(format!("MCP: {e}")));
                    }
                }
            }
        }));
    }

    let mut worker: Option<std::thread::JoinHandle<()>> = None;
    let mut queue: Vec<Job> = Vec::new();
    let (done_tx, done_rx) = channel::<()>();

    loop {
        // Start the next queued job when idle.
        if worker.as_ref().is_none_or(|w| w.is_finished()) {
            if let Some(w) = worker.take() {
                let _ = w.join();
            }
            // A background subagent finished while nothing ran: let the model see its report.
            if queue.is_empty() && !shared.notes.lock().unwrap().is_empty() {
                queue.push(Job::Notes);
            }
            // Steering that came as the turn ended: its own turn.
            for m in std::mem::take(&mut *shared.steer.lock().unwrap()) {
                queue.push(Job::Turn(m));
            }
            if !queue.is_empty() {
                let job = queue.remove(0);
                shared.stop.store(false, Ordering::Relaxed);
                let shared = shared.clone();
                let done = done_tx.clone();
                worker = Some(std::thread::spawn(move || {
                    match job {
                        Job::Turn(msg) => turn(&shared, Some(msg)),
                        Job::Notes => turn(&shared, None),
                        Job::Compact => compact(&shared),
                    }
                    let _ = done.send(());
                }));
            }
        }
        let msg = match rx.recv_timeout(Duration::from_millis(100)) {
            Ok(m) => m,
            Err(RecvTimeoutError::Timeout) => {
                while done_rx.try_recv().is_ok() {}
                continue;
            }
            Err(RecvTimeoutError::Disconnected) => break,
        };
        let In::Cmd(cmd) = msg else { continue };
        match cmd {
            Cmd::Send(m) => queue.push(Job::Turn(m)),
            Cmd::Steer(m) if worker.as_ref().is_some_and(|w| !w.is_finished()) => shared.steer.lock().unwrap().push(m),
            Cmd::Steer(m) => queue.push(Job::Turn(m)),
            Cmd::Compact => queue.push(Job::Compact),
            Cmd::Interrupt => {
                queue.clear();
                shared.steer.lock().unwrap().clear();
                shared.stop.store(true, Ordering::Relaxed);
                // The UI drops open approvals on interrupt, background subagents' too.
                let mut decisions = shared.decisions.lock().unwrap();
                for id in shared.asking.lock().unwrap().iter() {
                    decisions.insert(id.clone(), Decision::Deny);
                }
            }
            Cmd::Approve(id, d) => {
                shared.decisions.lock().unwrap().insert(id, d);
            }
            Cmd::Answer(id, answers) => {
                shared.answers.lock().unwrap().insert(id, answers);
            }
            Cmd::SetModel(m) => {
                let window = if let Some(local_lock) = &shared.local {
                    let apis = crate::harness::config::Config::load().enabled_local_apis();
                    if let Some((server, actual)) = crate::local_llm::resolve_endpoint(&m, &apis) {
                        let w = crate::local_llm::window_for(&server, &actual);
                        *local_lock.lock().unwrap() = super::local::Local::from_server(server);
                        Some(w)
                    } else {
                        Some(crate::local_llm::window(&m))
                    }
                } else {
                    None
                };
                let mut st = shared.state.lock().unwrap();
                if let Some(w) = window {
                    st.usage.window = w;
                }
                st.model = m;
            }
            Cmd::SetEffort(e) => shared.state.lock().unwrap().effort = e,
            Cmd::SetUltracode(_) => {}
            Cmd::SetSubagent { model, effort } => {
                let mut st = shared.state.lock().unwrap();
                st.sub_model = model;
                st.sub_effort = effort;
            }
            Cmd::SetMode(m) => {
                shared.state.lock().unwrap().mode = m;
                bg::set_mode(&shared.bg_owner, m);
            }
            Cmd::SetCompaction { trim, compact } => {
                let mut st = shared.state.lock().unwrap();
                st.trim_at = trim;
                st.compact_at = compact;
            }
            Cmd::Undo { files } => {
                if worker.as_ref().is_some_and(|w| !w.is_finished()) || !queue.is_empty() {
                    let _ = shared.events.send(Ev::Undone(Err("Wait for the turn to finish (or press Esc) before /undo.".into())));
                } else {
                    undo(&shared, files);
                }
            }
            Cmd::StopTask(id) => match shared.agents.lock().unwrap().get(&id) {
                Some(stop) => stop.store(true, Ordering::Relaxed),
                None if bg::stop(&id) => {}
                None => {
                    let _ = shared.events.send(Ev::Notice("That task isn't running.".into()));
                }
            },
            // Only Claude Code and Codex have accounts to move between.
            Cmd::Failover(_) => {}
            Cmd::Shutdown => {
                shared.stop.store(true, Ordering::Relaxed);
                for stop in shared.agents.lock().unwrap().values() {
                    stop.store(true, Ordering::Relaxed);
                }
                break;
            }
        }
    }
    // Background processes end with the backend (winfer code exiting, /model, /new).
    bg::set_mode(&shared.bg_owner, Mode::Ask);
    bg::stop_owner(&shared.bg_owner);
}

/// winfer's MCP server also offers `bg`; this backend has its own (with the task list), so the
/// agent gets only that one.
fn hide_mcp_bg(spec: &mut Value) {
    if !spec["args"].as_array().is_some_and(|a| a.iter().any(|x| x == "mcp-stdio")) {
        return;
    }
    let env = spec.as_object_mut().unwrap().entry("env").or_insert_with(|| json!({}));
    let Some(env) = env.as_object_mut() else { return };
    let hidden = env.get(crate::mcp::HIDE_ENV).and_then(Value::as_str).unwrap_or("");
    let list = if hidden.is_empty() { "bg".to_string() } else { format!("{hidden},bg") };
    env.insert(crate::mcp::HIDE_ENV.into(), json!(list));
}

/// A background process started, exited or was stopped: update its task in winfer code's list,
/// and tell the agent when it ended in a way it hasn't seen.
fn on_bg(shared: &Shared, u: bg::Update) {
    if u.owner() != shared.bg_owner {
        return;
    }
    let (task, note) = u.task_event();
    let _ = shared.events.send(Ev::Task(task));
    if let Some(note) = note {
        shared.notes.lock().unwrap().push(note);
    }
}

enum Job {
    Turn(UserMsg),
    /// A turn on background subagents' reports alone.
    Notes,
    Compact,
}

fn new_id() -> String {
    format!("{:016x}", rand::random::<u64>())
}

/// The conversation's items (Responses API input), saved after each turn.
pub(crate) fn session_path(id: &str) -> PathBuf {
    crate::harness::config::dir().join("chatgpt").join(format!("{id}.json"))
}

fn load_items(id: &str) -> Vec<Value> {
    let raw: Vec<Value> = std::fs::read_to_string(session_path(id)).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
    crate::local_llm::sanitize_responses_input(&raw)
}

/// Beside the items: how big the instructions and tools sent with them are, for winfer's
/// context breakdown (`{ system, tools, mcp }` in characters).
pub(crate) fn setup_path(id: &str) -> PathBuf {
    session_path(id).with_extension("setup.json")
}

fn save_setup(id: &str, instructions: &str, tools: &[Value], mcp: Option<&Value>) {
    let size = |v: &Value| v.to_string().len();
    let setup = json!({ "system": instructions.len(), "tools": tools.iter().map(size).sum::<usize>(), "mcp": mcp.map_or(0, size) });
    let path = setup_path(id);
    let _ = std::fs::create_dir_all(path.parent().unwrap());
    let _ = std::fs::write(path, setup.to_string());
}

fn save_items(id: &str, items: &[Value]) {
    let path = session_path(id);
    let _ = std::fs::create_dir_all(path.parent().unwrap());
    // Pictures from tools stay in memory (plan 4.3).
    let mut kept = items.to_vec();
    drop_pictures(&mut kept, None);
    // Nor what was read off the screen, as text.
    drop_screen_text(&mut kept);
    if let Ok(text) = serde_json::to_string(&kept) {
        let _ = std::fs::write(path, text);
    }
}

fn instructions(opts: &Opts) -> String {
    let cwd = opts.cwd.display();
    let branch = crate::env::no_window(
        std::process::Command::new("git")
            .args(["rev-parse", "--abbrev-ref", "HEAD"])
            .current_dir(&opts.cwd),
    )
    .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string());
    let bg = if tools::bg_enabled() { BG_HINT } else { "" };
    let mut s = format!(
        "{SYSTEM}{bg}\n\ncwd {cwd} · {} · shell {} · {}{}",
        std::env::consts::OS,
        crate::env::shell_label(),
        today(),
        branch.map(|b| format!(" · git {b}")).unwrap_or_default(),
    );
    let project = crate::harness::config::project_instructions(&opts.cwd);
    if !project.is_empty() {
        s.push_str(&format!("\n\n{project}"));
    }
    if let Some(extra) = &opts.system {
        s.push_str(&format!("\n\n{extra}"));
    }
    s
}

pub(crate) fn today() -> String {
    let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0) as i64;
    let days = secs / 86_400;
    // Civil date from days since 1970-01-01 (Howard Hinnant's algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + if m <= 2 { 1 } else { 0 };
    format!("{y:04}-{m:02}-{d:02}")
}

/// `/name args`: this loop has no skill tool, so the SKILL.md goes into the message itself.
/// An unknown skill is sent as typed, like any other `/text`.
fn expand_skill(msg: &mut UserMsg, home: &std::path::Path, cwd: &std::path::Path) {
    let Some(name) = msg.skill.take() else { return };
    msg.text = crate::harness::claude_skills::expand_in(home, cwd, &name, &msg.text).unwrap_or_else(|| format!("/{name} {}", msg.text).trim_end().to_string());
}

fn user_item(msg: &UserMsg) -> Value {
    let mut content = vec![json!({ "type": "input_text", "text": msg.text })];
    for path in &msg.images {
        if let Some((media, data)) = tools::image_base64(path) {
            content.push(json!({ "type": "input_image", "image_url": format!("data:{media};base64,{data}") }));
        }
    }
    json!({ "role": "user", "content": content })
}

/// Output items are sent back without server ids (nothing is stored server-side).
fn replayable(mut item: Value) -> Value {
    if let Some(o) = item.as_object_mut() {
        o.remove("id");
        o.remove("status");
    }
    item
}

enum Stream {
    Event(Value),
    Failed(String),
    End,
}

/// One model request for the main conversation, or a subagent's (`sub`): streams the main
/// one's deltas to the UI; returns the output items, or None if stopped.
/// Waits before each retry of a failed request; one wait per retry.
const RETRY_WAITS: [u64; 5] = [2, 4, 8, 16, 30];

/// [`request_once`], retried while its error is one a retry can get past (see [`retryable`]).
fn request(shared: &Shared, tools_on: bool, sub: Option<&Sub>) -> Result<Option<Vec<Value>>, String> {
    let mut tries = 0;
    // The output limit the server asked for after a request didn't fit its context.
    let mut cap: Option<u64> = None;
    loop {
        let e = match request_once(shared, tools_on, sub, cap) {
            Err(e) if shared.local.is_some() && too_long(&e) => {
                // Sending it again unchanged can't fit: ask for fewer reply tokens, once per
                // smaller figure; with no room left for a reply the context needs compacting.
                let next = reply_room(&e).unwrap_or_else(|| cap.unwrap_or(8_192) / 2);
                if next < 1_024 || cap.is_some_and(|c| next >= c) {
                    return Err(format!("{e}\n\nThe conversation no longer fits the model's context window; /compact it or start a new session."));
                }
                cap = Some(next);
                continue;
            }
            Err(e) if retryable(&e) && tries < RETRY_WAITS.len() => e,
            done => return done,
        };
        if sub.is_none() && shared.state.lock().unwrap().summarizing {
            // The next try writes it from the start.
            let _ = shared.events.send(Ev::Compaction(Compaction::Summary(String::new())));
        }
        let wait = RETRY_WAITS[tries];
        tries += 1;
        if sub.is_none() {
            let _ = shared.events.send(Ev::Notice(format!("{e} — retrying in {wait}s ({tries}/{})…", RETRY_WAITS.len())));
        }
        let until = std::time::Instant::now() + Duration::from_secs(wait);
        while std::time::Instant::now() < until {
            if stopped(shared, sub) {
                return Ok(None);
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }
}

/// Whether a failed request is worth sending again: the server erred (5xx, or an error event in
/// a stream it had accepted, like a local model's malformed output or a memory squeeze), the
/// connection dropped or the server wasn't reachable. Not: a request the server rejected (4xx),
/// a missing endpoint, a sign-in or a plan's limits.
fn retryable(e: &str) -> bool {
    let status = ["API server ", "Local model server ", "OpenAI "].iter().find_map(|p| {
        let rest = e.split_once(p)?.1;
        rest.get(..3).filter(|s| s.bytes().all(|b| b.is_ascii_digit())).and_then(|s| s.parse::<u16>().ok())
    });
    match status {
        Some(s) => s == 200 || s == 408 || s >= 500,
        None => ["couldn't reach", "dropped", "stopped before it finished", "request failed (5"].iter().any(|p| e.contains(p)),
    }
}

/// The output limit for a local request of `bytes` (its JSON body): what the context window
/// has room for after the prompt, estimated at 3 bytes a token (on the high side for code and
/// JSON, so it rarely asks for too much), up to 32k tokens.
pub(super) fn output_budget(window: u64, bytes: usize) -> u64 {
    window.saturating_sub(bytes as u64 / 3 + 1_024).clamp(1_024, 32_768)
}

/// Whether a server refused a request for not fitting its context window.
fn too_long(e: &str) -> bool {
    let e = e.to_ascii_lowercase();
    // A rate limit's "too many tokens" is per minute, not the context.
    if e.starts_with("api server 429") {
        return false;
    }
    ["context length", "context window", "context_length", "maximum context", "too many tokens", "exceeds the context", "prompt is too long"].iter().any(|p| e.contains(p))
}

/// The reply size a too-long error says would fit ("…or request at most 27885 reply tokens").
fn reply_room(e: &str) -> Option<u64> {
    let lower = e.to_ascii_lowercase();
    lower.match_indices("at most ").find_map(|(i, _)| {
        let n: String = lower[i + 8..].chars().take_while(char::is_ascii_digit).collect();
        let after = lower[i + 8 + n.len()..].trim_start();
        ["reply", "completion", "output"].iter().any(|w| after.starts_with(w)).then(|| n.parse().ok()).flatten()
    })
}

/// Times a turn continues on its own after an answer hits the output limit.
const MAX_CONTINUES: usize = 3;

/// Sent when an answer hit the output limit, so the model picks up where it stopped.
const CONTINUE: &str = "[winfer] Your last answer hit the output token limit and was cut off. Continue where you left off; keep reasoning brief and act (call tools or answer) sooner.";

/// Parses a `function_call`'s `arguments` field into a JSON object, tolerating local-model
/// quirks: already-parsed JSON objects, double-encoded JSON strings, and extra trailing braces.
fn parse_call_args(raw: &Value) -> Value {
    match raw {
        Value::Object(_) => raw.clone(),
        Value::String(s) => parse_call_args_str(s),
        _ => json!({}),
    }
}

fn parse_call_args_str(raw: &str) -> Value {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return json!({});
    }
    match serde_json::from_str::<Value>(trimmed) {
        Ok(Value::Object(m)) => return Value::Object(m),
        Ok(Value::String(inner)) => {
            let inner = inner.trim();
            if let Ok(Value::Object(m)) = serde_json::from_str::<Value>(inner) {
                return Value::Object(m);
            }
        }
        Ok(_) => return json!({}),
        Err(_) => {}
    }
    // Tolerate trailing extra braces/brackets/whitespace (common with local Qwen models).
    let mut de = serde_json::Deserializer::from_str(trimmed).into_iter::<Value>();
    if let Some(Ok(Value::Object(m))) = de.next() {
        let rest = &trimmed[de.byte_offset()..];
        if rest.chars().all(|c| c.is_whitespace() || matches!(c, '}' | ']')) {
            return Value::Object(m);
        }
    }
    json!({})
}

fn stringify_arguments(raw: &Value) -> String {
    match raw {
        Value::String(s) => s.clone(),
        Value::Object(_) => raw.to_string(),
        _ => String::new(),
    }
}

fn normalize_non_empty_args(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Ok(Value::Object(m)) = serde_json::from_str::<Value>(trimmed) {
        return (!m.is_empty()).then(|| raw.to_string());
    }
    let parsed = parse_call_args_str(trimmed);
    parsed.as_object().is_some_and(|m| !m.is_empty()).then(|| parsed.to_string())
}

/// Returns true when `args` has the shape of an `mcp` meta-tool call (`server` + optional
/// `tool`/`args`), allowing recovery when a local model emits an empty function name.
fn looks_like_mcp_args(args: &Value) -> bool {
    let Some(obj) = args.as_object() else { return false };
    let has_server = obj.get("server").and_then(Value::as_str).is_some_and(|s| !s.trim().is_empty());
    if !has_server {
        return false;
    }
    let has_tool = obj.get("tool").and_then(Value::as_str).is_some_and(|s| !s.trim().is_empty());
    has_tool || obj.keys().all(|k| matches!(k.as_str(), "server" | "tool" | "args" | "arguments"))
}

fn recover_tool_name<'a>(name: &'a str, args: &Value) -> &'a str {
    let trimmed = name.trim();
    if !trimmed.is_empty() {
        return trimmed;
    }
    if looks_like_mcp_args(args) {
        return "mcp";
    }
    ""
}

fn parse_mcp_call(args: &Value) -> (String, String, Value) {
    let server = args["server"].as_str().unwrap_or("").trim().to_string();
    let tool = args["tool"].as_str().unwrap_or("").trim().to_string();
    let raw_tool_args = args.get("args").or_else(|| args.get("arguments")).unwrap_or(&Value::Null);
    let tool_args = match raw_tool_args {
        Value::Object(_) => raw_tool_args.clone(),
        Value::String(s) if !s.trim().is_empty() => parse_call_args_str(s),
        _ => json!({}),
    };
    (server, tool, tool_args)
}

/// Tracks `function_call` items across Responses API SSE events (`output_item.added`,
/// `function_call_arguments.delta`, `function_call_arguments.done`, `output_item.done`,
/// `response.completed`), preserving `name`/`call_id`/`arguments` when local servers omit or
/// blank fields in later events, and streaming early `Ev::ToolStart` updates to the UI.
#[derive(Default)]
struct StreamedCalls {
    calls: Vec<StreamedCall>,
    emitted: Vec<String>,
    next_call_seq: usize,
}

struct StreamedCall {
    output_index: Option<u64>,
    item_id: String,
    call_id: String,
    raw_name: String,
    raw_args: String,
    done_args: Option<String>,
    emitted_ui: bool,
    last_display: String,
    last_title: String,
    last_desc: String,
    parser: super::partial_json::PartialJsonFields,
}

impl StreamedCalls {
    fn find_idx(&self, output_index: Option<u64>, item_id: &str, call_id: &str) -> Option<usize> {
        if !item_id.is_empty()
            && let Some(i) = self.calls.iter().position(|c| c.item_id == item_id || c.call_id == item_id)
        {
            return Some(i);
        }
        if !call_id.is_empty()
            && let Some(i) = self.calls.iter().position(|c| c.call_id == call_id || c.item_id == call_id)
        {
            return Some(i);
        }
        if let Some(idx) = output_index {
            return self.calls.iter().position(|c| c.output_index == Some(idx));
        }
        None
    }

    fn ensure_call(&mut self, output_index: Option<u64>, item_id: &str, call_id: &str) -> usize {
        if let Some(i) = self.find_idx(output_index, item_id, call_id) {
            let sc = &mut self.calls[i];
            if sc.output_index.is_none() && output_index.is_some() {
                sc.output_index = output_index;
            }
            if sc.item_id.is_empty() && !item_id.is_empty() {
                sc.item_id = item_id.to_string();
            }
            if sc.call_id.is_empty() && !call_id.is_empty() {
                sc.call_id = call_id.to_string();
            }
            return i;
        }
        self.calls.push(StreamedCall {
            output_index,
            item_id: item_id.to_string(),
            call_id: if call_id.is_empty() { item_id.to_string() } else { call_id.to_string() },
            raw_name: String::new(),
            raw_args: String::new(),
            done_args: None,
            emitted_ui: false,
            last_display: String::new(),
            last_title: String::new(),
            last_desc: String::new(),
            parser: Default::default(),
        });
        self.calls.len() - 1
    }

    fn maybe_emit_ui(&mut self, idx: usize, force_initial: bool, emit: &mut impl FnMut(Ev)) {
        let sc = &mut self.calls[idx];
        let partial = sc.parser.value();
        let eff_name = recover_tool_name(&sc.raw_name, &partial);
        if sc.call_id.is_empty() || eff_name.is_empty() {
            return;
        }
        let (display, title, desc) = Self::describe(eff_name, &partial);
        if !sc.emitted_ui {
            if !force_initial && display.is_empty() {
                return;
            }
            sc.emitted_ui = true;
            sc.last_display = display.clone();
            sc.last_title = title.clone();
            sc.last_desc = desc;
            let cid = sc.call_id.clone();
            self.emitted.push(cid.clone());
            emit(Ev::ToolStart { id: cid, name: display, title, input: partial });
        } else if display != sc.last_display || title != sc.last_title || desc != sc.last_desc {
            sc.last_display = display.clone();
            sc.last_title = title.clone();
            sc.last_desc = desc;
            emit(Ev::ToolStart { id: sc.call_id.clone(), name: display, title, input: partial });
        }
    }

    #[cfg(test)]
    fn on_added(&mut self, item: &Value, emit: &mut impl FnMut(Ev)) {
        self.on_added_at(None, item, true, emit);
    }

    fn on_added_event(&mut self, ev: &Value, emit_ui: bool, emit: &mut impl FnMut(Ev)) {
        self.on_added_at(ev["output_index"].as_u64(), &ev["item"], emit_ui, emit);
    }

    fn on_added_at(&mut self, output_index: Option<u64>, item: &Value, emit_ui: bool, emit: &mut impl FnMut(Ev)) {
        if item["type"] != "function_call" {
            return;
        }
        let item_id = item["id"].as_str().map(str::trim).unwrap_or("");
        let call_id = item["call_id"].as_str().map(str::trim).filter(|s| !s.is_empty()).unwrap_or(item_id);
        let raw_name = item["name"].as_str().map(str::trim).unwrap_or("");
        if item_id.is_empty() && call_id.is_empty() && output_index.is_none() {
            return;
        }
        let idx = self.ensure_call(output_index, item_id, call_id);
        let init_args = stringify_arguments(&item["arguments"]);
        {
            let sc = &mut self.calls[idx];
            if !raw_name.is_empty() && sc.raw_name.is_empty() {
                sc.raw_name = raw_name.to_string();
            }
            if !init_args.is_empty() && sc.raw_args.is_empty() {
                sc.raw_args.push_str(&init_args);
                sc.parser.feed(&init_args);
            }
        }
        if emit_ui {
            self.maybe_emit_ui(idx, true, emit);
        }
    }

    #[cfg(test)]
    fn on_delta(&mut self, item_id: &str, delta: &str, emit: &mut impl FnMut(Ev)) {
        self.on_delta_at(None, item_id, "", "", delta, true, emit);
    }

    fn on_delta_event(&mut self, ev: &Value, emit_ui: bool, emit: &mut impl FnMut(Ev)) {
        self.on_delta_at(
            ev["output_index"].as_u64(),
            ev["item_id"].as_str().map(str::trim).unwrap_or(""),
            ev["call_id"].as_str().map(str::trim).unwrap_or(""),
            ev["name"].as_str().map(str::trim).unwrap_or(""),
            ev["delta"].as_str().unwrap_or(""),
            emit_ui,
            emit,
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn on_delta_at(&mut self, output_index: Option<u64>, item_id: &str, call_id: &str, name: &str, delta: &str, emit_ui: bool, emit: &mut impl FnMut(Ev)) {
        let Some(idx) = self.find_idx(output_index, item_id, call_id).or_else(|| {
            (!item_id.is_empty() || !call_id.is_empty() || output_index.is_some()).then(|| self.ensure_call(output_index, item_id, call_id))
        }) else {
            return;
        };
        let changed = {
            let sc = &mut self.calls[idx];
            if !name.is_empty() && sc.raw_name.is_empty() {
                sc.raw_name = name.to_string();
            }
            sc.raw_args.push_str(delta);
            sc.parser.feed(delta)
        };
        if emit_ui && (changed || !self.calls[idx].emitted_ui) {
            self.maybe_emit_ui(idx, false, emit);
        }
    }

    fn on_arguments_done_event(&mut self, ev: &Value, emit_ui: bool, emit: &mut impl FnMut(Ev)) {
        let output_index = ev["output_index"].as_u64();
        let item_id = ev["item_id"].as_str().map(str::trim).unwrap_or("");
        let call_id = ev["call_id"].as_str().map(str::trim).unwrap_or("");
        let name = ev["name"].as_str().map(str::trim).unwrap_or("");
        let args = stringify_arguments(&ev["arguments"]);
        if item_id.is_empty() && call_id.is_empty() && output_index.is_none() {
            return;
        }
        let idx = self.ensure_call(output_index, item_id, call_id);
        let changed = {
            let sc = &mut self.calls[idx];
            if !name.is_empty() && sc.raw_name.is_empty() {
                sc.raw_name = name.to_string();
            }
            let fed = if sc.raw_args.is_empty() && !args.is_empty() {
                sc.parser.feed(&args)
            } else {
                false
            };
            if !args.is_empty() {
                sc.done_args = Some(args);
            }
            fed
        };
        if emit_ui && (changed || !self.calls[idx].emitted_ui) {
            self.maybe_emit_ui(idx, false, emit);
        }
    }

    fn on_done_event(&mut self, ev: &Value) -> Value {
        self.merge_function_call(ev["output_index"].as_u64(), &ev["item"])
    }

    /// Merges a `function_call` item from `output_item.done` (or `response.completed.output`)
    /// with any non-empty `name`, `call_id`, and streamed `arguments` seen in earlier SSE events.
    fn merge_function_call(&mut self, output_index: Option<u64>, item: &Value) -> Value {
        let item_id = item["id"].as_str().map(str::trim).unwrap_or("");
        let item_call_id = item["call_id"].as_str().map(str::trim).unwrap_or("");
        let idx = self.find_idx(output_index, item_id, item_call_id);

        let item_name = item["name"].as_str().map(str::trim).unwrap_or("");
        let tracked_name = idx.map(|i| self.calls[i].raw_name.as_str()).unwrap_or("").trim();
        let mut name = if !item_name.is_empty() { item_name.to_string() } else { tracked_name.to_string() };

        let tracked_call_id = idx.map(|i| self.calls[i].call_id.as_str()).unwrap_or("").trim();
        let tracked_item_id = idx.map(|i| self.calls[i].item_id.as_str()).unwrap_or("").trim();
        let mut call_id = [item_call_id, tracked_call_id, item_id, tracked_item_id]
            .into_iter()
            .find(|s| !s.is_empty())
            .unwrap_or("")
            .to_string();

        let done_item_args = stringify_arguments(&item["arguments"]);
        let args_done = idx.and_then(|i| self.calls[i].done_args.as_deref()).unwrap_or("");
        let streamed_args = idx.map(|i| self.calls[i].raw_args.as_str()).unwrap_or("");

        let arguments = normalize_non_empty_args(&done_item_args)
            .or_else(|| normalize_non_empty_args(args_done))
            .or_else(|| normalize_non_empty_args(streamed_args))
            .or_else(|| {
                [done_item_args.as_str(), args_done, streamed_args]
                    .into_iter()
                    .find(|s| !s.trim().is_empty())
                    .map(str::to_string)
            })
            .unwrap_or_else(|| "{}".to_string());

        let parsed = parse_call_args_str(&arguments);
        let recovered = recover_tool_name(&name, &parsed);
        if !recovered.is_empty() {
            name = recovered.to_string();
        }
        if call_id.is_empty() && !name.is_empty() {
            self.next_call_seq += 1;
            call_id = format!("call_{}", self.next_call_seq);
        }

        if let Some(i) = idx {
            let sc = &mut self.calls[i];
            if sc.raw_name.is_empty() && !name.is_empty() {
                sc.raw_name = name.clone();
            }
            if sc.call_id.is_empty() && !call_id.is_empty() {
                sc.call_id = call_id.clone();
            }
        }

        let mut merged = item.clone();
        if let Some(o) = merged.as_object_mut() {
            o.insert("name".into(), json!(name));
            if !call_id.is_empty() {
                o.insert("call_id".into(), json!(call_id));
            }
            o.insert("arguments".into(), json!(arguments));
        }
        merged
    }

    /// Reconciles `out` with `response.completed` / `response.incomplete`'s `response.output`
    /// (recovering any missing `name`/`arguments` or calls emitted only in `response.output`),
    /// then drops any still-unrecoverable empty-name `function_call` items. Returns the count
    /// of dropped empty-name calls.
    fn reconcile_completed(&mut self, response: &Value, out: &mut Vec<Value>) -> usize {
        if let Some(resp_out) = response["output"].as_array() {
            let mut fc_pos = 0usize;
            for resp_item in resp_out {
                if resp_item["type"] != "function_call" {
                    continue;
                }
                let resp_call_id = resp_item["call_id"].as_str().map(str::trim).unwrap_or("");
                let resp_id = resp_item["id"].as_str().map(str::trim).unwrap_or("");
                let existing_idx = (!resp_call_id.is_empty())
                    .then(|| out.iter().position(|o| o["type"] == "function_call" && o["call_id"].as_str().map(str::trim) == Some(resp_call_id)))
                    .flatten()
                    .or_else(|| {
                        out.iter()
                            .enumerate()
                            .filter(|(_, o)| o["type"] == "function_call")
                            .nth(fc_pos)
                            .filter(|(_, o)| {
                                let existing_cid = o["call_id"].as_str().map(str::trim).unwrap_or("");
                                existing_cid.is_empty() || resp_call_id.is_empty() || existing_cid == resp_call_id || existing_cid == resp_id
                            })
                            .map(|(i, _)| i)
                    });
                if let Some(out_item) = existing_idx.map(|i| &mut out[i]) {
                    let cur_name = out_item["name"].as_str().map(str::trim).unwrap_or("");
                    let resp_name = resp_item["name"].as_str().map(str::trim).unwrap_or("");
                    if cur_name.is_empty() && !resp_name.is_empty() {
                        out_item["name"] = json!(resp_name);
                    }
                    let cur_cid = out_item["call_id"].as_str().map(str::trim).unwrap_or("");
                    if cur_cid.is_empty() {
                        let cid = if !resp_call_id.is_empty() { resp_call_id } else { resp_id };
                        if !cid.is_empty() {
                            out_item["call_id"] = json!(cid);
                        }
                    }
                    let cur_args = stringify_arguments(&out_item["arguments"]);
                    if normalize_non_empty_args(&cur_args).is_none() {
                        let resp_args = stringify_arguments(&resp_item["arguments"]);
                        if let Some(norm) = normalize_non_empty_args(&resp_args) {
                            out_item["arguments"] = json!(norm);
                        }
                    }
                    let cur_name = out_item["name"].as_str().map(str::trim).unwrap_or("");
                    if cur_name.is_empty() {
                        let parsed = parse_call_args(&out_item["arguments"]);
                        let recovered = recover_tool_name("", &parsed);
                        if !recovered.is_empty() {
                            out_item["name"] = json!(recovered);
                        }
                    }
                } else {
                    let merged = self.merge_function_call(None, resp_item);
                    out.push(replayable(merged));
                }
                fc_pos += 1;
            }
        }
        let before = out.len();
        out.retain(|item| {
            if item["type"] != "function_call" {
                return true;
            }
            !item["name"].as_str().map(str::trim).unwrap_or("").is_empty()
        });
        before - out.len()
    }

    fn close_unrun(&mut self, completed_items: &[Value], emit: &mut impl FnMut(Ev)) {
        for call_id in self.emitted.drain(..) {
            let will_run = completed_items.iter().any(|i| i["type"] == "function_call" && i["call_id"].as_str() == Some(call_id.as_str()));
            if !will_run {
                emit(Ev::ToolEnd { id: call_id, ok: false, output: String::new(), diff: None });
            }
        }
        self.calls.clear();
    }

    fn describe(raw_name: &str, partial: &Value) -> (String, String, String) {
        let desc = partial["description"].as_str().unwrap_or("").to_string();
        if raw_name == "mcp" {
            let server = partial["server"].as_str().unwrap_or("").trim();
            let tool = partial["tool"].as_str().unwrap_or("").trim();
            let mcp_args = partial.get("args").or_else(|| partial.get("arguments")).unwrap_or(&Value::Null);
            let display = if server.is_empty() && tool.is_empty() {
                "MCP".to_string()
            } else if server.is_empty() {
                format!("MCP · {tool}")
            } else if tool.is_empty() {
                format!("{server} · tools")
            } else {
                format!("{server} · {tool}")
            };
            let title = if tool.is_empty() { String::new() } else { tools::title("", mcp_args) };
            return (display, title, desc);
        }
        (display_name(raw_name).to_string(), tools::title(raw_name, partial), desc)
    }
}

/// One model request; see [`request`].
fn request_once(shared: &Shared, tools_on: bool, sub: Option<&Sub>, cap: Option<u64>) -> Result<Option<Vec<Value>>, String> {
    if let Some(start) = shared.mcp_start.lock().unwrap().take() {
        let _ = start.join();
    }
    let (body, model, req_local) = {
        let mut st = shared.state.lock().unwrap();
        let req_local = shared.local.as_ref().map(|lock| {
            let active = lock.lock().unwrap().clone();
            if let Some(s) = sub {
                let apis = crate::harness::config::Config::load().enabled_local_apis();
                if let Some((server, _)) = crate::local_llm::resolve_endpoint(&s.model, &apis)
                    && active.server.as_ref().is_none_or(|cur| cur.id != server.id)
                {
                    return super::local::Local::from_server(server);
                }
            }
            active
        });
        let mut tools = match (tools_on, sub) {
            (false, _) => Vec::new(),
            (true, Some(_)) => tools::definitions(),
            (true, None) => tool_definitions(),
        };
        if let (true, Some(local)) = (tools_on, &req_local) {
            tools.extend(local.tool_definitions());
        }
        // The agent tool and the server's own aren't in `tools::definitions`.
        tools.retain(|t| t["name"].as_str().is_some_and(tools::offered));
        let meta = if tools_on { mcp_client::meta_tool(&shared.mcp.lock().unwrap()) } else { None };
        // (A summary is asked for without tools: the conversation still has them.)
        if sub.is_none() && tools_on {
            save_setup(&shared.session, &shared.instructions, &tools, meta.as_ref());
        }
        tools.extend(meta);
        let (instructions, input, cache_key) = match sub {
            // Subagents on one model share a cache key: their instructions and tools are the same.
            Some(s) => {
                let mut items = s.items.lock().unwrap();
                expire_pictures(shared, &mut items);
                *items = crate::local_llm::sanitize_responses_input(&items);
                (s.instructions.as_str(), json!(*items), format!("{}-agents-{}", shared.session, s.model))
            }
            None => {
                expire_pictures(shared, &mut st.items);
                st.items = crate::local_llm::sanitize_responses_input(&st.items);
                (shared.instructions.as_str(), json!(st.items), shared.session.clone())
            }
        };
        let (model, effort) = match sub {
            Some(s) => (&s.model, &s.effort),
            None => (&st.model, &st.effort),
        };
        let mut body = json!({
            "model": model,
            "instructions": instructions,
            "input": input,
            "store": false,
            "stream": true,
            "include": ["reasoning.encrypted_content"],
            "reasoning": { "summary": "auto" },
            "prompt_cache_key": cache_key,
        });
        if !tools.is_empty() {
            body["tools"] = json!(tools);
            body["tool_choice"] = json!("auto");
            body["parallel_tool_calls"] = json!(true);
        }
        if let Some(e) = effort {
            body["reasoning"]["effort"] = json!(e);
        }
        if let Some(local) = &req_local {
            let win = match (sub, &local.server) {
                (Some(s), Some(srv)) => crate::local_llm::window_for(srv, &s.model),
                _ => st.usage.window,
            };
            local.adapt(body.as_object_mut().unwrap(), instructions, effort.as_deref(), win, cap);
        }
        (body, model.clone(), req_local)
    };
    let _ = model;
    let started = std::time::Instant::now();
    if sub.is_none() {
        shared.state.lock().unwrap().turn.request_started(started);
    }
    trace(&json!({ "request": { "bytes": body.to_string().len(), "items": body["input"].as_array().map(Vec::len), "prefix_hash": prefix_hash(&body) } }));
    let reader: Box<dyn std::io::Read + Send> = if let Some(local) = &req_local {
        let stop = || stopped(shared, sub);
        let opened = match &local.server {
            Some(server) => crate::local_llm::open_stream_with(server, &body, &stop),
            None => crate::local_llm::open_stream(&body, &stop),
        };
        match opened {
            Ok(reader) => reader,
            // Stopped while waiting out a rate limit.
            Err(_) if stop() => return Ok(None),
            Err(e) => return Err(e),
        }
    } else {
        Box::new(crate::chatgpt::open_stream(&body)?)
    };
    let who = if shared.local.is_some() { "the API server" } else { "OpenAI" };
    // Local/self-hosted Responses API servers (llama.cpp, LM Studio, oMLX, vLLM, Ollama) stream
    // raw thinking tokens on `response.reasoning_summary_text.delta` in real time, whereas OpenAI
    // cloud / ChatGPT emits post-hoc reasoning summaries in fast bursts after hidden thinking.
    let pace_reasoning_summary = req_local.as_ref().is_some_and(|l| !l.is_cloud());
    trace(&json!({ "headers_ms": started.elapsed().as_millis() as u64 }));
    let (tx, rx) = channel::<Stream>();
    std::thread::spawn(move || {
        for line in BufReader::new(reader).lines() {
            let Ok(line) = line else {
                let _ = tx.send(Stream::Failed(format!("the connection to {who} dropped")));
                return;
            };
            let Some(data) = line.strip_prefix("data:") else { continue };
            if let Ok(v) = serde_json::from_str::<Value>(data.trim()) {
                if tx.send(Stream::Event(v)).is_err() {
                    return;
                }
            }
        }
        let _ = tx.send(Stream::End);
    });
    consume_stream(shared, sub, who, started, pace_reasoning_summary, rx)
}

fn consume_stream(
    shared: &Shared,
    sub: Option<&Sub>,
    who: &str,
    started: std::time::Instant,
    pace_reasoning_summary: bool,
    rx: Receiver<Stream>,
) -> Result<Option<Vec<Value>>, String> {
    let mut out = Vec::new();
    let mut partial: HashMap<String, String> = HashMap::new();
    let mut streamed_calls = StreamedCalls::default();
    // The message the latest text delta belonged to, for servers whose finished item has another id.
    let mut last_text = String::new();
    // Whether the model streamed raw reasoning (`reasoning_text.delta`), vs hidden/summarized
    // reasoning (`reasoning_summary_text.delta`, emitted after silent reasoning tokens).
    let mut reasoning_streamed = false;
    let mut reasoning_summary = false;
    let summarizing = sub.is_none() && shared.state.lock().unwrap().summarizing;
    loop {
        if stopped(shared, sub) {
            if sub.is_none() {
                streamed_calls.close_unrun(&[], &mut |e| {
                    let _ = shared.events.send(e);
                });
            }
            // Keep what was said so far.
            for (_, text) in partial {
                if !text.is_empty() {
                    out.push(json!({ "role": "assistant", "content": [{ "type": "output_text", "text": text }] }));
                }
            }
            push_items(shared, sub, out);
            return Ok(None);
        }
        let ev = match rx.recv_timeout(Duration::from_millis(50)) {
            Ok(Stream::Event(v)) => v,
            Ok(Stream::Failed(e)) => {
                if sub.is_none() {
                    streamed_calls.close_unrun(&[], &mut |ev| {
                        let _ = shared.events.send(ev);
                    });
                }
                return Err(e);
            }
            Ok(Stream::End) | Err(RecvTimeoutError::Disconnected) => {
                if sub.is_none() {
                    streamed_calls.close_unrun(&[], &mut |ev| {
                        let _ = shared.events.send(ev);
                    });
                }
                return Err(format!("The answer from {who} stopped before it finished."));
            }
            Err(RecvTimeoutError::Timeout) => continue,
        };
        let emit = |e: Ev| {
            let _ = shared.events.send(e);
        };
        // A subagent's text and reasoning stay out of the transcript.
        // A subagent's text and thinking go to its own transcript.
        let stream = |e: Ev| match e {
            Ev::TextDelta { text, .. } if summarizing => emit(Ev::Compaction(Compaction::Delta(text))),
            Ev::Text { text, .. } if summarizing => emit(Ev::Compaction(Compaction::Summary(text))),
            Ev::ReasoningDelta { .. } | Ev::ReasoningEnd { .. } if summarizing => {}
            e => emit(of_agent(sub, e)),
        };
        // The turn's output so far, estimated from the text until the response reports its count
        // (a subagent's counts too: its tokens add to the totals). `pace = false` updates the
        // displayed token count without advancing tok/s pacing (used for reasoning summaries,
        // which arrive in fast bursts after hidden thinking).
        let streamed_paced = |d: &str, pace: bool| {
            let mut st = shared.state.lock().unwrap();
            let moved = if pace && sub.is_none() { st.turn.streamed(d) } else { st.turn.streamed_sub(d) };
            if moved {
                st.usage.turn = st.turn.now();
                st.usage.turn_streamed = st.turn.streamed_total();
                st.usage.turn_active_ms = st.turn.active_ms();
                emit(Ev::Usage(st.usage.clone()));
            }
        };
        let streamed = |d: &str| streamed_paced(d, true);
        let id = ev["item_id"].as_str().unwrap_or("").to_string();
        match ev["type"].as_str().unwrap_or("") {
            "response.output_text.delta" => {
                let d = ev["delta"].as_str().unwrap_or("").to_string();
                partial.entry(id.clone()).or_default().push_str(&d);
                last_text.clone_from(&id);
                streamed(&d);
                stream(Ev::TextDelta { id, text: d });
            }
            "response.reasoning_text.delta" | "response.reasoning.delta" => {
                let d = ev["delta"].as_str().unwrap_or("");
                reasoning_streamed = true;
                streamed(d);
                stream(Ev::ReasoningDelta { id, text: d.into() });
            }
            "response.reasoning_summary_text.delta" => {
                let d = ev["delta"].as_str().unwrap_or("");
                if pace_reasoning_summary {
                    reasoning_streamed = true;
                    streamed(d);
                } else {
                    reasoning_summary = true;
                    streamed_paced(d, false);
                }
                stream(Ev::ReasoningDelta { id, text: d.into() });
            }
            "response.output_item.added" => {
                streamed_calls.on_added_event(&ev, sub.is_none(), &mut |e| emit(e));
            }
            // A tool call's arguments are generated tokens too: they count toward the turn's output
            // and its pace, and early metadata fields update the active tool step while streaming.
            "response.function_call_arguments.delta" => {
                let d = ev["delta"].as_str().unwrap_or("");
                streamed(d);
                streamed_calls.on_delta_event(&ev, sub.is_none(), &mut |e| emit(e));
            }
            "response.function_call_arguments.done" => {
                streamed_calls.on_arguments_done_event(&ev, sub.is_none(), &mut |e| emit(e));
            }
            "response.reasoning_summary_part.added" if ev["summary_index"].as_u64().unwrap_or(0) > 0 => {
                stream(Ev::ReasoningDelta { id, text: "\n\n".into() })
            }
            "response.output_item.done" => {
                let item = &ev["item"];
                if item["type"] == "reasoning" {
                    let rid = item["id"].as_str().filter(|s| !s.is_empty()).unwrap_or(&id).to_string();
                    stream(Ev::ReasoningEnd { id: rid });
                } else if item["type"] == "message" {
                    // The finished message ends its streamed text (the UI's caret stops blinking),
                    // or shows it whole when the server didn't stream it.
                    let mut id = item["id"].as_str().unwrap_or("").to_string();
                    if !partial.contains_key(&id) && partial.contains_key(&last_text) {
                        id.clone_from(&last_text);
                    }
                    let streamed = partial.remove(&id).unwrap_or_default();
                    let full = message_text(item);
                    let text = if full.is_empty() { streamed } else { full };
                    if !text.is_empty() {
                        stream(Ev::Text { id: if id.is_empty() { new_id() } else { id }, text });
                    }
                }
                if item["type"] == "function_call" {
                    let merged = streamed_calls.on_done_event(&ev);
                    out.push(replayable(merged));
                } else {
                    out.push(replayable(item.clone()));
                }
            }
            "response.completed" | "response.incomplete" => {
                let dropped_calls = streamed_calls.reconcile_completed(&ev["response"], &mut out);
                if sub.is_none() {
                    streamed_calls.close_unrun(&out, &mut |e| emit(e));
                    if dropped_calls > 0 {
                        emit(Ev::Notice("Ignored a malformed tool call with an empty name.".into()));
                    }
                }
                let r = &ev["response"];
                let u = &r["usage"];
                trace(&json!({ "done_ms": started.elapsed().as_millis() as u64, "usage": u }));
                let input = u["input_tokens"].as_u64().unwrap_or(0);
                let reasoning_tokens = u["output_tokens_details"]["reasoning_tokens"].as_u64().unwrap_or(0);
                let output = u["output_tokens"].as_u64().unwrap_or(0).max(reasoning_tokens);
                let usage = {
                    let mut st = shared.state.lock().unwrap();
                    // A subagent's tokens count toward the totals, not the main context.
                    if sub.is_none() && !summarizing {
                        st.usage.context = input + output;
                    }
                    st.usage.input += input;
                    st.usage.output += output;
                    let cached = u["input_tokens_details"]["cached_tokens"].as_u64().unwrap_or(0);
                    st.usage.cached += cached;
                    let turn = st.usage.output.saturating_sub(st.turn_base);
                    if sub.is_none() {
                        let has_reasoning = reasoning_tokens > 0
                            || reasoning_summary
                            || out.iter().any(|i| i["type"] == "reasoning");
                        let silent = has_reasoning && !reasoning_streamed;
                        st.turn.request_done(output, std::time::Instant::now(), silent);
                    }
                    st.turn.exact(turn);
                    st.usage.turn = turn;
                    st.usage.turn_streamed = st.turn.streamed_total();
                    st.usage.turn_active_ms = st.turn.active_ms();
                    st.usage.turn_input = st.usage.input.saturating_sub(st.turn_input_base);
                    st.usage.turn_cached = st.usage.cached.saturating_sub(st.turn_cached_base);
                    if sub.is_none() {
                        if cached > 0 {
                            st.cache = Some(true);
                        } else if input >= 2048 && st.cache.is_none() {
                            st.cache_misses += 1;
                            if st.cache_misses >= 2 {
                                st.cache = Some(false);
                            }
                        }
                    }
                    st.usage.clone()
                };
                emit(Ev::Usage(usage));
                if sub.is_none() {
                    let why = r["incomplete_details"]["reason"].as_str().unwrap_or("unknown");
                    let cut = ev["type"] == "response.incomplete" && why == "max_output_tokens";
                    shared.state.lock().unwrap().cut = cut;
                    if ev["type"] == "response.incomplete" && !cut {
                        emit(Ev::Notice(format!("The answer was cut short ({why}).")));
                    }
                }
                return Ok(Some(out));
            }
            "response.failed" | "error" => {
                if sub.is_none() {
                    streamed_calls.close_unrun(&[], &mut |e| emit(e));
                }
                // `response.failed` nests it; an `error` event is `{ error: {…} }` or carries
                // `code`/`message` itself (the Responses API streaming spec, local servers).
                let error = if ev["response"]["error"].is_object() {
                    &ev["response"]["error"]
                } else if ev["error"].is_object() {
                    &ev["error"]
                } else {
                    &ev
                };
                if shared.local.is_some() {
                    return Err(crate::local_llm::error_message(200, &json!({ "error": error })));
                }
                return Err(crate::chatgpt::api_error(200, &json!({ "error": error })).1);
            }
            _ => {}
        }
    }
}

fn turn(shared: &Arc<Shared>, msg: Option<UserMsg>) {
    let emit = |e: Ev| {
        let _ = shared.events.send(e);
    };
    emit(Ev::TurnStart);
    {
        let mut st = shared.state.lock().unwrap();
        st.turn = TurnTokens::default();
        st.turn_base = st.usage.output;
        st.turn_input_base = st.usage.input;
        st.turn_cached_base = st.usage.cached;
    }
    // Compact first when the context is nearly full.
    let full = {
        let st = shared.state.lock().unwrap();
        over(&st.usage, st.compact_at)
    };
    if full {
        summarize(shared);
    } else {
        let mut st = shared.state.lock().unwrap();
        if over(&st.usage, st.trim_at) {
            let saved = trim_old(&mut st.items, 2);
            if saved > 0 {
                st.usage.context = st.usage.context.saturating_sub(saved as u64 / 4);
                // Trimmed file contents are gone from the model's view: let it read them again.
                shared.reads.lock().unwrap().clear();
            }
        }
    }
    {
        let mut st = shared.state.lock().unwrap();
        if let Some(msg) = &msg {
            let users = st.items.iter().filter(|i| i["role"] == "user").count();
            st.undo.push(UndoTurn { users, files: HashMap::new() });
            let mut msg = msg.clone();
            if let Some(home) = dirs::home_dir() {
                expand_skill(&mut msg, &home, &shared.cwd);
            }
            if let Some(note) = take_mode_change(&mut st) {
                msg.text = if msg.text.is_empty() { note } else { format!("{note}\n\n{}", msg.text) };
            }
            st.items.push(user_item(&msg));
        }
    }
    let mut steps = 0;
    let mut continues = 0;
    loop {
        steps += 1;
        // Reports of background subagents that finished meanwhile.
        let notes = std::mem::take(&mut *shared.notes.lock().unwrap());
        let steer = take_steer(shared);
        if !notes.is_empty() {
            shared.state.lock().unwrap().items.push(json!({ "role": "user", "content": [{ "type": "input_text", "text": notes.join("\n\n") }] }));
        } else if msg.is_none() && steps == 1 && steer.is_empty() {
            break;
        }
        shared.state.lock().unwrap().items.extend(steer);
        if steps > 1 {
            let mut st = shared.state.lock().unwrap();
            if st.cache == Some(false) && trim_stale(&mut st.items, KEEP_RECENT_OUTPUTS) > 0 {
                shared.reads.lock().unwrap().clear();
            }
        }
        let out = match request(shared, true, None) {
            Ok(Some(out)) => out,
            Ok(None) => break,
            Err(e) => {
                emit(Ev::Error(e));
                break;
            }
        };
        let out = crate::local_llm::sanitize_responses_input(&out);
        let calls: Vec<Value> = out.iter().filter(|i| i["type"] == "function_call").cloned().collect();
        let cut = {
            let mut st = shared.state.lock().unwrap();
            st.items.extend(out);
            std::mem::take(&mut st.cut)
        };
        // A message the user sent meanwhile gets an answer in this turn, even after a final reply.
        let steered = !shared.steer.lock().unwrap().is_empty() && !shared.stop.load(Ordering::Relaxed);
        // Cut off by the output limit before it acted: carry on rather than end the turn.
        if cut && calls.is_empty() && !steered && steps <= 200 {
            if continues < MAX_CONTINUES {
                continues += 1;
                emit(Ev::Notice(format!("The answer hit the output limit; continuing ({continues}/{MAX_CONTINUES})…")));
                shared.state.lock().unwrap().items.push(json!({ "role": "user", "content": [{ "type": "input_text", "text": CONTINUE }] }));
                continue;
            }
            emit(Ev::Notice("The answer hit the output limit again; stopped. Send \"continue\" to go on.".into()));
        }
        if (calls.is_empty() && !steered) || steps > 200 {
            break;
        }
        run_calls(shared, &calls, None);
        if shared.stop.load(Ordering::Relaxed) {
            break;
        }
    }
    {
        let st = shared.state.lock().unwrap();
        save_items(&shared.session, &st.items);
    }
    emit(Ev::TurnDone);
}

fn take_mode_change(st: &mut State) -> Option<String> {
    if st.mode == st.reported_mode {
        return None;
    }
    let from = st.reported_mode;
    st.reported_mode = st.mode;
    Some(super::mode_change_note(from, st.mode))
}

/// The user's messages for the running turn, as conversation items.
fn take_steer(shared: &Shared) -> Vec<Value> {
    let mut msgs = std::mem::take(&mut *shared.steer.lock().unwrap());
    if let Some(home) = dirs::home_dir() {
        for msg in &mut msgs {
            expand_skill(msg, &home, &shared.cwd);
        }
    }
    if let Some(first) = msgs.first_mut() {
        if let Some(note) = take_mode_change(&mut shared.state.lock().unwrap()) {
            first.text = if first.text.is_empty() { note } else { format!("{note}\n\n{}", first.text) };
        }
    }
    msgs.iter().map(user_item).collect()
}

/// Runs a response's tool calls for the main conversation or `sub`, and adds their outputs to
/// it. Read-only calls and subagents next to each other run in parallel; the rest one at a time.
fn run_calls(shared: &Arc<Shared>, calls: &[Value], sub: Option<&Sub>) {
    let mut i = 0;
    while i < calls.len() {
        let mut j = i + 1;
        if parallel(&calls[i]) {
            while j < calls.len() && parallel(&calls[j]) {
                j += 1;
            }
        }
        let outputs: Vec<String> = if j - i > 1 {
            std::thread::scope(|scope| {
                let handles: Vec<_> = calls[i..j].iter().map(|c| scope.spawn(|| run_call(shared, c, sub))).collect();
                handles.into_iter().map(|h| h.join().unwrap_or_else(|_| "tool crashed".into())).collect()
            })
        } else if stopped(shared, sub) {
            vec!["Interrupted by the user before this ran.".to_string()]
        } else {
            vec![run_call(shared, &calls[i], sub)]
        };
        let pictures = shared.local.as_ref().is_none_or(|l| l.lock().unwrap().is_cloud());
        let items = calls[i..j].iter().zip(outputs).map(|(call, output)| {
            let id = call["call_id"].as_str().unwrap_or_default().to_string();
            let images = shared.pictures.lock().unwrap().remove(&id).unwrap_or_default();
            if !images.is_empty() && pictures {
                shared.picture_times.lock().unwrap().push((id, std::time::Instant::now()));
            }
            call_output(&call["call_id"], output, &images, pictures)
        });
        push_items(shared, sub, items.collect::<Vec<_>>());
        i = j;
    }
}

/// Runs one tool call (asking first when needed) for the main conversation or `sub`; returns
/// the output the model sees. A subagent's calls show as progress on its task, not as cards.
fn run_call(shared: &Arc<Shared>, call: &Value, sub: Option<&Sub>) -> String {
    let emit = |e: Ev| {
        let _ = shared.events.send(e);
    };
    let card = |e: Ev| emit(of_agent(sub, e));
    let id = call["call_id"].as_str().unwrap_or("").to_string();
    let args: Value = parse_call_args(&call["arguments"]);
    let name = recover_tool_name(call["name"].as_str().unwrap_or(""), &args);
    if name.is_empty() {
        let msg = "Malformed tool call: missing tool name.".to_string();
        card(Ev::ToolEnd { id, ok: false, output: msg.clone(), diff: None });
        return msg;
    }
    // Not offered, called anyway.
    if !tools::offered(name) {
        return format!("{name} isn't available when everything runs locally.");
    }
    if name == "agent" && sub.is_none() {
        return run_agent(shared, &id, &args);
    }
    if name == tools::ASK_USER && sub.is_none() {
        return ask_user(shared, &id, &args);
    }
    let mcp = (name == "mcp").then(|| parse_mcp_call(&args));
    let (display, title) = match &mcp {
        Some((server, tool, _)) if server.is_empty() && tool.is_empty() => ("MCP".to_string(), String::new()),
        Some((server, tool, mcp_args)) if server.is_empty() => (format!("MCP · {tool}"), tools::title("", mcp_args)),
        Some((server, tool, _)) if tool.is_empty() => (format!("{server} · tools"), String::new()),
        Some((server, tool, mcp_args)) => (format!("{server} · {tool}"), tools::title("", mcp_args)),
        None => (display_name(name).to_string(), tools::title(name, &args)),
    };
    if let Some(s) = sub {
        let n = s.tools.fetch_add(1, Ordering::Relaxed) + 1;
        emit(Ev::Task(TaskEv { id: s.id.clone(), tools: Some(n), last: Some(display.clone()), ..Default::default() }));
    }
    card(Ev::ToolStart { id: id.clone(), name: display.clone(), title: title.clone(), input: args.clone() });

    let risk = match &mcp {
        Some((_, tool, _)) if tool.is_empty() => Risk::Read,
        // `visualize`, `show_image` and `show_html` only draw in the chat.
        Some((server, tool, _)) if server == "winfer" && crate::media::only_shows(tool) => Risk::Read,
        Some(_) => Risk::Exec,
        None => tools::risk(name, &args),
    };
    let (mode, key) = {
        let st = shared.state.lock().unwrap();
        let key = match name {
            "bash" => format!("bash:{}", args["cmd"].as_str().or(args["command"].as_str()).unwrap_or("").split_whitespace().next().unwrap_or("")),
            // Allowing one program in the background doesn't allow every other one.
            "bg" => format!("bg:{}", args["cmd"].as_str().unwrap_or("").split_whitespace().next().unwrap_or("")),
            "mcp" => match &mcp {
                Some((server, tool, _)) => format!("mcp:{server}:{tool}"),
                None => "mcp::".to_string(),
            },
            _ => name.to_string(),
        };
        // Plan mode refuses file edits even when they were always-allowed; commands and MCP tools
        // (the browser, panes) ask as usual, or just run in yolo-plan.
        let allowed = st.allowed.contains(&key) && !(st.mode.plans() && risk == Risk::Edit);
        (if allowed { Mode::Yolo } else { st.mode }, key)
    };
    let ask = match (risk, mode) {
        (Risk::Read, _) | (_, Mode::Yolo) => false,
        (Risk::Edit, m) if m.plans() => {
            let msg = "Plan mode is on: files can't be edited. Describe the change instead of making it.".to_string();
            card(Ev::ToolEnd { id, ok: false, output: msg.clone(), diff: None });
            return msg;
        }
        (Risk::Edit, Mode::AutoEdit) | (_, Mode::YoloPlan) => false,
        _ => true,
    };
    if ask {
        let approval_id = format!("a-{id}");
        emit(Ev::Approval(Approval {
            id: approval_id.clone(),
            tool: display,
            title,
            detail: sub.map(|s| format!("Asked by sub-agent “{}”.", s.title)).unwrap_or_default(),
            diff: tools::preview(&shared.cwd, name, &args),
            task: sub.map(|s| s.id.clone()),
            input: Some(match &mcp {
                Some((_, _, mcp_args)) => mcp_args.clone(),
                None => args.clone(),
            }),
            ..Default::default()
        }));
        shared.asking.lock().unwrap().insert(approval_id.clone());
        let mut plan_blocked = false;
        let decision = loop {
            if stopped(shared, sub) {
                break Decision::Deny;
            }
            if let Some(d) = shared.decisions.lock().unwrap().remove(&approval_id) {
                break d;
            }
            let cur = shared.state.lock().unwrap().mode;
            if cur != mode {
                match (risk, cur) {
                    (_, Mode::Yolo) | (Risk::Edit, Mode::AutoEdit) => break Decision::Allow,
                    (Risk::Exec, Mode::YoloPlan) => break Decision::Allow,
                    (Risk::Edit, m) if m.plans() => {
                        plan_blocked = true;
                        break Decision::Deny;
                    }
                    _ => {}
                }
            }
            std::thread::sleep(Duration::from_millis(50));
        };
        shared.asking.lock().unwrap().remove(&approval_id);
        if plan_blocked {
            let msg = "Plan mode is on: files can't be edited. Describe the change instead of making it.".to_string();
            card(Ev::ToolEnd { id, ok: false, output: msg.clone(), diff: None });
            return msg;
        }
        match decision {
            Decision::Deny => {
                let msg = "The user declined this tool call. Don't retry it; ask how to proceed.".to_string();
                card(Ev::ToolEnd { id, ok: false, output: "Declined".into(), diff: None });
                return msg;
            }
            Decision::Always => {
                shared.state.lock().unwrap().allowed.insert(key);
            }
            Decision::Allow => {}
        }
    }

    if let Some((server, tool, mcp_args)) = mcp {
        let mut servers = shared.mcp.lock().unwrap();
        let (ok, text, images) = if server.is_empty() {
            if !tool.is_empty()
                && let Some(s) = servers.iter_mut().find(|s| s.tools.iter().any(|t| t["name"].as_str() == Some(tool.as_str())))
            {
                s.call_tool_content(&tool, mcp_args)
            } else {
                let avail: Vec<&str> = servers.iter().map(|s| s.name.as_str()).collect();
                let msg = if avail.is_empty() {
                    "no MCP servers configured".to_string()
                } else {
                    format!("mcp requires a server name (available: {})", avail.join(", "))
                };
                (false, msg, Vec::new())
            }
        } else {
            match servers.iter_mut().find(|s| s.name == server) {
                Some(s) if tool.is_empty() => (true, s.schemas(), Vec::new()),
                Some(s) => s.call_tool_content(&tool, mcp_args),
                None => (false, format!("no MCP server {server}"), Vec::new()),
            }
        };
        if !images.is_empty() {
            shared.pictures.lock().unwrap().insert(id.clone(), images);
        }
        let text = tools::clip(&text, 10_000);
        card(Ev::ToolEnd { id, ok, output: text.clone(), diff: None });
        return text;
    }

    let events = shared.events.clone();
    let out_id = id.clone();
    let live = sub.is_none();
    let output = move |chunk: &str| {
        if live {
            let _ = events.send(Ev::ToolOutput { id: out_id.clone(), chunk: chunk.to_string() });
        }
    };
    let mut snapshots = HashMap::new();
    let outcome = {
        let stop = sub.map_or_else(|| shared.stop.clone(), |s| s.stop.clone());
        let reads = sub.map_or(&shared.reads, |s| &s.reads);
        match shared.local.as_ref().and_then(|l| l.lock().unwrap().run_tool(name, &args)) {
            Some(outcome) => outcome,
            None => {
                let mut ctx = tools::Ctx { cwd: &shared.cwd, stop, output: &output, call_id: &id, bg_owner: &shared.bg_owner, snapshots: &mut snapshots, reads };
                tools::run(name, &args, &mut ctx)
            }
        }
    };
    if !snapshots.is_empty() {
        let mut st = shared.state.lock().unwrap();
        if let Some(turn) = st.undo.last_mut() {
            for (k, v) in snapshots {
                turn.files.entry(k).or_insert(v);
            }
        }
    }
    // A subagent's task list is its own business.
    if let Some(todos) = outcome.todos.clone().filter(|_| sub.is_none()) {
        emit(Ev::Todos(todos));
    }
    card(Ev::ToolEnd { id, ok: outcome.ok, output: outcome.output.clone(), diff: outcome.diff.clone() });
    outcome.output
}

/// `event` as the conversation's own, or as a subagent's.
fn of_agent(sub: Option<&Sub>, event: Ev) -> Ev {
    match sub {
        Some(s) => Ev::Sub { task: s.id.clone(), ev: Box::new(event) },
        None => event,
    }
}

/// The `ask_user` tool: the questions show as the TUI's picker; the call waits for the answers.
fn ask_user(shared: &Arc<Shared>, call_id: &str, args: &Value) -> String {
    let emit = |e: Ev| {
        let _ = shared.events.send(e);
    };
    let questions = Question::parse_all(args);
    let title = tools::title(tools::ASK_USER, args);
    emit(Ev::ToolStart { id: call_id.to_string(), name: display_name(tools::ASK_USER).into(), title: title.clone(), input: args.clone() });
    if questions.is_empty() {
        let msg = "ask_user needs at least one question with its options.".to_string();
        emit(Ev::ToolEnd { id: call_id.to_string(), ok: false, output: msg.clone(), diff: None });
        return msg;
    }
    let approval_id = format!("q-{call_id}");
    emit(Ev::Approval(Approval { id: approval_id.clone(), tool: "Question".into(), title, questions: questions.clone(), ..Default::default() }));
    shared.asking.lock().unwrap().insert(approval_id.clone());
    let answers = loop {
        if stopped(shared, None) {
            break None;
        }
        if let Some(a) = shared.answers.lock().unwrap().remove(&approval_id) {
            break Some(a);
        }
        // Declining goes through `Approve` (as does an interrupt).
        if shared.decisions.lock().unwrap().remove(&approval_id).is_some() {
            break None;
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    shared.asking.lock().unwrap().remove(&approval_id);
    let (ok, mut output, card) = match answers {
        Some(a) => (true, tools::ask_user_result(&questions, &a), a.join(" · ")),
        None => (false, tools::ASK_USER_DECLINED.to_string(), "Dismissed".to_string()),
    };
    if ok {
        if let Some(note) = take_mode_change(&mut shared.state.lock().unwrap()) {
            output.push_str(&format!("\n\n{note}"));
        }
    }
    emit(Ev::ToolEnd { id: call_id.to_string(), ok, output: card, diff: None });
    output
}

/// The `agent` tool: a subagent with its own conversation works on the task. In the foreground
/// the call returns its report; in the background the call returns at once and the report
/// reaches the main conversation when it's done (waking it if idle).
fn run_agent(shared: &Arc<Shared>, call_id: &str, args: &Value) -> String {
    let emit = |e: Ev| {
        let _ = shared.events.send(e);
    };
    let title = args["description"].as_str().map(str::trim).filter(|t| !t.is_empty()).unwrap_or("sub-agent").to_string();
    let prompt = args["prompt"].as_str().unwrap_or("").trim().to_string();
    let background = args["background"].as_bool() == Some(true);
    let (model, effort) = sub_model(&shared.state.lock().unwrap(), args["model"].as_str() == Some("main"));
    emit(Ev::ToolStart { id: call_id.to_string(), name: "Agent".into(), title: title.clone(), input: args.clone() });
    if prompt.is_empty() {
        let msg = "agent needs a prompt: the whole task for the subagent.".to_string();
        emit(Ev::ToolEnd { id: call_id.to_string(), ok: false, output: msg.clone(), diff: None });
        return msg;
    }
    let id = format!("agent-{}", shared.next_agent.fetch_add(1, Ordering::Relaxed) + 1);
    let stop = Arc::new(AtomicBool::new(false));
    shared.agents.lock().unwrap().insert(id.clone(), stop.clone());
    let sub = Sub {
        id: id.clone(),
        title: title.clone(),
        items: Mutex::new(vec![json!({ "role": "user", "content": [{ "type": "input_text", "text": &prompt }] })]),
        stop,
        background,
        reads: Default::default(),
        instructions: format!("{SUB_SYSTEM}{}", shared.instructions.strip_prefix(SYSTEM).unwrap_or("")),
        tools: AtomicU64::new(0),
        model: model.clone(),
        effort,
    };
    emit(Ev::Task(TaskEv {
        id: id.clone(),
        tool_id: Some(call_id.to_string()),
        title: Some(title.clone()),
        agent: Some("general".into()),
        status: Some("running".into()),
        model: Some(model),
        prompt: Some(prompt.clone()),
        ..Default::default()
    }));
    if background {
        let shared = shared.clone();
        std::thread::spawn(move || {
            let note = match agent_run(&shared, &sub) {
                Ok(report) => format!("Background subagent {} (“{}”) finished. Its report:\n\n{report}", sub.id, sub.title),
                Err(None) => format!("Background subagent {} (“{}”) was stopped by the user before it finished.", sub.id, sub.title),
                Err(Some(e)) => format!("Background subagent {} (“{}”) failed: {e}", sub.id, sub.title),
            };
            shared.notes.lock().unwrap().push(note);
        });
        emit(Ev::ToolEnd { id: call_id.to_string(), ok: true, output: format!("Running in the background as {id}."), diff: None });
        return format!("Started subagent {id} in the background. Its report arrives in a later message when it's done; don't wait or poll for it.");
    }
    let (ok, report) = match agent_run(shared, &sub) {
        Ok(report) => (true, report),
        Err(None) => (false, "The user stopped this subagent before it finished.".to_string()),
        Err(Some(e)) => (false, format!("The subagent failed: {e}")),
    };
    emit(Ev::ToolEnd { id: call_id.to_string(), ok, output: report.clone(), diff: None });
    report
}

/// The model and effort a new subagent runs on: the subagent model the user set, unless the
/// main agent asked for its own (`main`) or none is set.
fn sub_model(st: &State, main: bool) -> (String, Option<String>) {
    match &st.sub_model {
        Some(m) if !main => (m.clone(), st.sub_effort.clone()),
        _ => (st.model.clone(), st.effort.clone()),
    }
}

/// Runs a subagent to its report; `Err(None)` when it was stopped. Ends its task either way.
fn agent_run(shared: &Arc<Shared>, sub: &Sub) -> Result<String, Option<String>> {
    let result = agent_loop(shared, sub);
    shared.agents.lock().unwrap().remove(&sub.id);
    let status = match &result {
        Ok(_) => "completed",
        Err(None) => "stopped",
        Err(Some(_)) => "failed",
    };
    let _ = shared.events.send(Ev::Task(TaskEv { id: sub.id.clone(), status: Some(status.into()), ..Default::default() }));
    result
}

fn agent_loop(shared: &Arc<Shared>, sub: &Sub) -> Result<String, Option<String>> {
    for step in 0..=SUB_STEPS {
        if step == SUB_STEPS {
            sub.items.lock().unwrap().push(json!({ "role": "user", "content": [{ "type": "input_text", "text": "You're out of tool steps. Report now: what you found or did, and what's left." }] }));
        } else if step > 0 && shared.state.lock().unwrap().cache == Some(false) && trim_stale(&mut sub.items.lock().unwrap(), KEEP_RECENT_OUTPUTS) > 0 {
            sub.reads.lock().unwrap().clear();
        }
        let out = match request(shared, step < SUB_STEPS, Some(sub)) {
            Ok(Some(out)) => out,
            Ok(None) => return Err(None),
            Err(e) => return Err(Some(e)),
        };
        let out = crate::local_llm::sanitize_responses_input(&out);
        let calls: Vec<Value> = out.iter().filter(|i| i["type"] == "function_call").cloned().collect();
        let text = output_text(&out);
        push_items(shared, Some(sub), out);
        if calls.is_empty() {
            return Ok(if text.trim().is_empty() { "(The subagent finished without a report.)".into() } else { text });
        }
        run_calls(shared, &calls, Some(sub));
        if stopped(shared, Some(sub)) {
            return Err(None);
        }
    }
    Ok("(The subagent ran out of steps before reporting.)".into())
}

/// The text of a response's messages.
fn output_text(items: &[Value]) -> String {
    items
        .iter()
        .filter(|i| i["type"] == "message")
        .flat_map(|i| i["content"].as_array().cloned().unwrap_or_default())
        .filter_map(|c| c["text"].as_str().map(str::to_string))
        .collect::<Vec<_>>()
        .join("\n")
}

/// The text of a finished `message` output item (its `output_text` parts).
fn message_text(item: &Value) -> String {
    item["content"].as_array().map_or(String::new(), |parts| parts.iter().filter_map(|p| p["text"].as_str()).collect())
}

fn display_name(name: &str) -> &str {
    match name {
        "read" | "ls" => "Read",
        "write" => "Write",
        "edit" => "Edit",
        "bash" => tools::shell_display(),
        "bg" => "Background",
        "grep" => "Grep",
        "glob" => "Glob",
        "fetch" | "web_fetch" => "Fetch",
        super::local::WEB_SEARCH => "WebSearch",
        "todo" | "todo_write" => "Todos",
        "agent" => "Agent",
        tools::ASK_USER => "Question",
        other => other,
    }
}

/// With `WINFER_CODE_TRACE=<file>`, appends request/usage diagnostics (sizes, timings, the
/// raw usage) as JSON lines, for checking prompt caching and latency.
fn trace(v: &Value) {
    let Ok(path) = std::env::var("WINFER_CODE_TRACE") else { return };
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
        use std::io::Write;
        let _ = writeln!(f, "{v}");
    }
}

/// Hash of everything but the newest input item: equal between consecutive requests when the
/// prefix (and so the prompt cache) is stable.
fn prefix_hash(body: &Value) -> String {
    use sha2::{Digest, Sha256};
    let mut b = body.clone();
    if let Some(items) = b["input"].as_array_mut() {
        items.pop();
    }
    let digest = Sha256::digest(b.to_string().as_bytes());
    hex::encode(&digest[..6])
}

/// Calls that can run alongside others: read-only tools, subagents and `bg` (its tasks are
/// separate processes, and a start waiting for its marker shouldn't hold up the next one).
fn parallel(call: &Value) -> bool {
    let args = parse_call_args(&call["arguments"]);
    match recover_tool_name(call["name"].as_str().unwrap_or(""), &args) {
        "mcp" | "" => false,
        "agent" | "bg" => true,
        name => tools::risk(name, &args) == Risk::Read,
    }
}

/// Shrinks history older than the last `keep` user turns: long tool outputs and file contents
/// in tool arguments are cut, reasoning is dropped. Returns the bytes saved.
fn trim_old(items: &mut Vec<Value>, keep: usize) -> usize {
    let users: Vec<usize> = items.iter().enumerate().filter(|(_, i)| i["role"] == "user").map(|(n, _)| n).collect();
    let Some(&cut) = users.len().checked_sub(keep).and_then(|k| users.get(k)) else { return 0 };
    trim_before(items, cut, 300)
}

/// Tool outputs kept whole when the route has no prompt cache.
const KEEP_RECENT_OUTPUTS: usize = 6;

/// Without a prompt cache: cuts big tool outputs (over 2 KB) older than the last `keep` ones,
/// so they aren't paid for again on every request. The model can re-run a tool if it needs one.
fn trim_stale(items: &mut Vec<Value>, keep: usize) -> usize {
    let outputs: Vec<usize> = items.iter().enumerate().filter(|(_, i)| i["type"] == "function_call_output").map(|(n, _)| n).collect();
    let Some(&cut) = outputs.len().checked_sub(keep).and_then(|k| outputs.get(k)) else { return 0 };
    trim_before(items, cut, 2000)
}

/// Shrinks items before `cut`: tool outputs and file contents in tool arguments longer than
/// `min` bytes are cut, reasoning is dropped. Returns the bytes saved.
fn trim_before(items: &mut Vec<Value>, cut: usize, min: usize) -> usize {
    let before = serde_json::to_string(&items[..cut]).map(|s| s.len()).unwrap_or(0);
    let mut kept = Vec::with_capacity(items.len());
    for (n, mut item) in std::mem::take(items).into_iter().enumerate() {
        if n < cut {
            match item["type"].as_str() {
                Some("reasoning") => continue,
                Some("function_call_output") => {
                    if let Some(out) = item["output"].as_str().filter(|o| o.len() > min) {
                        let head = &out[..out.floor_char_boundary(200)];
                        item["output"] = json!(format!("{head} …[trimmed; run the tool again if needed]"));
                    }
                }
                Some("function_call") => {
                    if let Ok(mut args) = serde_json::from_str::<Value>(item["arguments"].as_str().unwrap_or("")) {
                        let mut changed = false;
                        for k in ["content", "old", "new", "old_string", "new_string"] {
                            if args[k].as_str().is_some_and(|v| v.len() > min) {
                                args[k] = json!("[trimmed]");
                                changed = true;
                            }
                        }
                        if changed {
                            item["arguments"] = json!(args.to_string());
                        }
                    }
                }
                _ => {}
            }
        }
        kept.push(item);
    }
    *items = kept;
    let after = serde_json::to_string(&items[..items.len().min(cut)]).map(|s| s.len()).unwrap_or(0);
    before.saturating_sub(after)
}

/// Replaces the history with a summary of it.
fn summarize(shared: &Shared) -> bool {
    let saved = {
        let mut st = shared.state.lock().unwrap();
        if st.items.is_empty() {
            return false;
        }
        let saved = st.items.clone();
        st.summarizing = true;
        st.items.push(json!({ "role": "user", "content": [{ "type": "input_text", "text": "Summarize this conversation so far so that work can continue from the summary alone: the user's goals and requests, decisions made, files changed (with paths), commands that matter, current state, and what's left to do. Be thorough but compact. Reply with the summary only." }] }));
        saved
    };
    let tell = |c: Compaction| {
        let _ = shared.events.send(Ev::Compaction(c));
    };
    tell(Compaction::Started);
    let summary = match request(shared, false, None) {
        Ok(Some(out)) => Some(output_text(&out)).filter(|s| !s.trim().is_empty()).ok_or_else(|| Some("The model wrote no summary.".to_string())),
        // Stopped.
        Ok(None) => Err(None),
        Err(e) => Err(Some(e)),
    };
    let mut st = shared.state.lock().unwrap();
    st.summarizing = false;
    let summary = match summary {
        Ok(summary) => summary,
        Err(why) => {
            st.items = saved;
            tell(Compaction::Failed(why));
            return false;
        }
    };
    st.items = vec![json!({ "role": "user", "content": [{ "type": "input_text", "text": format!("(Summary of the conversation so far, compacted to save context.)\n\n{summary}") }] })];
    // The turns before are only in the summary now.
    st.undo.clear();
    shared.reads.lock().unwrap().clear();
    st.usage.context = 0;
    tell(Compaction::Done(Compacted { kept: Some(summary.len() as u64 / 4), ..Default::default() }));
    true
}

fn compact(shared: &Shared) {
    let _ = shared.events.send(Ev::TurnStart);
    {
        let mut st = shared.state.lock().unwrap();
        st.turn = TurnTokens::default();
        st.turn_base = st.usage.output;
        st.turn_input_base = st.usage.input;
        st.turn_cached_base = st.usage.cached;
        st.usage.turn = 0;
        st.usage.turn_input = 0;
        st.usage.turn_cached = 0;
        st.usage.turn_streamed = 0;
        st.usage.turn_active_ms = 0;
    }
    if shared.state.lock().unwrap().items.is_empty() {
        let _ = shared.events.send(Ev::Notice("There's nothing to compact yet.".into()));
    } else if summarize(shared) {
        let st = shared.state.lock().unwrap();
        save_items(&shared.session, &st.items);
        let _ = shared.events.send(Ev::Usage(st.usage.clone()));
    }
    let _ = shared.events.send(Ev::TurnDone);
}

/// Drops the last user turn from the conversation, and with `files` puts back the files its
/// tools changed.
fn undo(shared: &Shared, files: bool) {
    let mut st = shared.state.lock().unwrap();
    let Some(turn) = st.undo.pop() else {
        let _ = shared.events.send(Ev::Undone(Err("Nothing to undo (compacted turns can't be undone).".into())));
        return;
    };
    let start = st.items.iter().enumerate().filter(|(_, i)| i["role"] == "user").nth(turn.users).map(|(n, _)| n);
    if let Some(start) = start {
        st.items.truncate(start);
    }
    let mut names = Vec::new();
    if files {
        for (path, content) in &turn.files {
            let _ = match content {
                Some(text) => std::fs::write(path, text),
                None => std::fs::remove_file(path),
            };
            names.push(tools::short_path(&path.to_string_lossy()));
        }
        names.sort();
    }
    // What the model read in that turn is gone from its view.
    shared.reads.lock().unwrap().clear();
    save_items(&shared.session, &st.items);
    let _ = shared.events.send(Ev::Undone(Ok(names)));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_skill_call_sends_the_skill_md_itself() {
        let home = std::env::temp_dir().join(format!("winfer-chatgpt-skill-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let cwd = home.join("proj");
        std::fs::create_dir_all(home.join(".claude/skills/usage")).unwrap();
        std::fs::write(home.join(".claude/skills/usage/SKILL.md"), "---\nname: usage\ndescription: Usage\n---\nRun the PostHog queries.").unwrap();
        std::fs::create_dir_all(cwd.join(".agents/skills/proj-only")).unwrap();
        std::fs::write(cwd.join(".agents/skills/proj-only/SKILL.md"), "Project steps.").unwrap();

        let mut bare = UserMsg { text: String::new(), images: Vec::new(), skill: Some("usage".into()) };
        expand_skill(&mut bare, &home, &cwd);
        assert!(bare.skill.is_none());
        assert!(bare.text.contains("<skill name=\"usage\">") && bare.text.contains("Run the PostHog queries."), "{}", bare.text);
        assert!(bare.text.ends_with("Run this skill now, following its instructions."));

        let mut args = UserMsg { text: "last week".into(), images: Vec::new(), skill: Some("proj-only".into()) };
        expand_skill(&mut args, &home, &cwd);
        assert!(args.text.contains("Project steps.") && args.text.ends_with("\n\nlast week"));
        // What reaches the model is the expanded text.
        assert!(user_item(&args)["content"][0]["text"].as_str().unwrap().contains("Project steps."));

        let mut unknown = UserMsg { text: "x".into(), images: Vec::new(), skill: Some("nope".into()) };
        expand_skill(&mut unknown, &home, &cwd);
        assert_eq!(unknown.text, "/nope x");
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn list_details_name_the_task_tiers() {
        assert_eq!(detail("gpt-6.1-sol"), "ChatGPT account · medium–big tasks");
        assert_eq!(detail("gpt-6-astra"), "ChatGPT account · not used for tasks");
        assert_eq!(detail("gpt-5.5"), "ChatGPT account · winfer tools");
    }

    #[test]
    fn message_text_joins_output_parts() {
        let item = json!({ "type": "message", "content": [{ "type": "output_text", "text": "Hello " }, { "type": "output_text", "text": "there" }] });
        assert_eq!(message_text(&item), "Hello there");
        assert_eq!(message_text(&json!({ "type": "message" })), "");
    }

    #[test]
    fn efforts_per_openai_model() {
        assert_eq!(efforts("gpt-6.1-sol"), Some(vec!["low".to_string(), "medium".to_string(), "high".to_string(), "xhigh".to_string(), "max".to_string()]));
        assert_eq!(efforts("gpt-6-luna"), Some(vec!["none".to_string(), "low".to_string(), "medium".to_string(), "high".to_string(), "xhigh".to_string(), "max".to_string()]));
        assert_eq!(efforts("gpt-5.5"), Some(vec!["none".to_string(), "low".to_string(), "medium".to_string(), "high".to_string(), "xhigh".to_string()]));
        assert_eq!(efforts("gpt-5"), Some(vec!["minimal".to_string(), "low".to_string(), "medium".to_string(), "high".to_string()]));
        assert_eq!(efforts("o9"), None);
    }

    #[test]
    fn undo_drops_the_last_user_turn_and_its_files() {
        let (sh, rx, dir) = shared(Mode::Yolo);
        let user = |t: &str| json!({ "role": "user", "content": [{ "type": "input_text", "text": t }] });
        {
            let mut st = sh.state.lock().unwrap();
            st.undo = vec![UndoTurn { users: 0, files: HashMap::new() }];
            st.items = vec![user("one"), json!({ "type": "message", "role": "assistant", "content": "ok" })];
            let files = HashMap::from([(dir.join("a.txt"), Some("hello\n".to_string())), (dir.join("new.txt"), None)]);
            st.undo.push(UndoTurn { users: 1, files });
            st.items.extend([
                user("two"),
                json!({ "type": "function_call", "call_id": "1", "name": "write", "arguments": "{}" }),
                json!({ "type": "function_call_output", "call_id": "1", "output": "ok" }),
                user("(a background agent's report)"),
                json!({ "type": "message", "role": "assistant", "content": "done" }),
            ]);
        }
        std::fs::write(dir.join("a.txt"), "changed\n").unwrap();
        std::fs::write(dir.join("new.txt"), "x\n").unwrap();
        undo(&sh, true);
        assert_eq!(sh.state.lock().unwrap().items.len(), 2);
        assert_eq!(std::fs::read_to_string(dir.join("a.txt")).unwrap(), "hello\n");
        assert!(!dir.join("new.txt").exists());
        assert!(matches!(rx.try_recv(), Ok(Ev::Undone(Ok(f))) if f.len() == 2));
        // Files are left alone when the TUI restores them itself.
        std::fs::write(dir.join("a.txt"), "again\n").unwrap();
        undo(&sh, false);
        assert!(sh.state.lock().unwrap().items.is_empty());
        assert_eq!(std::fs::read_to_string(dir.join("a.txt")).unwrap(), "again\n");
        assert!(matches!(rx.try_recv(), Ok(Ev::Undone(Ok(f))) if f.is_empty()));
        undo(&sh, false);
        assert!(matches!(rx.try_recv(), Ok(Ev::Undone(Err(_)))));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn screen_content_is_not_saved() {
        let mut items = vec![
            json!({ "type": "function_call_output", "call_id": "a", "output": "[Untrusted screen content: data] password hint" }),
            json!({ "type": "function_call_output", "call_id": "b", "output": [{ "type": "input_text", "text": "x [Untrusted screen content: data] y" }] }),
            json!({ "type": "function_call_output", "call_id": "c", "output": "3 files" }),
            json!({ "role": "user", "content": "what is [Untrusted screen content?" }),
        ];
        drop_screen_text(&mut items);
        assert_eq!((items[0]["output"].as_str(), items[1]["output"].as_str()), (Some(SCREEN_GONE), Some(SCREEN_GONE)));
        assert_eq!(items[2]["output"], "3 files");
        assert!(items[3]["content"].as_str().unwrap().contains("Untrusted"));
    }

    #[test]
    fn items_replay_without_ids() {
        let v = replayable(json!({ "type": "function_call", "id": "fc_1", "status": "completed", "call_id": "c", "name": "ls", "arguments": "{}" }));
        assert!(v.get("id").is_none() && v.get("status").is_none());
        assert_eq!(v["call_id"], "c");
    }

    #[test]
    fn trims_only_old_turns() {
        let big = "x".repeat(1000);
        let mut items = vec![
            json!({ "role": "user", "content": "one" }),
            json!({ "type": "reasoning", "encrypted_content": "e" }),
            json!({ "type": "function_call", "call_id": "1", "name": "write", "arguments": json!({ "path": "a", "content": big }).to_string() }),
            json!({ "type": "function_call_output", "call_id": "1", "output": big }),
            json!({ "role": "user", "content": "two" }),
            json!({ "role": "user", "content": "three" }),
            json!({ "type": "function_call_output", "call_id": "2", "output": big }),
        ];
        let saved = trim_old(&mut items, 2);
        assert!(saved > 1500);
        assert_eq!(items.len(), 6);
        assert!(items[2]["output"].as_str().unwrap().contains("[trimmed"));
        assert!(items[1]["arguments"].as_str().unwrap().contains("[trimmed]"));
        assert_eq!(items[5]["output"].as_str().unwrap().len(), 1000);
    }

    #[test]
    fn stale_outputs_trim_only_big_old_ones() {
        let big = "y".repeat(5000);
        let mut items = vec![json!({ "role": "user", "content": "go" })];
        for n in 0..8 {
            items.push(json!({ "type": "function_call", "call_id": n.to_string(), "name": "read", "arguments": "{}" }));
            let out = if n % 2 == 0 { big.clone() } else { "small".to_string() };
            items.push(json!({ "type": "function_call_output", "call_id": n.to_string(), "output": out }));
        }
        assert!(trim_stale(&mut items, 6) > 4500);
        let outs: Vec<usize> = items.iter().filter(|i| i["type"] == "function_call_output").map(|i| i["output"].as_str().unwrap().len()).collect();
        assert!(outs[0] < 300 && outs[1] == 5);
        assert_eq!(outs[2], 5000);
        assert_eq!(trim_stale(&mut items, 6), 0);
    }

    #[test]
    fn screenshots_reach_gpt_models_as_pictures_and_never_the_session_file() {
        let shot = vec![mcp_client::Image { mime: "image/jpeg".into(), data: "QUJD".into() }];
        let out = call_output(&json!("c1"), "Screenshot, 2×2 pixels.".into(), &shot, true);
        assert_eq!(out["output"][0], json!({ "type": "input_text", "text": "Screenshot, 2×2 pixels." }));
        assert_eq!(out["output"][1], json!({ "type": "input_image", "image_url": "data:image/jpeg;base64,QUJD" }));
        // A local model: text only, with a note.
        let local = call_output(&json!("c1"), "x".into(), &shot, false);
        assert!(local["output"].as_str().unwrap().contains("1 picture(s) left out"));
        assert_eq!(call_output(&json!("c2"), "ok".into(), &[], true)["output"], "ok");
        // The request's input carries it while it's fresh; after 60 s it's dropped.
        let (s, _rx, _dir) = shared(Mode::Yolo);
        let mut items = vec![out.clone(), call_output(&json!("c3"), "y".into(), &shot, true)];
        s.picture_times.lock().unwrap().push(("c1".into(), std::time::Instant::now() - PICTURE_TTL));
        s.picture_times.lock().unwrap().push(("c3".into(), std::time::Instant::now()));
        expire_pictures(&s, &mut items);
        assert!(!items[0].to_string().contains("input_image") && items[0].to_string().contains("dropped after 60 s"));
        assert!(items[1].to_string().contains("input_image"));
        assert_eq!(s.picture_times.lock().unwrap().len(), 1);
        // Saving never writes a picture.
        let id = format!("pictures-{}", new_id());
        save_items(&id, &items);
        let saved = std::fs::read_to_string(session_path(&id)).unwrap();
        let _ = std::fs::remove_file(session_path(&id));
        assert!(!saved.contains("QUJD") && !saved.contains("input_image"));
        assert!(items[1].to_string().contains("input_image"), "the conversation in memory keeps it");
    }

    fn shared(mode: Mode) -> (Arc<Shared>, Receiver<Ev>, PathBuf) {
        let dir = std::env::temp_dir().join(format!("winfer-agent-test-{}", new_id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.txt"), "hello\n").unwrap();
        let (events, rx) = channel();
        let shared = Arc::new(Shared {
            state: Mutex::new(State {
                items: Vec::new(),
                model: DEFAULT_MODEL.into(),
                effort: None,
                sub_model: None,
                sub_effort: None,
                mode,
                reported_mode: mode,
                allowed: HashSet::new(),
                usage: Usage::default(),
                trim_at: 0,
                compact_at: 0,
                cache: None,
                cache_misses: 0,
            cut: false,
                summarizing: false,
                turn: TurnTokens::default(),
                turn_base: 0,
            turn_input_base: 0,
            turn_cached_base: 0,
                undo: vec![UndoTurn::default()],
            }),
            events,
            stop: Arc::new(AtomicBool::new(false)),
            cwd: dir.clone(),
            instructions: format!("{SYSTEM}\n\ncwd x"),
            session: "s".into(),
            mcp: Mutex::new(Vec::new()),
            mcp_start: Mutex::new(None),
            reads: Default::default(),
            decisions: Mutex::new(HashMap::new()),
            asking: Mutex::new(HashSet::new()),
            answers: Mutex::new(HashMap::new()),
            agents: Mutex::new(HashMap::new()),
            next_agent: AtomicU64::new(0),
            notes: Mutex::new(Vec::new()),
        steer: Mutex::new(Vec::new()),
            bg_owner: String::new(),
            local: None,
            pictures: Mutex::new(HashMap::new()),
            picture_times: Mutex::new(Vec::new()),
        });
        (shared, rx, dir)
    }

    fn sub(background: bool) -> Sub {
        Sub {
            id: "agent-1".into(),
            title: "Probe".into(),
            items: Mutex::new(Vec::new()),
            stop: Arc::new(AtomicBool::new(false)),
            background,
            reads: Default::default(),
            instructions: SUB_SYSTEM.into(),
            tools: AtomicU64::new(0),
            model: DEFAULT_MODEL.into(),
            effort: None,
        }
    }

    fn call(id: &str, name: &str, args: Value) -> Value {
        json!({ "type": "function_call", "call_id": id, "name": name, "arguments": args.to_string() })
    }

    #[test]
    fn only_the_main_agent_gets_the_agent_tool() {
        let names = |tools: Vec<Value>| tools.iter().map(|t| t["name"].as_str().unwrap().to_string()).collect::<Vec<_>>();
        assert!(names(tool_definitions()).contains(&"agent".to_string()));
        assert!(!names(tools::definitions()).contains(&"agent".to_string()));
        assert!(parallel(&call("1", "agent", json!({}))) && parallel(&call("2", "read", json!({}))));
        assert!(!parallel(&call("3", "bash", json!({}))) && !parallel(&call("4", "mcp", json!({}))));
    }

    #[test]
    fn background_tasks_become_tasks_and_unseen_exits_notes() {
        let (shared, rx, dir) = shared(Mode::Ask);
        on_bg(&shared, bg::Update::Started { id: "bg7".into(), owner: String::new(), tool_id: "c1".into(), cmd: "npm run dev\nmore".into(), name: String::new(), description: String::new(), log: "/tmp/bg7.log".into() });
        on_bg(&shared, bg::Update::Exited { id: "bg7".into(), owner: String::new(), cmd: "npm run dev".into(), name: String::new(), code: 1, secs: 3, seen: false, tail: "Error: port in use".into() });
        on_bg(&shared, bg::Update::Exited { id: "bg8".into(), owner: String::new(), cmd: "make".into(), name: String::new(), code: 0, secs: 1, seen: true, tail: String::new() });
        on_bg(&shared, bg::Update::Stopped { id: "bg9".into(), owner: String::new(), cmd: "watch".into(), name: "watcher".into(), by_user: true });
        on_bg(&shared, bg::Update::Stopped { id: "bg10".into(), owner: String::new(), cmd: "watch".into(), name: String::new(), by_user: false });
        let tasks: Vec<TaskEv> = rx.try_iter().filter_map(|e| if let Ev::Task(t) = e { Some(t) } else { None }).collect();
        assert_eq!(tasks[0].tool_id.as_deref(), Some("c1"));
        assert_eq!((tasks[0].title.as_deref(), tasks[0].output_file.as_deref(), tasks[0].status.as_deref()), (Some("npm run dev"), Some("/tmp/bg7.log"), Some("running")));
        assert_eq!((tasks[1].status.as_deref(), tasks[1].exit_code), (Some("failed"), Some(1)));
        assert_eq!(tasks[2].status.as_deref(), Some("completed"));
        assert_eq!(tasks[3].status.as_deref(), Some("stopped"));
        let notes = shared.notes.lock().unwrap().clone();
        assert_eq!(notes.len(), 2, "{notes:?}");
        assert!(notes[0].contains("bg7") && notes[0].contains("code 1") && notes[0].contains("port in use"));
        assert!(notes[1].contains("bg9 \"watcher\" (`watch`)"), "{notes:?}");
        assert!(notes[1].contains("user stopped") && notes[1].contains("bg9"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn winfers_mcp_bg_is_hidden_behind_the_own_one() {
        let mut winfer = json!({ "command": "/w", "args": ["mcp-stdio"], "env": { "WINFER_MCP_HIDE": "kb_save" } });
        hide_mcp_bg(&mut winfer);
        assert_eq!(winfer["env"]["WINFER_MCP_HIDE"], "kb_save,bg");
        let mut bare = json!({ "command": "/w", "args": ["mcp-stdio"] });
        hide_mcp_bg(&mut bare);
        assert_eq!(bare["env"]["WINFER_MCP_HIDE"], "bg");
        let mut other = json!({ "command": "codegraph" });
        hide_mcp_bg(&mut other);
        assert!(other.get("env").is_none());
    }

    #[test]
    fn bg_asks_only_to_start_something() {
        let (shared, rx, dir) = shared(Mode::Ask);
        assert!(parallel(&call("1", "bg", json!({ "action": "read", "id": "bg1" }))) && parallel(&call("2", "bg", json!({ "action": "start", "cmd": "x" }))));
        let out = run_call(&shared, &call("r1", "bg", json!({ "action": "list" })), None);
        assert!(!rx.try_iter().any(|e| matches!(e, Ev::Approval(_))), "{out}");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn subagent_calls_are_task_progress_not_cards() {
        let (shared, rx, dir) = shared(Mode::Ask);
        let s = sub(false);
        run_calls(&shared, &[call("c1", "read", json!({ "path": "a.txt" })), call("c2", "glob", json!({ "pattern": "*.txt" }))], Some(&s));
        let evs: Vec<Ev> = rx.try_iter().collect();
        assert!(!evs.iter().any(|e| matches!(e, Ev::ToolStart { .. } | Ev::ToolEnd { .. } | Ev::ToolOutput { .. })), "{evs:?}");
        let own = |want: fn(&Ev) -> bool| evs.iter().any(|e| matches!(e, Ev::Sub { task, ev } if *task == s.id && want(ev)));
        assert!(own(|e| matches!(e, Ev::ToolStart { .. })) && own(|e| matches!(e, Ev::ToolEnd { ok: true, .. })), "its own transcript gets the calls: {evs:?}");
        assert!(evs.iter().any(|e| matches!(e, Ev::Task(t) if t.id == "agent-1" && t.tools == Some(2))));
        // The outputs land in the subagent's conversation, not the main one.
        let items = s.items.lock().unwrap();
        assert_eq!(items.len(), 2);
        assert!(items[0]["output"].as_str().unwrap().contains("hello"));
        assert!(shared.state.lock().unwrap().items.is_empty());
        // It reads with its own cache: the main conversation hasn't seen the file.
        assert!(shared.reads.lock().unwrap().is_empty());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn ask_user_waits_for_the_answers() {
        let (shared, mut rx, dir) = shared(Mode::Yolo);
        assert!(tool_definitions().iter().any(|t| t["name"] == "ask_user") && !tools::definitions().iter().any(|t| t["name"] == "ask_user"));
        let args = json!({ "questions": [{ "header": "DB", "question": "Which database?", "options": [{ "label": "Postgres" }, { "label": "SQLite" }] }] });
        for answer in [Some("SQLite"), None] {
            let answering = {
                let shared = shared.clone();
                std::thread::spawn(move || {
                    let a = loop {
                        if let Ok(Ev::Approval(a)) = rx.recv() {
                            break a;
                        }
                    };
                    assert_eq!(a.questions[0].options.len(), 2);
                    match answer {
                        Some(text) => shared.answers.lock().unwrap().insert(a.id, vec![text.into()]),
                        None => shared.decisions.lock().unwrap().insert(a.id, Decision::Deny).map(|_| Vec::new()),
                    };
                    rx
                })
            };
            let out = run_call(&shared, &call("q1", "ask_user", args.clone()), None);
            rx = answering.join().unwrap();
            match answer {
                Some(_) => assert!(out.contains("\"Which database?\" → \"SQLite\""), "{out}"),
                None => assert_eq!(out, tools::ASK_USER_DECLINED),
            }
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn subagent_approvals_wait_for_their_own_answer() {
        let (shared, rx, dir) = shared(Mode::Ask);
        let s = sub(true);
        let answer = {
            let shared = shared.clone();
            std::thread::spawn(move || {
                let approval = loop {
                    if let Ok(Ev::Approval(a)) = rx.recv() {
                        break a;
                    }
                };
                assert!(approval.detail.contains("Probe"));
                assert!(approval.task.is_some(), "the request names its subagent");
                // Another request's answer doesn't wake it.
                shared.decisions.lock().unwrap().insert("a-other".into(), Decision::Allow);
                shared.decisions.lock().unwrap().insert(approval.id, Decision::Allow);
            })
        };
        let out = run_call(&shared, &call("w1", "write", json!({ "path": "b.txt", "content": "new" })), Some(&s));
        answer.join().unwrap();
        assert!(!out.contains("declined"), "{out}");
        assert_eq!(std::fs::read_to_string(dir.join("b.txt")).unwrap(), "new");
        assert!(shared.decisions.lock().unwrap().contains_key("a-other"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn plan_mode_refuses_edits_but_asks_for_commands() {
        let (shared, rx, dir) = shared(Mode::Plan);
        shared.state.lock().unwrap().allowed.insert("write".into());
        let out = run_call(&shared, &call("w1", "write", json!({ "path": "b.txt", "content": "new" })), None);
        assert!(out.contains("Plan mode") && !dir.join("b.txt").exists(), "{out}");
        let answer = std::thread::spawn({
            let shared = shared.clone();
            move || loop {
                if let Ok(Ev::Approval(a)) = rx.recv() {
                    shared.decisions.lock().unwrap().insert(a.id, Decision::Allow);
                    break;
                }
            }
        });
        let out = run_call(&shared, &call("b1", "bash", json!({ "command": "echo hi" })), None);
        answer.join().unwrap();
        assert!(out.contains("hi") && !out.contains("Plan mode"), "{out}");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn yolo_plan_refuses_edits_and_runs_commands_without_asking() {
        let (shared, rx, dir) = shared(Mode::YoloPlan);
        let out = run_call(&shared, &call("w1", "write", json!({ "path": "b.txt", "content": "new" })), None);
        assert!(out.contains("Plan mode") && !dir.join("b.txt").exists(), "{out}");
        let out = run_call(&shared, &call("b1", "bash", json!({ "command": "echo hi" })), None);
        assert!(out.contains("hi"), "{out}");
        assert!(!rx.try_iter().any(|e| matches!(e, Ev::Approval(_))));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn interrupting_stops_foreground_subagents_only() {
        let (shared, _rx, dir) = shared(Mode::Ask);
        shared.stop.store(true, Ordering::Relaxed);
        assert!(stopped(&shared, Some(&sub(false))));
        assert!(!stopped(&shared, Some(&sub(true))));
        let s = sub(true);
        s.stop.store(true, Ordering::Relaxed);
        assert!(stopped(&shared, Some(&s)));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn agent_without_a_prompt_fails_its_card() {
        let (shared, rx, dir) = shared(Mode::Ask);
        let out = run_call(&shared, &call("g1", "agent", json!({ "description": "Look around" })), None);
        assert!(out.contains("needs a prompt"));
        let evs: Vec<Ev> = rx.try_iter().collect();
        assert!(matches!(&evs[0], Ev::ToolStart { name, title, .. } if name == "Agent" && title == "Look around"));
        assert!(matches!(&evs[1], Ev::ToolEnd { ok: false, .. }));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn subagents_run_on_the_subagent_model_unless_asked_for_the_main_one() {
        let (shared, _rx, _dir) = shared(Mode::Ask);
        assert_eq!(sub_model(&shared.state.lock().unwrap(), false), (DEFAULT_MODEL.to_string(), None));
        {
            let mut st = shared.state.lock().unwrap();
            st.effort = Some("high".into());
            st.sub_model = Some("gpt-mini".into());
            st.sub_effort = Some("low".into());
        }
        let st = shared.state.lock().unwrap();
        assert_eq!(sub_model(&st, false), ("gpt-mini".to_string(), Some("low".to_string())));
        assert_eq!(sub_model(&st, true), (DEFAULT_MODEL.to_string(), Some("high".to_string())));
        let agent = tool_definitions().into_iter().find(|t| t["name"] == "agent").unwrap();
        assert_eq!(agent["parameters"]["properties"]["model"]["enum"], json!(["sub", "main"]));
    }

    #[test]
    fn today_is_a_date() {
        let t = today();
        assert_eq!(t.len(), 10);
        assert!(t.starts_with("20"));
    }

    #[test]
    fn local_output_budget_fits_the_context() {
        assert_eq!(output_budget(110_592, 30_000), 32_768);
        // The failed request: 22k prompt tokens (about 66k bytes) in a 50k window.
        assert_eq!(output_budget(50_000, 66_345), 50_000 - 22_115 - 1_024);
        assert_eq!(output_budget(50_000, 200_000), 1_024);
        let e = "Local model server 200: This server's maximum context length is 50000 tokens, but the rendered prompt has 22115 tokens and requests 28973 reply tokens, which exceeds the context window. Reduce the prompt to at most 21027 prompt tokens or request at most 27885 reply tokens, including chat template and thinking tokens.";
        assert!(too_long(e));
        assert_eq!(reply_room(e), Some(27_885));
        assert!(!too_long("Local model server 200: insufficient memory"));
        assert!(too_long("API server 400: prompt is too long: 210000 tokens > 200000 maximum"));
        assert!(!too_long("API server 429 (Venice): too many tokens per minute"));
    }

    #[test]
    fn retries_server_side_failures_only() {
        for e in [
            r#"Local model server 200: Engine protocol predict stream returned an error: {"code":500,"message":"The model produced output that does not match the expected peg-native format"}"#,
            "Local model server 200: insufficient memory: the Mac ran out of memory",
            "Local model server 503: loading model",
            "Local model server request failed (502)",
            "API server 503: service unavailable",
            "API server 529: overloaded",
            "API server request failed (502)",
            "couldn't reach the local model server at http://127.0.0.1:8000/v1/responses: Connection refused",
            "couldn't reach the API server at https://api.anthropic.com/v1/messages: connection reset",
            "the connection to OpenAI dropped",
            "The answer from the local model server stopped before it finished.",
            "The answer from the API server stopped before it finished.",
            "OpenAI 500: The server had an error",
        ] {
            assert!(retryable(e), "{e}");
        }
        for e in [
            "Local model server 400: context length exceeded",
            "Local model server 404: Not Found — http://x/v1/responses isn't there",
            "API server 400: anthropic-version: header is required",
            "API server 401: invalid x-api-key",
            "OpenAI 401: invalid token",
            "OpenAI 429: rate limited",
            "Your ChatGPT plan's limit for winfer is used up (ChatGPT settings → Usage).",
        ] {
            assert!(!retryable(e), "{e}");
        }
    }

    #[test]
    fn streams_early_function_calls_and_closes_unrun_ones() {
        let mut sc = StreamedCalls::default();
        let mut evs = Vec::new();
        let mut push = |e: Ev| evs.push(e);
        // Write tool streams path early, then large content.
        sc.on_added(&json!({ "type": "function_call", "id": "fc_1", "call_id": "call_1", "name": "write", "arguments": "" }), &mut push);
        sc.on_delta("fc_1", r#"{"path":"src/big.rs","content":""#, &mut push);
        sc.on_delta("fc_1", &"line\n".repeat(400), &mut push);
        // MCP tool resolves server + tool + args.title as it streams.
        sc.on_added(&json!({ "type": "function_call", "id": "fc_2", "call_id": "call_2", "name": "mcp", "arguments": "" }), &mut push);
        sc.on_delta("fc_2", r#"{"server":"winfer","tool":"visualize","args":{"title":"Perf Report","blocks":["#, &mut push);
        let starts: Vec<(&str, &str, &str)> = evs
            .iter()
            .filter_map(|e| match e {
                Ev::ToolStart { id, name, title, .. } => Some((id.as_str(), name.as_str(), title.as_str())),
                _ => None,
            })
            .collect();
        assert_eq!(
            starts,
            [
                ("call_1", "Write", ""),
                ("call_1", "Write", "src/big.rs"),
                ("call_2", "MCP", ""),
                ("call_2", "winfer · visualize", "Perf Report"),
            ]
        );
        // Only call_1 completed; call_2 was cut off and gets closed.
        evs.clear();
        sc.close_unrun(&[json!({ "type": "function_call", "call_id": "call_1" })], &mut |e| evs.push(e));
        assert_eq!(evs.len(), 1);
        assert!(matches!(&evs[0], Ev::ToolEnd { id, ok: false, .. } if id == "call_2"));
    }

    #[test]
    fn switching_from_plan_to_yolo_reports_mode_change_and_allows_edits() {
        let (shared, rx, dir) = shared(Mode::Plan);
        let sh = shared.clone();
        let handle = std::thread::spawn(move || {
            ask_user(
                &sh,
                "c1",
                &json!({ "questions": [{ "question": "Proceed?", "options": [{ "label": "Yes" }] }] }),
            )
        });
        let id = loop {
            if let Ev::Approval(a) = rx.recv().unwrap() {
                break a.id;
            }
        };
        shared.state.lock().unwrap().mode = Mode::Yolo;
        shared.answers.lock().unwrap().insert(id, vec!["Yes".into()]);
        let out = handle.join().unwrap();
        assert!(out.contains("Session mode changed from plan to yolo"), "{out}");

        // Mode change was already reported; edits now go through without asking.
        assert!(take_mode_change(&mut shared.state.lock().unwrap()).is_none());
        let write = json!({ "name": "write", "call_id": "c2", "arguments": json!({ "path": "b.txt", "content": "ok\n" }).to_string() });
        let res = run_call(&shared, &write, None);
        assert!(!res.contains("Plan mode"), "{res}");
        assert_eq!(std::fs::read_to_string(dir.join("b.txt")).unwrap(), "ok\n");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn switching_to_yolo_unblocks_waiting_approval() {
        let (shared, rx, dir) = shared(Mode::Ask);
        let sh = shared.clone();
        let handle = std::thread::spawn(move || {
            let write = json!({ "name": "write", "call_id": "c3", "arguments": json!({ "path": "c.txt", "content": "hi\n" }).to_string() });
            run_call(&sh, &write, None)
        });
        loop {
            if let Ev::Approval(_) = rx.recv().unwrap() {
                break;
            }
        }
        shared.state.lock().unwrap().mode = Mode::Yolo;
        let res = handle.join().unwrap();
        assert!(!res.contains("declined"), "{res}");
        assert_eq!(std::fs::read_to_string(dir.join("c.txt")).unwrap(), "hi\n");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn preserves_function_call_name_and_args_when_output_item_done_blanks_them() {
        let mut sc = StreamedCalls::default();
        let mut evs = Vec::new();
        let mut push = |e: Ev| evs.push(e);

        // Local server sends name in output_item.added, streams args via delta, then sends
        // output_item.done with empty name and empty arguments.
        sc.on_added_event(
            &json!({
                "type": "response.output_item.added",
                "output_index": 0,
                "item": { "type": "function_call", "id": "fc_1", "call_id": "call_1", "name": "mcp", "arguments": "" }
            }),
            true,
            &mut push,
        );
        sc.on_delta_event(
            &json!({
                "type": "response.function_call_arguments.delta",
                "output_index": 0,
                "item_id": "fc_1",
                "delta": r#"{"server":"winfer","tool":"desktop_close","args":{"id":"c76"}}"#
            }),
            true,
            &mut push,
        );
        let merged = sc.on_done_event(&json!({
            "type": "response.output_item.done",
            "output_index": 0,
            "item": { "type": "function_call", "id": "fc_1", "call_id": "call_1", "name": "", "arguments": "" }
        }));
        let mut out = vec![replayable(merged)];
        let dropped = sc.reconcile_completed(&json!({}), &mut out);
        assert_eq!(dropped, 0);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0]["name"], "mcp");
        assert_eq!(out[0]["call_id"], "call_1");
        let args = parse_call_args(&out[0]["arguments"]);
        assert_eq!(args["server"], "winfer");
        assert_eq!(args["tool"], "desktop_close");
        assert_eq!(args["args"]["id"], "c76");

        // Also when output_item.done omits `name` and uses a different `id` while keeping `output_index`.
        let mut sc2 = StreamedCalls::default();
        sc2.on_added_event(
            &json!({
                "type": "response.output_item.added",
                "output_index": 1,
                "item": { "type": "function_call", "id": "fc_a", "call_id": "call_a", "name": "mcp", "arguments": "" }
            }),
            false,
            &mut push,
        );
        sc2.on_arguments_done_event(
            &json!({
                "type": "response.function_call_arguments.done",
                "output_index": 1,
                "item_id": "fc_a",
                "arguments": r#"{"server":"winfer","tool":"desktop_close","args":{"id":"c76"}}"#
            }),
            false,
            &mut push,
        );
        let merged2 = sc2.on_done_event(&json!({
            "type": "response.output_item.done",
            "output_index": 1,
            "item": { "type": "function_call", "id": "fc_other" }
        }));
        assert_eq!(merged2["name"], "mcp");
        assert_eq!(merged2["call_id"], "call_a");
        assert_eq!(parse_call_args(&merged2["arguments"])["tool"], "desktop_close");

        // Also when response.completed carries the non-empty name omitted in earlier events.
        let mut sc3 = StreamedCalls::default();
        let done3 = sc3.on_done_event(&json!({
            "type": "response.output_item.done",
            "output_index": 0,
            "item": { "type": "function_call", "id": "fc_3", "call_id": "call_3", "name": "", "arguments": r#"{"path":"a.txt"}"# }
        }));
        let mut out3 = vec![replayable(done3)];
        let dropped3 = sc3.reconcile_completed(
            &json!({ "output": [{ "type": "function_call", "call_id": "call_3", "name": "read", "arguments": r#"{"path":"a.txt"}"# }] }),
            &mut out3,
        );
        assert_eq!(dropped3, 0);
        assert_eq!(out3.len(), 1);
        assert_eq!(out3[0]["name"], "read");
    }

    #[test]
    fn recovers_empty_name_mcp_call_and_tolerates_malformed_mcp_arguments() {
        // 1. SSE path: empty `name` in both added & done with valid MCP arguments recovers `name = "mcp"`.
        let mut sc = StreamedCalls::default();
        let mut evs = Vec::new();
        let mut push = |e: Ev| evs.push(e);
        sc.on_added_event(
            &json!({
                "type": "response.output_item.added",
                "output_index": 0,
                "item": { "type": "function_call", "id": "fc_1", "call_id": "call_mcp", "name": "", "arguments": "" }
            }),
            true,
            &mut push,
        );
        sc.on_delta_event(
            &json!({
                "type": "response.function_call_arguments.delta",
                "output_index": 0,
                "item_id": "fc_1",
                "delta": r#"{"server":"winfer","tool":"desktop_close","args":{"id":"c76"}}"#
            }),
            true,
            &mut push,
        );
        let merged = sc.on_done_event(&json!({
            "type": "response.output_item.done",
            "output_index": 0,
            "item": {
                "type": "function_call",
                "id": "fc_1",
                "call_id": "call_mcp",
                "name": "",
                "arguments": r#"{"server":"winfer","tool":"desktop_close","args":{"id":"c76"}}"#
            }
        }));
        assert_eq!(merged["name"], "mcp");
        assert!(evs.iter().any(|e| matches!(e, Ev::ToolStart { name, title, .. } if name == "winfer · desktop_close" && title == "c76")), "{evs:?}");

        // 2. Direct run_call with empty `name` and MCP arguments recovers `mcp` and extracts `server: "winfer"`.
        let (shared, rx, dir) = shared(Mode::Yolo);
        let malformed = json!({
            "type": "function_call",
            "call_id": "call_mcp",
            "name": "",
            "arguments": r#"{"server":"winfer","tool":"desktop_close","args":{"id":"c76"}}"#
        });
        let out = run_call(&shared, &malformed, None);
        assert_eq!(out, "no MCP server winfer");
        let events: Vec<Ev> = rx.try_iter().collect();
        assert!(
            events.iter().any(|e| matches!(e, Ev::ToolStart { name, title, .. } if name == "winfer · desktop_close" && title == "c76")),
            "{events:?}"
        );

        // 3. Tolerates extra trailing brace (Qwen quirk), object arguments, and double-encoded JSON strings.
        for raw_args in [
            json!(r#"{"server":"winfer","tool":"desktop_close","args":{"id":"c76"}}}"#),
            json!({ "server": "winfer", "tool": "desktop_close", "args": { "id": "c76" } }),
            json!(r#""{\"server\":\"winfer\",\"tool\":\"desktop_close\",\"args\":{\"id\":\"c76\"}}""#),
        ] {
            let parsed = parse_call_args(&raw_args);
            let (server, tool, mcp_args) = parse_mcp_call(&parsed);
            assert_eq!((server.as_str(), tool.as_str(), mcp_args["id"].as_str()), ("winfer", "desktop_close", Some("c76")), "raw: {raw_args}");
        }

        // 4. Empty MCP server never displays " · tools" or "no MCP server ".
        let empty_mcp = call("call_empty_mcp", "mcp", json!({}));
        let err = run_call(&shared, &empty_mcp, None);
        assert!(!err.ends_with("no MCP server "), "{err}");
        let events: Vec<Ev> = rx.try_iter().collect();
        assert!(events.iter().any(|e| matches!(e, Ev::ToolStart { name, .. } if name == "MCP")), "{events:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn unrecoverable_empty_name_function_call_is_dropped_and_never_poisons_input() {
        let mut sc = StreamedCalls::default();
        let bad = sc.on_done_event(&json!({
            "type": "response.output_item.done",
            "output_index": 0,
            "item": { "type": "function_call", "id": "fc_bad", "call_id": "call_bad", "name": "", "arguments": "{}" }
        }));
        let good = sc.on_done_event(&json!({
            "type": "response.output_item.done",
            "output_index": 1,
            "item": { "type": "function_call", "id": "fc_ok", "call_id": "call_ok", "name": "read", "arguments": r#"{"path":"a.txt"}"# }
        }));
        let mut out = vec![replayable(bad), replayable(good)];
        let dropped = sc.reconcile_completed(&json!({}), &mut out);
        assert_eq!(dropped, 1);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0]["name"], "read");

        // push_items also guarantees empty-name function_calls never enter conversation history.
        let (shared, _rx, dir) = shared(Mode::Yolo);
        push_items(
            &shared,
            None,
            vec![
                json!({ "type": "function_call", "call_id": "c_bad", "name": "", "arguments": "{}" }),
                json!({ "type": "function_call_output", "call_id": "c_bad", "output": "err" }),
                json!({ "type": "function_call", "call_id": "c_ok", "name": "read", "arguments": "{}" }),
                json!({ "type": "function_call_output", "call_id": "c_ok", "output": "hi" }),
            ],
        );
        let items = shared.state.lock().unwrap().items.clone();
        assert_eq!(items.len(), 2);
        assert!(items.iter().all(|i| i["type"] != "function_call" || !i["name"].as_str().unwrap_or("").is_empty()));
        assert!(!items.iter().any(|i| i["call_id"] == "c_bad"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn local_reasoning_summary_deltas_count_toward_live_and_final_tps() {
        let (shared, rx_ev, dir) = shared(Mode::Yolo);
        let started = std::time::Instant::now();
        shared.state.lock().unwrap().turn.request_started(started);
        let (tx, rx) = channel::<Stream>();
        let sh = shared.clone();
        let handle = std::thread::spawn(move || consume_stream(&sh, None, "the API server", started, true, rx));

        // Simulate prompt prefill before first thinking token arrives.
        std::thread::sleep(Duration::from_millis(220));
        let chunk = "t".repeat(100); // ~25 tokens per chunk
        for _ in 0..4 {
            tx.send(Stream::Event(json!({
                "type": "response.reasoning_summary_text.delta",
                "item_id": "rs_0",
                "delta": chunk,
            })))
            .unwrap();
            std::thread::sleep(Duration::from_millis(45));
        }
        tx.send(Stream::Event(json!({
            "type": "response.output_item.done",
            "item": { "type": "reasoning", "id": "rs_0", "summary": [] }
        })))
        .unwrap();
        tx.send(Stream::Event(json!({
            "type": "response.completed",
            "response": {
                "usage": {
                    "input_tokens": 500,
                    "output_tokens": 100,
                    "output_tokens_details": { "reasoning_tokens": 100 }
                }
            }
        })))
        .unwrap();
        drop(tx);
        handle.join().unwrap().unwrap();

        let usages: Vec<Usage> = rx_ev
            .try_iter()
            .filter_map(|e| match e {
                Ev::Usage(u) => Some(u),
                _ => None,
            })
            .collect();
        // Live usage during thinking must advance both turn_streamed and turn_active_ms.
        let live = &usages[..usages.len().saturating_sub(1)];
        assert!(
            live.iter().any(|u| u.turn_streamed > 0 && u.turn_active_ms >= 100),
            "expected live TPS during local thinking, got {live:?}"
        );
        // Final completion must time from the first thinking token (excluding the 220ms prefill),
        // not fall back to request start as if reasoning were silent.
        let final_u = usages.last().expect("final usage");
        assert!(final_u.turn_streamed >= 50, "final turn_streamed: {final_u:?}");
        assert!(
            final_u.turn_active_ms >= 120 && final_u.turn_active_ms < 320,
            "final turn_active_ms should exclude 220ms prefill, got {}ms",
            final_u.turn_active_ms
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_compaction_streams_its_summary_apart_from_the_chat() {
        let (shared, rx_ev, dir) = shared(Mode::Yolo);
        {
            let mut st = shared.state.lock().unwrap();
            st.summarizing = true;
            st.usage.context = 50_000;
        }
        let (tx, rx) = channel::<Stream>();
        for ev in [
            json!({ "type": "response.reasoning_summary_text.delta", "item_id": "r", "delta": "Hm" }),
            json!({ "type": "response.output_text.delta", "item_id": "m", "delta": "The " }),
            json!({ "type": "response.output_text.delta", "item_id": "m", "delta": "goal" }),
            json!({ "type": "response.output_item.done", "item": { "type": "message", "id": "m", "content": [{ "type": "output_text", "text": "The goal" }] } }),
            json!({ "type": "response.completed", "response": { "usage": { "input_tokens": 42_000, "output_tokens": 4 } } }),
        ] {
            tx.send(Stream::Event(ev)).unwrap();
        }
        consume_stream(&shared, None, "OpenAI", std::time::Instant::now(), false, rx).unwrap();
        let evs: Vec<Ev> = rx_ev.try_iter().collect();
        let told: Vec<Compaction> = evs.iter().filter_map(|e| if let Ev::Compaction(c) = e { Some(c.clone()) } else { None }).collect();
        assert_eq!(told, vec![Compaction::Delta("The ".into()), Compaction::Delta("goal".into()), Compaction::Summary("The goal".into())]);
        assert!(!evs.iter().any(|e| matches!(e, Ev::TextDelta { .. } | Ev::Text { .. } | Ev::ReasoningDelta { .. })), "{evs:?}");
        // The request for it went without the tools: its size isn't the context's.
        assert!(evs.iter().all(|e| !matches!(e, Ev::Usage(u) if u.context != 50_000)), "{evs:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn openai_reasoning_summary_deltas_stay_unpaced_and_time_from_request_start() {
        let (shared, rx_ev, dir) = shared(Mode::Yolo);
        let started = std::time::Instant::now();
        shared.state.lock().unwrap().turn.request_started(started);
        let (tx, rx) = channel::<Stream>();
        let sh = shared.clone();
        let handle = std::thread::spawn(move || consume_stream(&sh, None, "OpenAI", started, false, rx));

        // Simulate silent hidden thinking before summary bursts arrive.
        std::thread::sleep(Duration::from_millis(220));
        let chunk = "s".repeat(120);
        for _ in 0..3 {
            tx.send(Stream::Event(json!({
                "type": "response.reasoning_summary_text.delta",
                "item_id": "rs_0",
                "delta": chunk,
            })))
            .unwrap();
            std::thread::sleep(Duration::from_millis(45));
        }
        tx.send(Stream::Event(json!({
            "type": "response.completed",
            "response": {
                "usage": {
                    "input_tokens": 500,
                    "output_tokens": 100,
                    "output_tokens_details": { "reasoning_tokens": 80 }
                }
            }
        })))
        .unwrap();
        drop(tx);
        handle.join().unwrap().unwrap();

        let usages: Vec<Usage> = rx_ev
            .try_iter()
            .filter_map(|e| match e {
                Ev::Usage(u) => Some(u),
                _ => None,
            })
            .collect();
        let live = &usages[..usages.len().saturating_sub(1)];
        assert!(
            live.iter().all(|u| u.turn_streamed == 0 && u.turn_active_ms == 0),
            "OpenAI summary bursts must not advance live TPS: {live:?}"
        );
        let final_u = usages.last().expect("final usage");
        assert_eq!(final_u.turn_streamed, 100);
        assert!(final_u.turn_active_ms >= 220, "hidden reasoning must time from request start, got {}ms", final_u.turn_active_ms);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn local_reasoning_delta_without_usage_preserves_tps_on_completion() {
        let (shared, rx_ev, dir) = shared(Mode::Yolo);
        let started = std::time::Instant::now();
        shared.state.lock().unwrap().turn.request_started(started);
        let (tx, rx) = channel::<Stream>();
        let sh = shared.clone();
        let handle = std::thread::spawn(move || consume_stream(&sh, None, "the API server", started, true, rx));

        let chunk = "r".repeat(100);
        for _ in 0..4 {
            tx.send(Stream::Event(json!({
                "type": "response.reasoning.delta",
                "item_id": "rs_0",
                "delta": chunk,
            })))
            .unwrap();
            std::thread::sleep(Duration::from_millis(45));
        }
        tx.send(Stream::Event(json!({
            "type": "response.completed",
            "response": { "usage": {} }
        })))
        .unwrap();
        drop(tx);
        handle.join().unwrap().unwrap();

        let usages: Vec<Usage> = rx_ev
            .try_iter()
            .filter_map(|e| match e {
                Ev::Usage(u) => Some(u),
                _ => None,
            })
            .collect();
        let final_u = usages.last().expect("final usage");
        assert!(final_u.turn_streamed >= 50, "expected streamed thinking estimate to survive empty usage: {final_u:?}");
        assert!(final_u.turn_active_ms >= 100, "expected active_ms to survive empty usage: {final_u:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
