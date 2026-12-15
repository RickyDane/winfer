//! OpenCode bridge: `opencode acp`, OpenCode's Agent Client Protocol server (JSON-RPC over
//! stdio). One process holds the session: prompts stream back as `session/update`s, permission
//! prompts come as `session/request_permission` requests answered by the TUI (or by the bridge
//! itself, per mode), and `session/cancel` interrupts. Model, effort and the plan agent are the
//! session's config options.

use std::collections::{HashMap, VecDeque};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::Duration;

use serde_json::{Value, json};

use super::{In, LineProcess, Opts};
use crate::harness::diff;
use crate::harness::event::{Approval, Cmd, Compacted, Compaction, Decision, Ev, Events, Mode, ModelInfo, Skill, TaskEv, Todo, TurnTokens, Usage, UserMsg};
use crate::harness::tools::short_path;

/// The models `opencode` offers, as `opencode/<provider>/<model>` specs; empty when it isn't installed.
pub fn models() -> Vec<ModelInfo> {
    if crate::env::find_command("opencode").is_none() {
        return Vec::new();
    }
    let (tx, rx) = channel();
    let Ok(_proc) = LineProcess::spawn("opencode", &["models".to_string()], &[], &std::env::temp_dir(), tx) else {
        return Vec::new();
    };
    let mut out = String::new();
    let deadline = std::time::Instant::now() + Duration::from_secs(8);
    while let Some(left) = deadline.checked_duration_since(std::time::Instant::now()) {
        match rx.recv_timeout(left) {
            Ok(In::Line(line)) => {
                out.push_str(&line);
                out.push('\n');
            }
            Ok(In::Closed) => break,
            _ => return Vec::new(),
        }
    }
    crate::providers::parse_models(&out)
        .into_iter()
        .filter_map(|m| {
            let (provider, model) = m.id.split_once('/')?;
            Some(ModelInfo { spec: format!("opencode/{}", m.id), label: label(model), detail: format!("OpenCode · {provider}"), efforts: efforts(provider, model) })
        })
        .collect()
}

/// OpenCode's default effort variants per provider (`packages/core/src/variant.ts`); models.dev
/// can narrow them, so they are a best guess. Minimal isn't listed: it goes to OpenCode as low.
fn efforts(provider: &str, model: &str) -> Option<Vec<String>> {
    let list: &[&str] = match provider {
        "anthropic" if model.contains("4-6") || model.contains("4.6") => &["low", "medium", "high", "max"],
        "anthropic" if ["fable", "mythos"].iter().any(|f| model.contains(f)) => &["low", "medium", "high", "xhigh", "max"],
        "anthropic" => &["none", "low", "medium", "high", "xhigh", "max"],
        "openai" => &["none", "low", "medium", "high", "xhigh"],
        "google" => &["low", "medium", "high"],
        _ => return None,
    };
    Some(list.iter().map(|s| s.to_string()).collect())
}

/// A readable name for a model id: `gpt-5.6-luna-fast` → "GPT-5.6 Luna Fast".
fn label(id: &str) -> String {
    let mut words: Vec<String> = Vec::new();
    for word in id.split(['-', '_']).filter(|w| !w.is_empty()) {
        let numeric = word.starts_with(|c: char| c.is_ascii_digit());
        let acronym = ["gpt", "glm", "vl", "ai", "oss", "llm"].contains(&word);
        let w = if acronym || (numeric && word.len() <= 5) {
            word.to_ascii_uppercase()
        } else {
            let mut c = word.chars();
            c.next().map(|f| f.to_uppercase().chain(c).collect()).unwrap_or_default()
        };
        // "GPT-5.6", not "GPT 5.6".
        match words.last_mut() {
            Some(last) if numeric && last.chars().all(|c| c.is_ascii_uppercase()) && last.len() <= 3 => {
                last.push('-');
                last.push_str(&w);
            }
            _ => words.push(w),
        }
    }
    words.join(" ")
}

/// Every edit, command and fetch asks, so the bridge can decide per mode (and follow mode
/// changes mid-session); OpenCode's defaults allow them all. Added to the user's own
/// `OPENCODE_CONFIG_CONTENT`, if set.
fn config_env(existing: Option<&str>) -> String {
    let mut config = existing
        .and_then(|text| serde_json::from_str::<Value>(text).ok())
        .filter(Value::is_object)
        .unwrap_or_else(|| json!({}));
    if !config["permission"].is_object() {
        config["permission"] = json!({});
    }
    for tool in ["edit", "bash", "webfetch"] {
        config["permission"][tool] = json!("ask");
    }
    config.to_string()
}

/// winfer's MCP servers (`name → { command, args, env }`, or `{ type: "http", url }`) as ACP's `mcpServers`.
fn mcp_servers(servers: &serde_json::Map<String, Value>) -> Value {
    let pairs = |v: &Value| -> Vec<Value> {
        v.as_object().into_iter().flatten().map(|(k, v)| json!({ "name": k, "value": v.as_str().map(str::to_string).unwrap_or_else(|| v.to_string()) })).collect()
    };
    servers
        .iter()
        .map(|(name, s)| match s["url"].as_str() {
            Some(url) => json!({ "type": "http", "name": name, "url": url, "headers": pairs(&s["headers"]) }),
            None => json!({
                "name": name,
                "command": s["command"].as_str().unwrap_or(""),
                "args": s["args"].as_array().cloned().unwrap_or_default(),
                "env": pairs(&s["env"]),
            }),
        })
        .collect()
}

/// What a request of ours was for, by its JSON-RPC id.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Pending {
    Init,
    Session,
    /// Switching the model; the effort is set after it (its levels are the model's).
    Model,
    Config,
    Effort,
    Prompt,
}

#[derive(Default)]
struct Call {
    name: String,
    kind: String,
    input: Value,
    started: bool,
    /// Last emitted (name, title, has_input) so updates only re-emit when richer info arrives.
    last_name: String,
    last_title: String,
    last_has_input: bool,
    /// Output text already shown.
    shown: usize,
    /// The file before a `write`, for its diff.
    before: Option<String>,
    /// The diff its permission prompt showed.
    diff: Option<String>,
    /// A `task` call announced as a subagent.
    subagent: bool,
}

/// A permission prompt waiting on the user: OpenCode's request id and its options.
struct Ask {
    rpc: Value,
    options: Vec<Value>,
}

