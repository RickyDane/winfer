//! Claude Code bridge: `claude -p` in stream-json mode, with Claude Code's own tools. Permission
//! prompts come back as `can_use_tool` control requests (`--permission-prompt-tool stdio`) and
//! are answered by the TUI.

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender};
use std::sync::{Arc, Mutex};

use serde_json::{Value, json};

use super::microcompact::{self, Format};
use super::screenshots;
use super::{In, LineProcess, Opts};
use crate::harness::claude_skills;
use crate::harness::diff;
use crate::harness::edits;
use crate::harness::event::{Approval, Cmd, Compacted, Compaction, Decision, Ev, Events, Mode, ModelInfo, Question, Skill, TaskEv, Todo, TurnTokens, Usage, UserMsg};

pub fn models() -> Vec<ModelInfo> {
    if crate::env::find_command("claude").is_none() {
        return Vec::new();
    }
    catalog()
}

/// The aliases offered, with the task tier Home's list_models shows (see its model guide).
fn catalog() -> Vec<ModelInfo> {
    [
        ("fable", "Fable", "not used for tasks"),
        ("opus", "Opus", "big/large tasks"),
        ("sonnet", "Sonnet", "medium–big tasks"),
        ("haiku", "Haiku", "fast · small tasks"),
    ]
    .iter()
    .map(|(id, label, detail)| ModelInfo {
        spec: format!("claude/{id}"),
        label: format!("Claude {label}"),
        detail: format!("Claude Code · {detail}"),
        // Every current Claude model takes all five (Claude Code's `--effort`).
        efforts: Some(["low", "medium", "high", "xhigh", "max"].map(String::from).into()),
    })
    .collect()
}

/// Before the first result, Claude Code doesn't report a context window. Resolve its
/// aliases and versioned names so a model switch doesn't retain the previous limit.
/// https://platform.claude.com/docs/en/build-with-claude/context-windows
fn context_window(model: &str) -> u64 {
    let name = model.strip_prefix("claude-").unwrap_or(model);
    if name.contains("[1m]") || matches!(name, "opus" | "sonnet" | "fable" | "mythos") {
        return 1_000_000;
    }
    let mut parts = name.split('-');
    let family = parts.next().unwrap_or("");
    let major = parts.next().and_then(|v| v.parse::<u32>().ok());
    let minor = parts.next().and_then(|v| v.parse::<u32>().ok()).unwrap_or(0);
    let version = major.map(|major| (major, minor));
    let large = match family {
        "opus" | "sonnet" => version.is_some_and(|v| v >= (4, 6)),
        "haiku" => version.is_some_and(|v| v >= (5, 5)),
        "fable" | "mythos" => true,
        _ => false,
    };
    if large { 1_000_000 } else { 200_000 }
}

fn permission_mode(mode: Mode) -> &'static str {
    match mode {
        Mode::Ask => "default",
        Mode::AutoEdit => "acceptEdits",
        Mode::Plan | Mode::YoloPlan => "plan",
        Mode::Yolo => "bypassPermissions",
    }
}

fn mode_of(mode: &str) -> Option<Mode> {
    Some(match mode {
        "default" => Mode::Ask,
        "acceptEdits" => Mode::AutoEdit,
        "plan" => Mode::Plan,
        "bypassPermissions" => Mode::Yolo,
        _ => return None,
    })
}


/// Has winfer's MCP server offer its batch `edit` (see `edits.rs`), when that server reaches this
/// process and the user has no rules or hooks for Claude Code's own file tools.
fn offer_batch_edit(opts: &mut Opts) {
    let config = crate::accounts::config_dir("claude", opts.account.as_deref());
    let Some(env) = opts.mcp.get_mut("winfer").and_then(|s| s["env"].as_object_mut()) else { return };
    if env.contains_key(crate::harness::bg::CODE_BG_ENV) && !edits::guarded(&opts.cwd, config.as_deref()) {
        env.insert(edits::CODE_EDIT_ENV.into(), json!("1"));
    }
}

fn offers_batch_edit(opts: &Opts) -> bool {
    opts.mcp.get("winfer").is_some_and(|s| s["env"][edits::CODE_EDIT_ENV].is_string())
}

/// Tools of Claude Code's that only cost context in winfer (about 1.6k tokens): its own session list
/// (winfer's `list_panes`) and typed review findings, which `/code-review` otherwise writes as text.
pub const HIDDEN_TOOLS: &str = "--disallowedTools=ListAgents,ReportFindings";

/// Skills Claude Code ships or syncs from claude.ai that are for its other apps and services. The
/// model isn't told about them (about 2.5k tokens); the user can still run each as `/name`.
const QUIET_SKILLS: [&str; 11] = [
    "anthropic-skills:android-widget-builder",
    "anthropic-skills:built-in-browser",
    "anthropic-skills:chrome-browser",
    "anthropic-skills:computer-use",
    "anthropic-skills:docs",
    "anthropic-skills:import-memory",
    "anthropic-skills:iphone-widget-builder",
    "anthropic-skills:morning",
    "claude-approvals",
    "design-sync",
    "eval-builder",
];

/// Settings that keep what agents in winfer don't need out of every session's context: the
/// claude.ai Docs connector (its tools and instructions, about 1.8k tokens; the user's other
/// connectors stay) and [`QUIET_SKILLS`], but for those the user's own `skillOverrides` name.
pub fn lean_settings(config_dir: Option<&std::path::Path>) -> Value {
    let user = config_dir
        .and_then(|d| std::fs::read_to_string(d.join("settings.json")).ok())
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
        .unwrap_or_default();
    let quiet: serde_json::Map<String, Value> =
        QUIET_SKILLS.iter().filter(|s| user["skillOverrides"].get(**s).is_none()).map(|s| (s.to_string(), json!("user-invocable-only"))).collect();
    json!({ "deniedMcpServers": [{ "serverName": "claude.ai Claude Docs" }], "skillOverrides": quiet })
}

