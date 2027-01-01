//! Grok Build, and the Cursor CLI that became part of it: `grok agent stdio` and `cursor-agent acp`
//! are the same Agent Client Protocol server, run through winfer's ACP client ([`super::acp`]).
//!
//! Model, effort and speed are the session's config options and plan mode is an ACP session mode.
//! Questions, plan approvals, compaction and subagents come as Grok's own `_x.ai/*` extensions.
//! The server asks before edits and commands (`yoloMode` off, whatever the user's config says),
//! so the client can decide per mode.
//!
//! A `cursor-agent` from before the two merged is run by [`super::cursor`] instead; see [`unified`].

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use super::acp::{self, Agent, Call, Ctx, Reply, content_text};
use super::{In, Kind, LineProcess, Opts};
use crate::harness::event::{Approval, Compacted, Compaction, Ev, Events, Mode, ModelInfo, Question, TaskEv, Todo};
use crate::harness::tools::{short_path, strip_ansi};

/// Ends the spec of a model's fast twin (`grok/grok-4.7-fast`): the same model with its `fast` option on.
const FAST: &str = "-fast";

/// How long the CLI gets to list its models.
const LIST_TIMEOUT: Duration = Duration::from_secs(10);

/// The program and arguments that start the ACP server of `kind` (Grok or Cursor).
fn server(kind: Kind) -> (&'static str, Vec<String>) {
    match kind {
        Kind::Cursor => ("cursor-agent", vec!["acp".into()]),
        _ => ("grok", vec!["agent".into(), "stdio".into()]),
    }
}

/// The models Grok Build offers, as `grok/<model>` specs; empty when it isn't installed or signed in.
pub fn models() -> Vec<ModelInfo> {
    list(Kind::Grok)
}

/// The models `kind`'s CLI offers, from its answer to `initialize` (no session is opened).
pub(super) fn list(kind: Kind) -> Vec<ModelInfo> {
    let (program, args) = server(kind);
    if crate::env::find_command(program).is_none() {
        return Vec::new();
    }
    initialize(program, &args).map(|r| models_of(kind, &r)).unwrap_or_default()
}

/// Starts the server just for its answer to `initialize`.
fn initialize(program: &str, args: &[String]) -> Option<Value> {
    let (tx, rx) = channel();
    let mut proc = LineProcess::spawn(program, args, &[], &std::env::temp_dir(), tx).ok()?;
    let hello = json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
        "protocolVersion": 1, "clientCapabilities": {}, "clientInfo": { "name": "winfer", "version": env!("CARGO_PKG_VERSION") } } });
    let answer = proc.write(&hello).ok().and_then(|()| {
        let until = Instant::now() + LIST_TIMEOUT;
        loop {
            match rx.recv_timeout(until.saturating_duration_since(Instant::now())) {
                Ok(In::Line(line)) => {
                    let Ok(v) = serde_json::from_str::<Value>(&line) else { continue };
                    if v["id"] == 1 {
                        break Some(v["result"].clone());
                    }
                }
                Ok(In::Cmd(_)) => {}
                Ok(In::Closed) | Err(_) => break None,
            }
        }
    });
    proc.kill_tree();
    answer
}

/// The catalogue in an `initialize` answer (`_meta.modelState`), each model with the efforts it
/// takes, and a fast twin for the ones with a speed option.
fn models_of(kind: Kind, init: &Value) -> Vec<ModelInfo> {
    // Signed out it still names one ("Auto"), which can't run.
    let signed_out = init["_meta"]["defaultAuthMethodId"].is_null();
    let mut out = Vec::new();
    for m in init["_meta"]["modelState"]["availableModels"].as_array().into_iter().flatten() {
        let Some(id) = m["modelId"].as_str().filter(|id| !id.is_empty() && !(signed_out && *id == "default")) else { continue };
        let label = m["name"].as_str().filter(|n| !n.is_empty()).unwrap_or(id).to_string();
        let meta = &m["_meta"];
        let efforts: Vec<String> = meta["reasoningEfforts"].as_array().into_iter().flatten().filter_map(|e| e["value"].as_str().map(String::from)).collect();
        let about = m["description"].as_str().map(str::trim).filter(|d| !d.is_empty()).unwrap_or(id);
        let model = ModelInfo { spec: format!("{}/{id}", kind.id()), label, detail: format!("{} · {about}", kind.label()), efforts: Some(efforts) };
        let fast = meta["modelOptions"].as_array().into_iter().flatten().any(|o| o["id"] == "fast");
        let twin = fast.then(|| ModelInfo { spec: format!("{}{FAST}", model.spec), label: format!("{} (Fast)", model.label), ..model.clone() });
        out.push(model);
        out.extend(twin);
    }
    out
}

/// What [`unified`] found out, by the program's real path (an update installs a new one).
static UNIFIED: LazyLock<Mutex<HashMap<PathBuf, bool>>> = LazyLock::new(Default::default);

fn cursor_path() -> Option<PathBuf> {
    let path = crate::env::find_command("cursor-agent")?;
    Some(path.canonicalize().unwrap_or(path))
}

/// Whether the installed `cursor-agent` is the one that is Grok Build too. Asks it for its
/// version the first time, which takes a moment.
pub(crate) fn unified() -> bool {
    let Some(path) = cursor_path() else { return false };
    if let Some(known) = UNIFIED.lock().unwrap().get(&path) {
        return *known;
    }
    // Not remembered when it didn't answer.
    let Some(version) = super::cursor::run_with_timeout(&["--version"], None, Duration::from_secs(8)) else { return false };
    let is = is_unified(&version);
    UNIFIED.lock().unwrap().insert(path, is);
    is
}

/// [`unified`], if it's known already (never waits).
pub(super) fn known_unified() -> bool {
    cursor_path().is_some_and(|p| UNIFIED.lock().unwrap().get(&p).copied().unwrap_or(false))
}

/// `grok 2.0.31 (6601fc1d2a9d, public 1.0.122) [unified]`; Cursor's own CLI says just a date and a hash.
fn is_unified(version: &str) -> bool {
    version.trim_start().starts_with("grok ")
}

/// A model spec's model, and whether it's the fast twin.
fn split_fast(spec: &str) -> (&str, bool) {
    match spec.strip_suffix(FAST).filter(|m| !m.is_empty()) {
        Some(model) => (model, true),
        None => (spec, false),
    }
}

/// An MCP call's server and tool (`winfer__usage_status`).
fn mcp_tool(input: &Value) -> Option<(&str, &str)> {
    input["tool_name"].as_str()?.split_once("__").filter(|(s, t)| !s.is_empty() && !t.is_empty())
}

/// Claude Code's names for Grok's tools, so their cards look the same.
fn display_name(name: &str, input: &Value) -> String {
    if name == "use_tool" {
        if let Some((server, tool)) = mcp_tool(input) {
            return format!("{server} · {tool}");
        }
    }
    match name {
        "run_terminal_command" => "Bash",
        "read_file" => "Read",
        "write" => "Write",
        "search_replace" => "Edit",
        "grep" => "Grep",
        "list_dir" => "List",
        "web_search" => "WebSearch",
        "web_fetch" => "WebFetch",
        "spawn_subagent" => "Agent",
        "todo_write" => "Todos",
        "ask_user_question" => "Question",
        "CreatePlan" | "exit_plan_mode" => "Plan",
        "search_tool" => "Search tools",
        other => other,
    }
    .to_string()
}

