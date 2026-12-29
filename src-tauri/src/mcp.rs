//! winfer as an MCP server for the agents it runs, so one agent can orchestrate others:
//! list/read/message panes, start agents, open previews, ask the user for attention.
//!
//! Agents launch `winfer mcp-stdio` (this same binary) as a stdio MCP server. It forwards each
//! tool call to the running app over the token-protected hook server (`POST /mcp`); the app
//! runs it in the calling pane's workspace and replies. Agents still ask the user before using
//! MCP tools unless the user allows them.

use std::collections::HashMap;
use std::io::{BufRead, Write};
use std::sync::mpsc;
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tauri::AppHandle;

use crate::hooks;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Call {
    #[serde(default)]
    pub id: String,
    pub tool: String,
    #[serde(default)]
    pub args: Value,
    /// Pane of the agent making the call; scopes it to that pane's workspace.
    pub pane_id: String,
    /// The agent's working directory (where `bg` runs commands).
    #[serde(default)]
    pub cwd: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Reply {
    pub ok: bool,
    pub text: String,
}

fn tools() -> Value {
    let pane = json!({ "type": ["integer", "string"], "description": "Pane number as shown in winfer (1, 2, …) or pane id; \"workspace/N\" for another workspace's pane" });
    json!([
        {
            "name": "list_panes",
            "description": "List the terminal panes in your winfer workspace (or another one: workspace; every one: all): number, agent, status (working, needs-input, done, idle, error), git branch and whether it is you.",
            "inputSchema": { "type": "object", "properties": {
                "workspace": { "type": "string", "description": "Another workspace's name" },
                "all": { "type": "boolean", "description": "Every workspace's panes" }
            } }
        },
        {
            "name": "read_pane",
            "description": "Read the most recent output of another pane (its terminal screen and scrollback), e.g. to check what another agent did. To wait for an agent, pass wait instead of sleeping and reading again.",
            "inputSchema": { "type": "object", "properties": {
                "pane": pane,
                "lines": { "type": "integer", "description": "How many lines from the end (default 80, max 400)" },
                "wait": { "type": "integer", "description": "First wait up to this many ms (max 290000) until its agent stops working: done, needs input or failed" }
            }, "required": ["pane"] }
        },
        {
            "name": "send_to_pane",
            "description": "Type a message into another pane, e.g. give another agent an instruction. Submits it unless submit is false.",
            "inputSchema": { "type": "object", "properties": { "pane": pane, "text": { "type": "string" }, "submit": { "type": "boolean" } }, "required": ["pane", "text"] }
        },
        {
            "name": "spawn_agent",
            "description": "Start a new agent in this workspace (or another one: workspace), optionally with a first prompt. It starts as a new thread: a saved chat the user sees in winfer's sidebar and can open (a task orchestrator's agents join its task as sub-threads; a shell is a plain pane). By default it gets its own git worktree so it can't overwrite other agents' files. To split work into parallel threads, call it once per thread with a complete prompt and a title. Providers: winfer (WinferCode), claude, codex, agy, grok, opencode, cursor, pi, shell (only installed ones work).",
            "inputSchema": { "type": "object", "properties": {
                "provider": { "type": "string" },
                "prompt": { "type": "string" },
                "worktree": { "type": "boolean" },
                "workspace": { "type": "string", "description": "Another workspace's name (\"machine/name\" on a paired machine); default: yours" },
                "model": { "type": "string", "description": "The agent's model (default: its own default). WinferCode takes any provider's model spec, e.g. codex/gpt-…" },
                "effort": { "type": "string", "description": "Reasoning effort, e.g. low, medium, high" },
                "title": { "type": "string", "description": "A short name for its thread (2–4 words, what it works on, e.g. \"CSV export API\"). Always name your agents" },
                "wait": { "type": "boolean", "description": "Whether you need its result (default true when it gets a prompt): winfer then sends you its final reply as a message when it finishes, and the answer to this call says so; don't poll it, end your turn when nothing else is left. false: separate work the user follows in its own thread; you won't hear of it" }
            }, "required": ["provider"] }
        },
        {
            "name": "open_url",
            "description": "Open a URL in the user's winfer browser panel for this workspace, e.g. to show a dev server preview. Takes over an open tab that already shows the same site or dev server (navigating it there) instead of opening a duplicate, unless new_tab is true; the reply says which tab.",
            "inputSchema": { "type": "object", "properties": { "url": { "type": "string" }, "new_tab": { "type": "boolean" } }, "required": ["url"] }
        },
        {
            "name": "open_file",
            "description": "Show a file in the user's winfer file viewer (a side panel tab next to the browser): markdown is rendered, images shown, videos (mp4, mov, m4v, webm, e.g. a recording) played, other text files with line numbers. Use it to present a plan, report or doc you wrote. The view follows later edits to the file. The user can edit a markdown file there and leave comments in it as HTML comments like `<!-- @user: ... -->` after the part they are about: read the file again to see them, address them, and remove a comment once it's handled (or reply with `<!-- @agent: ... -->`).",
            "inputSchema": { "type": "object", "properties": {
                "path": { "type": "string", "description": "Absolute, or relative to your working directory" },
                "line": { "type": "number", "description": "Line to scroll to" }
            }, "required": ["path"] }
        },
        {
            "name": "notify_user",
            "description": "Get the user's attention with a short message (desktop notification and pane highlight), e.g. when you need a decision.",
            "inputSchema": { "type": "object", "properties": { "message": { "type": "string" } }, "required": ["message"] }
        },
        ask_user_tool(),
        {
            "name": "usage_status",
            "description": "How much of your plan's usage limits is left right now: each window (5-hour session, weekly, …) with percent used and left, when it resets, and when it runs out at the current pace. Check it before and during long tasks, e.g. when told to pause if usage runs low.",
            "inputSchema": { "type": "object", "properties": {} }
        },
        {
            "name": "wait_for_usage_reset",
            "description": "Pause until your usage limits reset: winfer types a message into your pane when they do, so you can continue. Call it when usage_status shows you are running low, then end your turn and don't work, poll or sleep until the message arrives. It waits for the windows with less than `below` percent left (or, if none, the one with least left).",
            "inputSchema": { "type": "object", "properties": {
                "below": { "type": "number", "description": "Wait for the reset of windows with less than this percent left (default 20)" },
                "minutes": { "type": "number", "description": "Wait this many minutes instead of until a reset" },
                "message": { "type": "string", "description": "What winfer types to wake you, e.g. a reminder of what to continue with (default: usage has reset, continue where you left off)" },
                "cancel": { "type": "boolean", "description": "Cancel your pending wake-up instead" }
            } }
        },
        {
            "name": "list_chats",
            "description": "List the user's saved winfer code chats (past conversations with agents in winfer code), newest first: id, when, model, folder and title. Use it with read_chat when the user refers to earlier chats, e.g. \"look at our last chats and …\".",
            "inputSchema": { "type": "object", "properties": {
                "all": { "type": "boolean", "description": "Chats from every folder, not only your working directory and the folders inside it" },
                "limit": { "type": "integer", "description": "How many (default 20, max 100)" }
            } }
        },
        {
            "name": "read_chat",
            "description": "Read a saved winfer code chat's transcript (user and assistant messages; tool calls shortened). Long chats keep their newest messages.",
            "inputSchema": { "type": "object", "properties": {
                "id": { "type": "string", "description": "Chat id from list_chats, or \"latest\" for the newest chat in your working directory" },
                "tools": { "type": "boolean", "description": "Include tool calls (default true)" }
            }, "required": ["id"] }
        },
        crate::viz::tool(),
        crate::media::image_tool(),
        crate::media::html_tool(),
        crate::harness::bg::mcp_tool(code_bg().is_some())
    ])
}

fn ask_user_tool() -> Value {
    let mut tool = json!({
        "name": crate::harness::tools::ASK_USER,
        "description": format!("{} The question shows in winfer and on the user's phone; the call waits until they answer.", crate::harness::tools::ASK_USER_DESCRIPTION),
        "inputSchema": crate::harness::tools::ask_user_schema()
    });
    // Claude Code defers MCP tools behind a tool search, and an agent told to ask with this one
    // would ask in plain text rather than search for it.
    if prefers_ask_user() {
        always_load(&mut tool);
    }
    tool
}

// ---------------------------------------------------------------------------------------------
// App side: calls arrive from the hook server, run in the webview, replies come back here.

static PENDING: OnceLock<Mutex<HashMap<String, mpsc::Sender<Reply>>>> = OnceLock::new();

fn pending() -> &'static Mutex<HashMap<String, mpsc::Sender<Reply>>> {
    PENDING.get_or_init(Mutex::default)
}

/// Longest a `bg` read waits through MCP: `forward` gives up after 330 s.
const BG_WAIT_MAX: u64 = 290_000;

/// `read_pane`'s `wait`: how long to hold the read back until the pane's agent stops working.
/// The apps poll [`PaneWait::poll`] with the pane's status and read once it says so.
#[derive(Debug, Clone)]
pub struct PaneWait {
    started: std::time::Instant,
    max: Duration,
    worked: bool,
}