pub fn args(opts: &Opts) -> Vec<String> {
    let mut args: Vec<String> = [
        "-p",
        "--input-format",
        "stream-json",
        "--output-format",
        "stream-json",
        "--verbose",
        "--include-partial-messages",
        // Claude Code omits thinking text by default (empty `thinking_delta`s); ask for summaries.
        "--thinking-display",
        "summarized",
        "--permission-prompt-tool",
        "stdio",
        "--allow-dangerously-skip-permissions",
        "--permission-mode",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    args.push(permission_mode(opts.mode).into());
    let config = crate::accounts::config_dir("claude", opts.account.as_deref());
    args.extend(["--settings".into(), lean_settings(config.as_deref()).to_string(), HIDDEN_TOOLS.into()]);
    if !opts.model.is_empty() {
        args.extend(["--model".into(), opts.model.clone()]);
    }
    if let Some(effort) = &opts.effort {
        args.extend(["--effort".into(), effort.clone()]);
    }
    if let Some(session) = &opts.resume {
        args.extend(["--resume".into(), session.clone()]);
    }
    let batch = offers_batch_edit(opts).then(|| edits::PROMPT.to_string());
    let system: Vec<String> = super::extra_system(opts).into_iter().chain(batch).collect();
    if !system.is_empty() {
        args.extend(["--append-system-prompt".into(), system.join("\n\n")]);
    }
    if !opts.mcp.is_empty() {
        args.extend(["--mcp-config".into(), json!({ "mcpServers": on_demand(opts.mcp.clone()) }).to_string()]);
    }
    args
}

/// Claude Code puts only the names of MCP tools in the context and loads one when it's needed
/// (its tool search): winfer's servers are told, so the tools agents use most come loaded.
fn on_demand(mut servers: serde_json::Map<String, Value>) -> serde_json::Map<String, Value> {
    let ours = |s: &Value| s["args"].as_array().is_some_and(|a| a.first().is_some_and(|x| x == "mcp-stdio" || x == "mcp-filter"));
    for s in servers.values_mut().filter(|s| ours(s)) {
        if !s["env"].is_object() {
            s["env"] = json!({});
        }
        s["env"][crate::mcp::ON_DEMAND_ENV] = json!("1");
    }
    servers
}

/// AskUserQuestion's input with the user's answers, which it takes as `answers`: question → answer.
fn answered(mut input: Value, answers: Vec<String>) -> Value {
    let map: serde_json::Map<String, Value> = input["questions"]
        .as_array()
        .into_iter()
        .flatten()
        .zip(answers)
        .map(|(q, a)| (q["question"].as_str().unwrap_or("").to_string(), json!(a)))
        .collect();
    input["answers"] = Value::Object(map);
    input
}

/// What we remember about a tool call between its start and its result.
struct Call {
    name: String,
    input: Value,
}

/// Usage as the turn runs. Claude Code's `result` gives the turn's totals; until it arrives the
/// turn is added up from stream events: each request's input at `message_start`, its exact
/// output at `message_delta`, and the text streamed in between as an estimate.
#[derive(Default)]
struct Live {
    /// The last usage sent: session totals, the window and the session's cost.
    usage: Usage,
    /// Totals of the session's finished turns.
    input: u64,
    cached: u64,
    cache_write: u64,
    output: u64,
    /// The running turn: its input so far, its finished requests' output, and the streaming
    /// request's output.
    turn_input: u64,
    turn_cached: u64,
    turn_write: u64,
    done: u64,
    msg: u64,
    turn: TurnTokens,
    /// The running process's own totals so far (`modelUsage`, `total_cost_usd`), which unlike
    /// a turn's `usage` count its subagents too.
    process: Totals,
    /// The session's cost so far, added up per result across processes.
    cost: f64,
    /// A `result` was seen since the bridge started (the first one may carry a resumed
    /// transcript's earlier turns in its running totals).
    seen_result: bool,
    /// A new child process was spawned with `--resume`: its `modelUsage`/`total_cost_usd`
    /// continue from the totals the transcript saved when it has them, else start from zero.
    /// Only consulted when the result has no `model_usage_since_last_result`.
    maybe_restarted: bool,
    /// Whether `message_start` already recorded this turn's last-request context.
    streamed_context: bool,
}

#[derive(Default, Clone, Copy, PartialEq, Debug)]
struct Totals {
    input: u64,
    cached: u64,
    cache_write: u64,
    output: u64,
    cost: f64,
}

impl Totals {
    /// Claude Code's running totals in a `result`, if it sent them.
    /// Zeroed totals (as on crash/startup-error results) say nothing about the process's
    /// running totals, so they don't count as a report.
    fn of(v: &Value) -> Option<Self> {
        let models = v["modelUsage"].as_object().filter(|m| m.values().any(|u| u["outputTokens"].is_u64()))?;
        let mut t = Self::sum(models);
        t.cost = v["total_cost_usd"].as_f64().unwrap_or(0.0);
        (t != Self::default()).then_some(t)
    }

    /// What the process counted since its previous result (`model_usage_since_last_result`,
    /// Claude Code ≥ 2.1 stream-json): exact per result whatever a resume, kill or `/clear`
    /// does to the running totals. `{}` means nothing was counted; absent means unknown.
    fn since_last_result(v: &Value) -> Option<Self> {
        v["model_usage_since_last_result"].as_object().map(Self::sum)
    }

    fn sum(models: &serde_json::Map<String, Value>) -> Self {
        let mut t = Self::default();
        for u in models.values() {
            let n = |k: &str| u[k].as_u64().unwrap_or(0);
            t.input += n("inputTokens") + n("cacheReadInputTokens") + n("cacheCreationInputTokens");
            t.cached += n("cacheReadInputTokens");
            t.cache_write += n("cacheCreationInputTokens");
            t.output += n("outputTokens");
            t.cost += u["costUSD"].as_f64().unwrap_or(0.0);
        }
        t
    }

    fn minus(self, o: Self) -> Self {
        Self {
            input: self.input.saturating_sub(o.input),
            cached: self.cached.saturating_sub(o.cached),
            cache_write: self.cache_write.saturating_sub(o.cache_write),
            output: self.output.saturating_sub(o.output),
            cost: (self.cost - o.cost).max(0.0),
        }
    }
}

impl Live {
    /// A new Claude Code process took over the session with `--resume`: its running totals
    /// continue from the transcript's saved ones when it has them, else start from zero.
    /// Defer resetting `process` until its first `result` shows which.
    fn mark_restarted(&mut self) {
        self.maybe_restarted = true;
    }

    /// The running process's totals started from zero.
    fn restarted(&mut self) {
        self.process = Totals::default();
        self.maybe_restarted = false;
    }
}

/// A tool call currently streaming its JSON arguments (`content_block_start` → `input_json_delta`).
struct StreamedTool {
    id: String,
    raw_name: String,
    display: String,
    last_title: String,
    last_desc: String,
    parser: super::partial_json::PartialJsonFields,
}

struct Bridge {
    model: String,
    events: Events,
    calls: HashMap<String, Call>,
    /// Background Bash calls' own descriptions by tool id, to name their tasks with instead of
    /// the command Claude Code reports.
    shell_names: HashMap<String, String>,
    /// The call that started each subagent → the subagent's task id.
    agent_calls: HashMap<String, String>,
    /// Calls a subagent made → that subagent, so one it starts knows its parent.
    sub_calls: HashMap<String, String>,
    /// Pending permission requests: request id → (input, suggested rules).
    pending: HashMap<String, (Value, Value)>,
    /// Ids and kinds ("text", "thinking", "tool_use") of the streamed message's blocks, by index.
    blocks: HashMap<u64, (String, String)>,
    /// Tool-use blocks currently streaming arguments, by block index.
    streamed_tools: HashMap<u64, StreamedTool>,
    /// Tool ids emitted during streaming that haven't yet arrived in a finalized `assistant` message.
    pending_streamed: std::collections::HashSet<String>,
    /// Streamed text blocks already matched to their final text.
    finalized: std::collections::HashSet<String>,
    message: String,
    /// The running turn's usage, built from stream events so the token count moves while the
    /// agent works instead of only when the turn's `result` arrives.
    live: Live,
    busy: bool,
    seq: u64,
    /// The user turns for /undo, newest last. Claude Code snapshots files before each user
    /// message and can rewind its conversation to one, both by the message's uuid.
    checkpoints: Vec<Checkpoint>,
    /// An undo waiting on Claude Code: the files it reverted so far.
    undoing: Option<Vec<String>>,
    /// Lines to write to Claude Code once the current one is handled.
    outbox: Vec<Value>,
    plan: Plan,
    /// The permission mode as winfer sees it (Claude Code only knows "plan" for yolo-plan).
    mode: Mode,
    bg_owner: String,
    /// Claude Code's session, to resume after a micro-compact.
    session: Option<String>,
    /// Context fill (%) that triggers trimming / full compaction; 0 = off.
    trim_at: u8,
    compact_at: u8,
    /// Background tasks still running (a restart would end them).
    running: std::collections::HashSet<String>,
    /// A turn just finished: time to see whether to micro-compact.
    settled: bool,
    /// The account ran out of usage (with Claude Code's error and the reset time): move to the
    /// next account once idle.
    limit: Option<(String, Option<i64>)>,
    /// The account's usage is nearly gone: the next turn starts on another account.
    low: bool,
    /// Claude Code said the account isn't signed in (its error): move to the next signed-in
    /// account once idle.
    signed_out: Option<String>,
    /// The last message sent, to send again when it never reached a signed-in account.
    last_sent: Option<crate::harness::event::UserMsg>,
    /// A turn of this session finished without an error.
    answered: bool,
    /// Out of usage on every account: waiting for the reset, with the messages sent meanwhile.
    wait: super::LimitWait,
    /// Where Claude Code keeps plan files (`<config dir>/plans`), which plan mode may write.
    plans: Option<PathBuf>,
    /// The plan file the agent last wrote, handed over with ExitPlanMode.
    plan_file: Option<String>,
    /// Ultracode multi-agent mode (Claude Code's `ultracode` flag setting).
    ultracode: bool,
    /// The Claude account this process runs on (None = default sign-in).
    account: Option<String>,
    /// The session id, also seen by the exit sweep (screenshots.rs).
    session_slot: Arc<Mutex<Option<String>>>,
    /// Rate-limit windows reported by `rate_limit_event` for the active account, keyed by kind.
    rate_limits: HashMap<String, crate::usage::Window>,
    /// The session scheduled prompts inside Claude Code (`CronCreate`, `ScheduleWakeup`): they
    /// live in its process, so it never sleeps while idle.
    scheduled: bool,
}

struct Checkpoint {
    /// The uuid given to the user's message.
    uuid: String,
    /// Whether the turn ran an edit tool (else there are no file changes to rewind).
    edited: bool,
    /// Batch edits from here on are the turn's (`edits::undo`).
    batch: u64,
}

impl Checkpoint {
    fn new(uuid: String) -> Self {
        Checkpoint { uuid, edited: false, batch: edits::mark() }
    }
}

/// The plan Claude Code keeps with its TaskCreate/TaskUpdate tools, mirrored as todos.
#[derive(Default)]
struct Plan {
    tasks: Vec<(String, Todo)>,
}

impl Plan {
    /// A TaskCreate result ("Task #3 created successfully: …") adds the task.
    fn created(&mut self, input: &Value, result: &str) -> bool {
        let Some(id) = result.split_once("Task #").and_then(|(_, r)| r.split(|c: char| !c.is_ascii_digit()).next()).filter(|id| !id.is_empty()) else {
            return false;
        };
        let content = input["subject"].as_str().or_else(|| input["description"].as_str()).unwrap_or("").trim().to_string();
        // Claude Code keeps tasks for the whole session; a new plan after a finished one starts clean.
        if self.tasks.iter().all(|(_, t)| t.status == "completed") {
            self.tasks.clear();
        }
        self.tasks.retain(|(i, _)| i != id);
        self.tasks.push((id.to_string(), Todo { content, status: "pending".into() }));
        true
    }

    /// A TaskUpdate call: new status ("deleted" removes it) or subject.
    fn update(&mut self, input: &Value) -> bool {
        let id = match &input["taskId"] {
            Value::String(s) => s.trim_start_matches('#').to_string(),
            Value::Number(n) => n.to_string(),
            _ => return false,
        };
        let Some(i) = self.tasks.iter().position(|(t, _)| *t == id) else { return false };
        if input["status"] == "deleted" {
            self.tasks.remove(i);
            return true;
        }
        let todo = &mut self.tasks[i].1;
        if let Some(st) = input["status"].as_str().filter(|s| matches!(*s, "pending" | "in_progress" | "completed")) {
            todo.status = st.to_string();
        }
        if let Some(subject) = input["subject"].as_str().filter(|s| !s.trim().is_empty()) {
            todo.content = subject.trim().to_string();
        }
        true
    }

    fn todos(&self) -> Vec<Todo> {
        self.tasks.iter().map(|(_, t)| t.clone()).collect()
    }
}

/// Claude Code's request to drop a user message and everything after it from the conversation.
fn rewind_conversation(uuid: &str) -> Value {
    json!({ "subtype": "rewind_conversation", "target_message_uuid": uuid, "interrupt_if_running": false })
}

const ENV: &[(&str, &str)] = &[
    ("CLAUDE_CODE_ENABLE_SDK_FILE_CHECKPOINTING", "true"),
    // Headless Claude Code has no plan tool unless asked for one (TaskCreate/TaskUpdate).
    ("CLAUDE_CODE_ENABLE_TODO_TOOLS", "true"),
];

/// `CLAUDE_CODE_AUTO_COMPACT_WINDOW` for full compaction at `compact_at` percent (0 = off: only at
/// the model's limit). Claude Code checks between requests, winfer only once a turn ends, and on its
/// own "auto" it compacts 1M models near 367k. It compacts 33k tokens (20k for the summary, 13k
/// spare) before the window. Counted on a 1M window, as it outlives model switches: Claude Code caps
/// it at a smaller model's limit, where winfer's check at the end of a turn still applies the percent.
fn auto_compact_window(compact_at: u8) -> u64 {
    match compact_at {
        0 => 1_000_000,
        // Claude Code ignores less than 100k.
        p => (u64::from(p) * 10_000 + 33_000).clamp(100_000, 1_000_000),
    }
}

/// [`ENV`] plus the window Claude Code compacts at ([`auto_compact_window`]; read at startup, a
/// live flag setting doesn't change it) and the subagents' model: Claude Code's default for subagents a spawn (or an agent
/// definition) doesn't give one of their own.
/// When Ultracode is on, `CLAUDE_CODE_WORKFLOWS=1` makes dynamic workflows available at startup
/// (Pro plans default them off, which otherwise forces `ultracodeAvailable: false`).
/// No claude.ai artifacts, unless the user's environment says otherwise.
/// And the account's config dir. Last, the entrypoint label ([`crate::env::claude_entrypoint`]),
/// so nothing before it overrides it.
fn env(opts: &Opts) -> Vec<(String, String)> {
    let mut env: Vec<(String, String)> = ENV.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
    env.push(("CLAUDE_CODE_AUTO_COMPACT_WINDOW".into(), auto_compact_window(opts.compact_at).to_string()));
    if let Some(m) = &opts.sub_model {
        env.push(("CLAUDE_CODE_SUBAGENT_MODEL".into(), m.clone()));
    }
    if opts.ultracode {
        env.push(("CLAUDE_CODE_WORKFLOWS".into(), "1".into()));
    }
    let (key, value) = crate::env::CLAUDE_NO_ARTIFACTS;
    if crate::env::env_var(key).is_none() {
        env.push((key.into(), value.into()));
    }
    env.extend(opts.account_env());
    env.extend(crate::accounts::memory_env("claude", opts.account.as_deref()));
    let (key, value) = crate::env::claude_entrypoint();
    env.retain(|(k, _)| k != key);
    env.push((key.into(), value));
    env
}

/// Flag settings that turn Ultracode on or off. Turning it on also enables dynamic workflows in
/// the flag layer (outranking user/project settings and Pro's default-off) so Claude Code actually
/// activates `ultracode` instead of recording `ultracodeRequested: true, ultracode: false`.
fn ultracode_settings(on: bool) -> Value {
    if on {
        json!({ "enableWorkflows": true, "disableWorkflows": false, "ultracode": true })
    } else {
        json!({ "ultracode": false })
    }
}

/// [`Cmd::SetTurnRules`] as flag settings. They win over whatever the user's own settings allow, and
/// over the read-only commands Claude Code otherwise runs without asking. Empty lists lift them.
fn rules_settings(rules: Option<&Value>) -> Value {
    let list = |name: &str| rules.map(|r| r[name].clone()).filter(Value::is_array).unwrap_or_else(|| json!([]));
    json!({ "permissions": { "deny": list("deny"), "ask": list("ask") } })
}

/// Claude Code's plan files on `account`: `<config dir>/plans`.
fn plans_dir(account: Option<&str>) -> Option<PathBuf> {
    crate::accounts::config_dir("claude", account).map(|d| d.join("plans"))
}

/// Whether `path` is a file in `plans` (also through the account's symlinked `plans`).
fn in_plans(plans: &Path, path: &str) -> bool {
    let path = Path::new(path);
    if path.starts_with(plans) {
        return true;
    }
    let parent = path.parent().and_then(|p| p.canonicalize().ok());
    parent.is_some() && parent == plans.canonicalize().ok()
}

/// Tools that schedule prompts inside the running Claude Code process (lost if it stops).
const SCHEDULE_TOOLS: [&str; 2] = ["CronCreate", "ScheduleWakeup"];

/// Tools whose changes Claude Code's file checkpoints cover.
const EDIT_TOOLS: [&str; 4] = ["Edit", "MultiEdit", "Write", "NotebookEdit"];

/// Result of handling a command while the Claude Code child process is asleep.
#[derive(Debug)]
enum SleepCmd {
    Handled,
    Wake(Cmd),
    Shutdown,
}

fn prepare_resume_opts(b: &Bridge, opts: &mut Opts) {
    if let Some(session) = &b.session {
        opts.resume = Some(session.clone());
    }
    opts.mode = b.mode;
    opts.ultracode = b.ultracode;
    opts.compact_at = b.compact_at;
}

const FORWARD_SUBAGENT_TEXT: &str = "--forward-subagent-text";

/// Whether this Claude Code can send its subagents' text along (asked once: an older one would
/// refuse to start with a flag it doesn't know).
fn forwards_subagent_text() -> bool {
    static ABLE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ABLE.get_or_init(|| {
        let Some(claude) = crate::env::launcher("claude") else { return false };
        let mut cmd = std::process::Command::new(claude.program);
        cmd.args(claude.args).arg("--help").envs(crate::env::login_env()).stdin(std::process::Stdio::null());
        crate::env::no_window(&mut cmd).output().is_ok_and(|o| String::from_utf8_lossy(&o.stdout).contains(FORWARD_SUBAGENT_TEXT))
    })
}

/// What a chat someone else's message started has: reading the project's files (`--restricted` holds
/// the tools to its folder), but no tool that edits any, none of the user's MCP servers, and no
/// settings of theirs that allow more. With `commands`, the user's choice, also commands and the web:
/// then it's no barrier anymore, as a command can change and send anything. A version that doesn't
/// know `--restricted` refuses to start, which is right here.
fn restrict(args: &mut Vec<String>, commands: bool) {
    let tools = match commands {
        false => "Read,Grep,Glob",
        true if cfg!(windows) => "Read,Grep,Glob,Bash,PowerShell,WebFetch,WebSearch",
        true => "Read,Grep,Glob,Bash,WebFetch,WebSearch",
    };
    args.retain(|a| a != "--allow-dangerously-skip-permissions");
    args.extend(["--restricted", "--strict-mcp-config", "--tools", tools].map(String::from));
}

fn spawn_claude(opts: &Opts, me: &Sender<In>) -> Result<LineProcess, String> {
    let mut args = args(opts);
    if crate::harness::config::outside() {
        restrict(&mut args, crate::harness::config::outside_commands());
    }
    if forwards_subagent_text() {
        args.push(FORWARD_SUBAGENT_TEXT.into());
    }
    let mut proc = LineProcess::spawn("claude", &args, &super::env_pairs(&env(opts)), &opts.cwd, me.clone())?;
    let _ = proc.write(&json!({ "type": "control_request", "request_id": "init", "request": { "subtype": "initialize" } }));
    if let Some(rules) = crate::harness::config::turn_rules() {
        let _ = proc.write(&json!({ "type": "control_request", "request_id": "init-rules", "request": { "subtype": "apply_flag_settings", "settings": rules_settings(Some(&rules)) } }));
    }
    if opts.ultracode {
        let _ = proc.write(&json!({ "type": "control_request", "request_id": "init-ultracode", "request": { "subtype": "apply_flag_settings", "settings": ultracode_settings(true) } }));
    }
    Ok(proc)
}

fn wake_claude(b: &mut Bridge, proc: &mut Option<LineProcess>, opts: &mut Opts, me: &Sender<In>, idle: &mut super::IdleSleep) -> Result<(), String> {
    if proc.is_some() {
        return Ok(());
    }
    prepare_resume_opts(b, opts);
    let p = spawn_claude(opts, me)?;
    b.live.mark_restarted();
    *proc = Some(p);
    idle.on_wake();
    Ok(())
}

pub fn run(opts: Opts, rx: Receiver<In>, me: Sender<In>, events: Events) {
    let mut opts = opts;
    if !crate::harness::config::outside() {
        offer_batch_edit(&mut opts);
    }
    // Declared before `proc`, so it drops after the process has been killed and reaped.
    let session_slot = Arc::new(Mutex::new(None));
    let _exit_sweep = screenshots::ExitSweep::new(opts.account.clone(), session_slot.clone());
    let mut proc = match spawn_claude(&opts, &me) {
        Ok(p) => Some(p),
        Err(e) => {
            let _ = events.send(Ev::Exited(e));
            return;
        }
    };
    let mut b = Bridge {
        model: String::new(),
        session_slot: session_slot.clone(),
        events,
        calls: HashMap::new(),
        shell_names: HashMap::new(),
        agent_calls: HashMap::new(),
        sub_calls: HashMap::new(),
        pending: HashMap::new(),
        blocks: HashMap::new(),
        streamed_tools: HashMap::new(),
        pending_streamed: Default::default(),
        finalized: Default::default(),
        message: String::new(),
        live: Live::default(),
        busy: false,
        seq: 0,
        checkpoints: Vec::new(),
        undoing: None,
        outbox: Vec::new(),
        plan: Plan::default(),
        mode: opts.mode,
        bg_owner: opts.bg_owner.clone(),
        session: opts.resume.clone(),
        trim_at: opts.trim_at,
        compact_at: opts.compact_at,
        running: Default::default(),
        settled: false,
        limit: None,
        low: false,
        signed_out: None,
        last_sent: None,
        answered: false,
        wait: Default::default(),
        plans: plans_dir(opts.account.as_deref()),
        plan_file: None,
        ultracode: opts.ultracode,
        account: opts.account.clone(),
        rate_limits: HashMap::new(),
        scheduled: false,
    };
    b.set_model(&opts.model);
    crate::harness::bg::set_mode(&b.bg_owner, b.mode);
    // Exits of processes replaced by a micro-compact or idle sleep that ended late.
    let mut stale_exits = 0;
    // The subagent model / Ultracode changed: Claude Code takes it at start, so it restarts once idle.
    let mut respawn = false;
    // Commands received while terminating/restarting the child process.
    let mut held: VecDeque<Cmd> = VecDeque::new();
    let mut idle = super::IdleSleep::from_env();
    loop {
        let msg = match held.pop_front() {
            Some(cmd) => Some(In::Cmd(cmd)),
            None => {
                let now = std::time::Instant::now();
                idle.sync(proc.is_some(), b.can_sleep(proc.is_some(), respawn), now);
                match super::recv_or_wake(&rx, &b.wait, &idle, now) {
                    Some(m) => m,
                    None => break,
                }
            }
        };
        match msg {
            // Usage-limit reset or idle-sleep timeout (handled below).
            None => {}
            Some(In::Line(_)) if proc.is_none() => {}
            Some(In::Line(line)) => {
                idle.touch(std::time::Instant::now());
                if let Ok(v) = serde_json::from_str::<Value>(&line) {
                    b.on_line(&v);
                }
                if let Some(p) = proc.as_mut() {
                    for out in std::mem::take(&mut b.outbox) {
                        let _ = p.write(&out);
                    }
                }
            }
            Some(In::Closed) if stale_exits > 0 => stale_exits -= 1,
            Some(In::Closed) if proc.is_none() => {}
            Some(In::Closed) => {
                let reason = proc.as_mut().unwrap().exit_reason();
                let _ = b.events.send(Ev::Exited(format!("Claude Code stopped: {reason}")));
                return;
            }
            Some(In::Cmd(cmd)) => {
                // Sent to another account: stop waiting, move there and carry on.
                if let Cmd::Failover(next) = cmd {
                    if b.busy || !b.pending.is_empty() || b.undoing.is_some() {
                        b.emit(Ev::Notice("Not moved to another account: the agent is working.".into()));
                    } else if next != super::account_id("claude", opts.account.as_deref()) {
                        (b.limit, b.low) = (None, false);
                        b.wait.cancel(&b.events);
                        if let Err(e) = continue_on(&mut b, &mut proc, &mut opts, next, None, &rx, &me, &mut stale_exits, &mut held, &mut idle) {
                            let _ = b.events.send(Ev::Exited(e));
                            return;
                        }
                    }
                    continue;
                }
                // Out of usage: messages wait for the reset.
                let Some(cmd) = b.wait.intercept(cmd, &b.events) else { continue };
                let cmd = if proc.is_none() {
                    match b.on_cmd_sleeping(cmd, &mut opts) {
                        SleepCmd::Handled => continue,
                        SleepCmd::Shutdown => return,
                        SleepCmd::Wake(cmd) => cmd,
                    }
                } else {
                    idle.touch(std::time::Instant::now());
                    cmd
                };
                // The account is nearly out: the turn starts on the next one.
                if matches!(cmd, Cmd::Send(_)) && b.low && b.idle() && b.session.is_some() {
                    b.low = false;
                    if let Some(next) = super::next_account("claude", opts.account.as_deref(), None) {
                        let notice = super::switched_notice(opts.account.as_deref(), &next, None, "claude");
                        let moved = super::ran_out("claude", opts.account.as_deref(), &next);
                        if let Err(e) = switch_account(&mut b, &mut proc, &mut opts, moved, &rx, &me, &mut stale_exits, &mut held, &mut idle) {
                            let _ = b.events.send(Ev::Exited(format!("Claude Code didn't restart: {e}")));
                            return;
                        }
                        b.emit(Ev::Notice(notice));
                    } else {
                        // No other account: this one is only low, so it isn't out yet.
                        crate::accounts::clear_exhausted(&super::account_id("claude", opts.account.as_deref()));
                    }
                }
                if proc.is_none() {
                    if let Err(e) = wake_claude(&mut b, &mut proc, &mut opts, &me, &mut idle) {
                        let _ = b.events.send(Ev::Exited(format!("Claude Code didn't restart: {e}")));
                        return;
                    }
                }
                // A restart starts Claude Code with the session's current settings.
                match &cmd {
                    Cmd::SetModel(m) => opts.model = m.clone(),
                    Cmd::SetEffort(e) => opts.effort = e.clone(),
                    Cmd::SetUltracode(on) if *on != opts.ultracode => {
                        opts.ultracode = *on;
                        // `CLAUDE_CODE_WORKFLOWS` is read at startup, so
                        // toggling Ultracode respawns once idle (just like subagent model / Codex).
                        respawn = true;
                    }
                    Cmd::SetSubagent { model, .. } if *model != opts.sub_model => {
                        opts.sub_model = model.clone();
                        respawn = true;
                    }
                    // Claude Code reads its compaction window at startup.
                    Cmd::SetCompaction { compact, .. } if *compact != opts.compact_at => {
                        opts.compact_at = *compact;
                        respawn = true;
                    }
                    _ => {}
                }
                if !b.on_cmd(cmd, proc.as_mut().unwrap()) {
                    return;
                }
            }
        }
        if b.limit.is_some() && b.idle() {
            let (text, reset) = b.limit.take().unwrap();
            match super::next_account("claude", opts.account.as_deref(), reset).filter(|_| b.session.is_some()) {
                Some(next) => {
                    if let Err(e) = continue_on(&mut b, &mut proc, &mut opts, next, reset, &rx, &me, &mut stale_exits, &mut held, &mut idle) {
                        let _ = b.events.send(Ev::Exited(e));
                        return;
                    }
                }
                // No account left: wait for the reset and continue then.
                None if super::LimitWait::enabled() => b.wait.start(reset, &b.events),
                // Without the CLI's own message (a rate limit event), it has already reported the error.
                None if text.is_empty() => {}
                None => b.emit(Ev::Error(text)),
            }
        }
        // Another account has usage again: no need to wait out this one's limit.
        if b.wait.recheck(super::now_ms())
            && b.idle()
            && b.session.is_some()
            && let Some(next) = super::resume_account("claude", opts.account.as_deref())
        {
            b.wait.cancel(&b.events);
            if let Err(e) = continue_on(&mut b, &mut proc, &mut opts, next, None, &rx, &me, &mut stale_exits, &mut held, &mut idle) {
                let _ = b.events.send(Ev::Exited(e));
                return;
            }
        }
        // Not signed in: on to the next signed-in account, like running out of usage.
        if b.signed_out.is_some() && b.idle() {
            let text = b.signed_out.take().unwrap();
            match super::next_signed_in("claude", opts.account.as_deref()) {
                Some(next) => {
                    let notice = super::signed_out_notice(opts.account.as_deref(), &next, "claude");
                    // A first message that never got an answer goes again, on a new session;
                    // a session with turns continues.
                    let again = (!b.answered && opts.resume.is_none()).then(|| b.last_sent.clone()).flatten();
                    if again.is_some() {
                        b.session = None;
                    }
                    let moved = Ev::Account { id: next, from: None };
                    if let Err(e) = switch_account(&mut b, &mut proc, &mut opts, moved, &rx, &me, &mut stale_exits, &mut held, &mut idle) {
                        let _ = b.events.send(Ev::Exited(format!("Claude Code didn't restart: {e}")));
                        return;
                    }
                    b.emit(Ev::Notice(notice));
                    let msg = again.unwrap_or_else(|| crate::harness::event::UserMsg { text: super::SIGNED_IN_PROMPT.into(), ..Default::default() });
                    if !b.on_cmd(Cmd::Send(msg), proc.as_mut().unwrap()) {
                        return;
                    }
                }
                None => b.emit(Ev::Error(text)),
            }
        }
        if b.wait.due() {
            let msg = b.wait.resume(&b.events);
            let next = super::resume_account("claude", opts.account.as_deref()).filter(|_| b.idle() && b.session.is_some());
            if let Some(next) = next {
                let notice = format!("Continuing on \"{}\".", crate::accounts::label(&next));
                let moved = super::ran_out("claude", opts.account.as_deref(), &next);
                if let Err(e) = switch_account(&mut b, &mut proc, &mut opts, moved, &rx, &me, &mut stale_exits, &mut held, &mut idle) {
                    let _ = b.events.send(Ev::Exited(format!("Claude Code didn't restart: {e}")));
                    return;
                }
                b.emit(Ev::Notice(notice));
            }
            if proc.is_none() {
                if let Err(e) = wake_claude(&mut b, &mut proc, &mut opts, &me, &mut idle) {
                    let _ = b.events.send(Ev::Exited(format!("Claude Code didn't restart: {e}")));
                    return;
                }
            }
            if !b.on_cmd(Cmd::Send(msg), proc.as_mut().unwrap()) {
                return;
            }
        }
        let path = b.micro_compact_file();
        if path.is_some() || (respawn && b.idle() && proc.is_some()) {
            respawn = false;
            match micro_compact(&mut b, &mut proc, &mut opts, path.as_deref(), &rx, &me, &mut idle) {
                Ok((cmds, ended)) => {
                    stale_exits += usize::from(!ended);
                    held.extend(cmds);
                }
                Err(e) => {
                    let _ = b.events.send(Ev::Exited(format!("Claude Code didn't restart: {e}")));
                    return;
                }
            }
        }
        // The messages queued while out of usage go one at a time, each once the agent is done.
        if b.limit.is_none() && b.idle() {
            if let Some(msg) = b.wait.next(&b.events) {
                if proc.is_none() {
                    if let Err(e) = wake_claude(&mut b, &mut proc, &mut opts, &me, &mut idle) {
                        let _ = b.events.send(Ev::Exited(format!("Claude Code didn't restart: {e}")));
                        return;
                    }
                }
                if !b.on_cmd(Cmd::Send(msg), proc.as_mut().unwrap()) {
                    return;
                }
            }
        }
        if held.is_empty() {
            let now = std::time::Instant::now();
            idle.sync(proc.is_some(), b.can_sleep(proc.is_some(), respawn), now);
            if idle.due(now) && b.can_sleep(proc.is_some(), respawn) {
                if let Some(mut p) = proc.take() {
                    p.terminate();
                    let mut cmds = Vec::new();
                    let ended = super::drain_closed(&rx, &mut cmds);
                    stale_exits += usize::from(!ended);
                    held.extend(cmds);
                }
                idle.on_sleep();
            }
        }
    }
}

/// Moves off the current account, which is out of usage (until `reset`, if known), to `next`,
/// and asks Claude Code to carry on there.
#[allow(clippy::too_many_arguments)]
fn continue_on(
    b: &mut Bridge,
    proc: &mut Option<LineProcess>,
    opts: &mut Opts,
    next: String,
    reset: Option<i64>,
    rx: &Receiver<In>,
    me: &Sender<In>,
    stale_exits: &mut usize,
    held: &mut VecDeque<Cmd>,
    idle: &mut super::IdleSleep,
) -> Result<(), String> {
    let notice = super::switched_notice(opts.account.as_deref(), &next, reset, "claude");
    let moved = super::ran_out("claude", opts.account.as_deref(), &next);
    switch_account(b, proc, opts, moved, rx, me, stale_exits, held, idle).map_err(|e| format!("Claude Code didn't restart: {e}"))?;
    b.emit(Ev::Notice(notice));
    let msg = crate::harness::event::UserMsg { text: super::CONTINUE_PROMPT.into(), ..Default::default() };
    let sent = proc.as_mut().is_some_and(|p| b.on_cmd(Cmd::Send(msg), p));
    sent.then_some(()).ok_or_else(|| "Claude Code stopped while switching accounts".into())
}

/// Restarts Claude Code on the session signed in to another account (`moved`: an
/// [`Ev::Account`]).
#[allow(clippy::too_many_arguments)]
fn switch_account(
    b: &mut Bridge,
    proc: &mut Option<LineProcess>,
    opts: &mut Opts,
    moved: Ev,
    rx: &Receiver<In>,
    me: &Sender<In>,
    stale_exits: &mut usize,
    held: &mut VecDeque<Cmd>,
    idle: &mut super::IdleSleep,
) -> Result<(), String> {
    if let Ev::Account { id, .. } = &moved {
        opts.account = Some(id.clone());
        b.account = Some(id.clone());
    }
    b.rate_limits.clear();
    b.plans = plans_dir(opts.account.as_deref());
    let (cmds, ended) = micro_compact(b, proc, opts, None, rx, me, idle)?;
    *stale_exits += usize::from(!ended);
    b.emit(moved);
    held.extend(cmds);
    Ok(())
}

/// Restarts Claude Code on the session (with `path`, its session file, micro-compacted first:
/// old tool output trimmed) so it picks up the current settings. Returns the commands that came
/// meanwhile, and whether the old process's output ended (else its exit arrives later).
fn micro_compact(
    b: &mut Bridge,
    proc: &mut Option<LineProcess>,
    opts: &mut Opts,
    path: Option<&std::path::Path>,
    rx: &Receiver<In>,
    me: &Sender<In>,
    idle: &mut super::IdleSleep,
) -> Result<(Vec<Cmd>, bool), String> {
    let mut held = Vec::new();
    let ended = if let Some(mut p) = proc.take() {
        p.terminate();
        super::drain_closed(rx, &mut held)
    } else {
        true
    };
    let saved = path.map_or(0, |p| microcompact::trim_file(p, Format::Claude, 1, true).unwrap_or(0));
    prepare_resume_opts(b, opts);
    *proc = Some(spawn_claude(opts, me)?);
    b.live.mark_restarted();
    idle.on_wake();
    if saved > 0 {
        b.live.usage.context = b.live.usage.context.saturating_sub(saved as u64 / 4);
        b.emit(Ev::Usage(b.live.usage.clone()));
        b.emit(Ev::Notice(format!("Micro-compacted: trimmed {} KB of old tool output.", saved / 1024)));
    }
    Ok((held, ended))
}

impl Bridge {
    fn set_model(&mut self, model: &str) {
        if self.model == model {
            return;
        }
        self.model = model.to_string();
        self.live.usage.window = context_window(model);
        self.emit(Ev::Model(model.to_string()));
        self.emit(Ev::Usage(self.live.usage.clone()));
    }

    /// Sends the running turn's usage on top of the session's finished turns.
    fn emit_live(&mut self) {
        let l = &mut self.live;
        let turn = l.turn.now();
        l.usage.input = l.input + l.turn_input;
        l.usage.cached = l.cached + l.turn_cached;
        l.usage.cache_write = Some(l.cache_write + l.turn_write);
        l.usage.output = l.output + turn;
        l.usage.turn = turn;
        l.usage.turn_streamed = l.turn.streamed_total();
        l.usage.turn_active_ms = l.turn.active_ms();
        l.usage.turn_input = l.turn_input;
        l.usage.turn_cached = l.turn_cached;
        if l.usage.window == 0 {
            l.usage.window = 200_000;
        }
        let u = l.usage.clone();
        self.emit(Ev::Usage(u));
    }

    /// A message of the subagent started by the call `parent`: what it said, the tools it called
    /// and what they returned. Its prompt comes with its task instead.
    fn subagent_line(&mut self, parent: &str, v: &Value) {
        let Some(task) = v["agent_id"].as_str().map(str::to_string).or_else(|| self.agent_calls.get(parent).cloned()) else { return };
        let message = &v["message"];
        let message_id = message["id"].as_str().or_else(|| v["uuid"].as_str()).unwrap_or("").to_string();
        let mut events = Vec::new();
        for (i, block) in message["content"].as_array().into_iter().flatten().enumerate() {
            let id = format!("{message_id}-{i}");
            match (v["type"].as_str(), block["type"].as_str()) {
                (Some("assistant"), Some("text")) => events.push(Ev::Text { id, text: block["text"].as_str().unwrap_or("").to_string() }),
                (Some("assistant"), Some("thinking")) => {
                    let text = block["thinking"].as_str().unwrap_or("").to_string();
                    if !text.is_empty() {
                        events.push(Ev::ReasoningDelta { id: id.clone(), text });
                        events.push(Ev::ReasoningEnd { id });
                    }
                }
                (Some("assistant"), Some("tool_use")) => {
                    let call = block["id"].as_str().unwrap_or("").to_string();
                    let name = block["name"].as_str().unwrap_or("tool");
                    self.sub_calls.insert(call.clone(), task.clone());
                    events.push(Ev::ToolStart { id: call, name: name.into(), title: title(name, &block["input"]), input: block["input"].clone() });
                }
                (Some("user"), Some("tool_result")) => events.push(Ev::ToolEnd {
                    id: block["tool_use_id"].as_str().unwrap_or("").to_string(),
                    ok: !block["is_error"].as_bool().unwrap_or(false),
                    output: content_text(&block["content"]),
                    diff: None,
                }),
                _ => {}
            }
        }
        for ev in events {
            self.emit(Ev::Sub { task: task.clone(), ev: Box::new(ev) });
        }
    }

    fn emit(&self, ev: Ev) {
        let _ = self.events.send(ev);
    }

    fn task(&mut self, mut t: TaskEv) {
        if let Some(name) = t.tool_id.as_ref().filter(|_| t.agent.is_none()).and_then(|id| self.shell_names.get(id)) {
            t.title = Some(name.clone());
        }
        if let Some(call) = &t.tool_id {
            // Messages name the call that started their subagent; a nested one's call was made
            // by the subagent that is its parent.
            if t.agent.is_some() {
                self.agent_calls.insert(call.clone(), t.id.clone());
            }
            t.parent = t.parent.take().or_else(|| self.sub_calls.get(call).cloned());
        }
        match t.status.as_deref() {
            Some("running") => {
                self.running.insert(t.id.clone());
            }
            Some(_) => {
                self.running.remove(&t.id);
            }
            None => {}
        }
        self.emit(Ev::Task(t));
    }

    /// The session file, when it's time to micro-compact: the context is past `trim_at`, the
    /// session is idle with nothing a restart would cut short, and trimming saves enough.
    fn micro_compact_file(&mut self) -> Option<std::path::PathBuf> {
        if !std::mem::take(&mut self.settled) || !self.idle() || !microcompact::due(&self.live.usage, self.trim_at, self.compact_at) {
            return None;
        }
        let path = microcompact::claude_transcript(self.session.as_deref()?)?;
        (microcompact::trim_file(&path, Format::Claude, microcompact::MIN_SAVING, false).ok()? > 0).then_some(path)
    }

    /// Nothing a restart would cut short: no turn, approval, undo or subagent running.
    fn idle(&self) -> bool {
        !self.busy && self.pending.is_empty() && self.undoing.is_none() && self.running.is_empty()
    }

    /// Whether the child process can be put to sleep while idle and resumed later.
    fn can_sleep(&self, has_proc: bool, respawn: bool) -> bool {
        has_proc
            && self.idle()
            && self.session.is_some()
            && self.limit.is_none()
            && self.signed_out.is_none()
            && !self.wait.waiting()
            && !self.scheduled
            && !respawn
    }

    /// Handles commands that arrive while `proc` is asleep, updating state/opts without waking
    /// unless the command needs a live Claude Code process.
    fn on_cmd_sleeping(&mut self, cmd: Cmd, opts: &mut Opts) -> SleepCmd {
        match cmd {
            Cmd::SetModel(m) => {
                opts.model = m.clone();
                self.set_model(&m);
                SleepCmd::Handled
            }
            Cmd::SetEffort(e) => {
                opts.effort = e;
                SleepCmd::Handled
            }
            Cmd::SetMode(mode) => {
                self.mode = mode;
                opts.mode = mode;
                crate::harness::bg::set_mode(&self.bg_owner, mode);
                SleepCmd::Handled
            }
            // The next start reads them itself.
            Cmd::SetTurnRules(_) => SleepCmd::Handled,
            Cmd::SetUltracode(on) => {
                self.ultracode = on;
                opts.ultracode = on;
                SleepCmd::Handled
            }
            Cmd::SetSubagent { model, effort } => {
                opts.sub_model = model;
                opts.sub_effort = effort;
                SleepCmd::Handled
            }
            Cmd::SetCompaction { trim, compact } => {
                self.trim_at = trim;
                self.compact_at = compact;
                SleepCmd::Handled
            }
            Cmd::Interrupt | Cmd::Approve(_, _) | Cmd::Answer(_, _) => SleepCmd::Handled,
            Cmd::StopTask(id) => {
                let _ = crate::harness::bg::stop(&id);
                SleepCmd::Handled
            }
            // Only Claude Code and Codex have accounts to move between.
            Cmd::Failover(_) => SleepCmd::Handled,
            Cmd::Shutdown => SleepCmd::Shutdown,
            cmd @ (Cmd::Send(_) | Cmd::Steer(_) | Cmd::Compact | Cmd::Undo { .. }) => SleepCmd::Wake(cmd),
        }
    }

    fn control(&mut self, proc: &mut LineProcess, request: Value) {
        self.seq += 1;
        let _ = proc.write(&json!({ "type": "control_request", "request_id": format!("w{}", self.seq), "request": request }));
    }

    fn on_cmd(&mut self, cmd: Cmd, proc: &mut LineProcess) -> bool {
        match cmd {
            Cmd::Send(msg) => {
                self.last_sent = Some(msg.clone());
                self.busy = true;
                self.emit(Ev::TurnStart);
                self.live.turn.request_started(std::time::Instant::now());
                let uuid = new_uuid();
                self.checkpoints.push(Checkpoint::new(uuid.clone()));
                let mut line = user_message(&msg);
                line["uuid"] = json!(uuid);
                if let Err(e) = proc.write(&line) {
                    self.emit(Ev::Error(format!("couldn't reach Claude Code: {e}")));
                }
            }
            // Claude Code takes a user message that arrives mid-turn into the running turn (at its
            // next step), so it's written as is: no new turn, no checkpoint of its own.
            Cmd::Steer(msg) if self.busy => {
                if let Err(e) = proc.write(&user_message(&msg)) {
                    self.emit(Ev::Error(format!("couldn't reach Claude Code: {e}")));
                }
            }
            Cmd::Steer(msg) => return self.on_cmd(Cmd::Send(msg), proc),
            Cmd::Interrupt => self.control(proc, json!({ "subtype": "interrupt" })),
            Cmd::Approve(id, decision) => {
                let Some((input, suggestions)) = self.pending.remove(&id) else { return true };
                let response = match decision {
                    Decision::Allow => json!({ "behavior": "allow", "updatedInput": input }),
                    Decision::Always => json!({ "behavior": "allow", "updatedInput": input, "updatedPermissions": suggestions }),
                    Decision::Deny => json!({ "behavior": "deny", "message": "The user declined this. Ask them how to proceed." }),
                };
                let _ = proc.write(&json!({
                    "type": "control_response",
                    "response": { "subtype": "success", "request_id": id, "response": response },
                }));
            }
            Cmd::Answer(id, answers) => {
                let Some((input, _)) = self.pending.remove(&id) else { return true };
                let input = answered(input, answers);
                let _ = proc.write(&json!({
                    "type": "control_response",
                    "response": { "subtype": "success", "request_id": id, "response": { "behavior": "allow", "updatedInput": input } },
                }));
            }
            Cmd::SetModel(model) => {
                self.set_model(&model);
                self.control(proc, json!({ "subtype": "set_model", "model": model }));
            }
            Cmd::SetMode(mode) => {
                self.mode = mode;
                crate::harness::bg::set_mode(&self.bg_owner, mode);
                self.control(proc, json!({ "subtype": "set_permission_mode", "mode": permission_mode(mode) }));
            }
            // Live: Claude Code applies `effortLevel` from flag settings to the running session (as
            // its own /effort does); null goes back to the model's default. Changing `effortLevel`
            // alone clears `ultracode` inside Claude Code, so preserve it when Ultracode is on.
            Cmd::SetEffort(e) => {
                let level = e.map(|e| if e == "minimal" { "low".to_string() } else { e });
                let settings = if self.ultracode {
                    json!({ "effortLevel": level, "enableWorkflows": true, "disableWorkflows": false, "ultracode": true })
                } else {
                    json!({ "effortLevel": level })
                };
                self.control(proc, json!({ "subtype": "apply_flag_settings", "settings": settings }));
            }
            Cmd::SetUltracode(on) => {
                self.ultracode = on;
                self.control(proc, json!({ "subtype": "apply_flag_settings", "settings": ultracode_settings(on) }));
            }
            Cmd::SetTurnRules(rules) => self.control(proc, json!({ "subtype": "apply_flag_settings", "settings": rules_settings(rules.as_ref()) })),
            // Applied by `run`, which restarts Claude Code with it.
            Cmd::SetSubagent { .. } => {}
            Cmd::Compact => {
                self.busy = true;
                self.emit(Ev::TurnStart);
                self.live.turn.request_started(std::time::Instant::now());
                let _ = proc.write(&user_message(&UserMsg { text: "/compact".into(), images: Vec::new(), skill: None }));
            }
            Cmd::SetCompaction { trim, compact } => {
                self.trim_at = trim;
                self.compact_at = compact;
            }
            Cmd::Undo { files } => {
                if self.busy || self.undoing.is_some() {
                    self.emit(Ev::Undone(Err("Wait for the turn to finish (or press Esc) before /undo.".into())));
                } else if let Some(cp) = self.checkpoints.last() {
                    let (uuid, native) = (cp.uuid.clone(), files && cp.edited);
                    // With edits of Claude Code's own too, the batch ones follow in `on_rewind_files`.
                    self.undoing = Some(if files && !native { self.undo_batch_edits(&[]) } else { Vec::new() });
                    self.seq += 1;
                    // Files first (rewinding the conversation forgets the message's file snapshot).
                    let (id, request) = if native {
                        ("undofiles", json!({ "subtype": "rewind_files", "user_message_id": uuid }))
                    } else {
                        ("undoconv", rewind_conversation(&uuid))
                    };
                    let _ = proc.write(&json!({ "type": "control_request", "request_id": format!("{id}{}", self.seq), "request": request }));
                } else {
                    self.emit(Ev::Undone(Err("Nothing to undo.".into())));
                }
            }
            // Its `bg` tasks (through winfer's MCP server) run in winfer code, not in Claude Code.
            Cmd::StopTask(id) if crate::harness::bg::stop(&id) => {}
            Cmd::StopTask(id) => self.control(proc, json!({ "subtype": "stop_task", "task_id": id })),
            // Only Claude Code and Codex have accounts to move between.
            Cmd::Failover(_) => {}
            Cmd::Shutdown => return false,
        }
        true
    }

    fn on_line(&mut self, v: &Value) {
        // Subagent traffic is its own transcript, and progress on the Task call that started it.
        if let Some(parent) = v["parent_tool_use_id"].as_str() {
            self.subagent_line(parent, v);
            if v["type"] == "assistant" {
                for block in v["message"]["content"].as_array().into_iter().flatten() {
                    if block["type"] == "tool_use" {
                        let name = block["name"].as_str().unwrap_or("tool");
                        let chunk = format!("{} {}\n", name, title(name, &block["input"]));
                        self.emit(Ev::ToolOutput { id: parent.to_string(), chunk });
                    }
                }
            }
            return;
        }
        // Claude Code starts a turn on its own when a background task finishes (it reads the
        // task's notification and replies); show it as working like any other turn.
        if !self.busy && matches!(v["type"].as_str(), Some("assistant" | "stream_event")) {
            self.busy = true;
            self.emit(Ev::TurnStart);
        }
        match v["type"].as_str().unwrap_or("") {
            "system" => match v["subtype"].as_str() {
                Some("init") => {
                    if let Some(s) = v["session_id"].as_str() {
                        self.session = Some(s.to_string());
                        if let Ok(mut slot) = self.session_slot.lock() {
                            *slot = Some(s.to_string());
                        }
                        self.emit(Ev::Session(s.to_string()));
                    }
                    if let Some(m) = v["model"].as_str() {
                        self.set_model(m);
                    }
                    if let Some(skills) = init_skills(v) {
                        self.emit(Ev::Skills(skills));
                    }
                }
                // The summary follows as a user message.
                Some("compact_boundary") => {
                    let n = |k: &str| v["compact_metadata"][k].as_u64().filter(|n| *n > 0);
                    self.emit(Ev::Compaction(Compaction::Done(Compacted { before: n("pre_tokens"), after: None, kept: n("post_tokens"), ms: n("duration_ms") })));
                }
                // Claude Code changed its permission mode itself (an approved plan leaves plan mode).
                Some("status") => {
                    if v["status"] == "compacting" {
                        self.emit(Ev::Compaction(Compaction::Started));
                    }
                    if v["compact_result"] == "failed" {
                        let error = v["compact_error"].as_str().unwrap_or("Claude Code didn't say why.");
                        let error = error.strip_prefix("API Error: ").unwrap_or(error);
                        let stopped = error.contains("aborted") || error.contains("canceled");
                        self.emit(Ev::Compaction(Compaction::Failed((!stopped).then(|| error.to_string()))));
                    }
                    if let Some(m) = v["permissionMode"].as_str().and_then(mode_of) {
                        if permission_mode(m) != permission_mode(self.mode) {
                            self.mode = m;
                            crate::harness::bg::set_mode(&self.bg_owner, m);
                            self.emit(Ev::Mode(m));
                        }
                    }
                }
                Some("task_started" | "task_progress" | "task_updated" | "task_notification") => {
                    if let Some(t) = task_event(v) {
                        self.task(t);
                    }
                }
                _ => {}
            },
            "stream_event" => self.on_stream(&v["event"]),
            "assistant" => {
                let id = v["message"]["id"].as_str().unwrap_or("").to_string();
                for (i, block) in v["message"]["content"].as_array().into_iter().flatten().enumerate() {
                    match block["type"].as_str() {
                        Some("text") => {
                            let text = block["text"].as_str().unwrap_or("").to_string();
                            // The compaction says so itself.
                            if v["message"]["model"] == "<synthetic>" && text == "Compaction canceled." {
                                continue;
                            }
                            // The whole text replaces the streamed deltas of the same block. Claude
                            // Code sends one block per assistant event, so match by order.
                            let mut streamed: Vec<(&u64, &(String, String))> =
                                self.blocks.iter().filter(|(_, (k, kind))| kind == "text" && k.starts_with(&format!("{id}:")) && !self.finalized.contains(k)).collect();
                            streamed.sort_by_key(|(i, _)| **i);
                            let key = streamed.first().map(|(_, (k, _))| k.clone()).unwrap_or_else(|| format!("{id}:t{i}"));
                            self.finalized.insert(key.clone());
                            self.emit(Ev::Text { id: key, text });
                        }
                        Some("tool_use") => {
                            let tool_id = block["id"].as_str().unwrap_or("").to_string();
                            self.pending_streamed.remove(&tool_id);
                            let name = block["name"].as_str().unwrap_or("tool").to_string();
                            let input = block["input"].clone();
                            if name == "TodoWrite" {
                                if let Ok(todos) = serde_json::from_value::<Vec<Todo>>(input["todos"].clone()) {
                                    self.emit(Ev::Todos(todos));
                                }
                            }
                            if name == "TaskUpdate" && self.plan.update(&input) {
                                self.emit(Ev::Todos(self.plan.todos()));
                            }
                            if let Some(path) = self.plan_file_of(&name, &input) {
                                self.plan_file = Some(path);
                            }
                            if EDIT_TOOLS.contains(&name.as_str()) {
                                if let Some(cp) = self.checkpoints.last_mut() {
                                    cp.edited = true;
                                }
                            }
                            self.emit(Ev::ToolStart { id: tool_id.clone(), name: display_name(&name), title: title(&name, &input), input: input.clone() });
                            if let Some(d) = background_shell_name(&name, &input) {
                                self.shell_names.insert(tool_id.clone(), d);
                            }
                            self.calls.insert(tool_id, Call { name, input });
                        }
                        _ => {}
                    }
                }
            }
            "user" => {
                // Tool results went back: Claude Code asks the model again now.
                if !self.live.turn.generating() {
                    self.live.turn.request_started(std::time::Instant::now());
                }
                let said = content_text(&v["message"]["content"]);
                if let Some(summary) = compaction_summary(&said).filter(|_| v["isSynthetic"] == true) {
                    self.emit(Ev::Compaction(Compaction::Summary(summary.into())));
                }
                if let Some(t) = shell_notification(&said) {
                    self.task(t);
                }
                for block in v["message"]["content"].as_array().into_iter().flatten() {
                    if block["type"] != "tool_result" {
                        continue;
                    }
                    let id = block["tool_use_id"].as_str().unwrap_or("").to_string();
                    let ok = !block["is_error"].as_bool().unwrap_or(false);
                    let output = content_text(&block["content"]);
                    let call = self.calls.remove(&id);
                    if let Some(c) = call.as_ref().filter(|c| ok && c.name == "Bash") {
                        if let Some(t) = shell_receipt(&id, &c.input, &output) {
                            self.task(t);
                        }
                    }
                    if let Some(c) = call.as_ref().filter(|c| ok && c.name == "TaskCreate") {
                        if self.plan.created(&c.input, &output) {
                            self.emit(Ev::Todos(self.plan.todos()));
                        }
                    }
                    if ok && call.as_ref().is_some_and(|c| SCHEDULE_TOOLS.contains(&c.name.as_str())) {
                        self.scheduled = true;
                    }
                    let diff = call.filter(|_| ok).and_then(|c| {
                        let real = if c.name == edits::CLAUDE_NAME { edits::take_diff(&self.bg_owner, &c.input) } else { None };
                        real.or_else(|| edit_diff(&c.name, &c.input))
                    });
                    self.emit(Ev::ToolEnd { id, ok, output, diff });
                }
            }
            "rate_limit_event" => {
                let info = &v["rate_limit_info"];
                let reset = crate::usage::seconds_or_date(&info["resetsAt"])
                    .or_else(|| crate::usage::seconds_or_date(&info["resets_at"]));
                match info["status"].as_str() {
                    Some("rejected") => self.limit = Some((String::new(), reset)),
                    // A fraction, or a percentage in some versions.
                    _ => self.low = info["utilization"].as_f64().is_some_and(|u| 100.0 - if u <= 1.0 { u * 100.0 } else { u } <= super::LOW_LEFT),
                }
                if let Some(windows) = self.record_rate_limit(info) {
                    report_claude_windows(self.account.as_deref(), windows);
                }
            }
            "result" => {
                let usage = &v["usage"];
                let n = |k: &str| usage[k].as_u64().unwrap_or(0);
                let iterations_last = usage["iterations"].as_array().and_then(|i| i.last());
                let last = iterations_last.unwrap_or(usage);
                let ln = |k: &str| last[k].as_u64().unwrap_or(0);
                let window = v["modelUsage"]
                    .as_object()
                    // These are process-wide totals: old models and subagents can have
                    // different limits. Only the active model describes this context.
                    .and_then(|m| m.get(&self.model).or_else(|| {
                        if self.model.is_empty() && m.len() == 1 { m.values().next() } else { None }
                    }))
                    .and_then(|u| u["contextWindow"].as_u64())
                    .filter(|w| *w > 0)
                    .unwrap_or_else(|| if self.live.usage.window > 0 { self.live.usage.window } else { context_window(&self.model) });
                // `usage` is the main thread's in this turn, without its subagents. The process's
                // running totals (`modelUsage`, `total_cost_usd`) count them, so the turn is
                // what those grew by; the session's totals add up across turns and restarts.
                let l = &mut self.live;
                let main = Totals {
                    input: n("input_tokens") + n("cache_read_input_tokens") + n("cache_creation_input_tokens"),
                    cached: n("cache_read_input_tokens"),
                    cache_write: n("cache_creation_input_tokens"),
                    output: n("output_tokens"),
                    cost: 0.0,
                };
                let now = Totals::of(v);
                let since = Totals::since_last_result(v);
                let first = !std::mem::replace(&mut l.seen_result, true);
                let turn = if let Some(d) = since {
                    // Exact: no guessing whether a resumed process restored its totals.
                    l.maybe_restarted = false;
                    if first {
                        // A resumed transcript's earlier turns count towards the session as
                        // before, but not towards this turn.
                        let earlier = now.map_or_else(Totals::default, |t| t.minus(d));
                        l.input += earlier.input;
                        l.cached += earlier.cached;
                        l.cache_write += earlier.cache_write;
                        l.output += earlier.output;
                        l.cost += earlier.cost;
                    }
                    d
                } else if let Some(t) = now {
                    // Older Claude Code: the turn is what the process's running totals grew by.
                    // A resumed process continues from the totals its transcript saved when it
                    // has them, else starts from zero; going back means the latter (or `/clear`).
                    let restarted = std::mem::take(&mut l.maybe_restarted);
                    let p = l.process;
                    if t.cost < p.cost
                        || t.input < p.input
                        || t.output < p.output
                        || (restarted && (t.input < p.input + main.input || t.output < p.output + main.output))
                    {
                        l.restarted();
                    }
                    t.minus(l.process)
                } else {
                    // No token totals: the turn's own usage, and what the running cost grew by
                    // (a zero cost, as on a crash, says nothing).
                    let mut t = main;
                    if let Some(c) = v["total_cost_usd"].as_f64().filter(|c| *c > 0.0) {
                        if c < l.process.cost {
                            l.restarted();
                        }
                        t.cost = c - l.process.cost;
                        l.process.cost = c;
                    }
                    t
                };
                let process = now.unwrap_or(l.process);
                l.input += turn.input;
                l.cached += turn.cached;
                l.cache_write += turn.cache_write;
                l.output += turn.output;
                l.cost += turn.cost;
                let context = if iterations_last.is_some() || !l.streamed_context {
                    ln("input_tokens") + ln("cache_read_input_tokens") + ln("cache_creation_input_tokens") + ln("output_tokens")
                } else {
                    l.usage.context
                };
                let u = Usage {
                    context,
                    window,
                    input: l.input,
                    output: l.output,
                    cached: l.cached,
                    cache_write: Some(l.cache_write),
                    cost: (v["total_cost_usd"].is_number() || since.is_some()).then_some(l.cost),
                    turn: turn.output,
                    turn_input: turn.input,
                    turn_cached: turn.cached,
                    turn_streamed: l.turn.streamed_total(),
                    turn_active_ms: l.turn.active_ms(),
                };
                *l = Live {
                    usage: u.clone(),
                    input: l.input,
                    cached: l.cached,
                    cache_write: l.cache_write,
                    output: l.output,
                    process,
                    cost: l.cost,
                    seen_result: true,
                    // A result without running totals (a crash or startup error) doesn't settle it.
                    maybe_restarted: l.maybe_restarted,
                    ..Default::default()
                };
                self.emit(Ev::Usage(u));
                if v["is_error"].as_bool() == Some(true) && v["subtype"] != "error_during_execution" {
                    let text = v["result"].as_str().unwrap_or("Claude Code reported an error.");
                    // A usage limit is reported (or worked around) once the bridge picks the next account.
                    // A rejecting rate limit event already told us, whatever the wording.
                    let limit = super::usage_limit(text).or_else(|| self.limit.as_ref().map(|_| None));
                    match limit {
                        Some(reset) => self.limit = Some((text.to_string(), reset.or(self.limit.as_ref().and_then(|l| l.1)))),
                        // Reported (or worked around) once the bridge picks a signed-in account.
                        None if super::signed_out(text) => self.signed_out = Some(text.to_string()),
                        None => self.emit(Ev::Error(text.to_string())),
                    }
                } else if v["is_error"].as_bool() != Some(true) {
                    self.answered = true;
                }
                self.busy = false;
                self.settled = true;
                self.blocks.clear();
                self.streamed_tools.clear();
                for id in self.pending_streamed.drain() {
                    let _ = self.events.send(Ev::ToolEnd { id, ok: false, output: String::new(), diff: None });
                }
                self.finalized.clear();
                if let Some(session) = self.session.clone() {
                    screenshots::after_turn(self.account.clone(), session);
                }
                self.emit(Ev::TurnDone);
            }
            "control_response" => {
                let r = &v["response"];
                match r["request_id"].as_str() {
                    Some(id) if id.starts_with("undofiles") => self.on_rewind_files(r),
                    Some(id) if id.starts_with("undoconv") => self.on_rewind_conversation(r),
                    _ => {}
                }
            }
            "control_request" => {
                let req = &v["request"];
                let id = v["request_id"].as_str().unwrap_or("").to_string();
                if req["subtype"] == "can_use_tool" {
                    let name = req["tool_name"].as_str().unwrap_or("tool");
                    let input = req["input"].clone();
                    // winfer's `bg` only runs something new on start; reading, listing and
                    // stopping its tasks don't ask (like winfer code's own tools).
                    // `visualize`, `show_image` and `show_html` only draw what they're given in the chat.
                    let shows = name.starts_with("mcp__winfer") && crate::media::only_shows(name);
                    if shows || name.starts_with("mcp__winfer") && name.ends_with("__bg") && crate::harness::tools::risk("bg", &input) == crate::harness::tools::Risk::Read {
                        self.outbox.push(json!({ "type": "control_response", "response": { "subtype": "success", "request_id": id, "response": { "behavior": "allow", "updatedInput": input } } }));
                        return;
                    }
                    // Plan mode writes its plan file: never refused or asked about (Claude Code may
                    // ask when the plans folder is a symlink to the shared one).
                    if self.mode.plans() && self.plan_file_of(name, &input).is_some() {
                        self.outbox.push(json!({ "type": "control_response", "response": { "subtype": "success", "request_id": id, "response": { "behavior": "allow", "updatedInput": input } } }));
                        return;
                    }
                    // The batch edit follows the modes as Claude Code's own edits do.
                    if name == edits::CLAUDE_NAME {
                        let cwd = std::env::current_dir().unwrap_or_default();
                        let response = if self.mode.plans() {
                            Some(json!({ "behavior": "deny", "message": edits::PLAN_MODE }))
                        } else if self.mode == Mode::Yolo || self.mode == Mode::AutoEdit && edits::in_workspace(&cwd, &input) {
                            Some(json!({ "behavior": "allow", "updatedInput": input }))
                        } else {
                            None
                        };
                        if let Some(response) = response {
                            self.outbox.push(json!({ "type": "control_response", "response": { "subtype": "success", "request_id": id, "response": response } }));
                            return;
                        }
                    }
                    // Yolo-plan answers on its own: edits are refused, the rest runs. Handing
                    // over the plan and questions still go to the user.
                    if self.mode == Mode::YoloPlan && !matches!(name, "ExitPlanMode" | "AskUserQuestion") {
                        let response = if EDIT_TOOLS.contains(&name) {
                            json!({ "behavior": "deny", "message": "Plan mode is on: files can't be edited. Describe the change in the plan instead." })
                        } else {
                            json!({ "behavior": "allow", "updatedInput": input })
                        };
                        self.outbox.push(json!({ "type": "control_response", "response": { "subtype": "success", "request_id": id, "response": response } }));
                        return;
                    }
                    let detail = req["description"]
                        .as_str()
                        .or_else(|| req["decision_reason"].as_str())
                        .unwrap_or("")
                        .to_string();
                    self.pending.insert(id.clone(), (input.clone(), req["permission_suggestions"].clone()));
                    let plan_file = if name == "ExitPlanMode" { self.handed_plan(&input) } else { None };
                    // From the files themselves, so with their line numbers.
                    let planned = (name == edits::CLAUDE_NAME).then(|| crate::harness::tools::preview(&std::env::current_dir().unwrap_or_default(), "edit", &input)).flatten();
                    self.emit(Ev::Approval(Approval {
                        task: req["agent_id"].as_str().map(str::to_string),
                        id,
                        tool: display_name(name),
                        title: title(name, &input),
                        detail,
                        diff: planned.or_else(|| edit_diff(name, &input)),
                        questions: if name == "AskUserQuestion" { Question::parse_all(&input) } else { Vec::new() },
                        plan_file,
                        input: Some(input.clone()),
                    }));
                }
            }
            _ => {}
        }
    }

    /// Records a window from a `rate_limit_event` and returns the ordered window list once
    /// both primary windows (`session` and `week`) are known, so partial events never wipe
    /// out the other window in winfer's usage snapshot.
    fn record_rate_limit(&mut self, info: &Value) -> Option<Vec<crate::usage::Window>> {
        let win = crate::usage::claude_window_from_rate_limit(info)?;
        self.rate_limits.insert(win.kind.clone(), win);
        if !(self.rate_limits.contains_key("session") && self.rate_limits.contains_key("week")) {
            return None;
        }
        let mut windows: Vec<crate::usage::Window> = self.rate_limits.values().cloned().collect();
        windows.sort_by_key(|w| crate::usage::claude_window_order(&w.kind));
        Some(windows)
    }

    /// The plan file an edit tool call writes, if it writes one in the plans folder.
    fn plan_file_of(&self, name: &str, input: &Value) -> Option<String> {
        let plans = self.plans.as_ref()?;
        let path = input["file_path"].as_str().filter(|_| EDIT_TOOLS.contains(&name))?;
        in_plans(plans, path).then(|| path.to_string())
    }

    /// The plan ExitPlanMode hands over, as a file to show: the one Claude Code names, else the
    /// one the agent wrote, else its inline plan saved to a file of its own.
    fn handed_plan(&mut self, input: &Value) -> Option<String> {
        let named = input["planFilePath"].as_str().map(str::to_string).filter(|p| Path::new(p).is_file());
        if let Some(p) = named.or_else(|| self.plan_file.clone().filter(|p| Path::new(p).is_file())) {
            return Some(p);
        }
        let plan = input["plan"].as_str().map(str::trim).filter(|p| !p.is_empty())?;
        let dir = self.plans.clone()?;
        std::fs::create_dir_all(&dir).ok()?;
        let path = dir.join(format!("{}.md", self.session.as_deref().unwrap_or("plan")));
        std::fs::write(&path, format!("{plan}\n")).ok()?;
        let path = path.to_string_lossy().into_owned();
        self.plan_file = Some(path.clone());
        Some(path)
    }

    /// Takes back the last turn's batch edits, which Claude Code's checkpoints don't cover.
    /// Returns the files' names.
    fn undo_batch_edits(&self, rewound: &[PathBuf]) -> Vec<String> {
        let Some(cp) = self.checkpoints.last() else { return Vec::new() };
        let short = |paths: Vec<PathBuf>| -> Vec<String> { paths.iter().map(|p| crate::harness::tools::short_path(&p.to_string_lossy())).collect() };
        let undone = edits::undo(&self.bg_owner, cp.batch, rewound);
        if !undone.kept.is_empty() {
            self.emit(Ev::Notice(format!("Not reverted, changed again since: {}", short(undone.kept).join(", "))));
        }
        short(undone.restored)
    }

    /// Claude Code put back the turn's files; now drop the turn from the conversation.
    fn on_rewind_files(&mut self, r: &Value) {
        let res = &r["response"];
        let error = r["error"].as_str().or_else(|| res["error"].as_str());
        if r["subtype"] != "success" || res["canRewind"] == false || error.is_some() {
            self.undoing = None;
            let why = error.unwrap_or("Claude Code has no file checkpoint for that turn");
            self.emit(Ev::Undone(Err(format!("Couldn't revert the files: {why}"))));
            return;
        }
        let rewound: Vec<PathBuf> = res["filesChanged"].as_array().into_iter().flatten().filter_map(|f| f.as_str()).map(PathBuf::from).collect();
        let mut names: Vec<String> = rewound.iter().map(|p| crate::harness::tools::short_path(&p.to_string_lossy())).collect();
        names.extend(self.undo_batch_edits(&rewound));
        names.sort();
        names.dedup();
        self.undoing = Some(names);
        let Some(cp) = self.checkpoints.last() else { return };
        self.seq += 1;
        self.outbox.push(json!({ "type": "control_request", "request_id": format!("undoconv{}", self.seq), "request": rewind_conversation(&cp.uuid) }));
    }

    fn on_rewind_conversation(&mut self, r: &Value) {
        let files = self.undoing.take().unwrap_or_default();
        let res = &r["response"];
        if r["subtype"] == "success" && res["rewound"] == true {
            if let Some(cp) = self.checkpoints.pop() {
                edits::forget(&self.bg_owner, cp.batch);
            }
            self.emit(Ev::Undone(Ok(files)));
            return;
        }
        let why = r["error"].as_str().or_else(|| res["error"].as_str()).unwrap_or("Claude Code refused");
        let reverted = if files.is_empty() { String::new() } else { format!(" (its files were reverted: {})", files.join(", ")) };
        self.emit(Ev::Undone(Err(format!("Couldn't drop the turn from the conversation: {why}{reverted}"))));
    }

    fn on_stream(&mut self, e: &Value) {
        match e["type"].as_str().unwrap_or("") {
            "message_start" => {
                self.streamed_tools.clear();
                if let Some(model) = e["message"]["model"].as_str() {
                    self.set_model(model);
                }
                self.message = e["message"]["id"].as_str().unwrap_or("").to_string();
                let u = &e["message"]["usage"];
                let n = |k: &str| u[k].as_u64().unwrap_or(0);
                let input = n("input_tokens") + n("cache_read_input_tokens") + n("cache_creation_input_tokens");
                let l = &mut self.live;
                // Each message is one API request, sent with the turn or the last tool results. Its
                // start usually comes with its first token, but Claude Code sometimes holds a
                // whole message back and delivers it at once (TurnTokens::MAX_RATE catches that).
                l.turn.first_token(std::time::Instant::now());
                l.turn_input += input;
                l.turn_cached += n("cache_read_input_tokens");
                l.turn_write += n("cache_creation_input_tokens");
                l.msg = n("output_tokens");
                l.turn.exact(l.done + l.msg);
                if input > 0 || l.msg > 0 {
                    l.usage.context = input + l.msg;
                    l.streamed_context = true;
                }
                self.emit_live();
            }
            "message_delta" => {
                if let Some(out) = e["usage"]["output_tokens"].as_u64() {
                    let l = &mut self.live;
                    l.usage.context += out.saturating_sub(l.msg);
                    l.msg = out;
                    l.turn.exact(l.done + l.msg);
                    self.emit_live();
                }
            }
            "message_stop" => {
                let l = &mut self.live;
                l.turn.request_done(l.msg, std::time::Instant::now(), false);
                l.done = l.turn.now();
                l.msg = 0;
            }
            "content_block_start" => {
                let index = e["index"].as_u64().unwrap_or(0);
                let cb = &e["content_block"];
                let kind = cb["type"].as_str().unwrap_or("");
                self.blocks.insert(index, (format!("{}:{index}", self.message), kind.to_string()));
                if kind == "tool_use" {
                    let tool_id = cb["id"].as_str().unwrap_or("").to_string();
                    let raw_name = cb["name"].as_str().unwrap_or("tool").to_string();
                    if !tool_id.is_empty() {
                        let display = display_name(&raw_name);
                        let init_input = cb["input"].as_object().filter(|o| !o.is_empty()).map(|_| cb["input"].clone()).unwrap_or_else(|| json!({}));
                        let init_title = title(&raw_name, &init_input);
                        let init_desc = init_input["description"].as_str().unwrap_or("").to_string();
                        self.pending_streamed.insert(tool_id.clone());
                        self.emit(Ev::ToolStart { id: tool_id.clone(), name: display.clone(), title: init_title.clone(), input: init_input });
                        self.streamed_tools.insert(
                            index,
                            StreamedTool {
                                id: tool_id,
                                raw_name,
                                display,
                                last_title: init_title,
                                last_desc: init_desc,
                                parser: Default::default(),
                            },
                        );
                    }
                }
            }
            "content_block_delta" => {
                let index = e["index"].as_u64().unwrap_or(0);
                let Some((id, _)) = self.blocks.get(&index) else { return };
                let id = id.clone();
                let d = &e["delta"];
                if let Some(text) = ["text", "thinking", "partial_json"].iter().find_map(|k| d[k].as_str()) {
                    if self.live.turn.streamed(text) {
                        self.emit_live();
                    }
                }
                match d["type"].as_str() {
                    Some("text_delta") => self.emit(Ev::TextDelta { id, text: d["text"].as_str().unwrap_or("").into() }),
                    Some("thinking_delta") => self.emit(Ev::ReasoningDelta { id, text: d["thinking"].as_str().unwrap_or("").into() }),
                    Some("input_json_delta") => {
                        let chunk = d["partial_json"].as_str().unwrap_or("");
                        if let Some(st) = self.streamed_tools.get_mut(&index) {
                            if st.parser.feed(chunk) {
                                let partial = st.parser.value();
                                let next_title = title(&st.raw_name, &partial);
                                let next_desc = partial["description"].as_str().unwrap_or("").to_string();
                                if next_title != st.last_title || next_desc != st.last_desc {
                                    st.last_title = next_title.clone();
                                    st.last_desc = next_desc;
                                    let ev = Ev::ToolStart { id: st.id.clone(), name: st.display.clone(), title: next_title, input: partial };
                                    let _ = self.events.send(ev);
                                }
                            }
                        }
                    }
                    _ => {}
                }
            }
            "content_block_stop" => {
                let index = e["index"].as_u64().unwrap_or(0);
                self.streamed_tools.remove(&index);
                if let Some((id, kind)) = self.blocks.get(&index) {
                    if kind == "thinking" {
                        let id = id.clone();
                        self.emit(Ev::ReasoningEnd { id });
                    }
                }
            }
            _ => {}
        }
    }
}

/// Claude Code's `system` task events (task_started, task_progress, task_updated,
/// task_notification) as one update.
fn task_event(v: &Value) -> Option<TaskEv> {
    let id = v["task_id"].as_str().filter(|s| !s.is_empty())?.to_string();
    let s = |k: &Value| k.as_str().filter(|s| !s.is_empty()).map(str::to_string);
    let mut t = TaskEv {
        id,
        tool_id: s(&v["tool_use_id"]),
        title: s(&v["description"]).or_else(|| s(&v["workflow_name"])),
        agent: s(&v["subagent_type"]).or_else(|| (v["task_type"] == "local_workflow").then(|| "workflow".into())),
        output_file: s(&v["output_file"]),
        exit_code: v["exit_code"].as_i64().and_then(|n| i32::try_from(n).ok()),
        ..Default::default()
    };
    match v["subtype"].as_str() {
        Some("task_started") => {
            t.status = Some("running".into());
            t.prompt = s(&v["prompt"]).filter(|_| t.agent.is_some());
        }
        Some("task_progress") => {
            t.tools = v["usage"]["tool_uses"].as_u64();
            t.last = s(&v["last_tool_name"]);
        }
        Some("task_updated") => {
            t.status = s(&v["patch"]["status"]);
            t.title = t.title.or_else(|| s(&v["patch"]["description"]));
        }
        Some("task_notification") => {
            t.status = s(&v["status"]).or_else(|| Some("completed".into()));
            t.tools = v["usage"]["tool_uses"].as_u64();
        }
        _ => return None,
    }
    Some(t)
}

/// Older Claude Code releases only announce background shells in their Bash receipt.
fn shell_receipt(tool_id: &str, input: &Value, output: &str) -> Option<TaskEv> {
    let rest = output.strip_prefix("Command running in background with ID: ")?;
    let id = rest.split_once('.').map(|(id, _)| id)?.trim();
    if id.is_empty() || !id.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-') {
        return None;
    }
    let output_file = output.split_once("Output is being written to: ").map(|(_, path)| {
        path.split_once(". You ").map_or(path.trim_end_matches('.').trim(), |(path, _)| path).to_string()
    });
    Some(TaskEv {
        id: id.into(), tool_id: Some(tool_id.into()), title: Some(title("Bash", input)),
        description: input["description"].as_str().map(str::to_string).filter(|d| !d.trim().is_empty()),
        status: Some("running".into()), output_file, ..Default::default()
    })
}