struct Bridge {
    events: Events,
    /// Lines for OpenCode, written by `run`.
    outbox: Vec<Value>,
    seq: u64,
    pending: HashMap<u64, Pending>,
    cwd: String,
    mcp: Value,
    resume: Option<String>,
    session: Option<String>,
    mode: Mode,
    bg_owner: String,
    /// The model and effort asked for (`provider/model`, OpenCode's effort level).
    model: String,
    effort: Option<String>,
    /// The session's config options (model, effort, mode), as OpenCode last sent them.
    config: Value,
    shown_model: String,
    /// A turn is open (TurnStart sent, TurnDone not yet).
    busy: bool,
    /// The running prompt's request id.
    prompt: Option<u64>,
    queue: VecDeque<UserMsg>,
    /// Goes before the first message (ACP has no system prompt).
    prefix: Option<String>,
    allowed: Vec<String>,
    calls: HashMap<String, Call>,
    asks: HashMap<String, Ask>,
    usage: Usage,
    turn_tokens: TurnTokens,
}

pub fn run(opts: Opts, rx: Receiver<In>, me: Sender<In>, events: Events) {
    let config = config_env(std::env::var("OPENCODE_CONFIG_CONTENT").ok().as_deref());
    let mut proc = match LineProcess::spawn("opencode", &["acp".to_string()], &[("OPENCODE_CONFIG_CONTENT", &config)], &opts.cwd, me) {
        Ok(p) => p,
        Err(e) => {
            let _ = events.send(Ev::Exited(e));
            return;
        }
    };
    let mut b = Bridge::new(&opts, events);
    crate::harness::bg::set_mode(&b.bg_owner, b.mode);
    b.request("initialize", json!({ "protocolVersion": 1, "clientCapabilities": { "fs": { "readTextFile": false, "writeTextFile": false }, "terminal": false, "session": { "compaction": {} } } }), Pending::Init);
    loop {
        for out in std::mem::take(&mut b.outbox) {
            if let Err(e) = proc.write(&out) {
                b.emit(Ev::Error(format!("couldn't reach OpenCode: {e}")));
            }
        }
        match super::recv(&rx) {
            None => return,
            Some(In::Line(line)) => {
                if let Ok(v) = serde_json::from_str::<Value>(&line) {
                    b.on_message(&v);
                }
            }
            Some(In::Closed) => {
                let _ = b.events.send(Ev::Exited(format!("OpenCode stopped: {}", proc.exit_reason())));
                return;
            }
            Some(In::Cmd(cmd)) => {
                if !b.on_cmd(cmd) {
                    return;
                }
            }
        }
    }
}

impl Bridge {
    fn new(opts: &Opts, events: Events) -> Self {
        // `provider/model#variant` picks the variant as the effort.
        let (model, variant) = match opts.model.split_once('#') {
            Some((m, v)) => (m.to_string(), Some(v.to_string())),
            None => (opts.model.clone(), None),
        };
        Bridge {
            events,
            outbox: Vec::new(),
            seq: 0,
            pending: HashMap::new(),
            cwd: opts.cwd.to_string_lossy().into_owned(),
            mcp: mcp_servers(&opts.mcp),
            resume: opts.resume.clone(),
            session: None,
            mode: opts.mode,
            bg_owner: opts.bg_owner.clone(),
            model,
            effort: opts.effort.clone().or(variant),
            config: Value::Null,
            shown_model: String::new(),
            busy: false,
            prompt: None,
            queue: VecDeque::new(),
            prefix: opts.system.clone().filter(|_| opts.resume.is_none()),
            allowed: opts.allowed_commands.clone(),
            calls: HashMap::new(),
            asks: HashMap::new(),
            usage: Usage::default(),
            turn_tokens: TurnTokens::default(),
        }
    }

    fn emit(&self, ev: Ev) {
        let _ = self.events.send(ev);
    }

    fn request(&mut self, method: &str, params: Value, kind: Pending) -> u64 {
        self.seq += 1;
        self.pending.insert(self.seq, kind);
        self.outbox.push(json!({ "jsonrpc": "2.0", "id": self.seq, "method": method, "params": params }));
        self.seq
    }

    fn respond(&mut self, id: Value, result: Value) {
        self.outbox.push(json!({ "jsonrpc": "2.0", "id": id, "result": result }));
    }

    fn set_option(&mut self, id: &str, value: &str, kind: Pending) {
        let Some(session) = self.session.clone() else { return };
        self.request("session/set_config_option", json!({ "sessionId": session, "configId": id, "value": value }), kind);
    }

    /// The session's value of a config option (`model`, `effort`, `mode`).
    fn option(&self, id: &str) -> Option<&Value> {
        self.config.as_array()?.iter().find(|o| o["id"] == id)
    }