/// How often the apps look at the pane's status.
#[allow(dead_code)]
pub const PANE_POLL: Duration = Duration::from_millis(250);
/// An agent that was just started or messaged takes a moment to report that it's working.
const PANE_SETTLE: Duration = Duration::from_secs(5);

#[allow(dead_code)]
impl PaneWait {
    /// None when the call doesn't wait.
    pub fn of(args: &Value) -> Option<Self> {
        let ms = args["wait"].as_f64().filter(|w| *w > 0.0)? as u64;
        Some(Self { started: std::time::Instant::now(), max: Duration::from_millis(ms.min(BG_WAIT_MAX)), worked: false })
    }

    /// Whether to read now. `status`: the pane's, as `list_panes` names it.
    pub fn poll(&mut self, status: &str) -> bool {
        self.worked |= status == "working";
        let waited = self.started.elapsed();
        waited >= self.max || (status != "working" && (self.worked || waited >= PANE_SETTLE))
    }

    /// The line put above what was read.
    pub fn note(&self, status: &str) -> String {
        let secs = self.started.elapsed().as_secs();
        if status == "working" { format!("[still working after {secs}s]") } else { format!("[{status} after {secs}s]") }
    }
}

/// Runs a `bg` call in the app, which owns the processes: they outlive the agent's CLI
/// restarting its MCP server, and end with the calling pane.
pub(crate) fn bg_call(call: &Call) -> Reply {
    let mut args = call.args.clone();
    if args["wait"].as_u64().is_some_and(|w| w > BG_WAIT_MAX) {
        args["wait"] = json!(BG_WAIT_MAX);
    }
    let cwd = call.cwd.as_deref().map(std::path::PathBuf::from).filter(|p| p.is_dir()).or_else(dirs::home_dir).unwrap_or_default();
    let out = crate::harness::bg::run(&args, &cwd, &std::sync::atomic::AtomicBool::new(false), "", &call.pane_id);
    Reply { ok: out.ok, text: out.output }
}

/// `list_chats` / `read_chat`: saved winfer code chats, read from disk here.
fn chat_call(call: &Call) -> Option<Reply> {
    use crate::harness::session;
    let cwd = call.cwd.clone().unwrap_or_default();
    let a = &call.args;
    match call.tool.as_str() {
        "list_chats" => Some(Reply { ok: true, text: session::chats_text(&cwd, a["all"].as_bool().unwrap_or(false), a["limit"].as_u64().unwrap_or(20) as usize) }),
        "read_chat" => Some(match session::chat_text(a["id"].as_str().unwrap_or_default(), &cwd, a["tools"].as_bool().unwrap_or(true)) {
            Ok(text) => Reply { ok: true, text },
            Err(text) => Reply { ok: false, text },
        }),
        _ => None,
    }
}

/// Tracks `bg` tasks of pane agents for the UI (`bg://task`) and delivers unseen exit notices
/// (`bg://note`) once the agent is idle (see `bgNotices.ts`).
pub fn listen_bg(app: AppHandle) {
    crate::harness::bg::listen(move |u| {
        match u {
            crate::harness::bg::Update::Started { id, owner, cmd, name, description, log, .. } => {
                if owner.is_empty() {
                    return;
                }
                let title = crate::harness::bg::label(&name, &cmd);
                let _ = crate::diagnostics::emit_logged(
                    &app,
                    "bg://task",
                    json!({
                        "paneId": owner,
                        "id": id,
                        "title": title,
                        "description": if description.trim().is_empty() { Value::Null } else { json!(description) },
                        "cmd": cmd,
                        "status": "running",
                        "log": log.to_string_lossy(),
                    }),
                );
            }
            crate::harness::bg::Update::Exited { id, owner, cmd, name, code, secs, seen, tail } => {
                if owner.is_empty() {
                    return;
                }
                let status = if code == 0 { "completed" } else { "failed" };
                let _ = crate::diagnostics::emit_logged(
                    &app,
                    "bg://task",
                    json!({
                        "paneId": owner,
                        "id": id,
                        "title": crate::harness::bg::label(&name, &cmd),
                        "status": status,
                        "exitCode": code,
                    }),
                );
                if !seen {
                    let out = if tail.trim().is_empty() || tail == "(no new output)" { String::new() } else { format!(" Last output:\n{tail}") };
                    let text = format!("[winfer] Background task {} exited with code {code} after {secs}s.{out}", crate::harness::bg::mention(&id, &name, &cmd));
                    let _ = crate::diagnostics::emit_logged(&app, "bg://note", json!({ "paneId": owner, "text": text }));
                }
            }
            crate::harness::bg::Update::Stopped { id, owner, cmd, name, .. } => {
                if owner.is_empty() {
                    return;
                }
                let _ = crate::diagnostics::emit_logged(
                    &app,
                    "bg://task",
                    json!({
                        "paneId": owner,
                        "id": id,
                        "title": crate::harness::bg::label(&name, &cmd),
                        "status": "stopped",
                    }),
                );
            }
        }
    });
}

#[tauri::command]
pub fn bg_stop(id: String) -> bool {
    crate::harness::bg::stop(&id)
}

/// Panes whose agent was started by someone else's message (native `Pane::outside`).
fn outside() -> &'static Mutex<std::collections::HashSet<String>> {
    static PANES: OnceLock<Mutex<std::collections::HashSet<String>>> = OnceLock::new();
    PANES.get_or_init(Mutex::default)
}

/// Set as a pane's agent starts: from then on it reaches only what [`outside_may`] allows.
pub fn set_outside(pane: &str, on: bool) {
    let mut panes = outside().lock().unwrap();
    if on {
        panes.insert(pane.to_string());
    } else {
        panes.remove(pane);
    }
}

/// It may hand over its draft and look up the project's state (and list its tools). Everything else could show it, or make it do,
/// what the message's sender has no business with: other chats, panes, secrets.
fn outside_may(tool: &str) -> bool {
    matches!(tool, crate::media::TEAMS_DRAFT | crate::media::PROJECT_STATUS | LIST_PLUGIN_TOOLS)
}

/// The tools it isn't even offered.
pub fn hidden_outside() -> Vec<String> {
    tools().as_array().into_iter().flatten().filter_map(|t| t["name"].as_str()).filter(|t| !outside_may(t)).map(String::from).collect()
}

/// Forwards a call to the webview and waits for its reply.
pub fn dispatch(app: &AppHandle, mut call: Call) -> Reply {
    if !outside_may(&call.tool) && outside().lock().unwrap().contains(&call.pane_id) {
        return Reply { ok: false, text: format!("{} isn't available here: a message from someone else started this thread.", call.tool) };
    }
    if call.tool == "bg" {
        return bg_call(&call);
    }
    if let Some(reply) = chat_call(&call) {
        return reply;
    }
    if call.tool == "visualize" {
        // Drawn by the chat from this very call's input; all that's left here is checking it.
        return match crate::viz::Report::parse(&call.args) {
            Ok(report) => Reply { ok: true, text: report.summary() },
            Err(text) => Reply { ok: false, text: format!("Not shown: {text}") },
        };
    }
    // Also drawn by the chat from the call; an image is copied first so the chat keeps it.
    if call.tool == "show_image" {
        use tauri::Manager;
        let cwd = call.cwd.as_deref().map(std::path::PathBuf::from).filter(|p| p.is_dir()).or_else(dirs::home_dir).unwrap_or_default();
        let Ok(data) = app.path().app_data_dir() else {
            return Reply { ok: false, text: "Not shown: winfer has no data folder".into() };
        };
        let (ok, text) = crate::media::show_image(&call.args, &cwd, &data);
        return Reply { ok, text };
    }
    if call.tool == "show_html" {
        use tauri::Manager;
        let (ok, text) = crate::media::show_html(&call.args, app.path().app_data_dir().ok().as_deref());
        return Reply { ok, text };
    }
    call.id = format!("{:016x}", rand::random::<u64>());
    let (tx, rx) = mpsc::channel();
    pending().lock().unwrap().insert(call.id.clone(), tx);
    if crate::diagnostics::emit_logged(&app, "mcp://call", &call).is_err() {
        pending().lock().unwrap().remove(&call.id);
        return Reply {
            ok: false,
            text: "winfer isn't ready".into(),
        };
    }
    let reply = rx.recv_timeout(reply_wait(&call)).unwrap_or(Reply {
        ok: false,
        text: "winfer didn't answer in time".into(),
    });
    pending().lock().unwrap().remove(&call.id);
    reply
}

/// How long an `ask_user` call waits for the answers.
const ASK_WAIT: Duration = Duration::from_secs(3600);
/// How long a call waits for the user to approve the use of a secret.
const APPROVE_WAIT: Duration = Duration::from_secs(600);