fn shell_notification(text: &str) -> Option<TaskEv> {
    let text = text.strip_prefix("<task-notification>")?.split_once("</task-notification>")?.0;
    let tag = |name: &str| text.split_once(&format!("<{name}>"))?.1.split_once(&format!("</{name}>"))
        .map(|(value, _)| value.trim().to_string()).filter(|s| !s.is_empty());
    let summary = tag("summary").unwrap_or_default();
    let exit_code = summary.rsplit_once("(exit code ").and_then(|(_, code)| code.trim_end_matches(')').parse().ok());
    Some(TaskEv {
        id: tag("task-id")?, tool_id: tag("tool-use-id"), status: tag("status"),
        output_file: tag("output-file"), exit_code, ..Default::default()
    })
}

/// The skills a session loaded (`skills` in its init message), with descriptions from disk.
fn init_skills(v: &Value) -> Option<Vec<Skill>> {
    let names = v["skills"].as_array()?;
    let known = crate::harness::claude_skills::available();
    Some(
        names
            .iter()
            .filter_map(|n| n.as_str())
            .map(|name| Skill {
                name: name.to_string(),
                description: known.iter().find(|k| k.id == name || k.name == name).map(|k| k.description.clone()).unwrap_or_default(),
            })
            .collect(),
    )
}