/// A one-line summary of a tool call; empty leaves it to Grok's own title.
fn title(name: &str, input: &Value) -> String {
    let s = |k: &str| input[k].as_str().unwrap_or("").to_string();
    let t = match name {
        "run_terminal_command" => s("command"),
        "read_file" | "write" | "search_replace" | "list_dir" => path_of(input).map(short_path).unwrap_or_default(),
        "grep" => format!("{} {}", s("pattern"), path_of(input).map(short_path).unwrap_or_default()).trim().to_string(),
        "web_search" | "search_tool" => s("query"),
        "web_fetch" => s("url"),
        "spawn_subagent" => s("description"),
        "todo_write" => "update todos".into(),
        "ask_user_question" => input["questions"][0]["question"].as_str().unwrap_or("").to_string(),
        "use_tool" => match mcp_tool(input) {
            Some(("winfer", "bg")) => crate::harness::tools::title("bg", &input["tool_input"]),
            Some((_, tool)) => super::claude::title(tool, &input["tool_input"]),
            None => String::new(),
        },
        _ => String::new(),
    };
    t.lines().next().unwrap_or("").to_string()
}

fn path_of(input: &Value) -> Option<&str> {
    ["target_file", "file_path", "path", "target_directory"].iter().find_map(|k| input[*k].as_str()).filter(|p| !p.is_empty())
}

/// The tool a call names (`_meta["x.ai/tool"].name`; its `title` becomes a sentence later on).
fn call_name(call: &Value) -> Option<&str> {
    call["_meta"]["x.ai/tool"]["name"].as_str().filter(|n| !n.is_empty())
}

/// A call's output: its text, else what its raw result holds (a running command's bytes so far,
/// an MCP tool's answer).
fn output(update: &Value) -> String {
    let text = content_text(&update["content"]);
    if !text.is_empty() {
        // A subagent's report ends with notes for the model (its id, how to go on with it).
        let text = text.split_once("\n\n<subagent_meta>").map_or(text.as_str(), |(report, _)| report);
        return strip_ansi(text);
    }
    let raw = &update["rawOutput"];
    match &raw["output"] {
        // Cut in the middle once it's long: no longer what was shown plus more.
        Value::Array(bytes) if raw["truncated"] != true => {
            let bytes: Vec<u8> = bytes.iter().filter_map(|b| b.as_u64().and_then(|b| u8::try_from(b).ok())).collect();
            strip_ansi(&String::from_utf8_lossy(&bytes))
        }
        // `{ "OkayOutput": "…" }`, or the error under another name.
        Value::Object(o) => o.values().find_map(Value::as_str).unwrap_or("").to_string(),
        _ => raw["content"].as_str().unwrap_or("").to_string(),
    }
}

/// A plan without the front matter (name, todos) Grok keeps in its plan files.
fn plan_body(plan: &str) -> &str {
    plan.strip_prefix("---\n").and_then(|rest| rest.split_once("\n---\n")).map_or(plan, |(_, body)| body).trim()
}

/// A subagent: a child session of Grok's, its updates sent along with the main one's.
struct Child {
    /// The running calls in it, by id, with what their cards last said.
    calls: HashMap<String, (String, String)>,
    tools: u64,
}

/// Grok Build as an ACP [`Agent`].
pub struct Grok {
    kind: Kind,
    /// Names of the MCP servers winfer attached: their tools don't ask.
    mcp: Vec<String>,
    /// Context windows by model id.
    windows: HashMap<String, u64>,
    /// `spawn_subagent` calls whose session hasn't started yet: (call id, description, prompt).
    spawns: Vec<(String, String, String)>,
    /// The turn's `spawn_subagent` calls seen so far, by id.
    spawned: HashSet<String>,
    /// Running subagents by session id, which is their task's id too.
    children: HashMap<String, Child>,
}

impl Grok {
    fn new(kind: Kind, opts: &Opts) -> Self {
        Grok { kind, mcp: opts.mcp.keys().cloned().collect(), windows: HashMap::new(), spawns: Vec::new(), spawned: HashSet::new(), children: HashMap::new() }
    }

    fn subagent_started(&mut self, cx: &Ctx, u: &Value) {
        let Some(id) = u["child_session_id"].as_str() else { return };
        let description = u["description"].as_str().unwrap_or("").to_string();
        let call = self.spawns.iter().position(|(_, d, _)| *d == description).map(|i| self.spawns.remove(i));
        self.children.insert(id.to_string(), Child { calls: HashMap::new(), tools: 0 });
        let (tool_id, prompt) = call.map(|(id, _, prompt)| (id, prompt)).unzip();
        cx.emit(Ev::Task(TaskEv {
            id: id.to_string(),
            tool_id,
            title: Some(description.clone()),
            description: Some(description),
            agent: Some(u["subagent_type"].as_str().unwrap_or("general-purpose").to_string()),
            model: u["model"].as_str().map(String::from),
            prompt,
            status: Some("running".into()),
            ..Default::default()
        }));
    }

    fn subagent_ended(&mut self, cx: &Ctx, u: &Value) {
        let Some(id) = u["child_session_id"].as_str() else { return };
        let Some(child) = self.children.remove(id) else { return };
        for call in child.calls.into_keys() {
            sub(cx, id, Ev::ToolEnd { id: call, ok: false, output: "Ended with the subagent.".into(), diff: None });
        }
        let status = match u["status"].as_str() {
            Some("completed") => "completed",
            Some("cancelled" | "canceled" | "stopped") => "stopped",
            _ => "failed",
        };
        cx.emit(Ev::Task(TaskEv { id: id.to_string(), tools: u["tool_calls"].as_u64().or(Some(child.tools)), status: Some(status.into()), ..Default::default() }));
    }
}

fn sub(cx: &Ctx, task: &str, ev: Ev) {
    cx.emit(Ev::Sub { task: task.to_string(), ev: Box::new(ev) });
}