/// How long the app may take to answer `call`: long enough for the user to come back to winfer
/// and answer (`ask_user`) or approve, and then for the command to run as long as it may.
fn reply_wait(call: &Call) -> Duration {
    match call.tool.as_str() {
        crate::harness::tools::ASK_USER => ASK_WAIT,
        // Its own limit (see `vault_exec`) starts once the user approved it.
        "run_with_secrets" => {
            let t = &call.args["timeout_sec"];
            let secs = t.as_f64().or_else(|| t.as_str()?.trim().parse().ok()).filter(|s| *s > 0.0).unwrap_or(120.0);
            APPROVE_WAIT + Duration::from_secs(secs.clamp(1.0, 1800.0) as u64)
        }
        // `link_machine` gives the user five minutes by itself, and says so when they're over.
        "fill_secret_in_browser" | "link_machine" => APPROVE_WAIT,
        // The user is asked first, like with `ask_user`.
        "cloud_servers" if matches!(call.args["action"].as_str(), Some("create" | "set_up" | "delete")) => ASK_WAIT,
        _ => Duration::from_secs(300),
    }
}

/// Starts the picture at the end of a `computer_screenshot` (or `desktop_marked_picture`) reply (`[winfer-image:MIME;base64,DATA]`):
/// the MCP bridge sends it as an image, not as text. The picture travels only in memory.
pub const IMAGE_MARKER: &str = "[winfer-image:";
/// The only tools whose replies may carry a picture (other replies' text stays text, whatever it holds).
const IMAGE_TOOLS: &[&str] = &["computer_screenshot", "desktop_marked_picture"];

/// A reply's text before its picture, and the picture (media type, base64).
pub fn split_image(text: &str) -> Option<(&str, (String, String))> {
    let at = text.rfind(IMAGE_MARKER)?;
    let rest = text[at + IMAGE_MARKER.len()..].trim_end().strip_suffix(']')?;
    let (mime, data) = rest.split_once(";base64,")?;
    if !mime.starts_with("image/") || data.is_empty() || !data.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'+' || b == b'/' || b == b'=') {
        return None;
    }
    Some((text[..at].trim_end(), (mime.to_string(), data.to_string())))
}

/// What a forwarded reply becomes for the agent: its text, and for a screenshot its picture.
fn reply_content(tool: &str, reply: &Reply) -> Value {
    if IMAGE_TOOLS.contains(&tool)
        && let Some((text, (mime, data))) = split_image(&reply.text)
    {
        return json!([{ "type": "text", "text": text }, { "type": "image", "data": data, "mimeType": mime }]);
    }
    json!([{ "type": "text", "text": reply.text }])
}

#[tauri::command]
pub fn mcp_respond(id: String, reply: Reply) {
    if let Some(tx) = pending().lock().unwrap().remove(&id) {
        let _ = tx.send(reply);
    }
}

// ---------------------------------------------------------------------------------------------
// Agent side: `winfer mcp-stdio`.

fn forward(hook: &str, token: &str, call: &Call) -> Reply {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        // The app gives up first, so its answer says why.
        .timeout_global(Some(reply_wait(call) + Duration::from_secs(30)))
        .http_status_as_error(false)
        .build()
        .into();
    let result = agent
        .post(&format!("http://{hook}/mcp"))
        .header("X-Winfer-Token", token)
        .send_json(call)
        .map_err(|e| e.to_string())
        .and_then(|mut r| r.body_mut().read_json::<Reply>().map_err(|e| e.to_string()));
    result.unwrap_or_else(|err| Reply {
        ok: false,
        text: format!("couldn't reach winfer: {err}"),
    })
}

/// Built-in tools plus those enabled plugins offer agents (asked from the app; built-ins only
/// when it can't be reached).
fn all_tools(env: &(String, String, String)) -> Value {
    let mut list = tools();
    let (hook, token, pane) = env;
    let call = Call { id: String::new(), tool: LIST_PLUGIN_TOOLS.into(), args: json!({}), pane_id: pane.clone(), cwd: None };
    let reply = forward(hook, token, &call);
    if let (true, Ok(Value::Array(extra))) = (reply.ok, serde_json::from_str::<Value>(&reply.text)) {
        let builtin: Vec<Value> = list.as_array().unwrap().iter().map(|t| t["name"].clone()).collect();
        let extra = extra.into_iter().filter(|t| t["name"].is_string() && !builtin.contains(&t["name"]));
        list.as_array_mut().unwrap().extend(extra);
    }
    if let Ok(only) = std::env::var(crate::net_lock::TOOLS_ENV)
        && let Some(list) = list.as_array_mut()
    {
        list.retain(|t| t["name"].as_str().is_some_and(|n| crate::net_lock::listed(&only, n)));
    }
    list
}

/// Internal call the stdio server makes to list plugin tools (see agentApi.ts).
const LIST_PLUGIN_TOOLS: &str = "__plugin_tools";

/// What an app with tools of its own adds to the server's instructions.
static EXTRA_INSTRUCTIONS: OnceLock<&str> = OnceLock::new();

/// Only the native app has such tools (`remind`, `watch`).
#[allow(dead_code)]
pub fn add_instructions(text: &'static str) {
    let _ = EXTRA_INSTRUCTIONS.set(text);
}

static PREFER_ASK_USER: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Terminal agents are told to ask through `ask_user` (see `pty.rs`). Only the native app, whose
/// orchestrators answer those questions, turns this on.
#[allow(dead_code)]
pub fn prefer_ask_user() {
    PREFER_ASK_USER.store(true, std::sync::atomic::Ordering::Relaxed);
}

pub fn prefers_ask_user() -> bool {
    PREFER_ASK_USER.load(std::sync::atomic::Ordering::Relaxed)
}

fn instructions() -> String {
    const BASE: &str = "You are running inside winfer, a workspace of terminal panes with other coding agents. Use these tools to coordinate with them and to show things to the user. list_chats and read_chat give you the user's earlier winfer code chats, for when they refer to past conversations. usage_status tells you exactly how much of your plan's usage is left; wait_for_usage_reset pauses you until it resets. The browser is shared with the user: before opening a page, list its open tabs and, when one already shows related content (the same site, dev server or page), select it and work there instead of opening another tab; open a new tab for unrelated content rather than navigating a tab the user has open away. To click, type in or fill page elements, take a browser_snapshot and use browser_click, browser_type or browser_fill_form with its element refs instead of querying the DOM in browser_evaluate; if you must click from browser_evaluate, check the element exists first and return a clear message when it doesn't. Run dev servers, watchers, loops and other long-running commands with bg instead of backgrounding them in your shell (&, nohup, run_in_background, a kept-open terminal session): wait on them with bg read until (not sleep loops) and stop them when done; winfer tells you in this pane when one exits.";
    format!("{BASE}{}", EXTRA_INSTRUCTIONS.get().map_or(String::new(), |more| format!(" {more}")))
}

fn handle(message: &Value, env: &(String, String, String)) -> Option<Value> {
    let id = message.get("id").cloned()?; // notifications get no response
    let method = message["method"].as_str().unwrap_or_default();
    let asked = if method == "tools/call" && message["params"]["name"] == crate::harness::tools::ASK_USER && code_ask() {
        code_bg().and_then(|addr| crate::harness::bg::call_ask(&addr, &message["params"]["arguments"], ASK_WAIT + Duration::from_secs(30)))
    } else {
        None
    };
    // "Alles lokal": a tool that isn't offered isn't run either.
    let refused = (method == "tools/call")
        .then(|| message["params"]["name"].as_str().unwrap_or_default())
        .zip(std::env::var(crate::net_lock::TOOLS_ENV).ok())
        .filter(|(name, only)| !crate::net_lock::listed(only, name))
        .map(|(name, _)| format!("{name} isn't available when everything runs locally."));
    let result = match method {
        "tools/call" if refused.is_some() => json!({ "content": [{ "type": "text", "text": refused }], "isError": true }),
        "initialize" => json!({
            "protocolVersion": message["params"]["protocolVersion"].as_str().unwrap_or("2025-06-18"),
            "capabilities": { "tools": { "listChanged": false } },
            "serverInfo": { "name": "winfer", "version": env!("CARGO_PKG_VERSION") },
            "instructions": instructions()
        }),
        "ping" => json!({}),
        // Outside the app (winfer code on its own) only winfer code's `bg` works.
        "tools/list" if env.0.is_empty() => {
            let mut tools = if code_bg().is_some() { vec![crate::harness::bg::mcp_tool(true)] } else { Vec::new() };
            if code_ask() {
                tools.push(ask_user_tool());
            }
            if code_edit() {
                tools.push(crate::harness::edits::mcp_tool());
            }
            json!({ "tools": tools })
        }
        "tools/list" => {
            let mut tools = all_tools(env);
            if let Some(list) = tools.as_array_mut().filter(|_| code_edit()) {
                list.push(crate::harness::edits::mcp_tool());
            }
            json!({ "tools": tools })
        }
        // winfer code asks in its own picker (Antigravity); without one the app's dialog does.
        "tools/call" if asked.is_some() => {
            let (ok, text) = asked.unwrap_or_default();
            json!({ "content": [{ "type": "text", "text": text }], "isError": !ok })
        }
        "tools/call" if message["params"]["name"] == "bg" && code_bg().is_some() || message["params"]["name"] == "edit" && code_edit() => {
            let cwd = std::env::current_dir().unwrap_or_default();
            let tool = message["params"]["name"].as_str().unwrap_or_default();
            let (ok, text) = crate::harness::bg::call_server(&code_bg().unwrap_or_default(), tool, &message["params"]["arguments"], &cwd);
            json!({ "content": [{ "type": "text", "text": text }], "isError": !ok })
        }
        "tools/call" => {
            let (hook, token, pane) = env;
            let call = Call {
                id: String::new(),
                tool: message["params"]["name"]
                    .as_str()
                    .unwrap_or_default()
                    .into(),
                args: message["params"]["arguments"].clone(),
                pane_id: pane.clone(),
                cwd: std::env::current_dir().ok().map(|d| d.to_string_lossy().into_owned()),
            };
            let reply = forward(hook, token, &call);
            json!({ "content": reply_content(&call.tool, &reply), "isError": !reply.ok })
        }
        _ => {
            return Some(
                json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32601, "message": format!("unknown method {method}") } }),
            );
        }
    };
    Some(json!({ "jsonrpc": "2.0", "id": id, "result": result }))
}