fn user_message(msg: &UserMsg) -> Value {
    // Claude Code runs `/name args` typed into a turn as that skill.
    let text = match &msg.skill {
        Some(skill) => format!("/{skill} {}", msg.text).trim_end().to_string(),
        None => msg.text.clone(),
    };
    let mut content = vec![json!({ "type": "text", "text": text })];
    for path in &msg.images {
        if let Some((media, data)) = crate::harness::tools::image_base64(path) {
            content.push(json!({ "type": "image", "source": { "type": "base64", "media_type": media, "data": data } }));
        }
    }
    json!({ "type": "user", "message": { "role": "user", "content": content } })
}

/// A random v4 UUID, the format Claude Code expects for message ids.
fn new_uuid() -> String {
    let n = (rand::random::<u128>() & !(0xf << 76) & !(0x3 << 62)) | (0x4 << 76) | (0x2 << 62);
    let h = format!("{n:032x}");
    format!("{}-{}-{}-{}-{}", &h[..8], &h[8..12], &h[12..16], &h[16..20], &h[20..])
}

/// The summary in the message Claude Code continues a compacted conversation with, without what
/// it tells the model around it.
fn compaction_summary(text: &str) -> Option<&str> {
    let rest = text.strip_prefix("This session is being continued from a previous conversation")?;
    let body = rest.split_once("\nSummary:\n").or_else(|| rest.split_once("\n\n"))?.1;
    let end = body.find("\nIf you need specific details from before compaction").unwrap_or(body.len());
    Some(body[..end].trim()).filter(|s| !s.is_empty())
}