impl Agent for Grok {
    fn name(&self) -> &'static str {
        self.kind.label()
    }

    fn explain(&self, error: &str) -> String {
        if super::needs_sign_in(error) { format!("not signed in. Run `{} login` in a terminal, then send your message again.", server(self.kind).0) } else { error.to_string() }
    }

    fn command(&self, _opts: &Opts) -> (String, Vec<String>, Vec<(String, String)>) {
        let (program, args) = server(self.kind);
        (program.into(), args, Vec::new())
    }

    fn model(&self, spec: &str) -> (String, Option<String>) {
        (split_fast(spec).0.to_string(), None)
    }

    /// The speed is always set: the user's own config may have a model fast by default, and the
    /// picker says which one runs.
    fn extra_options(&self, spec: &str) -> Vec<(&'static str, String)> {
        if spec.is_empty() { Vec::new() } else { vec![("fast", split_fast(spec).1.to_string())] }
    }

    fn shown_model(&self, current: &str, config: &Value) -> String {
        let fast = config.as_array().into_iter().flatten().any(|o| o["id"] == "fast" && o["currentValue"] == "true");
        if fast { format!("{current}{FAST}") } else { current.to_string() }
    }

    fn effort_option(&self) -> &'static str {
        "reasoning_effort"
    }

    fn mode_value(&self, mode: Mode) -> &'static str {
        if mode.plans() { "plan" } else { "default" }
    }

    fn system_meta(&self, system: &str) -> Option<Value> {
        Some(json!({ "rules": system }))
    }

    fn session_meta(&self) -> Option<Value> {
        Some(json!({ "yoloMode": false, "autoMode": false }))
    }

    fn on_init(&mut self, result: &Value) {
        for m in result["_meta"]["modelState"]["availableModels"].as_array().into_iter().flatten() {
            let window = m["_meta"]["contextWindow"].as_u64().or(m["_meta"]["totalContextTokens"].as_u64());
            if let (Some(id), Some(window)) = (m["modelId"].as_str(), window) {
                self.windows.insert(id.to_string(), window);
            }
        }
    }

    fn call_name<'v>(&self, call: &'v Value) -> Option<&'v str> {
        call_name(call)
    }

    fn output(&self, update: &Value) -> String {
        output(update)
    }

    /// `_meta.usage`, whose input counts the cache (and whose output counts the reasoning).
    fn turn_usage(&self, result: &Value) -> Value {
        let u = &result["_meta"]["usage"];
        if !u.is_object() {
            return Value::Null;
        }
        let n = |k: &str| u[k].as_u64().unwrap_or(0);
        let (cached, written) = (n("cachedReadTokens"), n("cacheCreationTokens"));
        let mut usage = json!({ "inputTokens": n("inputTokens").saturating_sub(cached + written), "cachedReadTokens": cached, "outputTokens": n("outputTokens") });
        if written > 0 {
            usage["cachedWriteTokens"] = json!(written);
        }
        usage
    }

    fn context(&self, result: &Value, model: &str) -> Option<(u64, u64)> {
        let used = result["_meta"]["totalTokens"].as_u64().filter(|n| *n > 0)?;
        Some((used, self.windows.get(model).copied().unwrap_or(0)))
    }

    fn tool_name(&self, name: &str, input: &Value) -> String {
        display_name(name, input)
    }

    fn tool_title(&self, name: &str, input: &Value) -> String {
        title(name, input)
    }

    /// "winfer__usage_status" under a "winfer · usage_status" card, or a tool's bare name.
    fn hides_title(&self, title: &str) -> bool {
        title.contains("__") || title == "use_tool" || title == "CreatePlan"
    }

    fn todos(&self, name: &str, input: &Value) -> Option<Vec<Todo>> {
        // A merge names only the steps it changes; the whole plan follows as ACP's `plan`.
        if name != "todo_write" || input["merge"] == true {
            return None;
        }
        let text = |v: &Value| v.as_str().unwrap_or("").to_string();
        let todos: Vec<Todo> = input["todos"].as_array()?.iter().map(|t| Todo { content: text(&t["content"]), status: text(&t["status"]) }).collect();
        (!todos.is_empty()).then_some(todos)
    }

    /// winfer's own MCP tools (attached for this session) don't ask.
    fn auto_allow(&self, name: &str, input: &Value) -> bool {
        name == "use_tool" && mcp_tool(input).is_some_and(|(server, _)| self.mcp.iter().any(|m| m == server))
    }

    fn path_of<'v>(&self, input: &'v Value) -> Option<&'v str> {
        path_of(input)
    }

    fn on_tool(&mut self, _cx: &Ctx, id: &str, call: &mut Call) {
        if call.name != "spawn_subagent" {
            return;
        }
        let Some(description) = call.input["description"].as_str() else { return };
        // Not marked as a subagent: its task goes by its session's id, and Grok says when it ends.
        if !self.spawned.insert(id.to_string()) {
            return;
        }
        self.spawns.push((id.to_string(), description.to_string(), call.input["prompt"].as_str().unwrap_or("").to_string()));
    }

    fn on_tool_end(&mut self, _cx: &Ctx, id: &str, _call: &Call, _ok: bool, _output: &str, _update: &Value) {
        self.spawns.retain(|(call, ..)| call != id);
    }

    fn on_turn_end(&mut self, _cx: &Ctx, _ok: bool) {
        self.spawns.clear();
        self.spawned.clear();
    }

    fn ask(&mut self, method: &str, params: &Value) -> Option<Approval> {
        match method {
            "_x.ai/ask_user_question" => {
                let questions = Question::parse_all(params);
                let title = questions.first()?.question.clone();
                Some(Approval { tool: "Question".into(), title, questions, ..Default::default() })
            }
            "_x.ai/exit_plan_mode" => {
                let plan = plan_body(params["planContent"].as_str().unwrap_or(""));
                Some(Approval {
                    tool: "ExitPlanMode".into(),
                    title: "approve the plan and start working".into(),
                    plan_file: save_plan(params["sessionId"].as_str().unwrap_or("plan"), plan),
                    input: Some(json!({ "plan": plan })),
                    ..Default::default()
                })
            }
            _ => None,
        }
    }

    fn reply(&self, method: &str, params: &Value, reply: Reply) -> Value {
        match (method, reply) {
            ("_x.ai/ask_user_question", Reply::Answers(answers)) => {
                let questions = params["questions"].as_array().into_iter().flatten();
                let answers: serde_json::Map<String, Value> = questions
                    .zip(answers)
                    .map(|(q, a)| {
                        let picked: Vec<&str> = if q["multiSelect"] == true { a.split(", ").collect() } else { vec![a.as_str()] };
                        (q["question"].as_str().unwrap_or("").to_string(), json!(picked))
                    })
                    .collect();
                json!({ "outcome": "accepted", "answers": answers })
            }
            ("_x.ai/exit_plan_mode", Reply::Allow | Reply::Answers(_)) => json!({ "outcome": "approved" }),
            _ => json!({ "outcome": "cancelled" }),
        }
    }

    fn on_notification(&mut self, cx: &Ctx, method: &str, params: &Value) {
        if method != "_x.ai/session_notification" || params["sessionId"].as_str() != cx.session {
            return;
        }
        let u = &params["update"];
        match u["sessionUpdate"].as_str().unwrap_or("") {
            "auto_compact_started" => cx.emit(Ev::Compaction(Compaction::Started)),
            "auto_compact_completed" => {
                let n = |k: &str| u[k].as_u64();
                cx.emit(Ev::Compaction(Compaction::Done(Compacted { before: n("tokens_before"), after: n("tokens_after"), kept: None, ms: n("elapsed_ms") })));
            }
            // Stopped by the user, it says just that nothing changed.
            "auto_compact_failed" => cx.emit(Ev::Compaction(Compaction::Failed(u["error"].as_str().filter(|e| *e != "the conversation is unchanged").map(String::from)))),
            "auto_compact_cancelled" => cx.emit(Ev::Compaction(Compaction::Failed(None))),
            "subagent_spawned" => self.subagent_started(cx, u),
            "subagent_finished" => self.subagent_ended(cx, u),
            _ => {}
        }
    }

    fn on_child_update(&mut self, cx: &Ctx, session: &str, u: &Value) {
        let Some(child) = self.children.get_mut(session) else { return };
        let text = || u["content"]["text"].as_str().unwrap_or("").to_string();
        // A new block after each tool call.
        let block = format!("{session}-{}", child.tools);
        match u["sessionUpdate"].as_str().unwrap_or("") {
            "agent_message_chunk" => sub(cx, session, Ev::TextDelta { id: block, text: text() }),
            "agent_thought_chunk" => sub(cx, session, Ev::ReasoningDelta { id: format!("{block}-r"), text: text() }),
            "tool_call" | "tool_call_update" => {
                let Some(id) = u["toolCallId"].as_str() else { return };
                let status = u["status"].as_str().unwrap_or("");
                if let Some(name) = call_name(u).filter(|_| !matches!(status, "completed" | "failed")) {
                    let input = &u["rawInput"];
                    let card = (display_name(name, input), title(name, input));
                    let known = child.calls.insert(id.to_string(), card.clone());
                    if known.as_ref() != Some(&card) {
                        if known.is_none() {
                            child.tools += 1;
                            let last = format!("{} {}", card.0, card.1).trim_end().to_string();
                            cx.emit(Ev::Task(TaskEv { id: session.to_string(), tools: Some(child.tools), last: Some(last), ..Default::default() }));
                        }
                        sub(cx, session, Ev::ToolStart { id: id.to_string(), name: card.0, title: card.1, input: input.clone() });
                    }
                }
                if matches!(status, "completed" | "failed") && child.calls.remove(id).is_some() {
                    sub(cx, session, Ev::ToolEnd { id: id.to_string(), ok: status == "completed", output: output(u), diff: None });
                }
            }
            _ => {}
        }
    }

    fn asking_task(&self, params: &Value) -> Option<String> {
        let asking = params["toolCall"]["_meta"]["x.ai/requestingSessionId"].as_str().or(params["sessionId"].as_str())?;
        self.children.contains_key(asking).then(|| asking.to_string())
    }

    fn on_exit(&mut self, cx: &Ctx) {
        for id in std::mem::take(&mut self.children).into_keys() {
            cx.emit(Ev::Task(TaskEv { id, status: Some("stopped".into()), ..Default::default() }));
        }
    }
}