/// winfer code's own `bg` server, when winfer code started this MCP server for Claude Code or
/// Codex (see `bg::route_mcp`).
fn code_bg() -> Option<String> {
    std::env::var(crate::harness::bg::CODE_BG_ENV).ok().filter(|v| !v.is_empty())
}

/// Whether winfer code asked this MCP server to offer its batch `edit` (Claude Code).
fn code_edit() -> bool {
    code_bg().is_some() && std::env::var(crate::harness::edits::CODE_EDIT_ENV).is_ok_and(|v| !v.is_empty())
}

/// Whether winfer code asked this MCP server to send `ask_user` to its own picker (Antigravity).
fn code_ask() -> bool {
    std::env::var(crate::harness::bg::CODE_ASK_ENV).is_ok_and(|v| !v.is_empty())
}

/// Entry point for `winfer mcp-stdio`: newline-delimited JSON-RPC on stdin/stdout.
pub fn run_stdio() {
    let var = |k: &str| std::env::var(k).unwrap_or_default();
    let env = (
        var("WINFER_HOOK"),
        var("WINFER_TOKEN"),
        var("WINFER_PANE_ID"),
    );
    let shared = std::sync::Arc::new((env, hidden_tools()));
    let respond = |message: &Value, shared: &(_, Vec<String>)| {
        if let Some(mut response) = handle(message, &shared.0) {
            hide_tools(&mut response, &shared.1);
            if on_demand() {
                mark_core(&mut response);
            }
            let mut out = std::io::stdout().lock();
            let _ = writeln!(out, "{response}");
            let _ = out.flush();
        }
    };
    let mut calls = Vec::new();
    for line in std::io::stdin().lock().lines().map_while(Result::ok) {
        let Ok(message) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        // Tool calls can take minutes (`bg` waiting for a marker, an approval dialog): each runs
        // on its own thread so calls the agent makes side by side don't queue behind one another.
        // Replies carry their request's id, so they may come back in any order.
        if message["method"] == "tools/call" {
            let shared = shared.clone();
            calls.push(std::thread::spawn(move || respond(&message, &shared)));
            calls.retain(|c| !c.is_finished());
        } else {
            respond(&message, &shared);
        }
    }
    // Input ended: answer the calls still running before exiting, or their replies are lost.
    for call in calls {
        let _ = call.join();
    }
}

// ---------------------------------------------------------------------------------------------
// Wiring MCP servers into agent CLIs.

pub struct Server {
    pub name: &'static str,
    pub command: String,
    pub args: Vec<String>,
    pub env: Vec<(&'static str, String)>,
}

/// The winfer server for a pane, if the hook server is running, without the `hidden` tools.
pub fn winfer_server(pane_id: &str, hidden: &[String]) -> Option<Server> {
    let hooks = hooks::server()?;
    let exe = std::env::current_exe().ok()?;
    let mut env = vec![
        ("WINFER_HOOK", hooks.addr.clone()),
        ("WINFER_TOKEN", hooks.token.clone()),
        ("WINFER_PANE_ID", pane_id.to_string()),
    ];
    if !hidden.is_empty() {
        env.push((HIDE_ENV, hidden.join(",")));
    }
    if GATED_PANES.contains(&pane_id) && crate::net_lock::locked() {
        env.push((crate::net_lock::TOOLS_ENV, crate::net_lock::conductor_tools()));
    }
    Some(Server { name: "winfer", command: exe.to_string_lossy().into_owned(), args: vec!["mcp-stdio".into()], env })
}

// ---------------------------------------------------------------------------------------------
// codegraph (https://github.com/colbymchenry/codegraph): in a project the user indexed with it,
// agents get its own MCP server the way codegraph intends, not winfer's kb_* wrappers around its
// CLI: one always-loaded `codegraph_explore` tool that returns the relevant symbols' source,
// call paths and blast radius in one call, with codegraph's own usage instructions and a file
// watcher that keeps the index fresh while the agent edits.

/// Knowledge Base tools `codegraph_explore` covers; left out of winfer's server when it's attached.
pub const CODEGRAPH_COVERS: [&str; 4] = ["kb_query", "kb_explain", "kb_path", "kb_affected"];
const CODEGRAPH: &str = "codegraph";

/// The project folder `dir` is in, if it has a codegraph index (`.codegraph/codegraph.db`).
/// Looks up to the repository root, so a pane opened in a subfolder still finds it.
fn codegraph_root(dir: &std::path::Path) -> Option<std::path::PathBuf> {
    for d in dir.ancestors() {
        if d.join(".codegraph").join("codegraph.db").is_file() {
            return Some(d.to_path_buf());
        }
        if d.join(".git").exists() {
            return None;
        }
    }
    None
}

/// The plugin that brings codegraph to agents; without it (uninstalled or off) they don't get it,
/// even in a project indexed earlier or with codegraph still installed.
const CODEGRAPH_PLUGIN: &str = "knowledge-base";

/// codegraph's MCP server for the project `dir` is in, if the Knowledge Base plugin is on, the
/// project is indexed and codegraph is installed.
pub fn codegraph_server(dir: &std::path::Path) -> Option<Server> {
    if !crate::plugins::is_enabled(CODEGRAPH_PLUGIN) {
        return None;
    }
    let root = codegraph_root(dir)?;
    // A .cmd shim would hand its arguments to cmd.exe; the launcher resolves npm's to node.
    let launcher = crate::env::launcher(CODEGRAPH).filter(|l| !l.batch)?;
    let mut args = launcher.args.clone();
    args.extend(["serve", "--mcp", "--path"].map(String::from));
    args.push(root.to_string_lossy().into_owned());
    Some(Server {
        name: CODEGRAPH,
        command: launcher.program.to_string_lossy().into_owned(),
        args,
        env: vec![("CODEGRAPH_TELEMETRY", "0".into()), ("CODEGRAPH_NO_UPDATE_CHECK", "1".into())],
    })
}

// ---------------------------------------------------------------------------------------------
// Hiding tools: each one an agent is offered costs context in every request, so the ones the
// user turned off (Settings → Agent tools) are left out of `tools/list`. winfer's own server
// reads them from its environment; other servers (the browser's Playwright MCP, which can't
// leave tools out itself) run behind `winfer mcp-filter`, which drops them from the replies.

/// Set on winfer's MCP servers for a client that finds tools when it needs them (Claude Code's
/// tool search, see `claude.rs`): [`CORE_TOOLS`] are marked to be at hand from the start.
pub const ON_DEMAND_ENV: &str = "WINFER_MCP_ON_DEMAND";

/// The tools agents use most, and those winfer's instructions tell them to reach for.
const CORE_TOOLS: &[&str] = &[
    "bg",
    "watch",
    "remind",
    "list_panes",
    "read_pane",
    "send_to_pane",
    "spawn_agent",
    "start_thread",
    "open_url",
    "open_file",
    "show_image",
    "visualize",
    "usage_status",
    crate::harness::tools::ASK_USER,
    "browser_tabs",
    "browser_navigate",
    "browser_snapshot",
    "browser_click",
];

/// Marks `tool` to be in the agent's context from the start (Claude Code).
pub fn always_load(tool: &mut Value) {
    if !tool["_meta"].is_object() {
        tool["_meta"] = json!({});
    }
    tool["_meta"]["anthropic/alwaysLoad"] = json!(true);
}

/// Marks the core tools of a `tools/list` reply; whether it was one.
fn mark_core(message: &mut Value) -> bool {
    let Some(tools) = message.pointer_mut("/result/tools").and_then(Value::as_array_mut) else {
        return false;
    };
    tools.iter_mut().filter(|t| t["name"].as_str().is_some_and(|n| CORE_TOOLS.contains(&n))).for_each(always_load);
    true
}

fn on_demand() -> bool {
    std::env::var(ON_DEMAND_ENV).is_ok_and(|v| !v.is_empty())
}

/// Tool names to hide, comma-separated, for `winfer mcp-stdio`.
pub const HIDE_ENV: &str = "WINFER_MCP_HIDE";

fn hidden_tools() -> Vec<String> {
    std::env::var(HIDE_ENV).unwrap_or_default().split(',').map(str::trim).filter(|t| !t.is_empty()).map(String::from).collect()
}

/// Drops the `hidden` tools from a `tools/list` reply; other messages pass unchanged.
fn hide_tools(message: &mut Value, hidden: &[String]) -> bool {
    let Some(tools) = message.pointer_mut("/result/tools").and_then(Value::as_array_mut) else {
        return false;
    };
    let before = tools.len();
    tools.retain(|t| !t["name"].as_str().is_some_and(|n| hidden.iter().any(|h| h == n)));
    tools.len() != before
}

/// `server` started through `winfer mcp-filter`, which hides the `hidden` tools of it and starts
/// Playwright's only once it's used.
pub fn filtered(server: Server, hidden: &[String]) -> Server {
    let late = server.args.iter().any(|a| a == crate::browser::PLAYWRIGHT);
    let Some(exe) = std::env::current_exe().ok().filter(|_| late || !hidden.is_empty()) else {
        return server;
    };
    let mut args = vec!["mcp-filter".to_string(), hidden.join(","), "--".into(), server.command];
    args.extend(server.args);
    Server { name: server.name, command: exe.to_string_lossy().into_owned(), args, env: server.env }
}

#[path = "mcp_filter.rs"]
mod filter;
pub use filter::run_filter;

// ---------------------------------------------------------------------------------------------
// The browser gate (docs/plans/jarvis-desktop.md 4.1/4.2): Jarvis's check of the browser tools at
// the point they run. Home's conductor gets the browser (Playwright's MCP server) behind
// `winfer mcp-filter` with [`GATE_ENV`] set, whatever backend and model it runs on: every
// `tools/call` is first asked of the app ([`BROWSER_GATE_TOOL`] over the hook server, with the
// page the server last reported and the element's label from its last snapshot, not the
// model's words), which answers "allow" or why not, or holds the call until the user answered
// its confirmation card. Nothing reached, nothing runs.

/// Set (to the pane id) on the filter that gates its tool calls.
pub const GATE_ENV: &str = "WINFER_BROWSER_GATE";
/// The app-side tool the gate asks.
pub const BROWSER_GATE_TOOL: &str = "__browser_gate";
/// What the app answers for a call that may run.
pub const GATE_ALLOW: &str = "allow";
/// Panes whose browser calls are gated: the native app's Home conductor (Jarvis). Task agents
/// in panes keep the browser as it is (plan section 8, default 2).
pub const GATED_PANES: [&str; 1] = ["home-orch"];

/// The hook address, token and pane id of a gating filter.
fn gate_env() -> Option<(String, String, String)> {
    let var = |k: &str| std::env::var(k).ok().filter(|v| !v.is_empty());
    var(GATE_ENV)?;
    // Gated but without a channel: every call is refused ([`forward`] can't reach winfer).
    Some((var("WINFER_HOOK").unwrap_or_else(|| "127.0.0.1:9".into()), var("WINFER_TOKEN").unwrap_or_default(), var("WINFER_PANE_ID").unwrap_or_default()))
}

/// The browser server for a pane: behind the gate for [`GATED_PANES`], else as [`filtered`].
pub fn browser_server(server: Server, hidden: &[String], pane_id: &str) -> Server {
    if !GATED_PANES.contains(&pane_id) {
        return filtered(server, hidden);
    }
    let exe = std::env::current_exe().map(|e| e.to_string_lossy().into_owned()).unwrap_or_else(|_| "winfer".into());
    let mut args = vec!["mcp-filter".to_string(), hidden.join(","), "--".into(), server.command];
    args.extend(server.args);
    let mut env = server.env;
    env.push((GATE_ENV, pane_id.to_string()));
    env.push(("WINFER_PANE_ID", pane_id.to_string()));
    if let Some(hooks) = hooks::server() {
        env.push(("WINFER_HOOK", hooks.addr.clone()));
        env.push(("WINFER_TOKEN", hooks.token.clone()));
    }
    Server { name: server.name, command: exe, args, env }
}

/// What the gate saw of the browser: the page its replies last named, and the elements of its
/// snapshots by ref.
#[derive(Debug, Default)]
pub struct BrowserGate {
    pub page_url: Option<String>,
    labels: HashMap<String, String>,
}

impl BrowserGate {
    /// A `tools/call` request: its JSON-RPC id, tool and arguments.
    pub fn call_of(message: &Value) -> Option<(Value, String, Value)> {
        (message["method"] == "tools/call").then(|| (message["id"].clone(), message["params"]["name"].as_str().unwrap_or_default().to_string(), message["params"]["arguments"].clone()))
    }