    fn agent(mode: Mode) -> &'static str {
        if matches!(mode, Mode::Plan | Mode::YoloPlan) { "plan" } else { "build" }
    }

    /// Ready for prompts: the session is there and its settings applied.
    fn ready(&self) -> bool {
        self.session.is_some() && !self.pending.values().any(|p| matches!(p, Pending::Session | Pending::Model | Pending::Config | Pending::Effort))
    }

    fn set_effort(&mut self) {
        let Some(option) = self.option("effort") else {
            if self.effort.is_some() {
                self.emit(Ev::Notice("This model has no effort levels in OpenCode.".into()));
            }
            return;
        };
        let level = match self.effort.as_deref() {
            None | Some("") => "default",
            Some("minimal") => "low",
            Some(e) => e,
        }
        .to_string();
        let offered = option["options"].as_array().into_iter().flatten().any(|o| o["value"] == level.as_str());
        if offered {
            self.set_option("effort", &level, Pending::Effort);
        } else {
            self.emit(Ev::Notice(format!("Effort `{level}` isn't available for this model in OpenCode.")));
        }
    }

    fn on_cmd(&mut self, cmd: Cmd) -> bool {
        match cmd {
            Cmd::Send(msg) => self.send(msg),
            Cmd::Steer(msg) if self.busy => {
                self.emit(Ev::Notice("OpenCode takes this after the current turn.".into()));
                self.queue.push_back(msg);
            }
            Cmd::Steer(msg) => self.send(msg),
            Cmd::Interrupt => {
                self.queue.clear();
                for (_, ask) in std::mem::take(&mut self.asks) {
                    self.respond(ask.rpc, json!({ "outcome": { "outcome": "cancelled" } }));
                }
                if let (Some(session), Some(_)) = (self.session.clone(), self.prompt) {
                    self.outbox.push(json!({ "jsonrpc": "2.0", "method": "session/cancel", "params": { "sessionId": session } }));
                } else if self.busy {
                    // Not sent yet (the session is still starting).
                    self.busy = false;
                    self.emit(Ev::TurnDone);
                }
            }
            Cmd::Approve(id, decision) => {
                let kind = match decision {
                    Decision::Allow => "allow_once",
                    Decision::Always => "allow_always",
                    Decision::Deny => "reject_once",
                };
                self.answer(&id, kind);
            }
            Cmd::Answer(id, _) => self.answer(&id, "allow_once"),
            Cmd::SetModel(model) => {
                let (model, variant) = match model.split_once('#') {
                    Some((m, v)) => (m.to_string(), Some(v.to_string())),
                    None => (model, None),
                };
                self.model = model.clone();
                if variant.is_some() {
                    self.effort = variant;
                }
                if !model.is_empty() {
                    self.set_option("model", &model, Pending::Model);
                }
            }
            Cmd::SetEffort(e) => {
                self.effort = e;
                self.set_effort();
            }
            Cmd::SetMode(mode) => {
                let was = Self::agent(self.mode);
                self.mode = mode;
                crate::harness::bg::set_mode(&self.bg_owner, mode);
                if Self::agent(mode) != was {
                    self.set_option("mode", Self::agent(mode), Pending::Config);
                }
            }
            Cmd::Compact => self.send(UserMsg { text: "/compact".into(), images: Vec::new(), skill: None }),
            // OpenCode compacts the session on its own when it fills up.
            Cmd::SetCompaction { .. } => {}
            // Its subagents (if any) run on the main model.
            Cmd::SetSubagent { .. } | Cmd::SetUltracode(_) => {}
            Cmd::Undo { .. } => self.emit(Ev::Undone(Err("OpenCode can't undo a turn from winfer code.".into()))),
            Cmd::StopTask(id) if crate::harness::bg::stop(&id) => {}
            Cmd::StopTask(_) => self.emit(Ev::Notice("OpenCode's sub-agents can't be stopped on their own; Esc stops the turn.".into())),
            // Only Claude Code and Codex have accounts to move between.
            Cmd::Failover(_) => {}
            Cmd::Shutdown => return false,
        }
        true
    }

    fn send(&mut self, msg: UserMsg) {
        if self.busy {
            self.queue.push_back(msg);
            return;
        }
        self.busy = true;
        self.emit(Ev::TurnStart);
        self.queue.push_front(msg);
        self.flush();
    }

    /// Sends the next queued message once the session is ready and no prompt is running.
    fn flush(&mut self) {
        if self.prompt.is_some() || !self.ready() {
            return;
        }
        let Some(msg) = self.queue.pop_front() else { return };
        if !self.busy {
            self.busy = true;
            self.emit(Ev::TurnStart);
        }
        let mut text = match &msg.skill {
            Some(skill) => format!("/{skill} {}", msg.text).trim_end().to_string(),
            None => msg.text.clone(),
        };
        // Commands go as they are (the system prompt waits for the first real message).
        if !text.starts_with('/') {
            if let Some(prefix) = self.prefix.take() {
                text = format!("{prefix}\n\n{text}");
            }
        }
        let mut prompt = vec![json!({ "type": "text", "text": text })];
        for path in &msg.images {
            if let Some((media, data)) = crate::harness::tools::image_base64(path) {
                prompt.push(json!({ "type": "image", "mimeType": media, "data": data }));
            }
        }
        self.calls.clear();
        (self.usage.turn, self.usage.turn_input, self.usage.turn_cached, self.usage.turn_streamed, self.usage.turn_active_ms) = (0, 0, 0, 0, 0);
        self.turn_tokens = TurnTokens::default();
        self.turn_tokens.window_start(std::time::Instant::now());
        let session = self.session.clone().unwrap_or_default();
        self.prompt = Some(self.request("session/prompt", json!({ "sessionId": session, "prompt": prompt }), Pending::Prompt));
    }

    /// Answers a permission prompt with the option of that kind.
    fn answer(&mut self, id: &str, kind: &str) {
        let Some(ask) = self.asks.remove(id) else { return };
        let option = ask
            .options
            .iter()
            .find(|o| o["kind"] == kind)
            .or_else(|| ask.options.iter().find(|o| o["kind"].as_str().is_some_and(|k| k.starts_with(&kind[..kind.find('_').unwrap_or(0)]))))
            .and_then(|o| o["optionId"].as_str());
        let outcome = match option {
            Some(option) => json!({ "outcome": { "outcome": "selected", "optionId": option } }),
            None => json!({ "outcome": { "outcome": "cancelled" } }),
        };
        self.respond(ask.rpc, outcome);
        if self.prompt.is_some() && self.calls.is_empty() && self.asks.is_empty() {
            self.turn_tokens.window_start(std::time::Instant::now());
        }
    }

    fn on_message(&mut self, v: &Value) {
        match (v.get("method").and_then(Value::as_str), v.get("id")) {
            (Some(method), Some(id)) => self.on_request(method, id.clone(), &v["params"]),
            (Some("session/update"), None) => self.on_update(&v["params"]),
            (Some(_), None) => {}
            (None, Some(id)) => {
                let Some(kind) = id.as_u64().and_then(|id| self.pending.remove(&id)) else { return };
                self.on_response(kind, v);
                self.flush();
            }
            (None, None) => {}
        }
    }

    fn on_response(&mut self, kind: Pending, v: &Value) {
        let error = v.get("error").map(|e| {
            let message = e["message"].as_str().unwrap_or("request failed");
            match e["data"].as_str().or_else(|| e["data"]["message"].as_str()) {
                Some(data) if !data.is_empty() && data != message => format!("{message}: {data}"),
                _ => message.to_string(),
            }
        });
        let result = &v["result"];
        match kind {
            Pending::Init => {
                if let Some(e) = error {
                    self.emit(Ev::Exited(format!("OpenCode didn't start: {e}")));
                    return;
                }
                let params = json!({ "sessionId": self.resume, "cwd": self.cwd, "mcpServers": self.mcp });
                match self.resume.clone() {
                    Some(_) => self.request("session/resume", params, Pending::Session),
                    None => self.request("session/new", json!({ "cwd": self.cwd, "mcpServers": self.mcp }), Pending::Session),
                };
            }
            Pending::Session => {
                if let Some(e) = error {
                    if self.resume.take().is_some() {
                        // The session is gone: start a new one.
                        self.emit(Ev::Notice(format!("Couldn't continue the OpenCode session ({e}); starting a new one.")));
                        self.request("session/new", json!({ "cwd": self.cwd, "mcpServers": self.mcp }), Pending::Session);
                    } else {
                        self.emit(Ev::Exited(format!("OpenCode couldn't start a session: {e}")));
                    }
                    return;
                }
                let id = result["sessionId"].as_str().map(str::to_string).or_else(|| self.resume.clone()).unwrap_or_default();
                self.session = Some(id.clone());
                self.emit(Ev::Session(id));
                self.config = result["configOptions"].clone();
                let current = self.option("model").and_then(|o| o["currentValue"].as_str()).unwrap_or("").to_string();
                if !self.model.is_empty() && self.model != current {
                    let model = self.model.clone();
                    self.set_option("model", &model, Pending::Model);
                } else if self.effort.is_some() {
                    self.set_effort();
                }
                let agent = Self::agent(self.mode);
                if self.option("mode").and_then(|o| o["currentValue"].as_str()).is_some_and(|m| m != agent) {
                    self.set_option("mode", agent, Pending::Config);
                }
                if !self.pending.values().any(|p| *p == Pending::Model) {
                    self.show_model();
                }
            }
            Pending::Model | Pending::Config | Pending::Effort => {
                match error {
                    Some(e) if kind == Pending::Effort => self.emit(Ev::Notice(format!("OpenCode didn't take the effort: {e}"))),
                    Some(e) => self.emit(Ev::Error(format!("OpenCode: {e}"))),
                    None => {
                        if result["configOptions"].is_array() {
                            self.config = result["configOptions"].clone();
                        }
                    }
                }
                if kind == Pending::Model && self.effort.is_some() {
                    self.set_effort();
                }
                self.show_model();
            }
            Pending::Prompt => {
                self.prompt = None;
                if let Some(e) = error {
                    self.emit(Ev::Error(e));
                }
                let now = std::time::Instant::now();
                let u = &result["usage"];
                if u.is_object() {
                    let n = |k: &str| u[k].as_u64().unwrap_or(0);
                    let input = n("inputTokens") + n("cachedReadTokens") + n("cachedWriteTokens");
                    // OpenCode ACP reports reasoning tokens separately in `thoughtTokens`
                    // (`totalTokens = input + output + thoughtTokens + cache`). Add them to output
                    // unless `totalTokens` shows they are already included in `outputTokens`.
                    let raw_output = n("outputTokens");
                    let thought = n("thoughtTokens");
                    let total = n("totalTokens");
                    let output = if thought > 0 && (total == 0 || total >= input + raw_output + thought) {
                        raw_output + thought
                    } else {
                        raw_output.max(thought)
                    };
                    self.usage.input += input;
                    self.usage.cached += n("cachedReadTokens");
                    self.usage.output += output;
                    self.usage.turn_input = input;
                    self.usage.turn_cached = n("cachedReadTokens");
                    self.turn_tokens.exact(output);
                    self.turn_tokens.turn_done_window(output, now);
                    self.emit_usage();
                } else {
                    self.turn_tokens.window_pause(now);
                }
                match result["stopReason"].as_str() {
                    Some("max_tokens") => self.emit(Ev::Notice("The model hit its output limit.".into())),
                    Some("max_turn_requests") => self.emit(Ev::Notice("OpenCode stopped: too many steps in one turn.".into())),
                    Some("refusal") => self.emit(Ev::Notice("The model declined to continue.".into())),
                    _ => {}
                }
                // Prompts it never answered and unfinished calls end with the turn.
                for (_, ask) in std::mem::take(&mut self.asks) {
                    self.respond(ask.rpc, json!({ "outcome": { "outcome": "cancelled" } }));
                }
                for (id, call) in std::mem::take(&mut self.calls) {
                    if call.subagent {
                        self.emit(Ev::Task(TaskEv { id, status: Some("stopped".into()), ..Default::default() }));
                    }
                }
                self.busy = false;
                self.emit(Ev::TurnDone);
            }
        }
    }

    fn show_model(&mut self) {
        let current = self.option("model").and_then(|o| o["currentValue"].as_str()).unwrap_or("").to_string();
        if !current.is_empty() && current != self.shown_model {
            self.shown_model = current.clone();
            self.emit(Ev::Model(current));
        }
    }

    fn emit_usage(&self) {
        let mut u = self.usage.clone();
        u.turn = self.turn_tokens.now();
        u.turn_streamed = self.turn_tokens.streamed_total();
        u.turn_active_ms = self.turn_tokens.active_ms();
        self.emit(Ev::Usage(u));
    }

    fn on_request(&mut self, method: &str, id: Value, p: &Value) {
        if method != "session/request_permission" {
            self.outbox.push(json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32601, "message": format!("winfer code doesn't support {method}") } }));
            return;
        }
        self.turn_tokens.window_pause(std::time::Instant::now());
        let tool = &p["toolCall"];
        let call_id = tool["toolCallId"].as_str().unwrap_or("").to_string();
        self.track(tool, true);
        let call = self.calls.get(&call_id);
        let name = call.map(|c| c.name.clone()).unwrap_or_default();
        let kind = call.map(|c| c.kind.clone()).unwrap_or_default();
        let input = call.map(|c| c.input.clone()).unwrap_or(Value::Null);
        let key = format!("p{}", id.as_u64().map(|n| n.to_string()).unwrap_or_else(|| id.to_string()));
        self.asks.insert(key.clone(), Ask { rpc: id, options: p["options"].as_array().cloned().unwrap_or_default() });
        let command = input["command"].as_str().unwrap_or("");
        let allowed = !command.is_empty() && self.allowed.iter().any(|c| command == c || command.starts_with(&format!("{c} ")));
        let auto = match self.mode {
            Mode::Yolo | Mode::YoloPlan => true,
            Mode::AutoEdit => kind == "edit",
            Mode::Ask | Mode::Plan => false,
        };
        if auto || allowed {
            self.answer(&key, "allow_once");
            return;
        }
        let diff = content_diff(&tool["content"]);
        if let Some(c) = self.calls.get_mut(&call_id) {
            c.diff = diff.clone();
        }
        let title = title(&name, &input);
        let title = if title.is_empty() { tool["title"].as_str().unwrap_or(&name).to_string() } else { title };
        let detail = match command {
            "" => input["path"].as_str().or(input["url"].as_str()).unwrap_or("").to_string(),
            c => c.to_string(),
        };
        self.emit(Ev::Approval(Approval { id: key, tool: name, title, detail, diff, ..Default::default() }));
    }

    /// Records what a `tool_call` / `tool_call_update` tells about a call, showing its card
    /// immediately (even while `pending` / streaming arguments) and refining it as input arrives.
    fn track(&mut self, t: &Value, _asking: bool) {
        let Some(id) = t["toolCallId"].as_str() else { return };
        let call = self.calls.entry(id.to_string()).or_default();
        if let Some(name) = t["name"].as_str() {
            call.name = name.to_string();
        } else if call.name.is_empty() {
            call.name = t["title"].as_str().unwrap_or("tool").to_string();
        }
        if let Some(kind) = t["kind"].as_str() {
            call.kind = kind.to_string();
        }
        if t["rawInput"].as_object().is_some_and(|o| !o.is_empty()) {
            call.input = t["rawInput"].clone();
        }
        if call.name == "write" && call.before.is_none() {
            call.before = call.input["path"].as_str().or(call.input["filePath"].as_str()).map(|p| std::fs::read_to_string(p).unwrap_or_default());
        }
        let mut title = title(&call.name, &call.input);
        if title.is_empty() {
            title = t["title"].as_str().filter(|s| *s != call.name).unwrap_or("").to_string();
        }
        let has_input = call.input.as_object().is_some_and(|o| !o.is_empty());
        let changed = !call.started || call.name != call.last_name || (!title.is_empty() && title != call.last_title) || (has_input && !call.last_has_input);
        if changed {
            call.started = true;
            call.last_name = call.name.clone();
            if !title.is_empty() {
                call.last_title = title.clone();
            }
            call.last_has_input = call.last_has_input || has_input;
            let ev = Ev::ToolStart { id: id.to_string(), name: call.name.clone(), title, input: call.input.clone() };
            let _ = self.events.send(ev);
        }
        // The `task` tool is a subagent. OpenCode sends nothing from its session, so what's known
        // of it is what it was asked and, at the end, its report.
        if call.name == "task"
            && !call.subagent
            && let Some(agent) = call.input["subagent_type"].as_str()
        {
            call.subagent = true;
            let text = |key: &str| call.input[key].as_str().map(str::to_string);
            let _ = self.events.send(Ev::Task(TaskEv {
                id: id.to_string(),
                tool_id: Some(id.to_string()),
                title: text("description"),
                description: text("description"),
                agent: Some(agent.to_string()),
                prompt: text("prompt"),
                status: Some("running".into()),
                ..Default::default()
            }));
        }
    }

    fn compaction(&self, status: Option<&str>, error: Option<&str>) {
        self.emit(Ev::Compaction(match status {
            Some("in_progress" | "started") => Compaction::Started,
            Some("completed") => Compaction::Done(Compacted::default()),
            Some("failed") => Compaction::Failed(error.map(String::from)),
            Some("cancelled") => Compaction::Failed(None),
            _ => return,
        }));
    }

    fn on_update(&mut self, p: &Value) {
        // Subagents' sessions (OpenCode's child-session updates) aren't shown.
        if p["sessionId"].as_str().is_some_and(|s| Some(s) != self.session.as_deref()) {
            return;
        }
        let u = &p["update"];
        let text = || u["content"]["text"].as_str().unwrap_or("").to_string();
        let id = || u["messageId"].as_str().unwrap_or("msg").to_string();
        match u["sessionUpdate"].as_str().unwrap_or("") {
            "agent_message_chunk" => {
                let text = text();
                if self.turn_tokens.streamed(&text) {
                    self.emit_usage();
                }
                self.emit(Ev::TextDelta { id: id(), text });
            }
            "agent_thought_chunk" => {
                let text = text();
                if self.turn_tokens.streamed(&text) {
                    self.emit_usage();
                }
                self.emit(Ev::ReasoningDelta { id: id(), text });
            }
            "tool_call" | "tool_call_update" => self.tool_update(u),
            "plan" => {
                let todos = u["entries"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|e| Todo { content: e["content"].as_str().unwrap_or("").to_string(), status: e["status"].as_str().unwrap_or("pending").to_string() })
                    .collect();
                self.emit(Ev::Todos(todos));
            }
            "usage_update" => {
                self.usage.context = u["used"].as_u64().unwrap_or(self.usage.context);
                self.usage.window = u["size"].as_u64().unwrap_or(self.usage.window);
                if let Some(cost) = u["cost"]["amount"].as_f64() {
                    self.usage.cost = Some(cost);
                }
                self.emit_usage();
            }
            "available_commands_update" => {
                let skills = u["availableCommands"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|c| Some(Skill { name: c["name"].as_str()?.to_string(), description: c["description"].as_str().unwrap_or("").to_string() }))
                    .collect();
                self.emit(Ev::Skills(skills));
            }
            "config_option_update" => {
                if u["configOptions"].is_array() {
                    self.config = u["configOptions"].clone();
                    self.show_model();
                }
            }
            "compaction_update" => {
                if let Some(parts) = u["summary"].as_array() {
                    let summary: String = parts.iter().filter_map(|p| p["text"].as_str()).collect();
                    self.emit(Ev::Compaction(Compaction::Summary(summary)));
                }
                self.compaction(u["status"].as_str(), u["error"].as_str());
            }
            "compaction_summary_chunk" => self.emit(Ev::Compaction(Compaction::Delta(text()))),
            // Versions before those updates.
            "session_info_update" => {
                let c = &u["_meta"]["opencode/compaction"];
                self.compaction(c["status"].as_str(), c["error"]["message"].as_str());
            }
            _ => {}
        }
    }

    fn tool_update(&mut self, u: &Value) {
        self.track(u, false);
        let Some(id) = u["toolCallId"].as_str() else { return };
        let Some(call) = self.calls.get_mut(id) else { return };
        let output = content_text(&u["content"]);
        let status = u["status"].as_str().unwrap_or("");
        // `pending` arrives while the model is still streaming tool-call arguments; pause only once
        // the tool actually starts executing (`in_progress`) or asks for permission (`on_request`).
        if status == "in_progress" {
            self.turn_tokens.window_pause(std::time::Instant::now());
        }
        if status == "in_progress" && output.len() > call.shown && output.is_char_boundary(call.shown) {
            let chunk = output[call.shown..].to_string();
            call.shown = output.len();
            let _ = self.events.send(Ev::ToolOutput { id: id.to_string(), chunk });
            return;
        }
        if !matches!(status, "completed" | "failed") {
            return;
        }
        let Some(call) = self.calls.remove(id) else { return };
        let ok = status == "completed";
        let output = if output.is_empty() { u["rawOutput"]["error"].as_str().unwrap_or("").to_string() } else { output };
        let diff = if ok { edit_diff(&call, u) } else { None };
        if call.subagent {
            let report = task_report(&output);
            if !report.is_empty() {
                self.emit(Ev::Sub { task: id.to_string(), ev: Box::new(Ev::Text { id: format!("{id}-report"), text: report.to_string() }) });
            }
            let model = &u["rawOutput"]["metadata"]["model"];
            let model = model["providerID"].as_str().zip(model["modelID"].as_str()).map(|(p, m)| format!("{p}/{m}"));
            self.emit(Ev::Task(TaskEv { id: id.to_string(), status: Some(if ok { "done" } else { "failed" }.into()), model, ..Default::default() }));
        }
        self.emit(Ev::ToolEnd { id: id.to_string(), ok, output, diff });
        if self.prompt.is_some() && self.calls.is_empty() && self.asks.is_empty() {
            self.turn_tokens.window_start(std::time::Instant::now());
        }
    }
}