fn content_text(content: &Value) -> String {
    match content {
        Value::String(s) => s.clone(),
        Value::Array(parts) => parts
            .iter()
            .filter_map(|p| p["text"].as_str())
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

fn display_name(name: &str) -> String {
    match name.strip_prefix("mcp__") {
        Some(_) if name == edits::CLAUDE_NAME => "Edit".into(),
        Some(rest) => rest.replacen("__", " · ", 1),
        None => name.to_string(),
    }
}

/// A background Bash call's name: the `description` the agent gave it, else a short form of
/// its command (never the whole command line).
fn background_shell_name(name: &str, input: &Value) -> Option<String> {
    if name != "Bash" || input["run_in_background"].as_bool() != Some(true) {
        return None;
    }
    let d = input["description"].as_str().map(str::trim).filter(|d| !d.is_empty());
    Some(d.map_or_else(|| crate::harness::bg::short_command(input["command"].as_str().unwrap_or("")), str::to_string))
}

/// Extracts `name` from a Workflow script's `export const meta = { name: "...", ... }` header.
fn workflow_script_name(script: &str) -> Option<String> {
    let (_, after_meta) = script.split_once("meta")?;
    let (_, after_brace) = after_meta.split_once('{')?;
    let header = after_brace.split_once('}').map_or(after_brace, |(h, _)| h);
    let (_, after_key) = header.split_once("name")?;
    let rest = after_key.trim_start().strip_prefix(':')?.trim_start();
    let quote = rest.chars().next().filter(|c| matches!(*c, '"' | '\'' | '`'))?;
    let value = rest[quote.len_utf8()..].split(quote).next()?.trim();
    (!value.is_empty()).then(|| value.to_string())
}

/// A one-line summary of a tool call for its card.
pub fn title(name: &str, input: &Value) -> String {
    let s = |k: &str| input[k].as_str().unwrap_or("").to_string();
    let t = match name {
        "Bash" => background_shell_name(name, input).unwrap_or_else(|| s("command")),
        "Read" | "Write" | "Edit" | "MultiEdit" | "NotebookEdit" => crate::harness::tools::short_path(&s("file_path")),
        "Grep" => format!("{} {}", s("pattern"), s("path")),
        "Glob" => s("pattern"),
        "WebFetch" => s("url"),
        "WebSearch" => s("query"),
        "Task" | "Agent" => s("description"),
        "Workflow" | "RunWorkflow" => {
            let named = s("name");
            if !named.is_empty() {
                named
            } else {
                let path = s("scriptPath");
                if !path.is_empty() {
                    crate::harness::tools::short_path(&path)
                } else {
                    workflow_script_name(&s("script")).unwrap_or_else(|| "dynamic workflow".into())
                }
            }
        }
        "Skill" => format!("{} {}", s("skill"), s("args")).trim_end().to_string(),
        "TodoWrite" => "update todos".into(),
        n if n.starts_with("mcp__winfer") && n.ends_with("__bg") => crate::harness::tools::title("bg", input),
        edits::CLAUDE_NAME => crate::harness::tools::title("edit", input),
        "ExitPlanMode" => "approve the plan and start working".into(),
        "AskUserQuestion" => input["questions"][0]["question"].as_str().unwrap_or("").to_string(),
        "TaskCreate" => s("subject"),
        "TaskUpdate" => {
            let id = input["taskId"].as_str().map(str::to_string).or_else(|| input["taskId"].as_u64().map(|n| n.to_string())).unwrap_or_default();
            let what = if input["status"].is_string() { s("status").replace('_', " ") } else { "updated".into() };
            format!("#{id} {what}")
        }
        _ => input
            .as_object()
            .and_then(|o| o.values().find_map(|v| v.as_str().map(str::to_string)))
            .unwrap_or_default(),
    };
    t.lines().next().unwrap_or("").to_string()
}

/// The diff an edit tool makes, from its input.
fn edit_diff(name: &str, input: &Value) -> Option<String> {
    if name == edits::CLAUDE_NAME {
        return crate::harness::tools::edit_snippets(input);
    }
    let path = input["file_path"].as_str()?;
    let short = crate::harness::tools::short_path(path);
    match name {
        "Edit" => Some(diff::unified(&short, input["old_string"].as_str()?, input["new_string"].as_str()?)),
        "MultiEdit" => {
            let mut out = String::new();
            for e in input["edits"].as_array()? {
                out.push_str(&diff::unified(&short, e["old_string"].as_str()?, e["new_string"].as_str()?));
            }
            Some(out)
        }
        "Write" => {
            let old = std::fs::read_to_string(path).unwrap_or_default();
            Some(diff::unified(&short, &old, input["content"].as_str()?))
        }
        _ => None,
    }
}

/// Forwards live Claude rate-limit windows to winfer's hook server (`usage://report`) when
/// running on the default Claude account inside a winfer pane.
fn report_claude_windows(account: Option<&str>, windows: Vec<crate::usage::Window>) {
    if cfg!(test) || windows.is_empty() {
        return;
    }
    if account.is_some_and(|a| a != crate::accounts::default_id("claude")) {
        return;
    }
    let var = |k: &str| std::env::var(k).unwrap_or_default();
    let (addr, token, pane) = (var("WINFER_HOOK"), var("WINFER_TOKEN"), var("WINFER_PANE_ID"));
    if addr.is_empty() || pane.is_empty() {
        return;
    }
    let body = json!({ "windows": windows }).to_string();
    static QUEUE: std::sync::OnceLock<std::sync::Mutex<std::sync::mpsc::Sender<String>>> = std::sync::OnceLock::new();
    let queue = QUEUE.get_or_init(|| {
        let (tx, rx) = std::sync::mpsc::channel::<String>();
        std::thread::spawn(move || {
            for body in rx {
                crate::hooks::send_hook(&addr, &token, &pane, "claude", "usage", body);
            }
        });
        std::sync::Mutex::new(tx)
    });
    if let Ok(tx) = queue.lock() {
        let _ = tx.send(body);
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn catalog_details_name_the_task_tiers() {
        let details: Vec<String> = catalog().into_iter().map(|m| format!("{} {}", m.spec, m.detail)).collect();
        assert_eq!(details, [
            "claude/fable Claude Code · not used for tasks",
            "claude/opus Claude Code · big/large tasks",
            "claude/sonnet Claude Code · medium–big tasks",
            "claude/haiku Claude Code · fast · small tasks",
        ]);
    }

    #[test]
    fn skill_cards_show_the_skill_name() {
        use serde_json::json;
        assert_eq!(super::title("Skill", &json!({ "args": "ultra", "skill": "caveman" })), "caveman ultra");
        assert_eq!(super::title("Skill", &json!({ "skill": "graphify" })), "graphify");
    }

    use super::*;
    use std::sync::mpsc::channel;

    pub(super) fn bridge() -> (Bridge, std::sync::mpsc::Receiver<Ev>) {
        let (tx, rx) = channel();
        let b = Bridge {
            model: String::new(),
            events: tx,
            calls: HashMap::new(),
            shell_names: HashMap::new(),
            agent_calls: HashMap::new(),
            sub_calls: HashMap::new(),
            pending: HashMap::new(),
            blocks: HashMap::new(),
            streamed_tools: HashMap::new(),
            pending_streamed: Default::default(),
            finalized: Default::default(),
            message: String::new(),
            live: Live::default(),
            busy: true,
            seq: 0,
            checkpoints: Vec::new(),
            undoing: None,
            outbox: Vec::new(),
            session_slot: Default::default(),
            plan: Plan::default(),
            mode: Mode::Ask,
            bg_owner: String::new(),
            session: None,
            trim_at: 0,
            compact_at: 0,
            running: Default::default(),
            settled: false, limit: None, low: false, signed_out: None, last_sent: None, answered: false, wait: Default::default(),
            plans: None, plan_file: None, ultracode: false, scheduled: false,
            account: None, rate_limits: HashMap::new(),
        };
        (b, rx)
    }

    #[test]
    fn a_subagent_model_sets_claudes_default_and_the_orchestration_prompt() {
        let mut opts = Opts {
            cwd: std::env::temp_dir(),
            model: String::new(),
            effort: None,
            ultracode: false,
            mode: Mode::Ask,
            resume: None,
            system: None,
            mcp: Default::default(),
            allowed_commands: Vec::new(),
            trim_at: 60,
            compact_at: 85,
            bg_owner: String::new(),
            sub_model: None,
            sub_effort: None,
            account: None,
        };
        assert!(!env(&opts).iter().any(|(k, _)| k == "CLAUDE_CODE_SUBAGENT_MODEL"));
        assert!(!args(&opts).contains(&"--append-system-prompt".to_string()));
        opts.sub_model = Some("haiku".into());
        assert!(env(&opts).contains(&("CLAUDE_CODE_SUBAGENT_MODEL".into(), "haiku".into())));
        assert!(args(&opts).windows(2).any(|w| w[0] == "--append-system-prompt" && w[1] == super::super::ORCHESTRATE_PROMPT));
    }

    #[test]
    fn claude_code_compacts_at_winfers_percent() {
        let window = |compact_at| {
            let env = env(&Opts { compact_at, ..super::sleep_tests::test_opts() });
            env.into_iter().find(|(k, _)| k == "CLAUDE_CODE_AUTO_COMPACT_WINDOW").unwrap().1
        };
        // 33k above the threshold: 60% compacts at 600k.
        assert_eq!(window(60), "633000");
        assert_eq!(window(20), "233000");
        // Off, or beyond what the model's limit leaves: at the limit.
        assert_eq!(window(0), "1000000");
        assert_eq!(window(99), "1000000");
        // Never below what Claude Code accepts.
        assert_eq!(window(1), "100000");
    }

    #[test]
    fn lean_settings_leave_the_users_own_skill_overrides_alone() {
        let dir = std::env::temp_dir().join(format!("winfer-lean-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let settings = lean_settings(Some(&dir));
        assert_eq!(settings["deniedMcpServers"], json!([{ "serverName": "claude.ai Claude Docs" }]));
        assert_eq!(settings["skillOverrides"].as_object().unwrap().len(), QUIET_SKILLS.len());
        std::fs::write(dir.join("settings.json"), r#"{"skillOverrides":{"design-sync":"on"}}"#).unwrap();
        let settings = lean_settings(Some(&dir));
        assert!(settings["skillOverrides"].get("design-sync").is_none());
        assert_eq!(settings["skillOverrides"]["eval-builder"], "user-invocable-only");
        let _ = std::fs::remove_dir_all(&dir);

        let args = args(&super::sleep_tests::test_opts());
        assert!(args.contains(&HIDDEN_TOOLS.to_string()));
        assert_eq!(args.iter().filter(|a| *a == "--settings").count(), 1);
    }

    #[test]
    fn artifacts_are_off_unless_the_user_set_them() {
        let (key, value) = crate::env::CLAUDE_NO_ARTIFACTS;
        let ours = env(&super::sleep_tests::test_opts()).into_iter().find(|(k, _)| k == key).map(|(_, v)| v);
        // This test may itself run where the variable is set (a winfer pane).
        assert_eq!(ours.as_deref(), crate::env::env_var(key).is_none().then_some(value));
    }

    #[test]
    fn entrypoint_defaults_to_winfer_and_host_value_wins() {
        use crate::env::{CLAUDE_ENTRYPOINT, claude_entrypoint_from};
        assert_eq!(claude_entrypoint_from(None), (CLAUDE_ENTRYPOINT, "winfer".to_string()));
        assert_eq!(claude_entrypoint_from(Some(String::new())), (CLAUDE_ENTRYPOINT, "winfer".to_string()));
        assert_eq!(claude_entrypoint_from(Some("my-label".into())), (CLAUDE_ENTRYPOINT, "my-label".to_string()));

        // env(&opts) carries exactly one, last, and it is the host's value when set (this test
        // may itself run under a Claude Code that sets one), else "winfer".
        let opts = Opts { ultracode: true, sub_model: Some("haiku".into()), ..super::sleep_tests::test_opts() };
        let env = env(&opts);
        let expected = crate::env::env_var(CLAUDE_ENTRYPOINT).unwrap_or_else(|| "winfer".into());
        assert_eq!(env.iter().filter(|(k, _)| k == CLAUDE_ENTRYPOINT).count(), 1);
        assert_eq!(env.last(), Some(&(CLAUDE_ENTRYPOINT.to_string(), expected)));
    }

    #[test]
    fn set_ultracode_enables_workflows_and_survives_effort_changes() {
        let (mut b, _rx) = bridge();
        let (me, lines) = channel();
        let mut proc = LineProcess::spawn("cat", &[], &[], &std::env::temp_dir(), me).unwrap();
        assert!(b.on_cmd(Cmd::SetUltracode(true), &mut proc));
        assert!(b.ultracode);
        assert!(b.on_cmd(Cmd::SetEffort(Some("xhigh".into())), &mut proc));
        assert!(b.on_cmd(Cmd::SetUltracode(false), &mut proc));
        assert!(!b.ultracode);
        assert!(b.on_cmd(Cmd::SetEffort(Some("high".into())), &mut proc));
        let mut sent = Vec::new();
        while sent.len() < 4 {
            match lines.recv_timeout(std::time::Duration::from_secs(2)) {
                Ok(In::Line(l)) => if let Ok(v) = serde_json::from_str::<Value>(&l) { sent.push(v); }
                _ => break,
            }
        }
        drop(proc);
        assert_eq!(sent.len(), 4);
        assert_eq!(sent[0]["request"]["subtype"], "apply_flag_settings");
        assert_eq!(sent[0]["request"]["settings"], json!({ "enableWorkflows": true, "disableWorkflows": false, "ultracode": true }));
        assert_eq!(sent[1]["request"]["settings"], json!({ "effortLevel": "xhigh", "enableWorkflows": true, "disableWorkflows": false, "ultracode": true }));
        assert_eq!(sent[2]["request"]["settings"], json!({ "ultracode": false }));
        assert_eq!(sent[3]["request"]["settings"], json!({ "effortLevel": "high" }));
    }

    #[test]
    fn ultracode_adds_workflow_tools_and_env_only_when_enabled() {
        let mut opts = Opts {
            cwd: std::env::temp_dir(),
            model: String::new(),
            effort: None,
            ultracode: false,
            mode: Mode::Ask,
            resume: None,
            system: None,
            mcp: Default::default(),
            allowed_commands: Vec::new(),
            trim_at: 60,
            compact_at: 85,
            bg_owner: String::new(),
            sub_model: None,
            sub_effort: None,
            account: None,
        };
        assert!(!env(&opts).iter().any(|(k, _)| k == "CLAUDE_CODE_WORKFLOWS"));
        opts.ultracode = true;
        assert!(env(&opts).contains(&("CLAUDE_CODE_WORKFLOWS".into(), "1".into())));
    }

    #[test]
    fn workflow_tool_titles_and_task_events_show_workflow_names() {
        assert_eq!(title("Workflow", &json!({ "name": "review-pr" })), "review-pr");
        assert!(title("Workflow", &json!({ "scriptPath": "/tmp/sessions/wf_1.js" })).ends_with("wf_1.js"));
        assert_eq!(
            title("Workflow", &json!({ "script": "export const meta = {\n  name: \"audit-auth\",\n  description: \"Audit\"\n};\n" })),
            "audit-auth",
        );
        assert_eq!(title("Workflow", &json!({ "script": "run()" })), "dynamic workflow");
        let wf = json!({ "type": "system", "subtype": "task_started", "task_id": "w1", "task_type": "local_workflow", "workflow_name": "audit-auth" });
        let t = task_event(&wf).unwrap();
        assert_eq!((t.id.as_str(), t.title.as_deref(), t.agent.as_deref(), t.status.as_deref()), ("w1", Some("audit-auth"), Some("workflow"), Some("running")));
    }

    #[test]
    fn the_session_runs_claude_codes_own_setup_with_winfers_mcp_server() {
        let mut opts = Opts {
            cwd: std::env::temp_dir(),
            model: String::new(),
            effort: None,
            ultracode: false,
            mode: Mode::Ask,
            resume: None,
            system: None,
            mcp: Default::default(),
            allowed_commands: Vec::new(),
            trim_at: 60,
            compact_at: 85,
            bg_owner: String::new(),
            sub_model: None,
            sub_effort: None,
            account: None,
        };
        // winfer's MCP server (computer_screenshot's pictures come through it) reaches Claude Code.
        opts.mcp.insert("winfer".into(), json!({ "command": "/app/winfer", "args": ["mcp-stdio"] }));
        opts.mcp.insert("theirs".into(), json!({ "command": "npx", "args": ["some-server"] }));
        let cfg = args(&opts);
        let at = cfg.iter().position(|a| a == "--mcp-config").unwrap();
        let servers = serde_json::from_str::<Value>(&cfg[at + 1]).unwrap()["mcpServers"].clone();
        assert_eq!(servers["winfer"]["args"], json!(["mcp-stdio"]));
        // winfer's marks its core tools; the user's own servers are left as they are.
        assert_eq!(servers["winfer"]["env"], json!({ crate::mcp::ON_DEMAND_ENV: "1" }));
        assert!(servers["theirs"].get("env").is_none());
        // Only what `lean_settings` and `HIDDEN_TOOLS` name is trimmed, not its tools, prompt or MCP servers.
        for flag in ["--tools", "--system-prompt", "--setting-sources", "--strict-mcp-config", "--disable-slash-commands", "--add-dir"] {
            assert!(!cfg.iter().any(|a| a == flag), "{flag}");
        }
    }

    #[test]
    fn a_subagents_messages_become_its_own_transcript_with_nesting_and_asks() {
        let (mut b, rx) = bridge();
        b.on_line(&json!({ "type": "system", "subtype": "task_started", "task_id": "a1", "tool_use_id": "toolu_outer", "description": "Touch a file", "subagent_type": "general-purpose", "prompt": "Make it" }));
        let line = |kind: &str, content: Value| json!({ "type": kind, "parent_tool_use_id": "toolu_outer", "agent_id": "a1", "uuid": "u", "message": { "id": "m1", "content": content } });
        b.on_line(&line("assistant", json!([{ "type": "text", "text": "On it." }])));
        b.on_line(&line("assistant", json!([{ "type": "tool_use", "id": "toolu_inner", "name": "Agent", "input": { "description": "Deeper" } }])));
        b.on_line(&line("user", json!([{ "type": "tool_result", "tool_use_id": "toolu_inner", "content": "ok" }])));
        b.on_line(&json!({ "type": "system", "subtype": "task_started", "task_id": "a2", "tool_use_id": "toolu_inner", "description": "Deeper", "subagent_type": "Explore" }));
        b.on_line(&json!({ "type": "control_request", "request_id": "r1", "request": { "subtype": "can_use_tool", "tool_name": "Bash", "input": { "command": "touch x" }, "agent_id": "a1" } }));
        let events: Vec<Ev> = rx.try_iter().collect();
        let subs: Vec<&Ev> = events.iter().filter_map(|e| if let Ev::Sub { task, ev } = e { (task == "a1").then_some(&**ev) } else { None }).collect();
        assert!(matches!(subs[0], Ev::Text { text, .. } if text == "On it."));
        assert!(matches!(subs[1], Ev::ToolStart { id, name, .. } if id == "toolu_inner" && name == "Agent"));
        assert!(matches!(subs[2], Ev::ToolEnd { ok: true, output, .. } if output == "ok"));
        // None of it lands in the main transcript.
        assert!(!events.iter().any(|e| matches!(e, Ev::Text { .. } | Ev::ToolStart { .. })));
        let started = |id: &str| events.iter().find_map(|e| match e { Ev::Task(t) if t.id == id => Some(t.clone()), _ => None }).unwrap();
        assert_eq!((started("a1").prompt.as_deref(), started("a1").parent), (Some("Make it"), None));
        assert_eq!(started("a2").parent.as_deref(), Some("a1"));
        assert!(events.iter().any(|e| matches!(e, Ev::Approval(a) if a.task.as_deref() == Some("a1"))));
    }

    #[test]
    fn asks_the_users_questions_and_hands_back_their_answers() {
        let (mut b, rx) = bridge();
        let input = json!({ "questions": [
            { "header": "Lib", "question": "Which library?", "multiSelect": false, "options": [{ "label": "serde", "description": "derive" }, { "label": "nom" }] },
            { "header": "Targets", "question": "Which targets?", "multiSelect": true, "options": [{ "label": "mac" }, { "label": "linux" }] },
        ]});
        b.on_line(&json!({ "type": "control_request", "request_id": "r1", "request": { "subtype": "can_use_tool", "tool_name": "AskUserQuestion", "input": input } }));
        let a = rx.try_iter().find_map(|e| if let Ev::Approval(a) = e { Some(a) } else { None }).unwrap();
        assert_eq!(a.title, "Which library?");
        assert_eq!(a.questions.len(), 2);
        assert_eq!(a.questions[0].options[0], ("serde".to_string(), "derive".to_string()));
        assert!(!a.questions[0].multi && a.questions[1].multi);
        let out = answered(input, vec!["nom".into(), "mac, linux".into()]);
        assert_eq!(out["answers"], json!({ "Which library?": "nom", "Which targets?": "mac, linux" }));
        assert!(out["questions"].is_array());
    }

    #[test]
    fn follows_claude_codes_own_mode_changes() {
        let (mut b, rx) = bridge();
        b.mode = Mode::Plan;
        b.on_line(&json!({ "type": "system", "subtype": "status", "status": null, "permissionMode": "default" }));
        assert!(rx.try_iter().any(|e| matches!(e, Ev::Mode(Mode::Ask))));
    }

    #[test]
    fn yolo_plan_answers_permission_requests_itself() {
        let (mut b, rx) = bridge();
        b.mode = Mode::YoloPlan;
        let ask = |b: &mut Bridge, id: &str, tool: &str| {
            b.on_line(&json!({ "type": "control_request", "request_id": id, "request": { "subtype": "can_use_tool", "tool_name": tool, "input": {} } }));
            b.outbox.pop().map(|o| o["response"]["response"]["behavior"].as_str().unwrap().to_string())
        };
        assert_eq!(ask(&mut b, "r1", "mcp__winfer-browser__browser_navigate").as_deref(), Some("allow"));
        assert_eq!(ask(&mut b, "r2", "Edit").as_deref(), Some("deny"));
        assert_eq!(ask(&mut b, "r3", "ExitPlanMode"), None);
        let approvals: Vec<String> = rx.try_iter().filter_map(|e| if let Ev::Approval(a) = e { Some(a.tool) } else { None }).collect();
        assert_eq!(approvals, ["ExitPlanMode"]);
        // Claude Code reports yolo-plan as plain "plan": not a mode change.
        b.on_line(&json!({ "type": "system", "subtype": "status", "permissionMode": "plan" }));
        assert_eq!(b.mode, Mode::YoloPlan);
    }

    #[test]
    fn plan_mode_writes_its_plan_file_and_hands_it_over() {
        let root = std::env::temp_dir().join(format!("winfer-claude-plans-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let (shared, account) = (root.join("shared"), root.join("account"));
        std::fs::create_dir_all(&shared).unwrap();
        std::fs::create_dir_all(&account).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(&shared, account.join("plans")).unwrap();
        #[cfg(not(unix))]
        std::fs::create_dir_all(account.join("plans")).unwrap();
        let (mut b, rx) = bridge();
        b.plans = Some(account.join("plans"));
        b.session = Some("s1".into());
        let ask = |b: &mut Bridge, id: &str, tool: &str, input: Value| {
            b.on_line(&json!({ "type": "control_request", "request_id": id, "request": { "subtype": "can_use_tool", "tool_name": tool, "input": input } }));
            b.outbox.pop().map(|o| o["response"]["response"]["behavior"].as_str().unwrap().to_string())
        };
        // Through the account's link or the shared folder itself: allowed, in both plan modes.
        let plan = account.join("plans/p.md").to_string_lossy().into_owned();
        // Without symlinks the account's folder is its own folder.
        #[cfg(unix)]
        let real = shared.join("p.md").to_string_lossy().into_owned();
        #[cfg(not(unix))]
        let real = account.join("plans/p.md").to_string_lossy().into_owned();
        for mode in [Mode::Plan, Mode::YoloPlan] {
            b.mode = mode;
            assert_eq!(ask(&mut b, "w1", "Write", json!({ "file_path": plan })).as_deref(), Some("allow"));
            assert_eq!(ask(&mut b, "w2", "Edit", json!({ "file_path": real })).as_deref(), Some("allow"));
        }
        // Other files are still refused.
        assert_eq!(ask(&mut b, "w3", "Write", json!({ "file_path": root.join("x.md").to_string_lossy() })).as_deref(), Some("deny"));
        // Only an inline plan: saved to a file of its own and handed over with the approval.
        let _ = rx.try_iter().count();
        assert_eq!(ask(&mut b, "x1", "ExitPlanMode", json!({ "plan": "# Plan\n- do it" })), None);
        let file = rx.try_iter().find_map(|e| if let Ev::Approval(a) = e { a.plan_file } else { None }).unwrap();
        assert!(std::fs::read_to_string(&file).unwrap().contains("- do it"));
        // A plan file the agent wrote wins over the inline plan.
        std::fs::write(&real, "# Written").unwrap();
        b.on_line(&json!({ "type": "assistant", "message": { "id": "m", "content": [{ "type": "tool_use", "id": "t", "name": "Write", "input": { "file_path": plan } }] } }));
        let _ = rx.try_iter().count();
        ask(&mut b, "x2", "ExitPlanMode", json!({ "plan": "inline" }));
        let file = rx.try_iter().find_map(|e| if let Ev::Approval(a) = e { a.plan_file } else { None }).unwrap();
        assert_eq!(file, plan);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn not_logged_in_waits_for_another_account_instead_of_failing() {
        let (mut b, rx) = bridge();
        b.on_line(&json!({ "type": "result", "subtype": "success", "is_error": true, "result": "Not logged in · Please run /login" }));
        assert_eq!(b.signed_out.as_deref(), Some("Not logged in · Please run /login"));
        assert!(!b.answered);
        assert!(!rx.try_iter().any(|e| matches!(e, Ev::Error(_))), "reported only when no signed-in account is left");
        // Other errors are reported as before; a turn without one counts as answered.
        b.signed_out = None;
        b.busy = true;
        b.on_line(&json!({ "type": "result", "subtype": "success", "is_error": true, "result": "API Error: 500" }));
        assert!(b.signed_out.is_none());
        assert!(rx.try_iter().any(|e| matches!(e, Ev::Error(t) if t == "API Error: 500")));
        b.busy = true;
        b.on_line(&json!({ "type": "result", "subtype": "success", "is_error": false, "result": "done" }));
        assert!(b.answered);
    }

    #[test]
    fn context_limits_follow_the_active_model_without_resetting_tokens() {
        let (mut b, rx) = bridge();
        b.live.usage.context = 236_000;
        b.live.usage.input = 300_000;
        b.set_model("haiku");
        assert_eq!(b.live.usage.window, 200_000);
        b.set_model("opus");
        assert_eq!(b.live.usage.window, 1_000_000);
        assert_eq!((b.live.usage.context, b.live.usage.input), (236_000, 300_000));
        assert!(rx.try_iter().any(|e| matches!(e, Ev::Usage(u) if u.window == 1_000_000 && u.context == 236_000)));

        // The stream resolves aliases, including after a restart or backend fallback.
        b.on_stream(&json!({ "type": "message_start", "message": {
            "id": "m", "model": "claude-opus-4-6", "usage": { "input_tokens": 236_000 }
        } }));
        assert_eq!(b.live.usage.window, 1_000_000);
        let result = json!({ "type": "result", "modelUsage": {
            "claude-opus-4-6": { "contextWindow": 1_000_000 },
            "claude-haiku-4-5": { "contextWindow": 200_000 }
        } });
        b.on_line(&result);
        assert_eq!(b.live.usage.window, 1_000_000);

        // Switching down must not choose the old model's larger window.
        b.set_model("claude-haiku-4-5");
        b.on_line(&result);
        assert_eq!(b.live.usage.window, 200_000);
        b.on_line(&json!({ "type": "result" }));
        assert_eq!(b.live.usage.window, 200_000);
    }

    #[test]
    fn context_window_resolves_aliases_versions_and_extended_context() {
        for model in ["opus", "sonnet", "fable", "claude-opus-4-6", "claude-opus-5-5", "claude-sonnet-5", "claude-haiku-5-5", "sonnet[1m]"] {
            assert_eq!(context_window(model), 1_000_000, "{model}");
        }
        for model in ["haiku", "claude-haiku-4-5", "claude-opus-4-5", "claude-sonnet-4-5", "custom"] {
            assert_eq!(context_window(model), 200_000, "{model}");
        }
    }

    #[test]
    fn maps_a_turn_with_a_tool_call() {
        let (mut b, rx) = bridge();
        let lines = [
            r#"{"type":"system","subtype":"init","session_id":"s1","model":"claude-opus"}"#,
            r#"{"type":"stream_event","event":{"type":"message_start","message":{"id":"m1"}}}"#,
            r#"{"type":"stream_event","event":{"type":"content_block_start","index":0,"content_block":{"type":"thinking","thinking":""}}}"#,
            r#"{"type":"stream_event","event":{"type":"content_block_start","index":1,"content_block":{"type":"text","text":""}}}"#,
            r#"{"type":"stream_event","event":{"type":"content_block_delta","index":1,"delta":{"type":"text_delta","text":"Hi"}}}"#,
            r#"{"type":"assistant","message":{"id":"m1","content":[{"type":"text","text":"Hi!"}]}}"#,
            r#"{"type":"assistant","message":{"id":"m1","content":[{"type":"tool_use","id":"t1","name":"Edit","input":{"file_path":"/x/a.rs","old_string":"a\n","new_string":"b\n"}}]}}"#,
            r#"{"type":"control_request","request_id":"r1","request":{"subtype":"can_use_tool","tool_name":"Bash","input":{"command":"ls"},"permission_suggestions":[]}}"#,
            r#"{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"t1","content":"ok"}]}}"#,
            r#"{"type":"result","is_error":false,"total_cost_usd":0.5,"usage":{"input_tokens":3,"output_tokens":4,"cache_read_input_tokens":10},"modelUsage":{"claude-opus":{"contextWindow":1000}}}"#,
        ];
        for l in lines {
            b.on_line(&serde_json::from_str(l).unwrap());
        }
        let evs: Vec<Ev> = rx.try_iter().collect();
        assert!(matches!(&evs[0], Ev::Session(s) if s == "s1"));
        assert!(evs.iter().any(|e| matches!(e, Ev::TextDelta { id, text } if id == "m1:1" && text == "Hi")));
        assert!(evs.iter().any(|e| matches!(e, Ev::Text { id, text } if id == "m1:1" && text == "Hi!")));
        assert!(evs.iter().any(|e| matches!(e, Ev::ToolStart { name, title, .. } if name == "Edit" && title.ends_with("a.rs"))));
        assert!(evs.iter().any(|e| matches!(e, Ev::Approval(a) if a.id == "r1" && a.title == "ls")));
        assert!(evs.iter().any(|e| matches!(e, Ev::ToolEnd { ok: true, diff: Some(d), .. } if d.contains("+b"))));
        assert!(evs.iter().any(|e| matches!(e, Ev::Usage(u) if u.window == 1000 && u.cost == Some(0.5))));
        assert!(matches!(evs.last(), Some(Ev::TurnDone)));
    }

    #[test]
    fn usage_counts_subagents_and_cost_survives_a_restart() {
        let (mut b, rx) = bridge();
        let result = |usage: Value, models: Value, cost: f64| json!({ "type": "result", "total_cost_usd": cost, "usage": usage, "modelUsage": models });
        let usages = |rx: &std::sync::mpsc::Receiver<Ev>| rx.try_iter().filter_map(|e| if let Ev::Usage(u) = e { Some(u) } else { None }).last().unwrap();
        // Recorded from Claude Code: a turn whose subagent wrote 28706 tokens to the cache, which
        // the turn's `usage` leaves out but `modelUsage` (the process's running totals) counts.
        b.on_line(&result(
            json!({ "input_tokens": 4, "output_tokens": 312, "cache_read_input_tokens": 49208, "cache_creation_input_tokens": 49822 }),
            json!({ "h": { "inputTokens": 6, "outputTokens": 321, "cacheReadInputTokens": 49208, "cacheCreationInputTokens": 78528, "contextWindow": 1000 } }),
            0.0142,
        ));
        let u = usages(&rx);
        assert_eq!((u.input, u.cached, u.output, u.turn, u.turn_input), (127_742, 49_208, 321, 321, 127_742));
        assert_eq!(u.cache_write, Some(78_528));
        b.on_line(&result(
            json!({ "input_tokens": 4, "output_tokens": 48, "cache_read_input_tokens": 49822, "cache_creation_input_tokens": 672 }),
            json!({ "h": { "inputTokens": 10, "outputTokens": 369, "cacheReadInputTokens": 99030, "cacheCreationInputTokens": 79200 } }),
            0.0149,
        ));
        let u = usages(&rx);
        assert_eq!((u.input, u.output, u.turn, u.turn_input), (178_240, 369, 48, 50_498), "the next turn is what the totals grew by");
        assert_eq!(u.cost, Some(0.0149));
        // A restart's process counts from zero again; the session keeps adding up.
        b.live.restarted();
        b.on_line(&result(json!({ "output_tokens": 5 }), json!({ "h": { "inputTokens": 100, "outputTokens": 5 } }), 0.001));
        let u = usages(&rx);
        assert_eq!((u.input, u.output, u.turn, u.turn_input), (178_340, 374, 5, 100));
        assert!((u.cost.unwrap() - 0.0159).abs() < 1e-9, "{:?}", u.cost);
        // One winfer didn't restart itself is noticed by its totals going back.
        b.on_line(&result(json!({ "output_tokens": 2 }), json!({ "h": { "inputTokens": 10, "outputTokens": 2 } }), 0.0001));
        let u = usages(&rx);
        assert_eq!((u.input, u.output, u.turn), (178_350, 376, 2));
        assert!((u.cost.unwrap() - 0.016).abs() < 1e-9, "{:?}", u.cost);
    }

    #[test]
    fn resumed_process_with_cumulative_model_usage_does_not_double_count() {
        let (mut b, rx) = bridge();
        let result = |usage: Value, models: Value, cost: f64| json!({ "type": "result", "total_cost_usd": cost, "usage": usage, "modelUsage": models });
        let usages = |rx: &std::sync::mpsc::Receiver<Ev>| rx.try_iter().filter_map(|e| if let Ev::Usage(u) = e { Some(u) } else { None }).last().unwrap();

        // Turn 1: 100k input, 1k output, $0.50.
        b.on_line(&result(
            json!({ "input_tokens": 100, "cache_read_input_tokens": 99_900, "output_tokens": 1_000 }),
            json!({ "m": { "inputTokens": 100, "cacheReadInputTokens": 99_900, "outputTokens": 1_000 } }),
            0.50,
        ));
        let u = usages(&rx);
        assert_eq!((u.input, u.cached, u.output, u.turn, u.turn_input), (100_000, 99_900, 1_000, 1_000, 100_000));
        assert!((u.cost.unwrap() - 0.50).abs() < 1e-9);

        // Idle sleep / wake (`--resume`): Claude Code restores cumulative session totals in modelUsage/total_cost_usd.
        b.live.mark_restarted();
        b.on_line(&result(
            json!({ "input_tokens": 50, "cache_read_input_tokens": 49_950, "output_tokens": 500 }),
            json!({ "m": { "inputTokens": 150, "cacheReadInputTokens": 149_850, "outputTokens": 1_500 } }),
            0.75,
        ));
        let u = usages(&rx);
        assert_eq!((u.input, u.cached, u.output, u.turn, u.turn_input), (150_000, 149_850, 1_500, 500, 50_000));
        assert!((u.cost.unwrap() - 0.75).abs() < 1e-9, "must not double-count cost: {:?}", u.cost);

        // Another restart where the new process actually started from zero, even though Turn 3 > Turn 1+2.
        b.live.mark_restarted();
        b.on_line(&result(
            json!({ "input_tokens": 200, "cache_read_input_tokens": 199_800, "output_tokens": 2_000 }),
            json!({ "m": { "inputTokens": 200, "cacheReadInputTokens": 199_800, "outputTokens": 2_000 } }),
            1.00,
        ));
        let u = usages(&rx);
        assert_eq!((u.input, u.cached, u.output, u.turn, u.turn_input), (350_000, 349_650, 3_500, 2_000, 200_000));
        assert!((u.cost.unwrap() - 1.75).abs() < 1e-9, "zeroed restart should bank prior cost: {:?}", u.cost);
    }

    #[test]
    fn usage_since_last_result_is_exact_across_resume_kill_and_clear() {
        let (mut b, rx) = bridge();
        let m = |input: u64, read: u64, output: u64, cost: f64| json!({ "m": { "inputTokens": input, "cacheReadInputTokens": read, "outputTokens": output, "costUSD": cost } });
        let result = |total: Value, since: Value, cost: f64| {
            json!({ "type": "result", "total_cost_usd": cost, "usage": { "output_tokens": 1 }, "modelUsage": total, "model_usage_since_last_result": since })
        };
        let usages = |rx: &std::sync::mpsc::Receiver<Ev>| rx.try_iter().filter_map(|e| if let Ev::Usage(u) = e { Some(u) } else { None }).last().unwrap();
        let check = |u: Usage, session: (u64, u64, u64), turn: (u64, u64), cost: f64| {
            assert_eq!((u.input, u.cached, u.output), session);
            assert_eq!((u.turn_input, u.turn), turn);
            assert!((u.cost.unwrap() - cost).abs() < 1e-9, "{:?} != {cost}", u.cost);
        };

        // winfer (re)started on a resumed session: the running totals carry 40k of earlier turns.
        b.on_line(&result(m(400, 49_600, 900, 0.40), m(100, 9_900, 100, 0.10), 0.40));
        check(usages(&rx), (50_000, 49_600, 900), (10_000, 100), 0.40);
        // Same process, next turn.
        b.on_line(&result(m(500, 59_500, 1_000, 0.50), m(100, 9_900, 100, 0.10), 0.50));
        check(usages(&rx), (60_000, 59_500, 1_000), (10_000, 100), 0.50);
        // Wake with `--resume`, restored from a transcript that missed the last turn (killed
        // before it saved): totals went back, though less than a fresh start.
        b.live.mark_restarted();
        b.on_line(&result(m(450, 59_550, 1_000, 0.47), m(50, 9_950, 100, 0.07), 0.47));
        check(usages(&rx), (70_000, 69_450, 1_100), (10_000, 100), 0.57);
        // Wake with nothing restored: the process starts from zero, with a big first turn.
        b.live.mark_restarted();
        b.on_line(&result(m(200, 99_800, 2_000, 1.00), m(200, 99_800, 2_000, 1.00), 1.00));
        check(usages(&rx), (170_000, 169_250, 3_100), (100_000, 2_000), 1.57);
        // `/clear` resets the running totals mid-process.
        b.on_line(&result(m(10, 990, 10, 0.01), m(10, 990, 10, 0.01), 0.01));
        check(usages(&rx), (171_000, 170_240, 3_110), (1_000, 10), 1.58);
        // An error result that counted nothing.
        b.on_line(&json!({ "type": "result", "is_error": true, "subtype": "error_during_execution", "total_cost_usd": 0.01, "usage": {}, "modelUsage": {}, "model_usage_since_last_result": {} }));
        check(usages(&rx), (171_000, 170_240, 3_110), (0, 0), 1.58);
    }

    #[test]
    fn a_zeroed_crash_result_does_not_reset_the_running_totals() {
        let (mut b, rx) = bridge();
        let result = |input: u64, output: u64, cost: f64| json!({ "type": "result", "total_cost_usd": cost, "usage": { "output_tokens": 1 }, "modelUsage": { "m": { "inputTokens": input, "outputTokens": output } } });
        let usages = |rx: &std::sync::mpsc::Receiver<Ev>| rx.try_iter().filter_map(|e| if let Ev::Usage(u) = e { Some(u) } else { None }).last().unwrap();
        b.on_line(&result(1_000, 100, 0.10));
        b.live.mark_restarted();
        // The new process failed to start and reported zeros: it settles nothing.
        b.on_line(&json!({ "type": "result", "is_error": true, "subtype": "error_during_execution", "total_cost_usd": 0, "usage": {}, "modelUsage": { "m": { "inputTokens": 0, "outputTokens": 0 } } }));
        let u = usages(&rx);
        assert_eq!((u.input, u.output), (1_000, 100));
        // Its successor restored the transcript's totals and adds one turn.
        b.on_line(&result(1_500, 150, 0.15));
        let u = usages(&rx);
        assert_eq!((u.input, u.output, u.turn_input, u.turn), (1_500, 150, 500, 50));
        assert!((u.cost.unwrap() - 0.15).abs() < 1e-9, "{:?}", u.cost);
    }

    #[test]
    fn result_without_iterations_preserves_last_request_context() {
        let (mut b, rx) = bridge();
        let ev = |e: Value| json!({ "type": "stream_event", "event": e });
        // Two API requests in one turn: 10k prompt then 12k prompt.
        b.on_line(&ev(json!({ "type": "message_start", "message": { "id": "m1", "usage": { "input_tokens": 100, "cache_read_input_tokens": 9_900, "output_tokens": 10 } } })));
        b.on_line(&ev(json!({ "type": "message_delta", "usage": { "output_tokens": 200 } })));
        b.on_line(&ev(json!({ "type": "message_stop" })));
        b.on_line(&ev(json!({ "type": "message_start", "message": { "id": "m2", "usage": { "input_tokens": 100, "cache_read_input_tokens": 11_900, "output_tokens": 10 } } })));
        b.on_line(&ev(json!({ "type": "message_delta", "usage": { "output_tokens": 300 } })));
        b.on_line(&ev(json!({ "type": "message_stop" })));
        // Result carries summed turn usage (22k input + 500 output) and NO `iterations` array.
        b.on_line(&json!({ "type": "result", "total_cost_usd": 0.05, "usage": { "input_tokens": 200, "cache_read_input_tokens": 21_800, "output_tokens": 500 } }));
        let last = rx.try_iter().filter_map(|e| if let Ev::Usage(u) = e { Some(u) } else { None }).last().unwrap();
        assert_eq!(last.context, 12_300, "must keep last request's context, not overwrite with summed turn usage");
    }

    #[test]
    fn a_compaction_is_followed_from_start_to_summary() {
        let (mut b, rx) = bridge();
        let compaction = |rx: &std::sync::mpsc::Receiver<Ev>| rx.try_iter().filter_map(|e| if let Ev::Compaction(c) = e { Some(c) } else { None }).collect::<Vec<_>>();
        b.on_line(&json!({ "type": "system", "subtype": "status", "status": "compacting" }));
        b.on_line(&json!({ "type": "system", "subtype": "status", "status": null, "compact_result": "success" }));
        b.on_line(&json!({ "type": "system", "subtype": "compact_boundary", "compact_metadata": { "trigger": "manual", "pre_tokens": 59_460, "post_tokens": 4_684, "duration_ms": 4_859 } }));
        let summary = "This session is being continued from a previous conversation that ran out of context. The summary below covers the earlier portion of the conversation.\n\n<system-reminder>\nx\n</system-reminder>\nSummary:\n1. The goal:\n   Hash maps.\n\nIf you need specific details from before compaction (like exact code snippets), read the full transcript at: /x.jsonl\nContinue the conversation.";
        b.on_line(&json!({ "type": "user", "isSynthetic": true, "message": { "role": "user", "content": summary } }));
        b.on_line(&json!({ "type": "user", "isReplay": true, "message": { "role": "user", "content": "<local-command-stdout>Compacted </local-command-stdout>" } }));
        assert_eq!(compaction(&rx), vec![
            Compaction::Started,
            Compaction::Done(Compacted { before: Some(59_460), after: None, kept: Some(4_684), ms: Some(4_859) }),
            Compaction::Summary("1. The goal:\n   Hash maps.".into()),
        ]);

        // Stopped: Claude Code also says so as a reply, which would only repeat it.
        b.on_line(&json!({ "type": "system", "subtype": "status", "status": "compacting" }));
        b.on_line(&json!({ "type": "system", "subtype": "status", "status": null, "compact_result": "failed", "compact_error": "API Error: Request was aborted." }));
        b.on_line(&json!({ "type": "assistant", "message": { "id": "s1", "model": "<synthetic>", "content": [{ "type": "text", "text": "Compaction canceled." }] } }));
        let evs: Vec<Ev> = rx.try_iter().collect();
        assert!(evs.iter().any(|e| matches!(e, Ev::Compaction(Compaction::Failed(None)))) && !evs.iter().any(|e| matches!(e, Ev::Text { .. })), "{evs:?}");
        b.on_line(&json!({ "type": "system", "subtype": "status", "status": null, "compact_result": "failed", "compact_error": "API Error: Overloaded" }));
        assert_eq!(compaction(&rx), vec![Compaction::Failed(Some("Overloaded".into()))]);
    }

    #[test]
    fn output_tokens_count_up_during_the_turn() {
        let (mut b, rx) = bridge();
        let ev = |e: Value| json!({ "type": "stream_event", "event": e });
        let outputs = |rx: &std::sync::mpsc::Receiver<Ev>| rx.try_iter().filter_map(|e| if let Ev::Usage(u) = e { Some(u.turn) } else { None }).collect::<Vec<_>>();
        b.live.turn.request_started(std::time::Instant::now() - std::time::Duration::from_millis(200));
        b.on_line(&ev(json!({ "type": "message_start", "message": { "id": "m1", "usage": { "input_tokens": 10, "cache_read_input_tokens": 90, "output_tokens": 2 } } })));
        b.on_line(&ev(json!({ "type": "content_block_start", "index": 0, "content_block": { "type": "text" } })));
        b.on_line(&ev(json!({ "type": "content_block_delta", "index": 0, "delta": { "type": "text_delta", "text": "x".repeat(400) } })));
        assert_eq!(outputs(&rx), vec![2, 102], "streamed text is estimated at 4 chars a token");
        b.on_line(&ev(json!({ "type": "message_delta", "usage": { "output_tokens": 120 } })));
        b.on_line(&ev(json!({ "type": "message_stop" })));
        b.on_line(&ev(json!({ "type": "message_start", "message": { "id": "m2", "usage": { "input_tokens": 300, "output_tokens": 1 } } })));
        assert_eq!(outputs(&rx), vec![120, 121], "finished requests add up");
        assert_eq!(b.live.turn.streamed_total(), 120, "the pace counts each request's exact output");
        b.on_line(&json!({ "type": "result", "total_cost_usd": 0.1, "usage": { "output_tokens": 130 }, "modelUsage": { "x": { "contextWindow": 1000 } } }));
        b.on_line(&ev(json!({ "type": "message_start", "message": { "id": "m3", "usage": { "output_tokens": 3 } } })));
        let us: Vec<Usage> = rx.try_iter().filter_map(|e| if let Ev::Usage(u) = e { Some(u) } else { None }).collect();
        assert_eq!(us.iter().map(|u| u.turn).collect::<Vec<_>>(), vec![130, 3], "the next turn counts from zero");
        assert_eq!(us.iter().map(|u| u.output).collect::<Vec<_>>(), vec![130, 133], "the session's output adds up");
        assert!(us[1].window == 1000 && us[1].cost == Some(0.1));
    }

    #[test]
    fn implicit_burst_without_request_start_is_dropped_from_pace() {
        let (mut b, _rx) = bridge();
        let ev = |e: Value| json!({ "type": "stream_event", "event": e });
        // Autonomous wake-up (no prior Cmd::Send / request_started) delivering a 400-token burst
        // instantaneously: must be dropped from streamed_total/active_ms rather than inflating tok/s.
        b.on_line(&ev(json!({ "type": "message_start", "message": { "id": "m1", "usage": { "input_tokens": 10, "output_tokens": 1 } } })));
        b.on_line(&ev(json!({ "type": "content_block_start", "index": 0, "content_block": { "type": "text" } })));
        for _ in 0..4 {
            b.on_line(&ev(json!({ "type": "content_block_delta", "index": 0, "delta": { "type": "text_delta", "text": "x".repeat(400) } })));
        }
        b.on_line(&ev(json!({ "type": "message_delta", "usage": { "output_tokens": 400 } })));
        b.on_line(&ev(json!({ "type": "message_stop" })));
        assert_eq!((b.live.turn.streamed_total(), b.live.turn.active_ms()), (0, 0));
    }

    #[test]
    fn a_chat_started_from_outside_has_no_edit_tools_or_servers() {
        for commands in [false, true] {
            let mut a = args(&super::sleep_tests::test_opts());
            restrict(&mut a, commands);
            assert!(!a.iter().any(|x| x.contains("dangerously")));
            assert!(a.iter().any(|x| x == "--restricted") && a.iter().any(|x| x == "--strict-mcp-config"));
            let tools = &a[a.iter().position(|x| x == "--tools").unwrap() + 1];
            assert!(!tools.contains("Edit") && !tools.contains("Write"));
            assert!(if commands { tools.starts_with("Read,Grep,Glob,Bash,") } else { tools == "Read,Grep,Glob" }, "{tools}");
        }
    }

    #[test]
    fn a_turns_rules_are_lifted_with_empty_lists() {
        let rules = json!({ "deny": ["Bash"], "ask": ["Read"] });
        assert_eq!(rules_settings(Some(&rules)), json!({ "permissions": rules }));
        assert_eq!(rules_settings(None), json!({ "permissions": { "deny": [], "ask": [] } }));
    }

    #[test]
    fn batch_edits_act_like_claudes_own() {
        let d = std::env::temp_dir().join(format!("winfer-claude-batch-{}", new_uuid()));
        std::fs::create_dir_all(&d).unwrap();
        let file = d.join("a.txt");
        std::fs::write(&file, "zero\n\n\n\n\none\ntwo\n").unwrap();
        let (mut b, rx) = bridge();
        b.bg_owner = format!("code-{}", new_uuid());
        b.checkpoints.push(Checkpoint::new("u1".into()));
        let input = json!({ "path": file, "edits": [{ "old": "one", "new": "1" }, { "old": "two", "new": "2" }] });
        // Refused in plan modes, asked about (with its diff) outside the working folder.
        let ask = |b: &mut Bridge, mode: Mode| {
            b.mode = mode;
            b.on_line(&json!({ "type": "control_request", "request_id": "r", "request": { "subtype": "can_use_tool", "tool_name": edits::CLAUDE_NAME, "input": input } }));
            b.outbox.pop().map(|o| o["response"]["response"]["behavior"].as_str().unwrap().to_string())
        };
        assert_eq!(ask(&mut b, Mode::Plan).as_deref(), Some("deny"));
        assert_eq!(ask(&mut b, Mode::YoloPlan).as_deref(), Some("deny"));
        assert_eq!(ask(&mut b, Mode::Yolo).as_deref(), Some("allow"));
        assert_eq!(ask(&mut b, Mode::AutoEdit), None);
        assert!(rx.try_iter().any(|e| matches!(e, Ev::Approval(a) if a.tool == "Edit" && a.diff.as_deref().is_some_and(|d| d.contains("@@ -3,5 +3,5 @@") && d.contains("\n+1\n+2\n")))));
        // One Edit card with the whole diff, at the file's own line numbers.
        b.on_line(&json!({ "type": "assistant", "message": { "id": "m", "content": [{ "type": "tool_use", "id": "t", "name": edits::CLAUDE_NAME, "input": input }] } }));
        assert!(edits::run(&input, &d, &b.bg_owner).ok);
        b.on_line(&json!({ "type": "user", "message": { "content": [{ "type": "tool_result", "tool_use_id": "t", "content": "Updated" }] } }));
        let evs: Vec<Ev> = rx.try_iter().collect();
        assert!(evs.iter().any(|e| matches!(e, Ev::ToolStart { name, title, .. } if name == "Edit" && title.ends_with("a.txt"))));
        assert!(evs.iter().any(|e| matches!(e, Ev::ToolEnd { diff: Some(d), .. } if diff::stat(d) == (2, 2) && d.contains("@@ -3,5 +3,5 @@"))));
        assert_eq!(edits::take_diff(&b.bg_owner, &input), None);
        // Undo takes them back, also after Claude Code rewound files of its own.
        assert!(!b.checkpoints[0].edited);
        b.undoing = Some(Vec::new());
        b.on_line(&json!({"type":"control_response","response":{"subtype":"success","request_id":"undofiles1","response":{"canRewind":true,"filesChanged":["/x/b"]}}}));
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "zero\n\n\n\n\none\ntwo\n");
        assert!(b.undoing.as_ref().is_some_and(|n| n.len() == 2 && n.iter().any(|n| n.ends_with("a.txt"))));
    }

    #[test]
    fn undo_rewinds_files_then_the_conversation() {
        let (mut b, rx) = bridge();
        let result = r#"{"type":"result","is_error":false,"usage":{}}"#;
        b.checkpoints.push(Checkpoint::new("u1".into()));
        b.on_line(&serde_json::from_str(r#"{"type":"assistant","message":{"id":"m","content":[{"type":"tool_use","id":"t","name":"Write","input":{"file_path":"/x/a","content":""}}]}}"#).unwrap());
        b.on_line(&serde_json::from_str(result).unwrap());
        b.checkpoints.push(Checkpoint::new("u2".into()));
        b.on_line(&serde_json::from_str(result).unwrap());
        // Every user turn stays undoable; only edits mark it.
        assert_eq!(b.checkpoints.iter().map(|c| (c.uuid.as_str(), c.edited)).collect::<Vec<_>>(), [("u1", true), ("u2", false)]);
        // The last turn edited nothing: straight to the conversation.
        b.undoing = Some(Vec::new());
        b.on_line(&json!({"type":"control_response","response":{"subtype":"success","request_id":"undoconv1","response":{"rewound":true}}}));
        assert!(rx.try_iter().any(|e| matches!(e, Ev::Undone(Ok(f)) if f.is_empty())));
        assert_eq!(b.checkpoints.len(), 1);
        // The one before edited: its files are rewound, then the conversation.
        b.undoing = Some(Vec::new());
        b.on_line(&json!({"type":"control_response","response":{"subtype":"success","request_id":"undofiles2","response":{"canRewind":true,"filesChanged":["/x/a"]}}}));
        let out = b.outbox.pop().unwrap();
        assert_eq!((out["request"]["subtype"].as_str(), out["request"]["target_message_uuid"].as_str()), (Some("rewind_conversation"), Some("u1")));
        b.on_line(&json!({"type":"control_response","response":{"subtype":"success","request_id":"undoconv3","response":{"rewound":false,"error":"turn running","reason":"turn_running"}}}));
        assert!(rx.try_iter().any(|e| matches!(e, Ev::Undone(Err(m)) if m.contains("turn running") && m.contains("/x/a"))));
        assert_eq!(b.checkpoints.len(), 1);
        let id = new_uuid();
        assert_eq!((id.len(), &id[14..15]), (36, "4"));
    }

    #[test]
    fn background_bash_tasks_use_the_agents_name() {
        let (mut b, rx) = bridge();
        b.on_line(&json!({"type":"assistant","message":{"id":"m1","content":[{"type":"tool_use","id":"t1","name":"Bash","input":{"command":"cd src-tauri && cargo test --lib | head","description":"Run harness tests","run_in_background":true}}]}}));
        b.on_line(&json!({"type":"system","subtype":"task_started","task_id":"b1","tool_use_id":"t1","description":"cd src-tauri && cargo test --lib | head"}));
        let events: Vec<_> = rx.try_iter().collect();
        assert!(events.iter().any(|e| matches!(e, Ev::ToolStart { title, .. } if title == "Run harness tests")));
        assert!(events.iter().any(|e| matches!(e, Ev::Task(t) if t.title.as_deref() == Some("Run harness tests"))));
        assert_eq!(background_shell_name("Bash", &json!({"command":"cd x && pnpm dev","run_in_background":true})).as_deref(), Some("pnpm dev"));
        assert_eq!(background_shell_name("Bash", &json!({"command":"ls","description":"List"})), None);
    }

    #[test]
    fn background_bash_receipt_and_notification_emit_task_updates() {
        let (mut b, rx) = bridge();
        b.on_line(&json!({"type":"assistant","message":{"id":"m1","content":[{"type":"tool_use","id":"t1","name":"Bash","input":{"command":"gh run watch 123","run_in_background":true}}]}}));
        b.on_line(&json!({"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"t1","content":"Command running in background with ID: b123. Output is being written to: /tmp/a.b/tasks/b123.output. You will be notified when it completes."}]}}));
        b.on_line(&json!({"type":"user","message":{"content":"<task-notification>\n<task-id>b123</task-id>\n<tool-use-id>t1</tool-use-id>\n<output-file>/tmp/a.b/tasks/b123.output</output-file>\n<status>completed</status>\n<summary>Background command completed (exit code 0)</summary>\n</task-notification>"}}));
        let events: Vec<_> = rx.try_iter().collect();
        let tasks: Vec<_> = events.iter().filter_map(|e| if let Ev::Task(t) = e { Some(t) } else { None }).collect();
        assert_eq!(tasks.len(), 2);
        assert_eq!(tasks[0].id, "b123");
        assert_eq!(tasks[0].tool_id.as_deref(), Some("t1"));
        assert_eq!(tasks[0].output_file.as_deref(), Some("/tmp/a.b/tasks/b123.output"));
        assert_eq!(tasks[0].status.as_deref(), Some("running"));
        assert_eq!(tasks[1].status.as_deref(), Some("completed"));
        assert_eq!(tasks[1].exit_code, Some(0));
        assert!(shell_receipt("t", &json!({}), "ordinary output").is_none());
        assert!(shell_notification("ordinary message").is_none());
    }

    #[test]
    fn task_events_become_updates() {
        let started = json!({ "type": "system", "subtype": "task_started", "task_id": "a1", "tool_use_id": "toolu_1", "description": "Find auth code", "subagent_type": "Explore", "is_backgrounded": true });
        let t = task_event(&started).unwrap();
        assert_eq!((t.id.as_str(), t.tool_id.as_deref(), t.title.as_deref(), t.agent.as_deref(), t.status.as_deref()), ("a1", Some("toolu_1"), Some("Find auth code"), Some("Explore"), Some("running")));
        let progress = json!({ "type": "system", "subtype": "task_progress", "task_id": "a1", "usage": { "tool_uses": 3, "total_tokens": 900, "duration_ms": 5 }, "last_tool_name": "Grep" });
        let t = task_event(&progress).unwrap();
        assert_eq!((t.tools, t.last.as_deref(), t.status), (Some(3), Some("Grep"), None));
        let done = json!({ "type": "system", "subtype": "task_notification", "task_id": "a1", "status": "completed", "summary": "ok" });
        assert_eq!(task_event(&done).unwrap().status.as_deref(), Some("completed"));
        let updated = json!({ "type": "system", "subtype": "task_updated", "task_id": "a1", "patch": { "status": "killed" } });
        assert_eq!(task_event(&updated).unwrap().status.as_deref(), Some("killed"));
        assert!(task_event(&json!({ "type": "system", "subtype": "task_started" })).is_none());
    }

    #[test]
    fn task_tools_become_the_plan() {
        let mut p = Plan::default();
        assert!(p.created(&json!({ "subject": "Read the file", "description": "x" }), "Task #1 created successfully: Read the file"));
        assert!(p.created(&json!({ "subject": "Write the summary" }), "Task #2 created successfully: Write the summary"));
        assert!(p.update(&json!({ "taskId": "1", "status": "in_progress" })));
        assert!(p.update(&json!({ "taskId": 2, "subject": "Write a short summary" })));
        let t = p.todos();
        assert_eq!((t[0].content.as_str(), t[0].status.as_str()), ("Read the file", "in_progress"));
        assert_eq!((t[1].content.as_str(), t[1].status.as_str()), ("Write a short summary", "pending"));
        assert!(p.update(&json!({ "taskId": "1", "status": "deleted" })));
        assert_eq!(p.todos().len(), 1);
        assert!(!p.update(&json!({ "taskId": "9", "status": "completed" })));
        assert!(!p.created(&json!({ "subject": "x" }), "Error: no"));
        // Once everything is done, the next task starts a new plan.
        assert!(p.update(&json!({ "taskId": "2", "status": "completed" })));
        assert!(p.created(&json!({ "subject": "Next thing" }), "Task #3 created successfully: Next thing"));
        assert_eq!(p.todos().iter().map(|t| t.content.as_str()).collect::<Vec<_>>(), ["Next thing"]);
        assert_eq!(title("TaskUpdate", &json!({ "taskId": "1", "status": "in_progress" })), "#1 in progress");
    }

    #[test]
    fn streams_reasoning_end_and_early_tool_use_updates() {
        let (mut b, rx) = bridge();
        let lines = [
            r#"{"type":"stream_event","event":{"type":"message_start","message":{"id":"m1"}}}"#,
            r#"{"type":"stream_event","event":{"type":"content_block_start","index":0,"content_block":{"type":"thinking","thinking":""}}}"#,
            r#"{"type":"stream_event","event":{"type":"content_block_delta","index":0,"delta":{"type":"thinking_delta","thinking":"Planning the write"}}}"#,
            r#"{"type":"stream_event","event":{"type":"content_block_stop","index":0}}"#,
            r#"{"type":"stream_event","event":{"type":"content_block_start","index":1,"content_block":{"type":"tool_use","id":"toolu_1","name":"Write","input":{}}}}"#,
            r#"{"type":"stream_event","event":{"type":"content_block_delta","index":1,"delta":{"type":"input_json_delta","partial_json":"{\"file_path\":\"/repo/src/"}}}"#,
            r#"{"type":"stream_event","event":{"type":"content_block_delta","index":1,"delta":{"type":"input_json_delta","partial_json":"big.rs\",\"content\":\""}}}"#,
            r#"{"type":"stream_event","event":{"type":"content_block_delta","index":1,"delta":{"type":"input_json_delta","partial_json":"fn main() {}\n"}}}"#,
            r#"{"type":"stream_event","event":{"type":"content_block_stop","index":1}}"#,
        ];
        for l in lines {
            b.on_line(&serde_json::from_str(l).unwrap());
        }
        let evs: Vec<Ev> = rx.try_iter().collect();
        // Thinking closed on content_block_stop.
        assert!(evs.iter().any(|e| matches!(e, Ev::ReasoningEnd { id } if id == "m1:0")), "{evs:?}");
        // ToolStart emitted immediately on content_block_start, then refined once file_path finished.
        let starts: Vec<(&str, &str, &str)> = evs
            .iter()
            .filter_map(|e| match e {
                Ev::ToolStart { id, name, title, .. } => Some((id.as_str(), name.as_str(), title.as_str())),
                _ => None,
            })
            .collect();
        assert_eq!(starts.len(), 2, "{starts:?}");
        assert_eq!(starts[0], ("toolu_1", "Write", ""));
        assert_eq!(starts[1].0, "toolu_1");
        assert_eq!(starts[1].1, "Write");
        assert!(starts[1].2.ends_with("big.rs"), "{:?}", starts[1]);

        // If the turn ends without the tool ever executing (interrupted mid-stream), it is closed.
        b.on_line(&json!({ "type": "result", "is_error": false, "usage": {} }));
        let tail: Vec<Ev> = rx.try_iter().collect();
        assert!(tail.iter().any(|e| matches!(e, Ev::ToolEnd { id, ok: false, .. } if id == "toolu_1")), "{tail:?}");
    }

    #[test]
    fn rate_limit_events_accumulate_both_windows_and_handle_reset_formats() {
        let (mut b, _rx) = bridge();
        // Single window alone does not emit a partial snapshot (would erase the other window).
        let five = json!({ "rateLimitType": "five_hour", "status": "allowed_warning", "utilization": 0.42, "resetsAt": 1791936000.0 });
        assert!(b.record_rate_limit(&five).is_none());
        assert_eq!(b.rate_limits["session"].used_percent, 42.0);
        assert_eq!(b.rate_limits["session"].resets_at, Some(1791936000000));

        // Once both session and week are known, returns them in canonical order.
        let week = json!({ "rateLimitType": "seven_day", "status": "allowed_warning", "utilization": 0.25, "resetsAt": "2026-10-20T00:00:00Z" });
        let windows = b.record_rate_limit(&week).unwrap();
        assert_eq!(windows.len(), 2);
        assert_eq!((windows[0].kind.as_str(), windows[0].used_percent), ("session", 42.0));
        assert_eq!((windows[1].kind.as_str(), windows[1].used_percent), ("week", 25.0));

        // Full `on_line` path handles rejected status + ISO reset date and updates the window.
        b.on_line(&json!({
            "type": "rate_limit_event",
            "rate_limit_info": { "rateLimitType": "five_hour", "status": "rejected", "resetsAt": "2026-10-14T00:00:00Z" }
        }));
        assert!(b.limit.is_some());
        assert_eq!(b.limit.as_ref().unwrap().1, crate::usage::parse_rfc3339("2026-10-14T00:00:00Z"));
        assert_eq!(b.rate_limits["session"].used_percent, 100.0);
    }
}

#[cfg(test)]
mod sleep_tests {
    use super::tests::bridge;
    use super::*;

    pub(super) fn test_opts() -> Opts {
        Opts {
            cwd: std::env::temp_dir(),
            model: String::new(),
            effort: None,
            ultracode: false,
            mode: Mode::Ask,
            resume: None,
            system: None,
            mcp: Default::default(),
            allowed_commands: Vec::new(),
            trim_at: 60,
            compact_at: 85,
            bg_owner: String::new(),
            sub_model: None,
            sub_effort: None,
            account: None,
        }
    }

    fn idle_bridge() -> (Bridge, std::sync::mpsc::Receiver<Ev>) {
        let (mut b, rx) = bridge();
        b.busy = false;
        b.session = Some("sess-1".into());
        b.bg_owner = "claude-sleep-test".into();
        (b, rx)
    }

    #[test]
    fn sleeps_only_when_idle_and_resumable() {
        let (b, _rx) = idle_bridge();
        assert!(b.can_sleep(true, false));
        assert!(!b.can_sleep(false, false), "already asleep");
        assert!(!b.can_sleep(true, true), "a settings respawn is pending");
        let blocked: [(&str, fn(&mut Bridge)); 9] = [
            ("turn running", |b| b.busy = true),
            ("no session to resume yet", |b| b.session = None),
            ("approval or question pending", |b| {
                b.pending.insert("r1".into(), (json!({}), json!([])));
            }),
            ("undo in flight", |b| b.undoing = Some(Vec::new())),
            ("background task / subagent running", |b| {
                b.running.insert("task-1".into());
            }),
            ("out of usage", |b| b.limit = Some((String::new(), None))),
            ("signed out", |b| b.signed_out = Some("Not logged in".into())),
            ("waiting for a usage reset", |b| {
                let (tx, _rx) = std::sync::mpsc::channel();
                b.wait.start(Some(super::super::now_ms() + 3_600_000), &tx);
            }),
            ("scheduled prompts live in the process", |b| b.scheduled = true),
        ];
        for (why, block) in blocked {
            let (mut b, _rx) = idle_bridge();
            block(&mut b);
            assert!(!b.can_sleep(true, false), "{why}");
        }
    }

    #[test]
    fn background_tasks_and_subagents_block_sleep_until_they_finish() {
        let (mut b, _rx) = idle_bridge();
        b.on_line(&json!({ "type": "system", "subtype": "task_started", "task_id": "a1", "tool_use_id": "toolu_1", "description": "Explore", "subagent_type": "Explore", "is_backgrounded": true }));
        assert!(!b.can_sleep(true, false));
        b.on_line(&json!({ "type": "system", "subtype": "task_notification", "task_id": "a1", "status": "completed", "summary": "ok" }));
        assert!(b.can_sleep(true, false));
    }

    #[test]
    fn a_scheduled_prompt_keeps_claude_awake() {
        let (mut b, _rx) = idle_bridge();
        let call = |name: &str, id: &str| json!({ "type": "assistant", "message": { "id": format!("m-{id}"), "content": [{ "type": "tool_use", "id": id, "name": name, "input": {} }] } });
        let result = |id: &str, err: bool| json!({ "type": "user", "message": { "content": [{ "type": "tool_result", "tool_use_id": id, "content": "ok", "is_error": err }] } });
        // A failed schedule changes nothing; other tools neither.
        b.on_line(&call("CronCreate", "c1"));
        b.on_line(&result("c1", true));
        b.on_line(&call("Read", "r1"));
        b.on_line(&result("r1", false));
        assert!(!b.scheduled);
        b.on_line(&call("ScheduleWakeup", "w1"));
        b.on_line(&result("w1", false));
        assert!(b.scheduled);
        assert!(!b.can_sleep(true, false));
    }

    #[test]
    fn settings_change_while_asleep_without_waking_and_apply_on_resume() {
        let (mut b, rx) = idle_bridge();
        let mut opts = test_opts();
        opts.model = "sonnet".into();
        b.set_model("sonnet");
        let handled = |r: SleepCmd| matches!(r, SleepCmd::Handled);
        assert!(handled(b.on_cmd_sleeping(Cmd::SetModel("opus".into()), &mut opts)));
        assert!(handled(b.on_cmd_sleeping(Cmd::SetEffort(Some("high".into())), &mut opts)));
        assert!(handled(b.on_cmd_sleeping(Cmd::SetMode(Mode::Yolo), &mut opts)));
        assert!(handled(b.on_cmd_sleeping(Cmd::SetUltracode(true), &mut opts)));
        assert!(handled(b.on_cmd_sleeping(Cmd::SetSubagent { model: Some("haiku".into()), effort: Some("low".into()) }, &mut opts)));
        assert!(handled(b.on_cmd_sleeping(Cmd::SetCompaction { trim: 40, compact: 70 }, &mut opts)));
        // Nothing to interrupt or answer while asleep.
        assert!(handled(b.on_cmd_sleeping(Cmd::Interrupt, &mut opts)));
        assert!(handled(b.on_cmd_sleeping(Cmd::Approve("x".into(), Decision::Allow), &mut opts)));
        assert!(handled(b.on_cmd_sleeping(Cmd::StopTask("nope".into()), &mut opts)));
        assert_eq!((b.model.as_str(), b.mode, b.ultracode, b.trim_at, b.compact_at), ("opus", Mode::Yolo, true, 40, 70));
        assert!(rx.try_iter().any(|e| matches!(e, Ev::Model(m) if m == "opus")), "the model still shows as changed");
        // Waking resumes the same session with every setting changed meanwhile.
        prepare_resume_opts(&b, &mut opts);
        assert_eq!(opts.compact_at, 70);
        let a = args(&opts);
        let has = |flag: &str, value: &str| a.windows(2).any(|w| w[0] == flag && w[1] == value);
        assert!(has("--resume", "sess-1"));
        assert!(has("--model", "opus"));
        assert!(has("--effort", "high"));
        assert!(has("--permission-mode", permission_mode(Mode::Yolo)));
        assert!(env(&opts).contains(&("CLAUDE_CODE_SUBAGENT_MODEL".into(), "haiku".into())));
        assert!(env(&opts).contains(&("CLAUDE_CODE_WORKFLOWS".into(), "1".into())));
    }

    #[test]
    fn work_wakes_claude_and_shutdown_ends_it() {
        let (mut b, _rx) = idle_bridge();
        let mut opts = test_opts();
        let msg = || UserMsg { text: "hi".into(), ..Default::default() };
        for cmd in [Cmd::Send(msg()), Cmd::Steer(msg()), Cmd::Compact, Cmd::Undo { files: true }] {
            assert!(matches!(b.on_cmd_sleeping(cmd, &mut opts), SleepCmd::Wake(_)));
        }
        assert!(matches!(b.on_cmd_sleeping(Cmd::Shutdown, &mut opts), SleepCmd::Shutdown));
    }

    #[test]
    fn resume_keeps_a_session_from_the_start() {
        // A pane reopened on a saved session can sleep before its first new turn.
        let mut opts = test_opts();
        opts.resume = Some("saved".into());
        let (mut b, _rx) = bridge();
        b.session = opts.resume.clone();
        opts.resume = None;
        prepare_resume_opts(&b, &mut opts);
        assert_eq!(opts.resume.as_deref(), Some("saved"));
    }
}