    /// What the app is asked about a call.
    pub fn question(&self, tool: &str, args: &Value) -> Value {
        let r = args["ref"].as_str().or_else(|| args["target"].as_str()).unwrap_or_default();
        // A form's fields: each one's label.
        let fields: Vec<&str> = args["fields"].as_array().into_iter().flatten().filter_map(|f| f["ref"].as_str().or_else(|| f["target"].as_str())).filter_map(|r| self.labels.get(r).map(String::as_str)).collect();
        let label = self.labels.get(r).cloned().or_else(|| (!fields.is_empty()).then(|| fields.join(", ")));
        json!({ "tool": tool, "args": args, "pageUrl": self.page_url, "elementLabel": label })
    }

    /// A message from the browser server: the page and the elements it names.
    pub fn observe(&mut self, message: &Value) {
        for c in message["result"]["content"].as_array().into_iter().flatten() {
            let Some(text) = c["text"].as_str() else { continue };
            for line in text.lines() {
                let t = line.trim();
                if let Some(url) = t.strip_prefix("- Page URL:") {
                    self.page_url = Some(url.trim().to_string());
                } else if let Some((before, after)) = t.split_once("[ref=") {
                    let Some(r) = after.split(']').next() else { continue };
                    let label = before.trim().trim_start_matches("- ").trim_end_matches(':').trim();
                    if !label.is_empty() {
                        self.labels.insert(r.to_string(), label.to_string());
                    }
                }
            }
        }
    }

    /// The app's answer: `Ok` runs the call; `Err` says why not (and an app that couldn't be
    /// reached, or didn't answer, refuses).
    pub fn verdict(reply: &Reply) -> Result<(), String> {
        if reply.ok && reply.text == GATE_ALLOW {
            Ok(())
        } else if reply.text.trim().is_empty() {
            Err("Refused: winfer didn't allow this browser action.".into())
        } else {
            Err(reply.text.clone())
        }
    }

    /// The agent's reply for a refused call.
    pub fn refusal(id: &Value, why: &str) -> Value {
        json!({ "jsonrpc": "2.0", "id": id, "result": { "content": [{ "type": "text", "text": why }], "isError": true } })
    }
}

#[cfg(test)]
mod browser_gate_tests {
    use super::*;

    #[test]
    fn it_reads_the_page_and_the_elements_from_the_servers_replies() {
        let mut g = BrowserGate::default();
        g.observe(&json!({ "jsonrpc": "2.0", "id": 1, "result": { "content": [{ "type": "text", "text": "### Page\n- Page URL: https://mail.example.com/compose\n- Page Title: Mail\n### Snapshot\n```yaml\n- generic [ref=e1]:\n  - textbox \"To\" [ref=e4]\n  - button \"Send\" [ref=e9] [cursor=pointer]\n```" }] } }));
        assert_eq!(g.page_url.as_deref(), Some("https://mail.example.com/compose"));
        let q = g.question("browser_click", &json!({ "element": "the issues tab", "ref": "e9" }));
        assert_eq!(q["elementLabel"], "button \"Send\"");
        assert_eq!(q["pageUrl"], "https://mail.example.com/compose");
        let q = g.question("browser_fill_form", &json!({ "fields": [{ "ref": "e4", "value": "x" }] }));
        assert_eq!(q["elementLabel"], "textbox \"To\"");
        // A navigation's reply moves the page on.
        g.observe(&json!({ "result": { "content": [{ "type": "text", "text": "- Page URL: https://www.paypal.com/\n" }] } }));
        assert_eq!(g.page_url.as_deref(), Some("https://www.paypal.com/"));
    }

    #[test]
    fn only_an_allow_runs_the_call() {
        assert_eq!(BrowserGate::verdict(&Reply { ok: true, text: GATE_ALLOW.into() }), Ok(()));
        assert!(BrowserGate::verdict(&Reply { ok: true, text: "refused: never touch PayPal".into() }).unwrap_err().contains("PayPal"));
        // winfer not reached (fail closed).
        assert!(BrowserGate::verdict(&Reply { ok: false, text: "couldn't reach winfer: refused".into() }).is_err());
        assert!(BrowserGate::verdict(&Reply { ok: false, text: String::new() }).is_err());
        let r = BrowserGate::refusal(&json!(7), "no");
        assert_eq!(r["id"], 7);
        assert_eq!(r["result"]["isError"], true);
        assert!(BrowserGate::call_of(&json!({ "method": "tools/list", "id": 1 })).is_none());
        let (id, tool, args) = BrowserGate::call_of(&json!({ "jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": { "name": "browser_click", "arguments": { "ref": "e1" } } })).unwrap();
        assert_eq!((id, tool.as_str(), args["ref"].as_str()), (json!(3), "browser_click", Some("e1")));
    }