/// A `task` result without the wrapping OpenCode puts around the subagent's report.
fn task_report(output: &str) -> &str {
    output.split_once("<task_result>").map_or(output, |(_, rest)| rest.rsplit_once("</task_result>").map_or(rest, |(report, _)| report)).trim()
}

/// The text parts of a tool call's ACP `content`.
fn content_text(content: &Value) -> String {
    content
        .as_array()
        .into_iter()
        .flatten()
        .filter(|c| c["type"] == "content")
        .filter_map(|c| c["content"]["text"].as_str())
        .collect::<Vec<_>>()
        .join("\n")
}

/// The diff parts of a tool call's ACP `content` (`{ type: "diff", path, oldText, newText }`).
fn content_diff(content: &Value) -> Option<String> {
    let out: String = content
        .as_array()
        .into_iter()
        .flatten()
        .filter(|c| c["type"] == "diff")
        .map(|c| diff::unified(&short_path(c["path"].as_str().unwrap_or("")), c["oldText"].as_str().unwrap_or(""), c["newText"].as_str().unwrap_or("")))
        .collect();
    (!out.is_empty()).then_some(out)
}

/// The diff a finished edit made: OpenCode's own, else from what its input says.
fn edit_diff(call: &Call, u: &Value) -> Option<String> {
    if let Some(d) = content_diff(&u["content"]) {
        return Some(d);
    }
    let patches: String = u["rawOutput"]["metadata"]["files"].as_array().into_iter().flatten().filter_map(|f| f["patch"].as_str()).collect();
    if !patches.is_empty() {
        return Some(patches);
    }
    if call.diff.is_some() {
        return call.diff.clone();
    }
    let input = &call.input;
    let path = short_path(input["path"].as_str().or(input["filePath"].as_str())?);
    match call.name.as_str() {
        "edit" => Some(diff::unified(&path, input["oldString"].as_str()?, input["newString"].as_str()?)),
        "write" => Some(diff::unified(&path, call.before.as_deref().unwrap_or(""), input["content"].as_str()?)),
        _ => None,
    }
}