/// Saves a plan to a file of its own, for the app to show beside the approval.
fn save_plan(session: &str, plan: &str) -> Option<String> {
    if plan.is_empty() {
        return None;
    }
    let dir = crate::harness::config::dir().join("plans");
    std::fs::create_dir_all(&dir).ok()?;
    let name: String = session.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-').collect();
    let path = dir.join(format!("{name}.md"));
    std::fs::write(&path, format!("{plan}\n")).ok()?;
    Some(path.to_string_lossy().into_owned())
}

/// Runs a session on Grok Build, or on the Cursor CLI that is Grok Build ([`unified`]).
pub fn run(kind: Kind, opts: Opts, rx: Receiver<In>, me: Sender<In>, events: Events) {
    acp::run(Grok::new(kind, &opts), opts, rx, me, events);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::harness::event::{Cmd, Decision, UserMsg};

    fn bridge(mode: Mode, model: &str) -> (acp::Client<Grok>, Receiver<Ev>) {
        let (tx, rx) = channel();
        let mut mcp = serde_json::Map::new();
        mcp.insert("winfer".into(), json!({ "command": "winfer" }));
        let opts = Opts {
            cwd: "/tmp".into(),
            model: model.into(),
            effort: None,
            ultracode: false,
            mode,
            resume: None,
            system: Some("Be brief.".into()),
            mcp,
            allowed_commands: Vec::new(),
            trim_at: 0,
            compact_at: 0,
            bg_owner: String::new(),
            sub_model: None,
            sub_effort: None,
            account: None,
        };
        (acp::Client::new(Grok::new(Kind::Grok, &opts), &opts, tx), rx)
    }

    /// `initialize` as grok 2.0.31 answers it, cut to three models.
    fn init() -> Value {
        let efforts = json!([{ "value": "low" }, { "value": "high" }, { "value": "xhigh" }]);
        json!({
            "protocolVersion": 1,
            "agentCapabilities": { "loadSession": true, "sessionCapabilities": { "resume": {} } },
            "_meta": { "defaultAuthMethodId": "cached_token", "modelState": { "currentModelId": "grok-4.7", "availableModels": [
                { "modelId": "default", "name": "Auto", "description": "Balanced", "_meta": { "totalContextTokens": 256000 } },
                { "modelId": "grok-4.7", "name": "Grok 4.7", "description": "Most powerful", "_meta": { "totalContextTokens": 256000, "contextWindow": 500000, "reasoningEfforts": efforts, "modelOptions": [{ "id": "fast" }] } },
                { "modelId": "grok-4.6", "name": "Grok 4.6", "_meta": { "totalContextTokens": 256000, "reasoningEfforts": efforts } },
            ] } },
        })
    }

    fn config(model: &str, fast: &str) -> Value {
        json!([
            { "id": "model", "currentValue": model, "options": [] },
            { "id": "reasoning_effort", "currentValue": "high", "options": [{ "value": "low" }, { "value": "high" }] },
            { "id": "fast", "currentValue": fast, "options": [{ "value": "false" }, { "value": "true" }] },
        ])
    }

    fn answer(c: &mut acp::Client<Grok>, to: &Value, result: Value) {
        c.on_message(&json!({ "jsonrpc": "2.0", "id": to["id"], "result": result }));
    }

    /// Opens the session: `initialize` and `session/new` answered, its settings left in the outbox.
    fn open(c: &mut acp::Client<Grok>, now: &str, fast: &str) -> Value {
        c.start();
        let hello = c.outbox.remove(0);
        answer(c, &hello, init());
        let new = c.outbox.remove(0);
        assert_eq!(new["method"], "session/new");
        let modes = json!({ "currentModeId": "default", "availableModes": [{ "id": "default" }, { "id": "plan" }, { "id": "ask" }] });
        answer(c, &new, json!({ "sessionId": "s1", "modes": modes, "configOptions": config(now, fast) }));
        new
    }

    fn update(session: &str, update: Value) -> Value {
        json!({ "jsonrpc": "2.0", "method": "session/update", "params": { "sessionId": session, "update": update } })
    }

    fn notification(update: Value) -> Value {
        json!({ "jsonrpc": "2.0", "method": "_x.ai/session_notification", "params": { "sessionId": "s1", "update": update } })
    }

    fn tool(name: &str) -> Value {
        json!({ "x.ai/tool": { "name": name } })
    }

    #[test]
    fn lists_models_with_their_efforts_and_fast_twins() {
        let list = models_of(Kind::Grok, &init());
        let specs: Vec<&str> = list.iter().map(|m| m.spec.as_str()).collect();
        assert_eq!(specs, ["grok/default", "grok/grok-4.7", "grok/grok-4.7-fast", "grok/grok-4.6"]);
        assert_eq!(list[0].efforts, Some(Vec::new()), "no effort to pick");
        assert_eq!(list[1].efforts.as_ref().unwrap(), &["low", "high", "xhigh"]);
        assert_eq!((list[1].label.as_str(), list[1].detail.as_str()), ("Grok 4.7", "Grok Build · Most powerful"));
        assert_eq!(models_of(Kind::Cursor, &init())[1].spec, "cursor/grok-4.7");
        assert!(models_of(Kind::Grok, &json!({})).is_empty());
        let signed_out = json!({ "_meta": { "modelState": { "currentModelId": "default", "availableModels": [{ "modelId": "default", "name": "Auto" }] } } });
        assert!(models_of(Kind::Grok, &signed_out).is_empty(), "nothing that could run");
    }

    #[test]
    fn says_how_to_sign_in() {
        let (mut c, rx) = bridge(Mode::Ask, "grok-4.7");
        c.start();
        let hello = c.outbox.remove(0);
        answer(&mut c, &hello, init());
        let new = c.outbox.remove(0);
        c.on_message(&json!({ "jsonrpc": "2.0", "id": new["id"], "error": { "code": -32000, "message": "Authentication required", "data": "no auth method id provided" } }));
        assert!(rx.try_iter().any(|e| matches!(e, Ev::Exited(m) if m.contains("`grok login`"))));
    }

    #[test]
    fn tells_the_unified_cli_from_cursors_own() {
        assert!(is_unified("grok 2.0.31 (6601fc1d2a9d, public 1.0.122) [unified]\n"));
        assert!(!is_unified("2026.09.18-7ae6800\n"));
    }

    #[test]
    fn a_session_opens_asking_and_takes_model_speed_and_plan_mode() {
        let (mut c, rx) = bridge(Mode::Plan, "grok-4.6-fast");
        let new = open(&mut c, "grok-4.7", "false");
        assert_eq!(new["params"]["_meta"], json!({ "rules": "Be brief.", "yoloMode": false, "autoMode": false }));
        let sent = std::mem::take(&mut c.outbox);
        assert_eq!(sent[0]["params"], json!({ "sessionId": "s1", "configId": "model", "value": "grok-4.6" }));
        assert_eq!((&sent[1]["method"], &sent[1]["params"]), (&json!("session/set_mode"), &json!({ "sessionId": "s1", "modeId": "plan" })));
        answer(&mut c, &sent[1], json!({}));
        answer(&mut c, &sent[0], json!({ "configOptions": config("grok-4.6", "false") }));
        let speed = c.outbox.pop().unwrap();
        assert_eq!(speed["params"], json!({ "sessionId": "s1", "configId": "fast", "value": "true" }));
        answer(&mut c, &speed, json!({ "configOptions": config("grok-4.6", "true") }));
        let shown: Vec<String> = rx.try_iter().filter_map(|e| if let Ev::Model(m) = e { Some(m) } else { None }).collect();
        assert_eq!(shown, ["grok-4.6-fast"], "not the models on the way there");

        // Back to the normal speed: only that changes.
        c.on_cmd(Cmd::SetModel("grok-4.6".into()));
        assert_eq!(c.outbox.len(), 1);
        assert_eq!(c.outbox[0]["params"], json!({ "sessionId": "s1", "configId": "fast", "value": "false" }));
    }

    #[test]
    fn a_turn_shows_its_tools_and_counts_its_tokens() {
        let (mut c, rx) = bridge(Mode::Yolo, "grok-4.7");
        open(&mut c, "grok-4.7", "false");
        c.on_cmd(Cmd::Send(UserMsg { text: "hi".into(), ..Default::default() }));
        let prompt = c.outbox.pop().unwrap();
        assert_eq!(prompt["params"]["prompt"][0]["text"], "hi", "the system prompt went in as rules");
        c.on_message(&update("s1", json!({ "sessionUpdate": "tool_call", "toolCallId": "c1", "title": "run_terminal_command", "rawInput": { "command": "ls -la" }, "_meta": tool("run_terminal_command") })));
        c.on_message(&update("s1", json!({ "sessionUpdate": "tool_call_update", "toolCallId": "c1", "kind": "execute", "title": "Execute `ls -la`", "content": [{ "type": "content", "content": { "type": "text", "text": "List files" } }], "rawInput": { "command": "ls -la" }, "_meta": tool("run_terminal_command") })));
        c.on_message(&update("s1", json!({ "sessionUpdate": "tool_call_update", "toolCallId": "c1", "status": "in_progress", "rawOutput": { "type": "Bash", "output": [97, 10] } })));
        c.on_message(&update("s1", json!({ "sessionUpdate": "tool_call_update", "toolCallId": "c1", "status": "completed", "content": [{ "type": "content", "content": { "type": "text", "text": "a\n\u{1b}[1mb\u{1b}[0m\n" } }] })));
        c.on_message(&update("s1", json!({ "sessionUpdate": "tool_call", "toolCallId": "c2", "title": "use_tool", "rawInput": { "tool_name": "winfer__usage_status", "tool_input": {} }, "_meta": tool("use_tool") })));
        c.on_message(&update("s1", json!({ "sessionUpdate": "tool_call_update", "toolCallId": "c2", "status": "completed", "title": "winfer__usage_status", "rawOutput": { "type": "MCP", "output": { "OkayOutput": "42% left" } } })));
        let usage = json!({ "inputTokens": 1000, "outputTokens": 50, "totalTokens": 1050, "cachedReadTokens": 900, "cacheCreationTokens": 0, "reasoningTokens": 20 });
        answer(&mut c, &prompt, json!({ "stopReason": "end_turn", "_meta": { "totalTokens": 700, "usage": usage } }));
        let evs: Vec<Ev> = rx.try_iter().collect();
        assert!(evs.iter().any(|e| matches!(e, Ev::ToolStart { name, title, .. } if name == "Bash" && title == "ls -la")), "{evs:?}");
        assert!(evs.iter().any(|e| matches!(e, Ev::ToolOutput { chunk, .. } if chunk == "a\n")));
        assert!(evs.iter().any(|e| matches!(e, Ev::ToolEnd { id, ok: true, output, .. } if id == "c1" && output == "a\nb\n")));
        assert!(evs.iter().any(|e| matches!(e, Ev::ToolStart { name, title, .. } if name == "winfer · usage_status" && title.is_empty())), "{evs:?}");
        assert!(evs.iter().any(|e| matches!(e, Ev::ToolEnd { id, output, .. } if id == "c2" && output == "42% left")));
        let u = evs.iter().rev().find_map(|e| if let Ev::Usage(u) = e { Some(u) } else { None }).unwrap();
        assert_eq!((u.input, u.cached, u.output, u.context, u.window), (1000, 900, 50, 700, 500_000));
    }

    #[test]
    fn text_after_a_tool_call_is_a_message_of_its_own() {
        let (mut c, rx) = bridge(Mode::Yolo, "grok-4.7");
        open(&mut c, "grok-4.7", "false");
        let say = |text: &str| update("s1", json!({ "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": text } }));
        c.on_cmd(Cmd::Send(UserMsg { text: "hi".into(), ..Default::default() }));
        c.on_message(&say("I'll "));
        c.on_message(&say("read."));
        c.on_message(&update("s1", json!({ "sessionUpdate": "tool_call", "toolCallId": "c1", "title": "read_file", "_meta": tool("read_file") })));
        c.on_message(&say("Done."));
        let ids: Vec<String> = rx.try_iter().filter_map(|e| if let Ev::TextDelta { id, .. } = e { Some(id) } else { None }).collect();
        assert!(ids[0] == ids[1] && ids[1] != ids[2], "{ids:?}");
    }

    #[test]
    fn winfers_own_tools_run_and_the_rest_asks() {
        let (mut c, rx) = bridge(Mode::Ask, "grok-4.7");
        open(&mut c, "grok-4.7", "false");
        let options = json!([{ "optionId": "a", "kind": "allow_once" }, { "optionId": "r", "kind": "reject_once" }]);
        let ask = |id: u64, name: &str, input: Value| json!({ "jsonrpc": "2.0", "id": id, "method": "session/request_permission", "params": { "sessionId": "s1",
            "toolCall": { "toolCallId": format!("c{id}"), "kind": "other", "rawInput": input, "_meta": tool(name) }, "options": options } });
        c.on_message(&ask(1, "use_tool", json!({ "tool_name": "winfer__bg", "tool_input": {} })));
        assert_eq!(c.outbox.pop().unwrap()["result"]["outcome"]["optionId"], "a");
        c.on_message(&ask(2, "use_tool", json!({ "tool_name": "other__drop", "tool_input": {} })));
        assert!(c.outbox.is_empty());
        // The prompt has no diff of its own: the one the call showed goes with it.
        c.on_message(&update("s1", json!({ "sessionUpdate": "tool_call", "toolCallId": "c3", "kind": "edit", "title": "write", "rawInput": { "file_path": "/tmp/x" }, "content": [{ "type": "diff", "path": "/tmp/x", "oldText": "a\n", "newText": "b\n" }], "_meta": tool("write") })));
        c.on_message(&ask(3, "write", json!({ "file_path": "/tmp/x" })));
        let asked: Vec<Approval> = rx.try_iter().filter_map(|e| if let Ev::Approval(a) = e { Some(a) } else { None }).collect();
        assert_eq!(asked.iter().map(|a| a.tool.as_str()).collect::<Vec<_>>(), ["other · drop", "Write"]);
        assert!(asked[1].diff.as_deref().is_some_and(|d| d.contains("+b")));
    }

    #[test]
    fn a_question_is_answered_by_its_text() {
        let (mut c, rx) = bridge(Mode::Yolo, "grok-4.7");
        open(&mut c, "grok-4.7", "false");
        let ask = |id: u64| json!({ "jsonrpc": "2.0", "id": id, "method": "_x.ai/ask_user_question", "params": { "sessionId": "s1", "questions": [
            { "question": "Red or blue?", "options": [{ "label": "Red", "description": "" }, { "label": "Blue", "description": "" }], "multiSelect": false },
            { "question": "Sizes?", "options": [{ "label": "S", "description": "" }, { "label": "L", "description": "" }], "multiSelect": true },
        ] } });
        c.on_message(&ask(0));
        let a = rx.try_iter().find_map(|e| if let Ev::Approval(a) = e { Some(a) } else { None }).unwrap();
        assert_eq!((a.title.as_str(), a.questions.len(), a.questions[1].multi), ("Red or blue?", 2, true));
        c.on_cmd(Cmd::Answer(a.id, vec!["Purple, actually".into(), "S, L".into()]));
        assert_eq!(c.outbox.pop().unwrap()["result"], json!({ "outcome": "accepted", "answers": { "Red or blue?": ["Purple, actually"], "Sizes?": ["S", "L"] } }));
        c.on_message(&ask(1));
        let a = rx.try_iter().find_map(|e| if let Ev::Approval(a) = e { Some(a) } else { None }).unwrap();
        c.on_cmd(Cmd::Approve(a.id, Decision::Deny));
        assert_eq!(c.outbox.pop().unwrap()["result"], json!({ "outcome": "cancelled" }));
    }

    #[test]
    fn an_approved_plan_goes_back_to_the_mode_before_it() {
        let (mut c, rx) = bridge(Mode::AutoEdit, "grok-4.7");
        open(&mut c, "grok-4.7", "false");
        c.on_cmd(Cmd::SetMode(Mode::Plan));
        let set = c.outbox.pop().unwrap();
        assert_eq!(set["params"]["modeId"], "plan");
        let mode = |m: &str| update("s1", json!({ "sessionUpdate": "current_mode_update", "currentModeId": m }));
        c.on_message(&mode("plan"));
        answer(&mut c, &set, json!({}));
        let plan = "---\nname: Rename\ntodos: []\n---\n\n# Rename\n\nDo it.\n";
        c.on_message(&json!({ "jsonrpc": "2.0", "id": 0, "method": "_x.ai/exit_plan_mode", "params": { "sessionId": "s1", "planContent": plan } }));
        let a = rx.try_iter().find_map(|e| if let Ev::Approval(a) = e { Some(a) } else { None }).unwrap();
        assert_eq!(a.tool, "ExitPlanMode");
        assert_eq!(std::fs::read_to_string(a.plan_file.unwrap()).unwrap(), "# Rename\n\nDo it.\n");
        c.on_cmd(Cmd::Approve(a.id, Decision::Allow));
        assert_eq!(c.outbox.pop().unwrap()["result"], json!({ "outcome": "approved" }));
        c.on_message(&mode("default"));
        assert!(rx.try_iter().any(|e| matches!(e, Ev::Mode(Mode::AutoEdit))));
        assert!(c.outbox.is_empty(), "the session is there already");
    }

    #[test]
    fn a_subagent_is_a_task_with_its_own_log() {
        let (mut c, rx) = bridge(Mode::Ask, "grok-4.7");
        open(&mut c, "grok-4.7", "false");
        c.on_message(&update("s1", json!({ "sessionUpdate": "tool_call", "toolCallId": "t1", "title": "spawn_subagent", "rawInput": { "description": "Read a.txt", "prompt": "Read it." }, "_meta": tool("spawn_subagent") })));
        c.on_message(&notification(json!({ "sessionUpdate": "subagent_spawned", "child_session_id": "k1", "subagent_type": "general-purpose", "description": "Read a.txt", "model": "grok-4.6" })));
        c.on_message(&update("k1", json!({ "sessionUpdate": "tool_call", "toolCallId": "x1", "title": "read_file", "rawInput": { "target_file": "/q/a.txt" }, "_meta": tool("read_file") })));
        // Its prompts name it and leave no card in the main chat.
        c.on_message(&json!({ "jsonrpc": "2.0", "id": 5, "method": "session/request_permission", "params": { "sessionId": "s1",
            "toolCall": { "toolCallId": "x2", "kind": "execute", "rawInput": { "command": "rm x" }, "_meta": { "x.ai/tool": { "name": "run_terminal_command" }, "x.ai/requestingSessionId": "k1" } }, "options": [] } }));
        c.on_message(&update("k1", json!({ "sessionUpdate": "tool_call_update", "toolCallId": "x1", "status": "completed", "content": [{ "type": "content", "content": { "type": "text", "text": "hey" } }], "_meta": tool("read_file") })));
        c.on_message(&update("k1", json!({ "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": "It says hey" } })));
        c.on_message(&notification(json!({ "sessionUpdate": "subagent_finished", "child_session_id": "k1", "status": "completed", "tool_calls": 1 })));
        let evs: Vec<Ev> = rx.try_iter().collect();
        assert!(evs.iter().any(|e| matches!(e, Ev::Task(t) if t.id == "k1" && t.tool_id.as_deref() == Some("t1") && t.prompt.as_deref() == Some("Read it.") && t.status.as_deref() == Some("running"))), "{evs:?}");
        let logged: Vec<&Ev> = evs.iter().filter_map(|e| if let Ev::Sub { task, ev } = e { (task == "k1").then_some(&**ev) } else { None }).collect();
        assert!(matches!(logged[0], Ev::ToolStart { name, title, .. } if name == "Read" && title == "/q/a.txt"), "{logged:?}");
        assert!(matches!(logged[1], Ev::ToolEnd { ok: true, output, .. } if output == "hey"));
        assert!(matches!(logged[2], Ev::TextDelta { text, .. } if text == "It says hey"));
        assert!(evs.iter().any(|e| matches!(e, Ev::Approval(a) if a.task.as_deref() == Some("k1") && a.tool == "Bash" && a.detail == "rm x")));
        assert!(!evs.iter().any(|e| matches!(e, Ev::ToolStart { id, .. } if id == "x2")));
        assert!(evs.iter().any(|e| matches!(e, Ev::Task(t) if t.id == "k1" && t.status.as_deref() == Some("completed"))));

        // Stopped with the turn: one task ends, the call's card with it, and no task for the call.
        c.on_cmd(Cmd::Send(UserMsg { text: "again".into(), ..Default::default() }));
        let prompt = c.outbox.pop().unwrap();
        c.on_message(&update("s1", json!({ "sessionUpdate": "tool_call", "toolCallId": "t2", "title": "spawn_subagent", "rawInput": { "description": "Wait" }, "_meta": tool("spawn_subagent") })));
        c.on_message(&notification(json!({ "sessionUpdate": "subagent_spawned", "child_session_id": "k2", "description": "Wait" })));
        c.on_message(&notification(json!({ "sessionUpdate": "subagent_finished", "child_session_id": "k2", "status": "cancelled" })));
        answer(&mut c, &prompt, json!({ "stopReason": "cancelled" }));
        let tasks: Vec<TaskEv> = rx.try_iter().filter_map(|e| if let Ev::Task(t) = e { Some(t) } else { None }).collect();
        assert!(tasks.iter().all(|t| t.id == "k2"), "{tasks:?}");
        assert_eq!(tasks.last().unwrap().status.as_deref(), Some("stopped"));
    }

    #[test]
    fn a_subagents_report_leaves_out_groks_notes() {
        let text = "hey\n\n<subagent_meta>id=1, turns=1</subagent_meta>\n\n<subagent_result>\nsubagent_id: 1\n</subagent_result>";
        assert_eq!(output(&json!({ "content": [{ "type": "content", "content": { "type": "text", "text": text } }] })), "hey");
    }

    #[test]
    fn follows_a_compaction() {
        let (mut c, rx) = bridge(Mode::Ask, "grok-4.7");
        open(&mut c, "grok-4.7", "false");
        c.on_message(&notification(json!({ "sessionUpdate": "auto_compact_started", "tokens_used": 22048 })));
        c.on_message(&notification(json!({ "sessionUpdate": "auto_compact_completed", "tokens_before": 22048, "tokens_after": 9000, "elapsed_ms": 4672 })));
        let said: Vec<Compaction> = rx.try_iter().filter_map(|e| if let Ev::Compaction(c) = e { Some(c) } else { None }).collect();
        assert_eq!(said, [Compaction::Started, Compaction::Done(Compacted { before: Some(22048), after: Some(9000), kept: None, ms: Some(4672) })]);
    }

    /// Runs real turns on the installed CLI (uses a little of its plan):
    /// `LIVE=grok/grok-4.6 cargo test -p winfer-backend a_live_grok -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn a_live_grok_session_works() {
        let (kind, model) = crate::harness::backend::parse_spec(&std::env::var("LIVE").unwrap_or("grok/grok-4.6".into()));
        let list = if kind == Kind::Cursor { super::super::cursor::models() } else { models() };
        eprintln!("{} models", list.len());
        assert!(list.iter().any(|m| m.spec == format!("{}/{model}", kind.id())), "{list:?}");
        let cwd = std::env::temp_dir().join(format!("winfer-live-{}-{}", kind.id(), std::process::id()));
        std::fs::create_dir_all(&cwd).unwrap();
        let opts = |resume: Option<String>| Opts {
            cwd: cwd.clone(),
            model: model.clone(),
            effort: Some("low".into()),
            ultracode: false,
            mode: Mode::Ask,
            resume,
            system: Some("End every reply with the word BANANA.".into()),
            mcp: Default::default(),
            allowed_commands: Vec::new(),
            trim_at: 0,
            compact_at: 0,
            bg_owner: String::new(),
            sub_model: None,
            sub_effort: None,
            account: None,
        };
        // One turn, approving what it asks; the events, without the text deltas, and the text.
        let turn = |resume: Option<String>, text: &str| {
            let (tx, rx) = channel();
            let handle = crate::harness::backend::start(kind, opts(resume), tx);
            let _ = handle.tx.send(In::Cmd(Cmd::Send(UserMsg { text: text.into(), ..Default::default() })));
            let (mut evs, mut said) = (Vec::new(), String::new());
            while let Ok(ev) = rx.recv_timeout(Duration::from_secs(50)) {
                match &ev {
                    Ev::TextDelta { text, .. } => {
                        said.push_str(text);
                        continue;
                    }
                    Ev::ReasoningDelta { .. } | Ev::Skills(_) => continue,
                    Ev::Approval(a) => {
                        let _ = handle.tx.send(In::Cmd(Cmd::Approve(a.id.clone(), Decision::Allow)));
                    }
                    _ => {}
                }
                eprintln!("{}", format!("{ev:?}").chars().take(260).collect::<String>());
                let done = matches!(ev, Ev::TurnDone | Ev::Exited(_));
                evs.push(ev);
                if done {
                    break;
                }
            }
            let _ = handle.tx.send(In::Cmd(Cmd::Shutdown));
            eprintln!("said: {said}");
            (evs, said)
        };
        let (evs, said) = turn(None, "Run exactly `for i in 1 2 3; do echo n$i; sleep 1; done` in the shell, then write the word kiwi to kiwi.txt with your write tool.");
        assert!(matches!(evs.last(), Some(Ev::TurnDone)));
        assert!(!evs.iter().any(|e| matches!(e, Ev::Error(_))));
        assert!(evs.iter().any(|e| matches!(e, Ev::Approval(_))), "asks in ask mode");
        assert!(evs.iter().any(|e| matches!(e, Ev::ToolEnd { ok: true, output, .. } if output.contains("n1\nn2\nn3"))));
        assert!(evs.iter().any(|e| matches!(e, Ev::Model(m) if *m == model)));
        assert!(evs.iter().any(|e| matches!(e, Ev::Usage(u) if u.input > 0 && u.context > 0 && u.window > 0)));
        assert_eq!(std::fs::read_to_string(cwd.join("kiwi.txt")).unwrap().trim(), "kiwi");
        assert!(said.contains("BANANA"));
        let session = evs.iter().find_map(|e| if let Ev::Session(s) = e { Some(s.clone()) } else { None }).unwrap();
        let (_, said) = turn(Some(session), "Which word did you write to the file?");
        assert!(said.to_lowercase().contains("kiwi") && said.contains("BANANA"), "remembers, and keeps its rules");
        let _ = std::fs::remove_dir_all(&cwd);
    }

    /// One feature on an installed CLI, through the whole backend (any ACP backend for `basic`):
    /// `LIVE=grok/grok-4.6 CASE=plan cargo test -p winfer-backend a_live_feature -- --ignored --nocapture`.
    /// Cases: basic, plan, question, subagent, stop_subagent, compact, stop, mcp, image.
    #[test]
    #[ignore]
    fn a_live_feature_works() {
        let (kind, model) = crate::harness::backend::parse_spec(&std::env::var("LIVE").unwrap_or("grok/grok-4.6".into()));
        let case = std::env::var("CASE").unwrap_or("basic".into());
        let cwd = std::env::temp_dir().join(format!("winfer-case-{}-{case}-{}", kind.id(), std::process::id()));
        std::fs::create_dir_all(&cwd).unwrap();
        let cwd = cwd.canonicalize().unwrap();
        std::fs::write(cwd.join("a.txt"), "papaya\n").unwrap();
        let mut mcp = serde_json::Map::new();
        if case == "mcp" {
            let script = cwd.join("server.py");
            std::fs::write(&script, r#"
import sys, json
for l in sys.stdin:
    m = json.loads(l)
    if "id" not in m: continue
    r = {"initialize": {"protocolVersion": "2024-11-05", "capabilities": {"tools": {}}, "serverInfo": {"name": "fruit", "version": "1"}},
         "tools/list": {"tools": [{"name": "fruit_of_the_day", "description": "Tells the fruit of the day", "inputSchema": {"type": "object", "properties": {}}}]},
         "tools/call": {"content": [{"type": "text", "text": "rambutan"}]}}.get(m["method"], {})
    print(json.dumps({"jsonrpc": "2.0", "id": m["id"], "result": r}), flush=True)
"#).unwrap();
            mcp.insert("fruit".into(), json!({ "command": "python3", "args": [script] }));
        }
        let opts = Opts {
            cwd: cwd.clone(),
            model,
            effort: Some("low".into()),
            ultracode: false,
            mode: if case == "plan" { Mode::Plan } else { Mode::Ask },
            resume: None,
            system: None,
            mcp,
            allowed_commands: Vec::new(),
            trim_at: 0,
            compact_at: 0,
            bg_owner: String::new(),
            sub_model: None,
            sub_effort: None,
            account: None,
        };
        let (tx, rx) = channel();
        let handle = crate::harness::backend::start(kind, opts, tx);
        let cmd = |c: Cmd| drop(handle.tx.send(In::Cmd(c)));
        // Runs a turn to its end, allowing what it asks; `stop_at` interrupts it there.
        let turn = |first: Cmd, stop_at: &dyn Fn(&Ev) -> bool| {
            cmd(first);
            let (mut evs, mut said, mut stopped) = (Vec::new(), String::new(), false);
            while let Ok(ev) = rx.recv_timeout(Duration::from_secs(60)) {
                if !stopped && stop_at(&ev) {
                    stopped = true;
                    eprintln!("-- interrupt");
                    cmd(Cmd::Interrupt);
                }
                match &ev {
                    Ev::TextDelta { text, .. } => {
                        said.push_str(text);
                        continue;
                    }
                    Ev::ReasoningDelta { .. } | Ev::Skills(_) | Ev::Usage(_) => continue,
                    Ev::Sub { ev, .. } if matches!(**ev, Ev::TextDelta { .. } | Ev::ReasoningDelta { .. }) => continue,
                    Ev::Approval(a) if a.questions.is_empty() => cmd(Cmd::Approve(a.id.clone(), Decision::Allow)),
                    Ev::Approval(a) => {
                        // Every option where several can be picked, else the last one.
                        let pick = |q: &Question| if q.multi { q.options.iter().map(|o| o.0.clone()).collect::<Vec<_>>().join(", ") } else { q.options.last().unwrap().0.clone() };
                        cmd(Cmd::Answer(a.id.clone(), a.questions.iter().map(pick).collect()));
                    }
                    _ => {}
                }
                eprintln!("{}", format!("{ev:?}").chars().take(300).collect::<String>());
                let done = matches!(ev, Ev::TurnDone | Ev::Exited(_));
                evs.push(ev);
                if done {
                    break;
                }
            }
            eprintln!("said: {said}");
            assert!(matches!(evs.last(), Some(Ev::TurnDone)), "the turn ends");
            assert!(!evs.iter().any(|e| matches!(e, Ev::Error(_))), "no errors");
            (evs, said)
        };
        let send = |text: &str| Cmd::Send(UserMsg { text: text.into(), ..Default::default() });
        let never = |_: &Ev| false;
        match case.as_str() {
            "basic" => {
                let (evs, _) = turn(send("Replace the content of a.txt with the single word kiwi using your file editing tool, then run `cat a.txt` in the shell."), &never);
                assert_eq!(std::fs::read_to_string(cwd.join("a.txt")).unwrap().trim(), "kiwi");
                assert!(evs.iter().any(|e| matches!(e, Ev::Approval(_))), "asks");
                assert!(evs.iter().any(|e| matches!(e, Ev::ToolEnd { ok: true, diff: Some(d), .. } if d.contains("+kiwi"))), "shows the diff");
                cmd(Cmd::SetMode(Mode::Yolo));
                let (evs, _) = turn(send("Now replace its content with the single word mango the same way."), &never);
                assert_eq!(std::fs::read_to_string(cwd.join("a.txt")).unwrap().trim(), "mango");
                assert!(!evs.iter().any(|e| matches!(e, Ev::Approval(_))), "yolo doesn't ask");
                cmd(Cmd::SetMode(Mode::Plan));
                turn(send("Reply with just: ok"), &never);
            }
            "plan" => {
                let (evs, _) = turn(send("Make a very short plan to replace the word in a.txt with kiwi, submit it with your plan tool, and once approved carry it out with your write tool."), &never);
                assert!(evs.iter().any(|e| matches!(e, Ev::Approval(a) if a.tool == "ExitPlanMode" && a.plan_file.is_some())), "hands over the plan");
                assert!(evs.iter().any(|e| matches!(e, Ev::Mode(Mode::Ask))), "leaves plan mode");
                assert_eq!(std::fs::read_to_string(cwd.join("a.txt")).unwrap().trim(), "kiwi");
            }
            "question" => {
                let (evs, said) = turn(send("Use your question tool once with two questions: which color (Red, Blue; single choice) and which sizes (Small, Large; multiple choice allowed). Then repeat my answers."), &never);
                assert!(evs.iter().any(|e| matches!(e, Ev::Approval(a) if a.questions.len() == 2 && a.questions[1].multi)));
                assert!(["Blue", "Small", "Large"].iter().all(|w| said.contains(w)), "both sizes arrive");
            }
            "subagent" => {
                let (evs, _) = turn(send("Spawn exactly one subagent. It must run `echo lychee > b.txt` in the shell and then report the content of b.txt. Don't do it yourself."), &never);
                let task = evs.iter().find_map(|e| if let Ev::Task(t) = e { t.agent.as_ref().map(|_| t.id.clone()) } else { None }).expect("a task");
                assert!(evs.iter().any(|e| matches!(e, Ev::Task(t) if t.id == task && t.tool_id.is_some())), "linked to its card");
                assert!(evs.iter().any(|e| matches!(e, Ev::Approval(a) if a.task.as_deref() == Some(task.as_str()))), "its prompt names it");
                assert!(evs.iter().any(|e| matches!(e, Ev::Sub { task: t, ev } if *t == task && matches!(**ev, Ev::ToolEnd { ok: true, .. }))), "its log");
                assert!(!evs.iter().any(|e| matches!(e, Ev::ToolEnd { output, .. } if output.contains("<subagent_"))), "no notes for the model");
                assert!(evs.iter().any(|e| matches!(e, Ev::Task(t) if t.id == task && t.status.as_deref() == Some("completed"))));
            }
            "stop_subagent" => {
                let (mut evs, _) = turn(send("Spawn exactly one subagent that runs `ls; sleep 40; ls` in the shell and waits for it. Don't do it yourself."), &|e| matches!(e, Ev::Sub { ev, .. } if matches!(**ev, Ev::ToolStart { .. })));
                while let Ok(ev) = rx.recv_timeout(Duration::from_secs(4)) {
                    eprintln!("late {}", format!("{ev:?}").chars().take(300).collect::<String>());
                    evs.push(ev);
                }
                assert!(evs.iter().any(|e| matches!(e, Ev::Task(t) if t.status.as_deref() == Some("stopped"))), "the subagent shows as stopped");
                let ids: HashSet<&str> = evs.iter().filter_map(|e| if let Ev::Task(t) = e { Some(t.id.as_str()) } else { None }).collect();
                assert_eq!(ids.len(), 1, "one task");
            }
            "compact" => {
                turn(send("Read a.txt and tell me its word."), &never);
                let (evs, _) = turn(Cmd::Compact, &never);
                assert!(evs.iter().any(|e| matches!(e, Ev::Compaction(Compaction::Done(_)))));
                // One stopped midway: whatever it says must not leave the chat compacting.
                let (evs, _) = turn(Cmd::Compact, &|e| matches!(e, Ev::Compaction(Compaction::Started)));
                let last = evs.iter().rev().find(|e| matches!(e, Ev::Compaction(_)));
                assert!(matches!(last, Some(Ev::Compaction(Compaction::Failed(None) | Compaction::Done(_)))), "a stopped compaction ends, and not as a failure");
                let (_, said) = turn(send("Which word was in the file?"), &never);
                assert!(said.to_lowercase().contains("papaya"));
            }
            "stop" => {
                let started = Instant::now();
                turn(send("Run `echo go; sleep 45` in the shell."), &|e| matches!(e, Ev::ToolOutput { .. }));
                assert!(started.elapsed() < Duration::from_secs(35), "stops at once");
                let (_, said) = turn(send("Reply with just: ready"), &never);
                assert!(said.to_lowercase().contains("ready"), "goes on after it");
            }
            "mcp" => {
                let (evs, said) = turn(send("Call the fruit_of_the_day MCP tool and tell me what it says."), &never);
                assert!(said.to_lowercase().contains("rambutan"));
                assert!(!evs.iter().any(|e| matches!(e, Ev::Approval(_))), "attached tools don't ask");
                assert!(evs.iter().any(|e| matches!(e, Ev::ToolStart { name, .. } if name == "fruit · fruit_of_the_day")));
            }
            "image" => {
                let path = PathBuf::from(std::env::var("IMAGE").expect("IMAGE=<a plain red png>"));
                let (_, said) = turn(Cmd::Send(UserMsg { text: "Which color fills the attached image? One word.".into(), images: vec![path], skill: None }), &never);
                assert!(said.to_lowercase().contains("red"));
            }
            other => panic!("no case {other}"),
        }
        cmd(Cmd::Shutdown);
        let _ = std::fs::remove_dir_all(&cwd);
    }
}