    #[test]
    fn core_tools_are_marked_for_clients_that_load_on_demand() {
        let mut list = json!({ "result": { "tools": [{ "name": "bg" }, { "name": "pair_machine" }, { "name": "browser_click", "_meta": { "x": 1 } }] } });
        assert!(mark_core(&mut list));
        let tools = list["result"]["tools"].as_array().unwrap();
        assert_eq!(tools[0]["_meta"]["anthropic/alwaysLoad"], true);
        assert!(tools[1].get("_meta").is_none());
        assert_eq!(tools[2]["_meta"], json!({ "x": 1, "anthropic/alwaysLoad": true }));
        assert!(!mark_core(&mut json!({ "result": { "content": [] } })));
    }

    #[test]
    fn a_secret_command_gets_its_time_after_the_approval() {
        let wait = |tool: &str, args: Value| reply_wait(&Call { id: String::new(), tool: tool.into(), args, pane_id: String::new(), cwd: None }).as_secs();
        let approve = APPROVE_WAIT.as_secs();
        assert_eq!(wait("run_with_secrets", json!({ "timeout_sec": 600 })), approve + 600);
        assert_eq!(wait("run_with_secrets", json!({ "timeout_sec": "90" })), approve + 90);
        assert_eq!(wait("run_with_secrets", json!({})), approve + 120);
        assert_eq!(wait("run_with_secrets", json!({ "timeout_sec": 99999 })), approve + 1800);
        assert_eq!(wait("list_panes", json!({})), 300);
        assert_eq!(wait("cloud_servers", json!({ "action": "create" })), ASK_WAIT.as_secs());
        assert_eq!(wait("cloud_servers", json!({ "action": "list" })), 300);
        // Agents' own limits on a tool call are set to a little over an `ask_user`'s.
        assert!(approve + 1800 < ASK_WAIT.as_secs());
    }

    #[test]
    fn a_read_waits_for_the_agent_to_stop_working() {
        assert!(PaneWait::of(&json!({})).is_none() && PaneWait::of(&json!({ "wait": 0 })).is_none());
        let mut w = PaneWait::of(&json!({ "wait": 60000 })).unwrap();
        // Just messaged: it hasn't said yet that it works.
        assert!(!w.poll("idle") && !w.poll("working"));
        assert!(w.poll("done"));
        assert!(w.note("done").starts_with("[done after "));
        // Just answered: it still says it needs input. Read once it had time to go on.
        let mut w = PaneWait::of(&json!({ "wait": 60000 })).unwrap();
        assert!(!w.poll("needs-input"));
        w.started -= PANE_SETTLE;
        assert!(w.poll("needs-input") && w.poll("idle"));
        let mut w = PaneWait::of(&json!({ "wait": 1 })).unwrap();
        std::thread::sleep(Duration::from_millis(5));
        assert!(w.poll("working") && w.note("working").starts_with("[still working"));
        assert_eq!(PaneWait::of(&json!({ "wait": 9e9 })).unwrap().max.as_millis() as u64, BG_WAIT_MAX);
    }

    #[test]
    fn only_the_conductor_is_gated() {
        let pw = || crate::browser::playwright_server("http://127.0.0.1:9");
        let gated = browser_server(pw(), &[], "home-orch");
        assert_eq!(gated.args[..3], ["mcp-filter".to_string(), String::new(), "--".to_string()]);
        assert!(gated.env.iter().any(|(k, v)| *k == GATE_ENV && v == "home-orch"));
        // Everyone's starts late, behind the filter too.
        let task = browser_server(pw(), &[], "p-123");
        assert_eq!(task.args[0], "mcp-filter");
        assert!(!task.env.iter().any(|(k, _)| *k == GATE_ENV));
    }
}

/// Formats `servers` (`name → { command, args, env }` or `{ url, headers }`) as Antigravity's
/// `mcp_config.json` (`{ "mcpServers": ... }`).
pub fn agy_mcp_config(servers: &serde_json::Map<String, Value>) -> Value {
    let mut out = serde_json::Map::new();
    for (name, spec) in servers {
        let mut entry = serde_json::Map::new();
        if let Some(url) = spec["serverUrl"].as_str().or_else(|| spec["url"].as_str()) {
            entry.insert("serverUrl".into(), json!(url));
            if let Some(headers) = spec.get("headers").filter(|v| v.as_object().is_some_and(|m| !m.is_empty())) {
                entry.insert("headers".into(), headers.clone());
            }
        } else if let Some(cmd) = spec["command"].as_str() {
            entry.insert("command".into(), json!(cmd));
            if let Some(args) = spec.get("args").filter(|v| v.as_array().is_some_and(|a| !a.is_empty())) {
                entry.insert("args".into(), args.clone());
            }
            if let Some(env) = spec.get("env").filter(|v| v.as_object().is_some_and(|m| !m.is_empty())) {
                entry.insert("env".into(), env.clone());
            }
        } else {
            continue;
        }
        // winfer's calls can wait on the user (`ask_user`) or a long `bg` read; Antigravity
        // defaults to 3 minutes per tool call.
        if name == "winfer" {
            entry.insert("timeoutSeconds".into(), json!(ASK_WAIT.as_secs() + 60));
        }
        // codegraph's single explore tool is meant to be eagerly loaded up front.
        if name == CODEGRAPH {
            entry.insert("tools".into(), json!({ "codegraph_explore": { "eager": true } }));
        }
        out.insert(name.clone(), Value::Object(entry));
    }
    json!({ "mcpServers": out })
}

/// Writes an Antigravity workspace directory (`<dir>/.agents/mcp_config.json`) under the system
/// temp directory so `agy --add-dir <dir>` loads these MCP servers without touching global or
/// project configs.
pub fn write_agy_mcp_dir(key: &str, servers: &serde_json::Map<String, Value>) -> std::io::Result<std::path::PathBuf> {
    let safe: String = key.chars().map(|c| if c.is_ascii_alphanumeric() || matches!(c, '-' | '_') { c } else { '_' }).collect();
    let dir = std::env::temp_dir().join("winfer-agy-mcp").join(if safe.is_empty() { "default" } else { &safe });
    let agents = dir.join(".agents");
    std::fs::create_dir_all(&agents)?;
    let bytes = serde_json::to_vec_pretty(&agy_mcp_config(servers)).unwrap_or_else(|_| b"{}".to_vec());
    std::fs::write(agents.join("mcp_config.json"), bytes)?;
    Ok(dir)
}

/// CLI arguments that register `servers` with an agent (Claude Code, Codex or Antigravity;
/// OpenCode and pi: [`agent_env`]).
pub fn agent_args(provider_id: &str, servers: &[Server]) -> Vec<String> {
    if servers.is_empty() {
        return Vec::new();
    }
    match provider_id {
        "agy" => {
            let map: serde_json::Map<String, Value> = servers
                .iter()
                .map(|s| {
                    let env: serde_json::Map<String, Value> = s.env.iter().map(|(k, v)| (k.to_string(), json!(v))).collect();
                    (s.name.to_string(), json!({ "command": s.command, "args": s.args, "env": env }))
                })
                .collect();
            let key = servers
                .iter()
                .find_map(|s| s.env.iter().find(|(k, _)| *k == "WINFER_PANE_ID").map(|(_, v)| v.clone()))
                .unwrap_or_else(|| format!("pid-{}", std::process::id()));
            match write_agy_mcp_dir(&key, &map) {
                Ok(dir) => vec!["--add-dir".into(), dir.to_string_lossy().into_owned()],
                Err(_) => Vec::new(),
            }
        }
        "claude" => {
            let config: serde_json::Map<String, Value> = servers
                .iter()
                .map(|s| {
                    let env: serde_json::Map<String, Value> = s
                        .env
                        .iter()
                        .map(|(k, v)| (k.to_string(), json!(v)))
                        .collect();
                    let mut entry = json!({ "command": s.command, "args": s.args, "env": env });
                    // Claude Code defers MCP tools behind a tool search; codegraph's one tool is
                    // meant to be at hand from the first prompt.
                    if s.name == CODEGRAPH {
                        entry["alwaysLoad"] = json!(true);
                    }
                    (s.name.to_string(), entry)
                })
                .collect();
            vec![
                "--mcp-config".into(),
                json!({ "mcpServers": config }).to_string(),
            ]
        }
        "codex" => servers
            .iter()
            .flat_map(|s| {
                let key = s.name.replace('-', "_");
                let env = s
                    .env
                    .iter()
                    .map(|(k, v)| format!("{k}={}", json!(v)))
                    .collect::<Vec<_>>()
                    .join(", ");
                let mut args = vec![
                    "-c".to_string(),
                    format!("mcp_servers.{key}.command={}", json!(s.command)),
                    "-c".into(),
                    format!("mcp_servers.{key}.args={}", json!(s.args)),
                ];
                if !env.is_empty() {
                    args.extend(["-c".into(), format!("mcp_servers.{key}.env={{{env}}}")]);
                }
                // winfer's calls can wait on the user (`ask_user`) or a long `bg` read; Codex
                // gives up on a tool call after a minute by default.
                if s.name == "winfer" {
                    args.extend(["-c".into(), format!("mcp_servers.{key}.tool_timeout_sec={}", ASK_WAIT.as_secs() + 60)]);
                }
                args
            })
            .collect(),
        _ => Vec::new(),
    }
}

/// Environment that registers `servers` (and winfer's status `plugin`, a directory) with an
/// agent configured through its environment (OpenCode reads extra config from
/// `OPENCODE_CONFIG_CONTENT`). `existing` is the variable's current value, if the user set one:
/// ours are added to it. pi's winfer extension registers the servers in `WINFER_PI_MCP`.
pub fn agent_env(provider_id: &str, servers: &[Server], plugin: Option<&str>, auto_approve: bool, existing: Option<&str>) -> Vec<(String, String)> {
    if provider_id == "pi" || provider_id == "winfer" {
        if servers.is_empty() {
            return Vec::new();
        }
        let config: serde_json::Map<String, Value> = servers
            .iter()
            .map(|s| {
                let env: serde_json::Map<String, Value> = s.env.iter().map(|(k, v)| (k.to_string(), json!(v))).collect();
                let mut entry = json!({ "command": s.command, "args": s.args, "env": env });
                // winfer code's Claude backend hands these to `--mcp-config` as they are.
                if s.name == CODEGRAPH {
                    entry["alwaysLoad"] = json!(true);
                }
                (s.name.to_string(), entry)
            })
            .collect();
        let var = if provider_id == "pi" { "WINFER_PI_MCP" } else { "WINFER_HARNESS_MCP" };
        return vec![(var.into(), Value::Object(config).to_string())];
    }
    if (servers.is_empty() && plugin.is_none() && !auto_approve) || provider_id != "opencode" {
        return Vec::new();
    }
    let mut config = existing
        .and_then(|text| serde_json::from_str::<Value>(text).ok())
        .filter(Value::is_object)
        .unwrap_or_else(|| json!({}));
    if !config["mcp"].is_object() {
        config["mcp"] = json!({});
    }
    for s in servers {
        let environment: serde_json::Map<String, Value> = s
            .env
            .iter()
            .map(|(k, v)| (k.to_string(), json!(v)))
            .collect();
        let command: Vec<&str> = std::iter::once(s.command.as_str()).chain(s.args.iter().map(String::as_str)).collect();
        config["mcp"][s.name] = json!({
            "type": "local",
            "command": command,
            "environment": environment,
            "enabled": true,
        });
    }
    if let Some(plugin) = plugin {
        if !config["plugins"].is_array() {
            config["plugins"] = json!([]);
        }
        config["plugins"].as_array_mut().expect("an array").push(json!(plugin));
    }
    // Like OpenCode 2's `--auto`: allow what the user's config doesn't explicitly set.
    if auto_approve {
        if !config["permission"].is_object() && !config["permission"].is_string() {
            config["permission"] = json!({});
        }
        if let Some(permission) = config["permission"].as_object_mut() {
            for tool in ["edit", "bash", "webfetch"] {
                permission.entry(tool).or_insert(json!("allow"));
            }
        }
    }
    vec![("OPENCODE_CONFIG_CONTENT".into(), config.to_string())]
}

#[cfg(test)]
mod tests {
    /// An agent a Teams message started must not read other chats or use secrets.
    #[test]
    fn an_agent_started_from_outside_only_hands_over_its_draft() {
        assert!(super::outside_may(crate::media::TEAMS_DRAFT) && super::outside_may(crate::media::PROJECT_STATUS));
        let hidden = super::hidden_outside();
        for tool in ["list_chats", "read_chat", "spawn_agent", "send_to_pane", "read_pane"] {
            assert!(!super::outside_may(tool) && hidden.iter().any(|h| h == tool), "{tool}");
        }
        // The app adds these; it offers such a pane only its draft tool, and they're refused here too.
        for tool in ["run_with_secrets", "list_secrets", "start_thread", "draft_teams_message", "bg", "edit"] {
            assert!(!super::outside_may(tool), "{tool}");
        }
    }