/// A one-line summary of an OpenCode tool call for its card.
pub fn title(name: &str, input: &Value) -> String {
    let s = |k: &str| input[k].as_str().unwrap_or("").to_string();
    let path = || short_path(&input["path"].as_str().or(input["filePath"].as_str()).unwrap_or("").to_string());
    let t = match name {
        "shell" | "bash" => s("command"),
        "read" | "write" | "edit" | "multiedit" | "list" => path(),
        "grep" => format!("{} {}", s("pattern"), path()).trim_end().to_string(),
        "glob" => s("pattern"),
        "webfetch" => s("url"),
        "websearch" | "codesearch" => s("query"),
        "task" => s("description"),
        "skill" => s("name"),
        "todowrite" | "todoread" => "update todos".into(),
        "apply_patch" | "patch" => s("patchText")
            .lines()
            .filter_map(|l| ["*** Update File: ", "*** Add File: ", "*** Delete File: "].iter().find_map(|p| l.strip_prefix(p)))
            .map(short_path)
            .collect::<Vec<_>>()
            .join(", "),
        n if n.contains("winfer") && n.ends_with("bg") => crate::harness::tools::title("bg", input),
        _ => input.as_object().and_then(|o| o.values().find_map(|v| v.as_str().map(str::to_string))).unwrap_or_default(),
    };
    t.lines().next().unwrap_or("").to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bridge(mode: Mode) -> (Bridge, Receiver<Ev>) {
        let (tx, rx) = channel();
        let opts = Opts {
            cwd: "/tmp".into(),
            model: "opencode/big-pickle".into(),
            effort: None,
            ultracode: false,
            mode,
            resume: None,
            system: Some("Be brief.".into()),
            mcp: Default::default(),
            allowed_commands: vec!["ls".into()],
            trim_at: 0,
            compact_at: 0,
            bg_owner: String::new(),
            sub_model: None,
            sub_effort: None,
            account: None,
        };
        let mut b = Bridge::new(&opts, tx);
        b.session = Some("ses_1".into());
        (b, rx)
    }

    fn update(update: Value) -> Value {
        json!({ "jsonrpc": "2.0", "method": "session/update", "params": { "sessionId": "ses_1", "update": update } })
    }

    #[test]
    fn a_task_call_is_a_subagent_with_its_prompt_and_report() {
        let (mut b, rx) = bridge(Mode::Yolo);
        b.on_message(&update(json!({ "sessionUpdate": "tool_call", "toolCallId": "t1", "title": "task", "kind": "think", "status": "pending", "rawInput": {} })));
        assert!(!rx.try_iter().any(|e| matches!(e, Ev::Task(_))), "not before it says which agent");
        let input = json!({ "description": "Read notes", "prompt": "Read notes.txt", "subagent_type": "general" });
        b.on_message(&update(json!({ "sessionUpdate": "tool_call_update", "toolCallId": "t1", "status": "in_progress", "rawInput": input })));
        let evs: Vec<Ev> = rx.try_iter().collect();
        assert!(evs.iter().any(|e| matches!(e, Ev::Task(t) if t.agent.as_deref() == Some("general") && t.prompt.as_deref() == Some("Read notes.txt") && t.status.as_deref() == Some("running"))), "{evs:?}");
        let result = "<task id=\"ses_2\" state=\"completed\">\n<task_result>\nhello\n</task_result>\n</task>";
        b.on_message(&update(json!({ "sessionUpdate": "tool_call_update", "toolCallId": "t1", "status": "completed",
            "content": [{ "type": "content", "content": { "type": "text", "text": result } }],
            "rawOutput": { "metadata": { "model": { "providerID": "opencode", "modelID": "big-pickle" } } } })));
        let evs: Vec<Ev> = rx.try_iter().collect();
        assert!(evs.iter().any(|e| matches!(e, Ev::Sub { task, ev } if task == "t1" && matches!(&**ev, Ev::Text { text, .. } if text == "hello"))), "{evs:?}");
        assert!(evs.iter().any(|e| matches!(e, Ev::Task(t) if t.status.as_deref() == Some("done") && t.model.as_deref() == Some("opencode/big-pickle"))), "{evs:?}");
    }

    #[test]
    fn labels_model_ids() {
        assert_eq!(label("gpt-5.6-luna-fast"), "GPT-5.6 Luna Fast");
        assert_eq!(label("big-pickle"), "Big Pickle");
        assert_eq!(label("glm-5.3-flash-free"), "GLM-5.3 Flash Free");
    }

    #[test]
    fn asks_for_permission_unless_the_mode_allows() {
        let (mut b, rx) = bridge(Mode::Ask);
        let req = json!({ "jsonrpc": "2.0", "id": 0, "method": "session/request_permission", "params": { "sessionId": "ses_1",
            "toolCall": { "toolCallId": "c1", "name": "write", "kind": "edit", "rawInput": { "path": "/tmp/x.txt", "content": "hi" },
                "content": [{ "type": "diff", "path": "/tmp/x.txt", "oldText": null, "newText": "hi\n" }] },
            "options": [{ "optionId": "once", "kind": "allow_once" }, { "optionId": "always", "kind": "allow_always" }, { "optionId": "reject", "kind": "reject_once" }] } });
        b.on_message(&req);
        let evs: Vec<Ev> = rx.try_iter().collect();
        assert!(matches!(&evs[0], Ev::ToolStart { name, .. } if name == "write"));
        let Some(Ev::Approval(a)) = evs.get(1) else { panic!("{evs:?}") };
        assert!(a.diff.as_deref().is_some_and(|d| d.contains("+hi")));
        b.on_cmd(Cmd::Approve(a.id.clone(), Decision::Deny));
        assert_eq!(b.outbox.pop().unwrap()["result"]["outcome"]["optionId"], "reject");

        let (mut b, rx) = bridge(Mode::AutoEdit);
        b.on_message(&req);
        assert_eq!(b.outbox.pop().unwrap()["result"]["outcome"]["optionId"], "once");
        assert!(!rx.try_iter().any(|e| matches!(e, Ev::Approval(_))));
    }

    #[test]
    fn a_compaction_is_followed_in_both_shapes() {
        let (mut b, rx) = bridge(Mode::Yolo);
        let part = |text: &str| json!({ "type": "text", "text": text });
        b.on_message(&update(json!({ "sessionUpdate": "compaction_update", "compactionId": "c1", "status": "in_progress" })));
        b.on_message(&update(json!({ "sessionUpdate": "compaction_summary_chunk", "compactionId": "c1", "content": part("The go") })));
        b.on_message(&update(json!({ "sessionUpdate": "compaction_update", "compactionId": "c1", "status": "completed", "summary": [part("The "), part("goal")] })));
        b.on_message(&update(json!({ "sessionUpdate": "compaction_update", "compactionId": "c2", "status": "cancelled" })));
        b.on_message(&update(json!({ "sessionUpdate": "session_info_update", "_meta": { "opencode/compaction": { "status": "started" } } })));
        b.on_message(&update(json!({ "sessionUpdate": "session_info_update", "_meta": { "opencode/compaction": { "status": "failed", "error": { "message": "Overloaded" } } } })));
        b.on_message(&update(json!({ "sessionUpdate": "session_info_update", "title": "Renamed" })));
        let said: Vec<Compaction> = rx.try_iter().filter_map(|e| if let Ev::Compaction(c) = e { Some(c) } else { None }).collect();
        assert_eq!(said, [
            Compaction::Started,
            Compaction::Delta("The go".into()),
            Compaction::Summary("The goal".into()),
            Compaction::Done(Compacted::default()),
            Compaction::Failed(None),
            Compaction::Started,
            Compaction::Failed(Some("Overloaded".into())),
        ]);
    }

    #[test]
    fn maps_a_turn() {
        let (mut b, rx) = bridge(Mode::Yolo);
        b.on_cmd(Cmd::Send(UserMsg { text: "hello".into(), ..Default::default() }));
        let prompt = b.outbox.pop().unwrap();
        assert_eq!(prompt["method"], "session/prompt");
        assert_eq!(prompt["params"]["prompt"][0]["text"], "Be brief.\n\nhello");
        b.on_message(&update(json!({ "sessionUpdate": "agent_message_chunk", "messageId": "m1", "content": { "type": "text", "text": "pong" } })));
        b.on_message(&update(json!({ "sessionUpdate": "tool_call", "toolCallId": "c1", "name": "shell", "kind": "execute", "status": "pending", "rawInput": {} })));
        b.on_message(&update(json!({ "sessionUpdate": "tool_call_update", "toolCallId": "c1", "status": "in_progress", "rawInput": { "command": "ls" } })));
        b.on_message(&update(json!({ "sessionUpdate": "tool_call_update", "toolCallId": "c1", "status": "completed", "content": [{ "type": "content", "content": { "type": "text", "text": "a.txt\n" } }] })));
        b.on_message(&update(json!({ "sessionUpdate": "usage_update", "used": 100, "size": 1000, "cost": { "amount": 0.5 } })));
        b.on_message(&json!({ "jsonrpc": "2.0", "id": prompt["id"], "result": { "stopReason": "end_turn", "usage": { "inputTokens": 10, "outputTokens": 4, "cachedReadTokens": 90 } } }));
        let evs: Vec<Ev> = rx.try_iter().collect();
        assert!(matches!(&evs[0], Ev::TurnStart));
        assert!(evs.iter().any(|e| matches!(e, Ev::TextDelta { text, .. } if text == "pong")));
        assert!(evs.iter().any(|e| matches!(e, Ev::ToolStart { id, name, title, .. } if id == "c1" && name == "shell" && title.is_empty())));
        assert!(evs.iter().any(|e| matches!(e, Ev::ToolStart { id, title, .. } if id == "c1" && title == "ls")));
        assert!(evs.iter().any(|e| matches!(e, Ev::ToolEnd { ok: true, output, .. } if output == "a.txt\n")));
        assert!(evs.iter().any(|e| matches!(e, Ev::Usage(u) if u.input == 100 && u.cached == 90 && u.context == 100 && u.window == 1000)));
        assert!(matches!(evs.last(), Some(Ev::TurnDone)));
        assert!(!b.busy);
    }

    #[test]
    fn mcp_servers_become_acp_servers() {
        let mut servers = serde_json::Map::new();
        servers.insert("winfer".into(), json!({ "command": "/bin/winfer", "args": ["mcp-stdio"], "env": { "A": "1" } }));
        let acp = mcp_servers(&servers);
        assert_eq!(acp[0], json!({ "name": "winfer", "command": "/bin/winfer", "args": ["mcp-stdio"], "env": [{ "name": "A", "value": "1" }] }));
    }

    #[test]
    fn permissions_ask_on_top_of_the_users_config() {
        let config: Value = serde_json::from_str(&config_env(Some(r#"{"theme":"dark","permission":{"read":"allow"}}"#))).unwrap();
        assert_eq!(config["theme"], "dark");
        assert_eq!(config["permission"], json!({ "read": "allow", "edit": "ask", "bash": "ask", "webfetch": "ask" }));
    }

    #[test]
    fn active_window_counts_thoughts_and_pauses_for_tools_and_approvals() {
        let (mut b, rx) = bridge(Mode::Ask);
        b.on_cmd(Cmd::Send(UserMsg { text: "check".into(), ..Default::default() }));
        let prompt = b.outbox.pop().unwrap();
        // Main-session thoughts feed `streamed()` (not `streamed_sub()`).
        b.on_message(&update(json!({ "sessionUpdate": "agent_thought_chunk", "messageId": "m1", "content": { "type": "text", "text": "t".repeat(120) } })));
        std::thread::sleep(std::time::Duration::from_millis(120));
        b.on_message(&update(json!({ "sessionUpdate": "agent_thought_chunk", "messageId": "m1", "content": { "type": "text", "text": "u".repeat(120) } })));
        let live = rx.try_iter().filter_map(|e| if let Ev::Usage(u) = e { Some(u) } else { None }).last().unwrap();
        assert_eq!(live.turn_streamed, 30, "thought chunks count toward main-agent turn_streamed (excluding chunk 1)");
        assert!(live.turn_active_ms >= 100, "live turn_active_ms reported: {}", live.turn_active_ms);

        // Permission prompt + tool execution pause the active window.
        let req = json!({ "jsonrpc": "2.0", "id": 9, "method": "session/request_permission", "params": { "sessionId": "ses_1",
            "toolCall": { "toolCallId": "c1", "name": "shell", "kind": "execute", "rawInput": { "command": "pwd" } },
            "options": [{ "optionId": "once", "kind": "allow_once" }] } });
        b.on_message(&req);
        std::thread::sleep(std::time::Duration::from_millis(90));
        b.on_cmd(Cmd::Approve("p9".into(), Decision::Allow));
        b.on_message(&update(json!({ "sessionUpdate": "tool_call_update", "toolCallId": "c1", "status": "in_progress", "content": [] })));
        std::thread::sleep(std::time::Duration::from_millis(90));
        b.on_message(&update(json!({ "sessionUpdate": "tool_call_update", "toolCallId": "c1", "status": "completed", "content": [] })));
        std::thread::sleep(std::time::Duration::from_millis(50));
        b.on_message(&json!({ "jsonrpc": "2.0", "id": prompt["id"], "result": { "stopReason": "end_turn", "usage": { "inputTokens": 100, "outputTokens": 180, "cachedReadTokens": 0 } } }));
        let done = rx.try_iter().filter_map(|e| if let Ev::Usage(u) = e { Some(u) } else { None }).last().unwrap();
        assert_eq!(done.turn_streamed, 180);
        assert!(done.turn_active_ms >= 150, "expected >=150ms active window, got {}ms", done.turn_active_ms);
        assert!(done.turn_active_ms < 300, "approval+tool pause (180ms) must be excluded, got {}ms", done.turn_active_ms);
    }

    #[test]
    fn pending_tool_keeps_window_open_and_aborted_turn_clears_calls() {
        let (mut b, rx) = bridge(Mode::Yolo);
        // Turn 1: a `pending` tool call (model still streaming args) is abandoned when the turn ends early.
        b.on_cmd(Cmd::Send(UserMsg { text: "edit big file".into(), ..Default::default() }));
        let p1 = b.outbox.pop().unwrap();
        b.on_message(&update(json!({ "sessionUpdate": "tool_call", "toolCallId": "c_stale", "name": "write", "kind": "edit", "status": "pending", "rawInput": {} })));
        std::thread::sleep(std::time::Duration::from_millis(80));
        b.on_message(&json!({ "jsonrpc": "2.0", "id": p1["id"], "result": { "stopReason": "cancelled", "usage": { "inputTokens": 50, "outputTokens": 120, "cachedReadTokens": 0 } } }));
        let u1 = rx.try_iter().filter_map(|e| if let Ev::Usage(u) = e { Some(u) } else { None }).last().unwrap();
        assert_eq!(u1.turn_streamed, 120);
        assert!(u1.turn_active_ms >= 65, "pending tool arg streaming must count toward window_active, got {}ms", u1.turn_active_ms);
        assert!(b.calls.is_empty(), "aborted turn must clear unfinished tool calls");

        // Turn 2: tool execution pauses and resumes cleanly (not blocked by Turn 1's stale call).
        b.on_cmd(Cmd::Send(UserMsg { text: "next".into(), ..Default::default() }));
        let p2 = b.outbox.pop().unwrap();
        std::thread::sleep(std::time::Duration::from_millis(40));
        b.on_message(&update(json!({ "sessionUpdate": "tool_call", "toolCallId": "c2", "name": "shell", "kind": "execute", "status": "pending", "rawInput": {} })));
        std::thread::sleep(std::time::Duration::from_millis(40));
        b.on_message(&update(json!({ "sessionUpdate": "tool_call_update", "toolCallId": "c2", "status": "in_progress", "rawInput": { "command": "ls" } })));
        std::thread::sleep(std::time::Duration::from_millis(120));
        b.on_message(&update(json!({ "sessionUpdate": "tool_call_update", "toolCallId": "c2", "status": "completed", "content": [] })));
        std::thread::sleep(std::time::Duration::from_millis(60));
        b.on_message(&json!({ "jsonrpc": "2.0", "id": p2["id"], "result": { "stopReason": "end_turn", "usage": { "inputTokens": 20, "outputTokens": 100, "cachedReadTokens": 0 } } }));
        let u2 = rx.try_iter().filter_map(|e| if let Ev::Usage(u) = e { Some(u) } else { None }).last().unwrap();
        assert_eq!(u2.turn_streamed, 100);
        assert_eq!(u2.turn_input, 20);
        assert!(u2.turn_active_ms >= 120, "Turn 2 active window (40+40+60ms) must resume after tool, got {}ms", u2.turn_active_ms);
        assert!(u2.turn_active_ms < 230, "Turn 2 in_progress tool (120ms) must be excluded, got {}ms", u2.turn_active_ms);
    }

    #[test]
    fn thought_tokens_count_toward_final_tps_without_double_counting() {
        let (mut b, rx) = bridge(Mode::Yolo);
        // Turn 1: OpenCode ACP reports thoughtTokens separately from outputTokens (totalTokens = sum).
        b.on_cmd(Cmd::Send(UserMsg { text: "think".into(), ..Default::default() }));
        let p1 = b.outbox.pop().unwrap();
        std::thread::sleep(std::time::Duration::from_millis(60));
        b.on_message(&json!({
            "jsonrpc": "2.0",
            "id": p1["id"],
            "result": {
                "stopReason": "end_turn",
                "usage": {
                    "inputTokens": 100,
                    "cachedReadTokens": 50,
                    "outputTokens": 80,
                    "thoughtTokens": 300,
                    "totalTokens": 530
                }
            }
        }));
        let u1 = rx.try_iter().filter_map(|e| if let Ev::Usage(u) = e { Some(u) } else { None }).last().unwrap();
        assert_eq!(u1.turn, 380);
        assert_eq!(u1.turn_streamed, 380);
        assert!(u1.turn_active_ms >= 50);

        // Turn 2: ACP server that already rolled thoughtTokens into outputTokens must not double-count.
        b.on_cmd(Cmd::Send(UserMsg { text: "again".into(), ..Default::default() }));
        let p2 = b.outbox.pop().unwrap();
        std::thread::sleep(std::time::Duration::from_millis(60));
        b.on_message(&json!({
            "jsonrpc": "2.0",
            "id": p2["id"],
            "result": {
                "stopReason": "end_turn",
                "usage": {
                    "inputTokens": 100,
                    "outputTokens": 380,
                    "thoughtTokens": 300,
                    "totalTokens": 480
                }
            }
        }));
        let u2 = rx.try_iter().filter_map(|e| if let Ev::Usage(u) = e { Some(u) } else { None }).last().unwrap();
        assert_eq!(u2.turn, 380);
        assert_eq!(u2.turn_streamed, 380);
    }
}