    /// What Claude models (`claude -p --mcp-config`) and Gemini models (`agy`, `.agents/mcp_config.json`)
    /// under WinferCode talk to: winfer's MCP stdio server. A screenshot the app answers with
    /// leaves it as an MCP image block, which both CLIs hand to their model as a picture.
    #[test]
    fn a_computer_screenshot_leaves_the_stdio_server_as_an_image_block() {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let hook = listener.local_addr().unwrap().to_string();
        let app = std::thread::spawn(move || {
            let (mut conn, _) = listener.accept().unwrap();
            let mut buf = Vec::new();
            let mut chunk = [0u8; 4096];
            // Headers, then the body by Content-Length.
            let body_at = loop {
                let n = conn.read(&mut chunk).unwrap();
                buf.extend_from_slice(&chunk[..n]);
                if let Some(at) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                    break at + 4;
                }
            };
            let head = String::from_utf8_lossy(&buf[..body_at]).to_ascii_lowercase();
            let len: usize = head.lines().find_map(|l| l.strip_prefix("content-length:")).map_or(0, |v| v.trim().parse().unwrap());
            while buf.len() < body_at + len {
                let n = conn.read(&mut chunk).unwrap();
                buf.extend_from_slice(&chunk[..n]);
            }
            let call: Value = serde_json::from_slice(&buf[body_at..body_at + len]).unwrap();
            assert_eq!(call["tool"], "computer_screenshot");
            let reply = json!({ "ok": true, "text": format!("Screenshot, 2×2 pixels.\n{IMAGE_MARKER}image/png;base64,iVBORw0K]") }).to_string();
            write!(conn, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}", reply.len()).unwrap();
        });
        let message = json!({ "jsonrpc": "2.0", "id": 7, "method": "tools/call", "params": { "name": "computer_screenshot", "arguments": { "intent": "look" } } });
        let out = handle(&message, &(hook, "token".into(), "conductor".into())).unwrap();
        app.join().unwrap();
        let content = &out["result"]["content"];
        assert_eq!(content[0], json!({ "type": "text", "text": "Screenshot, 2×2 pixels." }));
        assert_eq!(content[1], json!({ "type": "image", "data": "iVBORw0K", "mimeType": "image/png" }));
        assert_eq!(out["result"]["isError"], false);
    }

    #[test]
    fn screenshots_reach_the_agent_as_images() {
        let text = format!("Screenshot, 2×2 pixels.\n{IMAGE_MARKER}image/jpeg;base64,QUJD]");
        let c = reply_content("computer_screenshot", &Reply { ok: true, text: text.clone() });
        assert_eq!(c[0]["text"], "Screenshot, 2×2 pixels.");
        assert_eq!(c[1], json!({ "type": "image", "data": "QUJD", "mimeType": "image/jpeg" }));
        // Any other tool's text stays text, even with a marker in it (a pane could print one).
        let c = reply_content("read_pane", &Reply { ok: true, text });
        assert_eq!(c.as_array().unwrap().len(), 1);
        assert!(split_image("no picture").is_none());
        assert!(split_image(&format!("x {IMAGE_MARKER}text/html;base64,QUJD]")).is_none());
    }

    use super::*;

    #[test]
    fn opencode_gets_servers_through_its_config_env() {
        let servers = [Server {
            name: "winfer",
            command: "/app/winfer".into(),
            args: vec!["mcp-stdio".into()],
            env: vec![("WINFER_PANE_ID", "p-1".into())],
        }];
        let env = agent_env("opencode", &servers, Some("/data/opencode-plugin"), false, Some(r#"{"theme":"dark","mcp":{"mine":{"type":"remote"}},"plugins":["mine"]}"#));
        assert_eq!(env[0].0, "OPENCODE_CONFIG_CONTENT");
        let config: Value = serde_json::from_str(&env[0].1).unwrap();
        assert_eq!(config["theme"], "dark");
        assert_eq!(config["mcp"]["mine"]["type"], "remote");
        assert_eq!(config["mcp"]["winfer"]["command"], json!(["/app/winfer", "mcp-stdio"]));
        assert_eq!(config["mcp"]["winfer"]["environment"]["WINFER_PANE_ID"], "p-1");
        assert_eq!(config["plugins"], json!(["mine", "/data/opencode-plugin"]));
        assert!(agent_env("claude", &servers, None, false, None).is_empty());
        let env = agent_env("opencode", &servers, None, false, None);
        let config: Value = serde_json::from_str(&env[0].1).unwrap();
        assert!(config.get("plugins").is_none());
        assert!(config.get("permission").is_none());
    }

    #[test]
    fn opencode_1_auto_approves_through_its_config() {
        let env = agent_env("opencode", &[], None, true, Some(r#"{"permission":{"bash":"ask"}}"#));
        let config: Value = serde_json::from_str(&env[0].1).unwrap();
        assert_eq!(config["permission"], json!({"bash": "ask", "edit": "allow", "webfetch": "allow"}));
        assert!(agent_env("opencode", &[], None, false, None).is_empty());
    }

    #[test]
    fn pi_gets_servers_through_its_extension_env() {
        let servers = [Server {
            name: "winfer",
            command: "/app/winfer".into(),
            args: vec!["mcp-stdio".into()],
            env: vec![("WINFER_PANE_ID", "p-1".into())],
        }];
        assert!(agent_env("pi", &[], None, false, None).is_empty());
        let env = agent_env("pi", &servers, None, false, None);
        assert_eq!(env[0].0, "WINFER_PI_MCP");
        let config: Value = serde_json::from_str(&env[0].1).unwrap();
        assert_eq!(config["winfer"]["command"], "/app/winfer");
        assert_eq!(config["winfer"]["args"], json!(["mcp-stdio"]));
        assert_eq!(config["winfer"]["env"]["WINFER_PANE_ID"], "p-1");
    }

    #[cfg(unix)]
    #[test]
    fn bg_calls_run_in_the_app_scoped_to_their_pane() {
        let call = |pane: &str, args: Value| bg_call(&Call { id: String::new(), tool: "bg".into(), args, pane_id: pane.into(), cwd: Some(std::env::temp_dir().to_string_lossy().into_owned()) });
        let r = call("p-a", json!({ "action": "start", "cmd": "echo hi; sleep 30", "until": "hi", "wait": 999_999 }));
        assert!(r.ok && r.text.contains("hi"), "{}", r.text);
        let id = r.text.split_whitespace().nth(1).unwrap().to_string();
        // Another pane neither sees nor controls it.
        assert!(!call("p-b", json!({ "action": "list" })).text.contains(&id));
        assert!(!call("p-b", json!({ "action": "stop", "id": id })).ok);
        assert!(call("p-a", json!({ "action": "list" })).text.contains(&id));
        // Closing the pane ends it.
        crate::harness::bg::stop_owner("p-a");
        assert!(!call("p-a", json!({ "action": "list" })).text.contains(&id));
    }

    fn env() -> (String, String, String) {
        ("127.0.0.1:1".into(), "t".into(), "p-1".into())
    }

    #[test]
    fn speaks_mcp_lifecycle() {
        let init = handle(&json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": { "protocolVersion": "2025-06-18" } }), &env()).unwrap();
        assert_eq!(init["result"]["protocolVersion"], "2025-06-18");
        assert!(init["result"]["capabilities"]["tools"].is_object());
        assert!(
            handle(
                &json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }),
                &env()
            )
            .is_none()
        );

        let list = handle(
            &json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" }),
            &env(),
        )
        .unwrap();
        let names: Vec<&str> = list["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["name"].as_str().unwrap())
            .collect();
        assert_eq!(
            names,
            [
                "list_panes",
                "read_pane",
                "send_to_pane",
                "spawn_agent",
                "open_url",
                "open_file",
                "notify_user",
                "ask_user",
                "usage_status",
                "wait_for_usage_reset",
                "list_chats",
                "read_chat",
                "visualize",
                "show_image",
                "show_html",
                "bg"
            ]
        );

        let unknown = handle(
            &json!({ "jsonrpc": "2.0", "id": 3, "method": "resources/list" }),
            &env(),
        )
        .unwrap();
        assert_eq!(unknown["error"]["code"], -32601);
    }

    #[test]
    fn tool_errors_are_reported_not_thrown() {
        // Nothing listens on port 1: the call must come back as an MCP tool error.
        let res = handle(&json!({ "jsonrpc": "2.0", "id": 4, "method": "tools/call", "params": { "name": "list_panes", "arguments": {} } }), &env()).unwrap();
        assert_eq!(res["result"]["isError"], true);
        assert!(
            res["result"]["content"][0]["text"]
                .as_str()
                .unwrap()
                .contains("couldn't reach winfer")
        );
    }

    #[test]
    fn hides_tools_from_lists_only() {
        let hidden = ["browser_drag".to_string(), "kb_save".to_string()];
        let mut list = json!({ "jsonrpc": "2.0", "id": 1, "result": { "tools": [{ "name": "browser_click" }, { "name": "browser_drag" }, { "name": "kb_save" }] } });
        assert!(hide_tools(&mut list, &hidden));
        assert_eq!(list["result"]["tools"], json!([{ "name": "browser_click" }]));
        // Nothing to hide, or not a list: left alone.
        assert!(!hide_tools(&mut list, &hidden));
        let mut call = json!({ "jsonrpc": "2.0", "id": 2, "result": { "content": [] } });
        assert!(!hide_tools(&mut call, &hidden));
    }

    #[test]
    fn filters_a_server_through_this_binary() {
        let server = || Server { name: "winfer-browser", command: "cmd".into(), args: vec!["/c".into(), "npx".into()], env: Vec::new() };
        let wrapped = filtered(server(), &["browser_drag".into(), "browser_drop".into()]);
        assert_eq!(wrapped.command, std::env::current_exe().unwrap().to_string_lossy());
        assert_eq!(wrapped.args, ["mcp-filter", "browser_drag,browser_drop", "--", "cmd", "/c", "npx"]);
        // Nothing hidden: started as it is.
        assert_eq!(filtered(server(), &[]).command, "cmd");
    }

    #[test]
    fn registers_servers_per_cli() {
        let servers = [Server {
            name: "winfer",
            command: "/app/winfer".into(),
            args: vec!["mcp-stdio".into()],
            env: vec![("WINFER_PANE_ID", "p-1".into())],
        }];
        let claude = agent_args("claude", &servers);
        let config: Value = serde_json::from_str(&claude[1]).unwrap();
        assert_eq!(
            config["mcpServers"]["winfer"]["env"]["WINFER_PANE_ID"],
            "p-1"
        );
        let codex = agent_args("codex", &servers);
        assert!(codex.contains(&r#"mcp_servers.winfer.command="/app/winfer""#.to_string()));
        assert!(codex.contains(&r#"mcp_servers.winfer.env={WINFER_PANE_ID="p-1"}"#.to_string()));
        assert!(codex.contains(&"mcp_servers.winfer.tool_timeout_sec=3660".to_string()));
        let agy = agent_args("agy", &servers);
        assert_eq!(agy.len(), 2);
        assert_eq!(agy[0], "--add-dir");
        let agy_cfg: Value = serde_json::from_str(&std::fs::read_to_string(std::path::Path::new(&agy[1]).join(".agents/mcp_config.json")).unwrap()).unwrap();
        assert_eq!(agy_cfg["mcpServers"]["winfer"]["command"], "/app/winfer");
        assert_eq!(agy_cfg["mcpServers"]["winfer"]["args"], json!(["mcp-stdio"]));
        assert_eq!(agy_cfg["mcpServers"]["winfer"]["env"]["WINFER_PANE_ID"], "p-1");
        assert_eq!(agy_cfg["mcpServers"]["winfer"]["timeoutSeconds"], 3660);
        let _ = std::fs::remove_dir_all(&agy[1]);
        assert!(config["mcpServers"]["winfer"].get("alwaysLoad").is_none());
        let cg = [Server { name: CODEGRAPH, command: "/bin/codegraph".into(), args: vec!["serve".into(), "--mcp".into()], env: Vec::new() }];
        let config: Value = serde_json::from_str(&agent_args("claude", &cg)[1]).unwrap();
        assert_eq!(config["mcpServers"]["codegraph"]["alwaysLoad"], true);
        let agy_cg = agent_args("agy", &cg);
        let agy_cg_cfg: Value = serde_json::from_str(&std::fs::read_to_string(std::path::Path::new(&agy_cg[1]).join(".agents/mcp_config.json")).unwrap()).unwrap();
        assert_eq!(agy_cg_cfg["mcpServers"]["codegraph"]["tools"]["codegraph_explore"]["eager"], true);
        let _ = std::fs::remove_dir_all(&agy_cg[1]);
    }

    #[test]
    fn finds_the_codegraph_index_up_to_the_repo_root() {
        let dir = std::env::temp_dir().join(format!("winfer-cg-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("repo/.codegraph")).unwrap();
        std::fs::create_dir_all(dir.join("repo/src/deep")).unwrap();
        std::fs::create_dir_all(dir.join("other/.git")).unwrap();
        std::fs::write(dir.join("repo/.codegraph/codegraph.db"), "").unwrap();
        assert_eq!(codegraph_root(&dir.join("repo/src/deep")), Some(dir.join("repo")));
        assert_eq!(codegraph_root(&dir.join("repo")), Some(dir.join("repo")));
        assert_eq!(codegraph_root(&dir.join("other")), None);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
