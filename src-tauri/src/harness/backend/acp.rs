//! Agent Client Protocol (ACP) client: winfer code's bridge to any agent that runs an ACP server
//! (JSON-RPC 2.0 over stdio, <https://agentclientprotocol.com>).
//!
//! One process holds the session: prompts stream back as `session/update`s, permission prompts
//! come as `session/request_permission` requests and questions as `elicitation/create` forms,
//! answered by the TUI (or by the client itself, per mode), and `session/cancel` interrupts.
//! Model, effort and mode are the session's config options, so changing them needs no restart
//! (an agent without a `mode` option has ACP's session modes instead: `session/set_mode`).
//! A process left idle is put to sleep and woken with `session/resume` when the agent offers it.
//!
//! What differs between agents (the command that starts them, the names of their tools, how they
//! take a system prompt, extra tracking such as subagents) is an [`Agent`].

use std::collections::{HashMap, VecDeque};
use std::sync::mpsc::{Receiver, Sender};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use super::{IdleSleep, In, LineProcess, Opts};
use crate::harness::diff;
use crate::harness::event::{Approval, Cmd, Compacted, Compaction, Decision, Ev, Events, Mode, Question, Skill, TaskEv, Todo, TurnTokens, Usage, UserMsg};
use crate::harness::tools::short_path;

/// What the client knows of the session, for an [`Agent`]'s hooks.
pub struct Ctx<'a> {
    pub events: &'a Events,
    pub session: Option<&'a str>,
    /// The session's model, as the agent last reported it.
    pub model: &'a str,
}

impl Ctx<'_> {
    pub fn emit(&self, ev: Ev) {
        let _ = self.events.send(ev);
    }
}

/// An agent winfer code reaches over ACP: what the protocol leaves to each agent.
pub trait Agent {
    /// The agent's name in messages ("OpenCode").
    fn name(&self) -> &'static str;
    /// The program, arguments and environment that start its ACP server.
    fn command(&self, opts: &Opts) -> (String, Vec<String>, Vec<(String, String)>);
    /// The model (the session's `model` option value) and effort a model spec asks for.
    fn model(&self, spec: &str) -> (String, Option<String>) {
        match spec.split_once('#') {
            Some((m, e)) => (m.to_string(), Some(e.to_string())),
            None => (spec.to_string(), None),
        }
    }
    /// The config option holding the reasoning effort.
    fn effort_option(&self) -> &'static str {
        "effort"
    }
    /// The `mode` config option's value for winfer's mode.
    fn mode_value(&self, mode: Mode) -> &'static str;
    /// `_meta` for `session/new` and `session/resume` that hands the agent winfer's system prompt;
    /// None puts it in front of the first message instead (ACP itself has no system prompt).
    fn system_meta(&self, _system: &str) -> Option<Value> {
        None
    }
    /// An error of the agent's as the user reads it.
    fn explain(&self, error: &str) -> String {
        error.to_string()
    }
    /// `_meta` that goes with every session request, whether or not there's a system prompt.
    fn session_meta(&self) -> Option<Value> {
        None
    }
    /// Further config options a model spec asks for (id, value), set where the model has them.
    fn extra_options(&self, _spec: &str) -> Vec<(&'static str, String)> {
        Vec::new()
    }
    /// How winfer names the session's model, from the `model` option's value and all options.
    fn shown_model(&self, current: &str, _config: &Value) -> String {
        current.to_string()
    }
    /// The agent's answer to `initialize`.
    fn on_init(&mut self, _result: &Value) {}
    /// The tool a `tool_call` names, for agents that don't send it as `name`.
    fn call_name<'v>(&self, _call: &'v Value) -> Option<&'v str> {
        None
    }
    /// The output a `tool_call_update` carries (all of it so far).
    fn output(&self, update: &Value) -> String {
        content_text(&update["content"])
    }
    /// A finished prompt's usage, in ACP's `usage` shape (its `inputTokens` leave out the cache).
    fn turn_usage(&self, result: &Value) -> Value {
        result["usage"].clone()
    }
    /// The context's tokens and window after a prompt, for agents without `usage_update`.
    fn context(&self, _result: &Value, _model: &str) -> Option<(u64, u64)> {
        None
    }
    /// A request of the agent's own (an extension method) that the user is to decide or answer.
    fn ask(&mut self, _method: &str, _params: &Value) -> Option<Approval> {
        None
    }
    /// The answer to a request [`Agent::ask`] took.
    fn reply(&self, _method: &str, _params: &Value, _reply: Reply) -> Value {
        Value::Null
    }
    /// A notification of the agent's own (an extension method).
    fn on_notification(&mut self, _cx: &Ctx, _method: &str, _params: &Value) {}
    /// A `session/update` of another session: a subagent's, if the agent runs them as such.
    fn on_child_update(&mut self, _cx: &Ctx, _session: &str, _update: &Value) {}
    /// The task of the subagent a permission request comes from (None: the main agent).
    fn asking_task(&self, _params: &Value) -> Option<String> {
        None
    }
    /// The name a tool's card shows.
    fn tool_name(&self, name: &str, _input: &Value) -> String {
        name.to_string()
    }
    /// A one-line summary of a tool call for its card (empty: the agent's own title).
    fn tool_title(&self, name: &str, input: &Value) -> String;
    /// The agent's own title for a call says nothing the card doesn't already (it isn't shown).
    fn hides_title(&self, _title: &str) -> bool {
        false
    }
    /// A tool call that is the agent's plan, as winfer's todos.
    fn todos(&self, _name: &str, _input: &Value) -> Option<Vec<Todo>> {
        None
    }
    /// A permission prompt for this call goes through without asking, whatever the mode.
    fn auto_allow(&self, _name: &str, _input: &Value) -> bool {
        false
    }
    /// The file a tool call works on.
    fn path_of<'v>(&self, input: &'v Value) -> Option<&'v str> {
        ["path", "filePath", "file_path", "Path", "TargetFile", "AbsolutePath", "FilePath"].iter().find_map(|k| input[*k].as_str()).filter(|p| !p.is_empty())
    }
    /// The text a user message goes to the agent as.
    fn prompt_text(&mut self, msg: &UserMsg) -> String {
        match &msg.skill {
            Some(skill) => format!("/{skill} {}", msg.text).trim_end().to_string(),
            None => msg.text.clone(),
        }
    }
    /// The agent takes a prompt sent while one runs into that turn (else it waits for the turn).
    fn steers(&self) -> bool {
        false
    }
    /// A command the agent handles itself; given back when it doesn't.
    fn on_cmd(&mut self, _cx: &Ctx, cmd: Cmd) -> Option<Cmd> {
        Some(cmd)
    }
    /// The session is there (new or resumed).
    fn on_session(&mut self, _cx: &Ctx) {}
    /// A tool call was seen or changed (its input may still be arriving).
    fn on_tool(&mut self, _cx: &Ctx, _id: &str, _call: &mut Call) {}
    /// A tool call finished.
    fn on_tool_end(&mut self, _cx: &Ctx, _id: &str, _call: &Call, _ok: bool, _output: &str, _update: &Value) {}
    /// A turn ended (`ok` false when it failed).
    fn on_turn_end(&mut self, _cx: &Ctx, _ok: bool) {}
    /// How often [`Agent::poll`] runs, when it has something to follow.
    fn poll_every(&self) -> Option<Duration> {
        None
    }
    fn poll(&mut self, _cx: &Ctx) {}
    /// Work of the agent's still runs between turns (keeps the process awake).
    fn working(&self) -> bool {
        false
    }
    /// The process may be put to sleep when idle (and woken with `session/resume`).
    fn sleeps(&self) -> bool {
        false
    }
    /// The process is gone for good (or winfer code is stopping).
    fn on_exit(&mut self, _cx: &Ctx) {}
    /// The agent has several accounts to move between (its id in accounts.rs); [`Agent::command`]
    /// starts it on the one in [`Opts::account`].
    fn accounts(&self) -> Option<&'static str> {
        None
    }
    /// Which of the account's quotas `model` uses, when they run out apart.
    fn pool(&self, _model: &str) -> Option<&'static str> {
        None
    }
}

/// What the user said to a request an [`Agent::ask`] took.
#[derive(Debug, Clone, PartialEq)]
pub enum Reply {
    Allow,
    /// Declined, or the turn ended first.
    Deny,
    /// One per question.
    Answers(Vec<String>),
}

/// Why a session leaves its account.
#[derive(Debug, Clone, PartialEq)]
enum Leave {
    /// Out of usage: the agent's error, and when it resets (unix ms).
    Limit(String, Option<i64>),
    /// Not signed in: the agent's error.
    SignedOut(String),
    /// The app sent the session to this account ([`Cmd::Failover`]).
    Sent(String),
}

/// What a request of ours was for, by its JSON-RPC id.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Pending {
    Init,
    Session,
    /// Switching the model; the effort is set after it (its levels are the model's).
    Model,
    Config,
    /// `session/set_mode`.
    Mode,
    Effort,
    Prompt,
}

/// A tool call as the agent described it so far.
#[derive(Default)]
pub struct Call {
    pub name: String,
    /// ACP's kind (`read`, `edit`, `execute`, …).
    pub kind: String,
    pub input: Value,
    /// Set by an agent for a call that runs a subagent: stopped with the turn if unfinished.
    pub subagent: bool,
    started: bool,
    /// Last emitted (name, title, has_input) so updates only re-emit when richer info arrives.
    last_name: String,
    last_title: String,
    last_has_input: bool,
    /// Output text already shown.
    shown: usize,
    /// An edited file and its content before the edit, for the diff.
    before: Option<(String, String)>,
    /// The diff its permission prompt showed.
    diff: Option<String>,
    /// The last diff the agent sent with the call.
    proposed: Option<String>,
}

/// A field of a question form (`elicitation/create`).
#[derive(Debug)]
struct Field {
    key: String,
    kind: FieldKind,
    /// (value, label)
    options: Vec<(Value, String)>,
    /// The field that takes a free-form answer to this one.
    other: Option<String>,
}

#[derive(Debug, PartialEq)]
enum FieldKind {
    One,
    Many,
    Bool,
    Text,
    Number,
}

/// What a text field's question offers to pick (the answer is typed).
const SKIP: &str = "Skip";

/// A request of the agent's waiting on the user.
enum Ask {
    Permission { rpc: Value, options: Vec<Value> },
    Form { rpc: Value, fields: Vec<Field> },
    /// A request of the agent's own ([`Agent::ask`]).
    Own { rpc: Value, method: String, params: Value },
}

pub struct Client<A: Agent> {
    pub agent: A,
    events: Events,
    /// Lines for the agent, written by `run`.
    pub(super) outbox: Vec<Value>,
    seq: u64,
    pending: HashMap<u64, Pending>,
    cwd: String,
    mcp: Value,
    resume: Option<String>,
    pub(super) session: Option<String>,
    shown_session: Option<String>,
    /// The agent offers `session/resume` (so the process can sleep).
    resumable: bool,
    /// The process is asleep: settings wait for the wake.
    asleep: bool,
    mode: Mode,
    /// The mode to go back to once a plan is approved.
    before_plan: Mode,
    /// The session modes the agent offers, and the one it's in.
    session_modes: Vec<String>,
    session_mode: String,
    bg_owner: String,
    /// The model spec asked for, and the model and effort in it.
    spec: String,
    model: String,
    effort: Option<String>,
    /// The session's config options (model, effort, mode), as the agent last sent them.
    config: Value,
    shown_model: String,
    /// A turn is open (TurnStart sent, TurnDone not yet).
    pub(super) busy: bool,
    /// The running prompts' request ids, oldest first (more than one after steering).
    prompts: Vec<u64>,
    queue: VecDeque<UserMsg>,
    /// Goes before the first message, for agents without [`Agent::system_meta`].
    prefix: Option<String>,
    /// `_meta` for the session requests (the system prompt).
    meta: Option<Value>,
    allowed: Vec<String>,
    pub(super) calls: HashMap<String, Call>,
    asks: HashMap<String, Ask>,
    usage: Usage,
    turn_tokens: TurnTokens,
    /// Number of the current message, for agents that give theirs no id.
    block: u64,
    /// Output tokens of the turn's prompts that already ended (steered into the next one).
    turn_base: u64,
    /// A turn the agent started on its own (a background wake-up), and its latest activity.
    unprompted: Option<Instant>,
    /// The session is to leave its account; nothing is sent until that's settled.
    leaving: Option<Leave>,
    /// The last message sent, to send again when it never reached the agent.
    sent: Option<UserMsg>,
}

/// How long an agent's own turn stays open without activity.
const UNPROMPTED_QUIET: Duration = Duration::from_secs(3);

/// Runs `agent` over ACP until winfer code stops it or the process exits.
pub fn run<A: Agent>(agent: A, mut opts: Opts, rx: Receiver<In>, me: Sender<In>, events: Events) {
    let mut c = Client::new(agent, &opts, events);
    crate::harness::bg::set_mode(&c.bg_owner, c.mode);
    let mut proc = match c.spawn(&opts, &me) {
        Ok(p) => Some(p),
        Err(e) => {
            let _ = c.events.send(Ev::Exited(e));
            return;
        }
    };
    c.start();
    let mut idle = if c.agent.sleeps() { IdleSleep::from_env() } else { IdleSleep::new(None) };
    // Commands that came in while a process was replaced, and exits of replaced processes still to come.
    let mut held: VecDeque<Cmd> = VecDeque::new();
    let mut stale_exits = 0;
    loop {
        if let Some(p) = proc.as_mut() {
            for out in std::mem::take(&mut c.outbox) {
                if let Err(e) = p.write(&out) {
                    let msg = format!("couldn't reach {}: {e}", c.agent.name());
                    c.emit(Ev::Error(msg));
                }
            }
        }
        let now = Instant::now();
        idle.sync(proc.is_some(), c.can_sleep(), now);
        let wait = [c.agent.poll_every().filter(|_| proc.is_some()), c.unprompted.map(|_| Duration::from_millis(500)), idle.remaining(now)].into_iter().flatten().min();
        let msg = match held.pop_front() {
            Some(cmd) => Some(Some(In::Cmd(cmd))),
            None => super::recv_until(&rx, wait),
        };
        // The process ended, with this reason.
        let mut ended = None;
        match msg {
            None => {
                c.exit();
                if let Some(p) = proc.as_mut() {
                    p.kill_tree();
                }
                return;
            }
            Some(None) => {
                if proc.is_some() {
                    c.tick();
                }
            }
            Some(Some(In::Line(_))) if proc.is_none() => {}
            Some(Some(In::Line(line))) => {
                idle.touch(Instant::now());
                if let Ok(v) = serde_json::from_str::<Value>(&line) {
                    c.on_message(&v);
                }
            }
            Some(Some(In::Closed)) if stale_exits > 0 => stale_exits -= 1,
            Some(Some(In::Closed)) if proc.is_none() => {}
            Some(Some(In::Closed)) => {
                let reason = proc.take().map(|mut p| p.exit_reason()).unwrap_or_default();
                if c.leaving.is_none() {
                    c.leaving = c.why_leave(&reason);
                }
                ended = Some(reason);
            }
            Some(Some(In::Cmd(cmd))) => {
                idle.touch(Instant::now());
                if proc.is_none() && matches!(cmd, Cmd::Send(_) | Cmd::Steer(_) | Cmd::Compact) {
                    match c.spawn(&opts, &me) {
                        Ok(p) => {
                            proc = Some(p);
                            idle.on_wake();
                            c.wake();
                        }
                        Err(e) => {
                            c.exit();
                            let _ = c.events.send(Ev::Exited(format!("{} didn't restart: {e}", c.agent.name())));
                            return;
                        }
                    }
                }
                if !c.on_cmd(cmd) {
                    c.exit();
                    if let Some(p) = proc.as_mut() {
                        p.kill_tree();
                    }
                    return;
                }
            }
        }
        // Off to another account: a new process there takes the session up.
        let moved = c.leave(opts.account.as_deref(), ended.is_some());
        if let Some((account, msg)) = moved {
            opts.account = Some(account);
            if let Some(mut p) = proc.take() {
                p.terminate();
                let mut cmds = Vec::new();
                stale_exits += usize::from(!super::drain_closed(&rx, &mut cmds));
                held.extend(cmds);
            }
            match c.spawn(&opts, &me) {
                Ok(p) => {
                    proc = Some(p);
                    idle.on_wake();
                    c.restart(msg);
                }
                Err(e) => {
                    c.exit();
                    let _ = c.events.send(Ev::Exited(format!("{} didn't restart: {e}", c.agent.name())));
                    return;
                }
            }
        } else if let Some(reason) = ended {
            c.exit();
            let _ = c.events.send(Ev::Exited(format!("{} stopped: {reason}", c.agent.name())));
            return;
        }
        let now = Instant::now();
        idle.sync(proc.is_some(), c.can_sleep(), now);
        if held.is_empty() && idle.due(now) && c.can_sleep() {
            if let Some(mut p) = proc.take() {
                p.terminate();
                let mut cmds = Vec::new();
                stale_exits += usize::from(!super::drain_closed(&rx, &mut cmds));
                held.extend(cmds);
            }
            c.sleep();
            idle.on_sleep();
        }
    }
}

impl<A: Agent> Client<A> {
    pub fn new(agent: A, opts: &Opts, events: Events) -> Self {
        let (model, variant) = agent.model(&opts.model);
        let system = opts.system.clone().filter(|s| !s.trim().is_empty());
        let mut meta = system.as_deref().and_then(|s| agent.system_meta(s));
        let prefix = system.filter(|_| meta.is_none() && opts.resume.is_none());
        if let Some(Value::Object(always)) = agent.session_meta() {
            let meta = meta.get_or_insert_with(|| json!({}));
            for (k, v) in always {
                meta[k.as_str()] = v;
            }
        }
        Client {
            prefix,
            meta,
            agent,
            events,
            outbox: Vec::new(),
            seq: 0,
            pending: HashMap::new(),
            cwd: opts.cwd.to_string_lossy().into_owned(),
            mcp: mcp_servers(&opts.mcp),
            resume: opts.resume.clone(),
            session: None,
            shown_session: None,
            resumable: false,
            asleep: false,
            mode: opts.mode,
            before_plan: Mode::Ask,
            session_modes: Vec::new(),
            session_mode: String::new(),
            bg_owner: opts.bg_owner.clone(),
            spec: opts.model.clone(),
            model,
            effort: opts.effort.clone().or(variant),
            config: Value::Null,
            shown_model: String::new(),
            busy: false,
            prompts: Vec::new(),
            queue: VecDeque::new(),
            allowed: opts.allowed_commands.clone(),
            calls: HashMap::new(),
            asks: HashMap::new(),
            usage: Usage::default(),
            turn_tokens: TurnTokens::default(),
            block: 0,
            turn_base: 0,
            unprompted: None,
            leaving: None,
            sent: None,
        }
    }

    /// What an agent's error (or its last words) means for its account, if it has several.
    fn why_leave(&self, text: &str) -> Option<Leave> {
        self.agent.accounts()?;
        if let Some(reset) = super::quota_reached(text) {
            return Some(Leave::Limit(text.to_string(), reset));
        }
        super::needs_sign_in(text).then(|| Leave::SignedOut(text.to_string()))
    }

    /// Settles [`Client::leaving`]: the account to go on with and what to send there, or None
    /// (staying, with the agent's error shown; `ended`: the caller reports that).
    fn leave(&mut self, current: Option<&str>, ended: bool) -> Option<(String, Option<UserMsg>)> {
        self.leaving.as_ref()?;
        let provider = self.agent.accounts()?;
        let pool = self.agent.pool(&self.model).or_else(|| self.agent.pool(&self.shown_model));
        self.leave_with(provider, current, ended, |why| match why {
            Leave::Limit(_, reset) => super::next_account_in(provider, pool, current, *reset),
            Leave::SignedOut(_) => super::next_signed_in(provider, current),
            Leave::Sent(to) => (*to != super::account_id(provider, current)).then(|| to.clone()),
        })
    }

    fn leave_with(&mut self, provider: &str, current: Option<&str>, ended: bool, next: impl FnOnce(&Leave) -> Option<String>) -> Option<(String, Option<UserMsg>)> {
        let why = self.leaving.take()?;
        let Some(to) = next(&why) else {
            match why {
                Leave::Limit(e, _) | Leave::SignedOut(e) if !ended => {
                    // Without a session there's nothing to go on with.
                    if self.session.is_none() && !self.asleep {
                        self.resume = None;
                        self.emit(Ev::Exited(format!("{} couldn't start a session: {e}", self.agent.name())));
                    } else {
                        self.emit(Ev::Error(e));
                        self.flush();
                    }
                }
                _ => {}
            }
            return None;
        };
        let notice = match &why {
            Leave::Limit(_, reset) => super::switched_notice(current, &to, *reset, provider),
            Leave::SignedOut(_) => super::signed_out_notice(current, &to, provider),
            Leave::Sent(_) => super::switched_notice(current, &to, None, provider),
        };
        // The turn its process left open.
        if self.busy && !self.prompts.is_empty() {
            self.prompts.clear();
            self.end_turn(false);
        }
        self.emit(Ev::Notice(notice));
        self.emit(super::ran_out(provider, current, &to));
        let known = self.session.is_some() || self.resume.is_some();
        let msg = match why {
            Leave::Limit(..) | Leave::Sent(_) if known => Some(UserMsg { text: super::CONTINUE_PROMPT.into(), ..Default::default() }),
            // It never got to the agent, so it goes again (one still queued goes by itself).
            _ => self.sent.take(),
        };
        Some((to, msg))
    }

    /// A new process, on another account, takes the session up, starting with `msg`.
    fn restart(&mut self, msg: Option<UserMsg>) {
        self.asleep = false;
        self.outbox.clear();
        self.pending.clear();
        self.prompts.clear();
        self.resume = self.session.take().or_else(|| self.resume.take());
        self.start();
        if let Some(msg) = msg {
            if !self.busy {
                self.start_turn();
            }
            self.queue.push_front(msg);
        }
    }

    fn spawn(&self, opts: &Opts, me: &Sender<In>) -> Result<LineProcess, String> {
        crate::accounts::check(opts.account.as_deref())?;
        let (program, args, env) = self.agent.command(opts);
        let env: Vec<(&str, &str)> = env.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
        LineProcess::spawn(&program, &args, &env, &opts.cwd, me.clone())
    }

    /// Opens the connection: `initialize`, then the session.
    pub(super) fn start(&mut self) {
        let caps = json!({
            "fs": { "readTextFile": false, "writeTextFile": false },
            "terminal": false,
            "elicitation": { "form": {} },
            "session": { "compaction": {} },
        });
        self.request("initialize", json!({ "protocolVersion": 1, "clientCapabilities": caps, "clientInfo": { "name": "winfer", "version": env!("CARGO_PKG_VERSION") } }), Pending::Init);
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

    fn session_params(&self) -> Value {
        let mut p = json!({ "cwd": self.cwd, "mcpServers": self.mcp });
        if let Some(meta) = &self.meta {
            p["_meta"] = meta.clone();
        }
        p
    }

    fn set_option(&mut self, id: &str, value: &str, kind: Pending) {
        if self.asleep {
            return;
        }
        let Some(session) = self.session.clone() else { return };
        self.request("session/set_config_option", json!({ "sessionId": session, "configId": id, "value": value }), kind);
    }

    /// Puts the session in winfer's mode: its `mode` option, else ACP's session modes.
    fn set_mode(&mut self, value: &str) {
        if self.option("mode").is_some() || !self.session_modes.iter().any(|m| m == value) {
            self.set_option("mode", value, Pending::Config);
            return;
        }
        if self.asleep {
            return;
        }
        let Some(session) = self.session.clone() else { return };
        self.session_mode = value.to_string();
        self.request("session/set_mode", json!({ "sessionId": session, "modeId": value }), Pending::Mode);
    }

    /// The agent changed its session mode itself: an approved plan leaves plan mode (and it may
    /// go into it on its own). Not ours to follow while a switch of ours is on its way.
    fn mode_changed(&mut self, now: &str) {
        if self.option("mode").is_some() || self.pending.values().any(|p| *p == Pending::Mode) || self.session_mode == now {
            return;
        }
        self.session_mode = now.to_string();
        if now == self.agent.mode_value(self.mode) {
            return;
        }
        let to = match self.mode {
            Mode::Plan => self.before_plan,
            Mode::YoloPlan => Mode::Yolo,
            Mode::Yolo => Mode::YoloPlan,
            Mode::Ask | Mode::AutoEdit => Mode::Plan,
        };
        if now != self.agent.mode_value(to) {
            return;
        }
        if !self.mode.plans() {
            self.before_plan = self.mode;
        }
        self.mode = to;
        crate::harness::bg::set_mode(&self.bg_owner, to);
        self.emit(Ev::Mode(to));
    }

    /// Sets what else the model spec asks for, where the session has such options.
    fn set_extras(&mut self) {
        for (id, value) in self.agent.extra_options(&self.spec) {
            let differs = self.option(id).and_then(|o| o["currentValue"].as_str()).is_some_and(|now| now != value);
            if differs {
                self.set_option(id, &value, Pending::Config);
            }
        }
    }

    /// The session's config option (`model`, `mode`, the effort).
    fn option(&self, id: &str) -> Option<&Value> {
        self.config.as_array()?.iter().find(|o| o["id"] == id)
    }

    /// Ready for prompts: the session is there and its settings applied.
    fn ready(&self) -> bool {
        self.session.is_some() && !self.asleep && self.leaving.is_none() && !self.pending.values().any(|p| matches!(p, Pending::Init | Pending::Session | Pending::Model | Pending::Config | Pending::Mode | Pending::Effort))
    }

    fn can_sleep(&self) -> bool {
        self.resumable
            && !self.asleep
            && self.session.is_some()
            && !self.busy
            && self.prompts.is_empty()
            && self.queue.is_empty()
            && self.asks.is_empty()
            && self.calls.is_empty()
            && self.pending.is_empty()
            && !self.agent.working()
    }

    /// The process was stopped while idle: the session stays, to resume.
    fn sleep(&mut self) {
        self.asleep = true;
        self.outbox.clear();
        self.pending.clear();
    }

    /// A new process for the sleeping session.
    fn wake(&mut self) {
        self.asleep = false;
        self.outbox.clear();
        self.pending.clear();
        self.resume = self.session.take();
        self.start();
    }

    fn exit(&mut self) {
        let cx = Ctx { events: &self.events, session: self.session.as_deref(), model: &self.shown_model };
        self.agent.on_exit(&cx);
    }

    /// The timer: the agent's polling, and the end of a turn it started on its own.
    fn tick(&mut self) {
        let cx = Ctx { events: &self.events, session: self.session.as_deref(), model: &self.shown_model };
        self.agent.poll(&cx);
        if let Some(at) = self.unprompted {
            if self.prompts.is_empty() && self.calls.is_empty() && self.asks.is_empty() && at.elapsed() >= UNPROMPTED_QUIET {
                self.end_turn(true);
            }
        }
    }

    /// The effort level to set, of those the model offers: the one asked for, else the closest below.
    fn set_effort(&mut self) {
        let option_id = self.agent.effort_option();
        let name = self.agent.name();
        let Some(option) = self.option(option_id) else {
            if self.effort.is_some() {
                self.emit(Ev::Notice(format!("This model has no effort levels in {name}.")));
            }
            return;
        };
        let offered: Vec<String> = option["options"].as_array().into_iter().flatten().filter_map(|o| o["value"].as_str().map(String::from)).collect();
        let level = match self.effort.as_deref() {
            None | Some("") | Some("default") => {
                if offered.iter().any(|o| o == "default") {
                    "default".to_string()
                } else {
                    return;
                }
            }
            Some(e) => match closest_effort(e, &offered) {
                Some(l) => l,
                None => {
                    self.emit(Ev::Notice(format!("Effort `{e}` isn't available for this model in {name}.")));
                    return;
                }
            },
        };
        if option["currentValue"].as_str() != Some(level.as_str()) {
            self.set_option(option_id, &level, Pending::Effort);
        }
    }

    pub fn on_cmd(&mut self, cmd: Cmd) -> bool {
        let cmd = {
            let cx = Ctx { events: &self.events, session: self.session.as_deref(), model: &self.shown_model };
            match self.agent.on_cmd(&cx, cmd) {
                Some(cmd) => cmd,
                None => return true,
            }
        };
        match cmd {
            Cmd::Send(msg) => self.send(msg, false),
            Cmd::Steer(msg) => self.send(msg, true),
            Cmd::Interrupt => {
                self.queue.clear();
                for (_, ask) in std::mem::take(&mut self.asks) {
                    self.cancel_ask(ask);
                }
                if let (Some(session), false) = (self.session.clone(), self.prompts.is_empty()) {
                    self.outbox.push(json!({ "jsonrpc": "2.0", "method": "session/cancel", "params": { "sessionId": session } }));
                } else if self.busy {
                    // Not sent yet (the session is still starting), or the agent's own turn.
                    if let Some(session) = self.session.clone().filter(|_| self.unprompted.is_some()) {
                        self.outbox.push(json!({ "jsonrpc": "2.0", "method": "session/cancel", "params": { "sessionId": session } }));
                    }
                    self.end_turn(false);
                }
            }
            Cmd::Approve(id, decision) => {
                if let Some(Ask::Own { .. }) = self.asks.get(&id) {
                    self.answer_own(&id, if decision == Decision::Deny { Reply::Deny } else { Reply::Allow });
                } else if let Some(Ask::Form { .. }) = self.asks.get(&id) {
                    let answers = if decision == Decision::Deny { None } else { Some(Vec::new()) };
                    self.answer_form(&id, answers);
                } else {
                    let kind = match decision {
                        Decision::Allow => "allow_once",
                        Decision::Always => "allow_always",
                        Decision::Deny => "reject_once",
                    };
                    self.answer(&id, kind);
                }
            }
            Cmd::Answer(id, answers) => match self.asks.get(&id) {
                Some(Ask::Form { .. }) => self.answer_form(&id, Some(answers)),
                Some(Ask::Own { .. }) => self.answer_own(&id, Reply::Answers(answers)),
                _ => self.answer(&id, "allow_once"),
            },
            Cmd::SetModel(spec) => {
                let (model, variant) = self.agent.model(&spec);
                let same = self.model == model;
                self.model = model.clone();
                self.spec = spec;
                if variant.is_some() {
                    self.effort = variant;
                }
                // Only what goes with the model changed (its fast twin).
                if same && self.option("model").is_some_and(|o| o["currentValue"] == model.as_str()) && !self.agent.extra_options(&self.spec).is_empty() {
                    self.set_extras();
                    self.set_effort();
                } else if !model.is_empty() {
                    self.set_option("model", &model, Pending::Model);
                }
            }
            Cmd::SetEffort(e) => {
                self.effort = e;
                self.set_effort();
            }
            Cmd::SetMode(mode) => {
                let was = self.agent.mode_value(self.mode);
                if !self.mode.plans() {
                    self.before_plan = self.mode;
                }
                self.mode = mode;
                crate::harness::bg::set_mode(&self.bg_owner, mode);
                let value = self.agent.mode_value(mode);
                if value != was {
                    self.set_mode(value);
                }
            }
            Cmd::Compact => self.send(UserMsg { text: "/compact".into(), images: Vec::new(), skill: None }, false),
            // The agent compacts the session on its own when it fills up.
            Cmd::SetCompaction { .. } => {}
            // Its subagents (if any) run on the main model.
            Cmd::SetSubagent { .. } | Cmd::SetUltracode(_) | Cmd::SetTurnRules(_) => {}
            Cmd::Undo { .. } => {
                let name = self.agent.name();
                self.emit(Ev::Undone(Err(format!("{name} can't undo a turn from winfer code."))));
            }
            Cmd::StopTask(id) if crate::harness::bg::stop(&id) => {}
            Cmd::StopTask(_) => {
                let name = self.agent.name();
                self.emit(Ev::Notice(format!("{name}'s sub-agents can't be stopped on their own; Esc stops the turn.")));
            }
            Cmd::Failover(_) if self.agent.accounts().is_none() => {}
            Cmd::Failover(to) => {
                if self.busy || self.session.is_none() {
                    self.emit(Ev::Notice("Not moved to another account: the agent is working.".into()));
                } else {
                    self.leaving = Some(Leave::Sent(to));
                }
            }
            Cmd::Shutdown => return false,
        }
        true
    }

    fn start_turn(&mut self) {
        self.busy = true;
        self.unprompted = None;
        self.block += 1;
        self.turn_base = 0;
        (self.usage.turn, self.usage.turn_input, self.usage.turn_cached, self.usage.turn_streamed, self.usage.turn_active_ms) = (0, 0, 0, 0, 0);
        self.turn_tokens = TurnTokens::default();
        self.emit(Ev::TurnStart);
    }

    fn send(&mut self, msg: UserMsg, steer: bool) {
        if !self.busy {
            self.start_turn();
        } else if steer && !self.agent.steers() {
            let name = self.agent.name();
            self.emit(Ev::Notice(format!("{name} takes this after the current turn.")));
        }
        if steer && self.agent.steers() && !self.prompts.is_empty() {
            self.queue.push_front(msg);
            self.prompt();
            return;
        }
        self.queue.push_back(msg);
        self.flush();
    }

    /// Sends the next queued message once the session is ready and no prompt is running.
    fn flush(&mut self) {
        if self.prompts.is_empty() {
            self.prompt();
        }
    }

    fn prompt(&mut self) {
        if !self.ready() {
            return;
        }
        let Some(msg) = self.queue.pop_front() else { return };
        if !self.busy {
            self.start_turn();
        }
        if self.agent.accounts().is_some() {
            self.sent = Some(msg.clone());
        }
        let mut text = self.agent.prompt_text(&msg);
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
        if self.prompts.is_empty() {
            self.calls.clear();
        }
        self.turn_tokens.window_start(Instant::now());
        let session = self.session.clone().unwrap_or_default();
        let id = self.request("session/prompt", json!({ "sessionId": session, "prompt": prompt }), Pending::Prompt);
        self.prompts.push(id);
    }

    fn cancel_ask(&mut self, ask: Ask) {
        match ask {
            Ask::Permission { rpc, .. } => self.respond(rpc, json!({ "outcome": { "outcome": "cancelled" } })),
            Ask::Form { rpc, .. } => self.respond(rpc, json!({ "action": "cancel" })),
            Ask::Own { rpc, method, params } => {
                let reply = self.agent.reply(&method, &params, Reply::Deny);
                self.respond(rpc, reply);
            }
        }
    }

    /// Answers a request of the agent's own.
    fn answer_own(&mut self, id: &str, reply: Reply) {
        let Some(Ask::Own { rpc, method, params }) = self.asks.remove(id) else { return };
        let reply = self.agent.reply(&method, &params, reply);
        self.respond(rpc, reply);
        self.resume_window();
    }

    /// Answers a permission prompt with the option of that kind.
    fn answer(&mut self, id: &str, kind: &str) {
        let Some(Ask::Permission { rpc, options }) = self.asks.remove(id) else { return };
        let option = options
            .iter()
            .find(|o| o["kind"] == kind)
            .or_else(|| options.iter().find(|o| o["kind"].as_str().is_some_and(|k| k.starts_with(&kind[..kind.find('_').unwrap_or(0)]))))
            .and_then(|o| o["optionId"].as_str());
        let outcome = match option {
            Some(option) => json!({ "outcome": { "outcome": "selected", "optionId": option } }),
            None => json!({ "outcome": { "outcome": "cancelled" } }),
        };
        self.respond(rpc, outcome);
        self.resume_window();
    }

    /// Answers a question form (None: the user declined it).
    fn answer_form(&mut self, id: &str, answers: Option<Vec<String>>) {
        let Some(Ask::Form { rpc, fields }) = self.asks.remove(id) else { return };
        let result = match answers {
            Some(answers) => json!({ "action": "accept", "content": form_content(&fields, &answers) }),
            None => json!({ "action": "decline" }),
        };
        self.respond(rpc, result);
        self.resume_window();
    }

    /// The model works again once nothing waits on tools or the user.
    fn resume_window(&mut self) {
        if !self.prompts.is_empty() && self.calls.is_empty() && self.asks.is_empty() {
            self.turn_tokens.window_start(Instant::now());
        }
    }

    pub fn on_message(&mut self, v: &Value) {
        match (v.get("method").and_then(Value::as_str), v.get("id")) {
            (Some(method), Some(id)) => self.on_request(method, id.clone(), &v["params"]),
            (Some("session/update"), None) => self.on_update(&v["params"]),
            (Some(method), None) => {
                let cx = Ctx { events: &self.events, session: self.session.as_deref(), model: &self.shown_model };
                self.agent.on_notification(&cx, method, &v["params"]);
            }
            (None, Some(id)) => {
                let Some(kind) = id.as_u64().and_then(|id| self.pending.remove(&id)) else { return };
                self.on_response(kind, id.as_u64().unwrap_or(0), v);
                self.flush();
            }
            (None, None) => {}
        }
    }

    fn on_response(&mut self, kind: Pending, id: u64, v: &Value) {
        let name = self.agent.name();
        let error = v.get("error").map(|e| {
            let message = e["message"].as_str().unwrap_or("request failed");
            match e["data"].as_str().or_else(|| e["data"]["message"].as_str()).or_else(|| e["data"]["details"].as_str()) {
                Some(data) if !data.is_empty() && data != message => format!("{message}: {data}"),
                _ => message.to_string(),
            }
        });
        let result = &v["result"];
        match kind {
            Pending::Init => {
                if let Some(e) = error {
                    self.emit(Ev::Exited(format!("{name} didn't start: {e}")));
                    return;
                }
                self.agent.on_init(result);
                let caps = &result["agentCapabilities"];
                self.resumable = caps["sessionCapabilities"]["resume"].is_object() || caps["session_capabilities"]["resume"].is_object();
                match self.resume.clone() {
                    Some(id) if self.resumable || caps["loadSession"] == true => {
                        let mut params = self.session_params();
                        params["sessionId"] = json!(id);
                        let method = if self.resumable { "session/resume" } else { "session/load" };
                        self.request(method, params, Pending::Session);
                    }
                    _ => {
                        if self.resume.take().is_some() {
                            self.emit(Ev::Notice(format!("{name} can't continue a session; starting a new one.")));
                        }
                        self.request("session/new", self.session_params(), Pending::Session);
                    }
                };
            }
            Pending::Session => {
                if let Some(e) = error {
                    // Another account may be signed in: the session (or a new one) opens there.
                    self.leaving = self.why_leave(&e);
                    if self.leaving.is_some() {
                        return;
                    }
                    if self.resume.take().is_some() {
                        // The session is gone: start a new one.
                        self.emit(Ev::Notice(format!("Couldn't continue the {name} session ({e}); starting a new one.")));
                        self.request("session/new", self.session_params(), Pending::Session);
                    } else {
                        let e = self.agent.explain(&e);
                        self.emit(Ev::Exited(format!("{name} couldn't start a session: {e}")));
                    }
                    return;
                }
                let id = result["sessionId"].as_str().map(str::to_string).or_else(|| self.resume.clone()).unwrap_or_default();
                self.resume = None;
                // A session resumed after sleep is the one already shown.
                if self.shown_session.as_deref() != Some(id.as_str()) {
                    self.shown_session = Some(id.clone());
                    self.emit(Ev::Session(id.clone()));
                }
                self.session = Some(id);
                if result["configOptions"].is_array() {
                    self.config = result["configOptions"].clone();
                }
                self.session_modes = result["modes"]["availableModes"].as_array().into_iter().flatten().filter_map(|m| m["id"].as_str().map(String::from)).collect();
                self.session_mode = result["modes"]["currentModeId"].as_str().unwrap_or("").to_string();
                let current = self.option("model").and_then(|o| o["currentValue"].as_str()).unwrap_or("").to_string();
                if !self.model.is_empty() && self.model != current {
                    let model = self.model.clone();
                    self.set_option("model", &model, Pending::Model);
                } else {
                    self.set_extras();
                    if self.effort.is_some() {
                        self.set_effort();
                    }
                }
                let mode = self.agent.mode_value(self.mode);
                let differs = match self.option("mode") {
                    Some(o) => o["currentValue"].as_str().is_some_and(|m| m != mode),
                    None => self.session_mode != mode && self.session_modes.iter().any(|m| m == mode),
                };
                if differs {
                    self.set_mode(mode);
                }
                if !self.switching() {
                    self.show_model();
                }
                let cx = Ctx { events: &self.events, session: self.session.as_deref(), model: &self.shown_model };
                self.agent.on_session(&cx);
            }
            Pending::Mode => {
                if let Some(e) = error {
                    self.emit(Ev::Error(format!("{name} didn't change its mode: {e}")));
                }
            }
            Pending::Model | Pending::Config | Pending::Effort => {
                match error {
                    Some(e) if kind == Pending::Effort => self.emit(Ev::Notice(format!("{name} didn't take the effort: {e}"))),
                    Some(e) => self.emit(Ev::Error(format!("{name}: {e}"))),
                    None => {
                        if result["configOptions"].is_array() {
                            self.config = result["configOptions"].clone();
                        }
                    }
                }
                if kind == Pending::Model {
                    self.set_extras();
                    if self.effort.is_some() {
                        self.set_effort();
                    }
                }
                // Another option's answer can still carry the model we're switching away from.
                if !self.switching() {
                    self.show_model();
                }
            }
            Pending::Prompt => self.prompt_done(id, error, result),
        }
    }

    fn prompt_done(&mut self, id: u64, error: Option<String>, result: &Value) {
        self.prompts.retain(|p| *p != id);
        // A prompt steered into a newer one ends early: its turn goes on.
        let last = self.prompts.is_empty();
        let ok = error.is_none();
        if let Some(e) = error {
            // Reported (or worked around) once the next account is picked.
            self.leaving = self.why_leave(&e);
            if self.leaving.is_none() {
                self.emit(Ev::Error(self.agent.explain(&e)));
            }
        }
        let now = Instant::now();
        if let Some((used, window)) = self.agent.context(result, self.option("model").and_then(|o| o["currentValue"].as_str()).unwrap_or("")) {
            (self.usage.context, self.usage.window) = (used, window);
        }
        let u = &self.agent.turn_usage(result);
        if u.is_object() {
            let (input, cached, output) = usage_of(u);
            self.usage.input += input;
            self.usage.cached += cached;
            if let Some(w) = u["cachedWriteTokens"].as_u64() {
                *self.usage.cache_write.get_or_insert(0) += w;
            }
            self.usage.output += output;
            self.usage.turn_input += input;
            self.usage.turn_cached += cached;
            self.turn_base += output;
            self.turn_tokens.exact(self.turn_base);
            if last {
                self.turn_tokens.turn_done_window(self.turn_base, now);
            }
            self.emit_usage();
        } else if last {
            self.turn_tokens.window_pause(now);
        }
        if !last {
            return;
        }
        let name = self.agent.name();
        match result["stopReason"].as_str() {
            Some("max_tokens") => self.emit(Ev::Notice("The model hit its output limit.".into())),
            Some("max_turn_requests") => self.emit(Ev::Notice(format!("{name} stopped: too many steps in one turn."))),
            Some("refusal") => self.emit(Ev::Notice("The model declined to continue.".into())),
            _ => {}
        }
        self.end_turn(ok);
        // The next queued message, if any, starts a turn of its own.
        if !self.queue.is_empty() {
            self.flush();
        }
    }

    /// The turn is over: prompts it never answered and unfinished calls end with it.
    fn end_turn(&mut self, ok: bool) {
        for (_, ask) in std::mem::take(&mut self.asks) {
            self.cancel_ask(ask);
        }
        for (id, call) in std::mem::take(&mut self.calls) {
            if call.subagent {
                self.emit(Ev::Task(TaskEv { id: id.clone(), status: Some("stopped".into()), ..Default::default() }));
            }
            if call.started {
                self.emit(Ev::ToolEnd { id, ok: false, output: "Ended with the turn.".into(), diff: None });
            }
        }
        {
            let cx = Ctx { events: &self.events, session: self.session.as_deref(), model: &self.shown_model };
            self.agent.on_turn_end(&cx, ok);
        }
        self.unprompted = None;
        self.busy = false;
        self.emit(Ev::TurnDone);
    }

    /// A switch of the model, or of an option that's part of its name, is on its way.
    fn switching(&self) -> bool {
        self.pending.values().any(|p| matches!(p, Pending::Model | Pending::Config))
    }

    fn show_model(&mut self) {
        let current = self.option("model").and_then(|o| o["currentValue"].as_str()).unwrap_or("").to_string();
        let current = if current.is_empty() { current } else { self.agent.shown_model(&current, &self.config) };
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
        match method {
            "session/request_permission" => self.on_permission(id, p),
            "elicitation/create" | "session/elicitation" => self.on_form(id, p),
            _ => match self.agent.ask(method, p) {
                Some(ask) => {
                    self.turn_tokens.window_pause(Instant::now());
                    let key = Self::ask_key(&id);
                    self.asks.insert(key.clone(), Ask::Own { rpc: id, method: method.to_string(), params: p.clone() });
                    self.emit(Ev::Approval(Approval { id: key, ..ask }));
                }
                None => self.outbox.push(json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32601, "message": format!("winfer code doesn't support {method}") } })),
            },
        }
    }

    fn ask_key(id: &Value) -> String {
        format!("p{}", id.as_u64().map(|n| n.to_string()).unwrap_or_else(|| id.as_str().map(String::from).unwrap_or_else(|| id.to_string())))
    }

    fn on_permission(&mut self, id: Value, p: &Value) {
        self.turn_tokens.window_pause(Instant::now());
        let tool = &p["toolCall"];
        let call_id = tool["toolCallId"].as_str().unwrap_or("").to_string();
        // A subagent's call has its card in the subagent's own log.
        let task = self.agent.asking_task(p);
        let (name, kind, input) = if task.is_some() {
            let name = self.agent.call_name(tool).or(tool["name"].as_str()).or(tool["title"].as_str()).unwrap_or("tool");
            (name.to_string(), tool["kind"].as_str().unwrap_or("").to_string(), tool["rawInput"].clone())
        } else {
            self.track(tool);
            self.calls.get(&call_id).map(|c| (c.name.clone(), c.kind.clone(), c.input.clone())).unwrap_or_default()
        };
        let key = Self::ask_key(&id);
        self.asks.insert(key.clone(), Ask::Permission { rpc: id, options: p["options"].as_array().cloned().unwrap_or_default() });
        let command = ["command", "CommandLine", "Command", "cmd"].iter().find_map(|k| input[*k].as_str()).unwrap_or("").to_string();
        let path = self.agent.path_of(&input).map(String::from).or_else(|| tool["locations"][0]["path"].as_str().map(String::from));
        // Plans don't touch the workspace (the agent's own plan files live elsewhere).
        if self.mode.plans() && kind == "edit" && path.as_deref().is_some_and(|p| self.in_workspace(p)) {
            self.answer(&key, "reject_once");
            return;
        }
        let allowed = !command.is_empty() && self.allowed.iter().any(|c| command == *c || command.starts_with(&format!("{c} ")));
        let auto = match self.mode {
            Mode::Yolo | Mode::YoloPlan => true,
            Mode::AutoEdit => kind == "edit",
            Mode::Ask | Mode::Plan => false,
        };
        if auto || allowed || self.agent.auto_allow(&name, &input) {
            self.answer(&key, "allow_once");
            return;
        }
        let mut diff = content_diff(&tool["content"]);
        if let Some(c) = self.calls.get_mut(&call_id) {
            // The prompt may leave out the diff the call already showed.
            diff = diff.or_else(|| c.proposed.clone());
            c.diff = diff.clone();
        }
        let title = self.agent.tool_title(&name, &input);
        let title = if title.is_empty() { tool["title"].as_str().filter(|t| !self.agent.hides_title(t)).unwrap_or(&name).to_string() } else { title };
        let detail = if command.is_empty() { path.or_else(|| input["url"].as_str().map(String::from)).unwrap_or_default() } else { command };
        let shown = self.agent.tool_name(&name, &input);
        self.emit(Ev::Approval(Approval { id: key, tool: shown, title, detail, diff, input: Some(input), task, ..Default::default() }));
    }

    fn in_workspace(&self, path: &str) -> bool {
        let path = std::path::Path::new(path);
        let cwd = std::path::Path::new(&self.cwd);
        let canon = |p: &std::path::Path| std::fs::canonicalize(p).ok();
        path.starts_with(cwd)
            || canon(cwd).is_some_and(|c| path.starts_with(&c) || path.parent().and_then(canon).is_some_and(|p| p.starts_with(&c)))
            || (path.is_relative() && !path.starts_with(".."))
    }

    /// A question form (`elicitation/create`): shown as the picker, answered with `Cmd::Answer`.
    fn on_form(&mut self, id: Value, p: &Value) {
        if p["mode"].as_str().is_some_and(|m| m != "form") {
            self.respond(id, json!({ "action": "decline" }));
            return;
        }
        let (questions, fields) = form(&p["requestedSchema"]);
        if questions.is_empty() {
            self.respond(id, json!({ "action": "decline" }));
            return;
        }
        self.turn_tokens.window_pause(Instant::now());
        let key = Self::ask_key(&id);
        let title = match p["message"].as_str().map(str::trim).filter(|m| !m.is_empty() && *m != "The agent has a question.") {
            Some(m) => m.to_string(),
            None => questions[0].question.clone(),
        };
        self.asks.insert(key.clone(), Ask::Form { rpc: id, fields });
        self.emit(Ev::Approval(Approval { id: key, tool: "Question".into(), title, questions, ..Default::default() }));
    }

    /// Records what a `tool_call` / `tool_call_update` tells about a call, showing its card
    /// immediately (even while `pending` / streaming arguments) and refining it as input arrives.
    fn track(&mut self, t: &Value) {
        let Some(id) = t["toolCallId"].as_str() else { return };
        let call = self.calls.entry(id.to_string()).or_default();
        if let Some(name) = self.agent.call_name(t).or(t["name"].as_str()) {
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
        if let Some(diff) = content_diff(&t["content"]) {
            call.proposed = Some(diff);
        }
        let path = self.agent.path_of(&call.input).map(String::from).or_else(|| t["locations"][0]["path"].as_str().map(String::from));
        if call.kind == "edit" && call.before.is_none() {
            if let Some(path) = path {
                let old = std::fs::read_to_string(&path).unwrap_or_default();
                call.before = Some((path, old));
            }
        }
        let mut title = self.agent.tool_title(&call.name, &call.input);
        if title.is_empty() {
            title = t["title"].as_str().filter(|s| *s != call.name && !self.agent.hides_title(s)).unwrap_or("").to_string();
        }
        let has_input = call.input.as_object().is_some_and(|o| !o.is_empty());
        let changed = !call.started || call.name != call.last_name || (!title.is_empty() && title != call.last_title) || (has_input && !call.last_has_input);
        if changed {
            call.started = true;
            call.last_name = call.name.clone();
            if !title.is_empty() {
                call.last_title = title.clone();
            }
            let first_input = has_input && !call.last_has_input;
            call.last_has_input = call.last_has_input || has_input;
            let name = self.agent.tool_name(&call.name, &call.input);
            let _ = self.events.send(Ev::ToolStart { id: id.to_string(), name, title, input: call.input.clone() });
            if first_input && let Some(todos) = self.agent.todos(&call.name, &call.input) {
                let _ = self.events.send(Ev::Todos(todos));
            }
        }
        let cx = Ctx { events: &self.events, session: self.session.as_deref(), model: &self.shown_model };
        self.agent.on_tool(&cx, id, call);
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

    /// Output from the agent with no prompt of ours running: a turn of its own (a background
    /// task or subagent woke it), open while it keeps going.
    fn agent_activity(&mut self) {
        if !self.prompts.is_empty() {
            return;
        }
        if !self.busy {
            self.start_turn();
            self.turn_tokens.window_start(Instant::now());
        }
        if self.unprompted.is_some() || self.queue.is_empty() {
            self.unprompted = Some(Instant::now());
        }
    }

    fn on_update(&mut self, p: &Value) {
        // Other sessions' updates are an agent's child sessions.
        if let Some(other) = p["sessionId"].as_str().filter(|s| Some(*s) != self.session.as_deref()) {
            let cx = Ctx { events: &self.events, session: self.session.as_deref(), model: &self.shown_model };
            self.agent.on_child_update(&cx, other, &p["update"]);
            return;
        }
        let u = &p["update"];
        // A loaded session replays its history: winfer code shows its own.
        let replay = matches!(u["sessionUpdate"].as_str(), Some("agent_message_chunk" | "agent_thought_chunk" | "user_message_chunk" | "tool_call" | "tool_call_update"));
        if replay && self.pending.values().any(|p| *p == Pending::Session) {
            return;
        }
        let text = || u["content"]["text"].as_str().unwrap_or("").to_string();
        // Without ids of the agent's, a tool call ends a message: what follows is a new one.
        if u["sessionUpdate"] == "tool_call" {
            self.block += 1;
        }
        let block = self.block;
        let id = || u["messageId"].as_str().map_or_else(|| format!("msg{block}"), String::from);
        match u["sessionUpdate"].as_str().unwrap_or("") {
            "agent_message_chunk" => {
                self.agent_activity();
                let text = text();
                if self.turn_tokens.streamed(&text) {
                    self.emit_usage();
                }
                self.emit(Ev::TextDelta { id: id(), text });
            }
            "agent_thought_chunk" => {
                self.agent_activity();
                let text = text();
                if self.turn_tokens.streamed(&text) {
                    self.emit_usage();
                }
                self.emit(Ev::ReasoningDelta { id: id(), text });
            }
            "tool_call" | "tool_call_update" => {
                self.agent_activity();
                self.tool_update(u);
            }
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
                // The running prompt's usage so far (Antigravity's `_meta.antigravity.turnUsage`).
                let live = u["_meta"].as_object().into_iter().flatten().find_map(|(_, m)| m["turnUsage"].as_object().map(|_| &m["turnUsage"]));
                if let (Some(live), false) = (live, self.prompts.is_empty()) {
                    let (_, _, output) = usage_of(live);
                    self.turn_tokens.exact(self.turn_base + output);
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
            "current_mode_update" => {
                if let Some(now) = u["currentModeId"].as_str() {
                    self.mode_changed(now);
                }
            }
            "config_option_update" => {
                if u["configOptions"].is_array() {
                    self.config = u["configOptions"].clone();
                    // A model switch of ours shows once it's done.
                    if !self.switching() {
                        self.show_model();
                    }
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
            // OpenCode before those updates: `_meta["opencode/compaction"]`.
            "session_info_update" => {
                if let Some(c) = u["_meta"].as_object().into_iter().flatten().find_map(|(k, v)| k.ends_with("/compaction").then_some(v)) {
                    self.compaction(c["status"].as_str(), c["error"]["message"].as_str());
                }
            }
            _ => {}
        }
    }

    fn tool_update(&mut self, u: &Value) {
        self.track(u);
        let Some(id) = u["toolCallId"].as_str() else { return };
        let Some(call) = self.calls.get_mut(id) else { return };
        let output = self.agent.output(u);
        let status = u["status"].as_str().unwrap_or("");
        // `pending` arrives while the model is still streaming tool-call arguments; pause only once
        // the tool actually starts executing (`in_progress`) or asks for permission.
        if status == "in_progress" {
            self.turn_tokens.window_pause(Instant::now());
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
        let output = if output.is_empty() {
            let raw = &u["rawOutput"];
            raw["error"].as_str().or_else(|| raw["output"].as_str()).or_else(|| raw.as_str()).unwrap_or("").to_string()
        } else {
            output
        };
        let diff = if ok { edit_diff(&call, u) } else { None };
        {
            let cx = Ctx { events: &self.events, session: self.session.as_deref(), model: &self.shown_model };
            self.agent.on_tool_end(&cx, id, &call, ok, &output, u);
        }
        self.emit(Ev::ToolEnd { id: id.to_string(), ok, output, diff });
        self.resume_window();
    }
}

/// A prompt's or a model request's usage: (input, cached, output). Input counts the cache;
/// reasoning tokens count as output unless `totalTokens` shows they are already in `outputTokens`.
fn usage_of(u: &Value) -> (u64, u64, u64) {
    let n = |k: &str| u[k].as_u64().unwrap_or(0);
    let input = n("inputTokens") + n("cachedReadTokens") + n("cachedWriteTokens");
    let raw_output = n("outputTokens");
    let thought = n("thoughtTokens");
    let total = n("totalTokens");
    let output = if thought > 0 && (total == 0 || total >= input + raw_output + thought) { raw_output + thought } else { raw_output.max(thought) };
    (input, n("cachedReadTokens"), output)
}

/// Effort levels, lowest first.
const EFFORTS: [&str; 7] = ["none", "minimal", "low", "medium", "high", "xhigh", "max"];

/// The offered level for `wanted`: itself, else the highest below it, else the lowest above.
fn closest_effort(wanted: &str, offered: &[String]) -> Option<String> {
    if offered.iter().any(|o| o == wanted) {
        return Some(wanted.to_string());
    }
    let rank = |l: &str| EFFORTS.iter().position(|e| *e == l);
    let target = rank(wanted)?;
    let ranked: Vec<(usize, &String)> = offered.iter().filter_map(|o| rank(o).map(|r| (r, o))).collect();
    ranked.iter().filter(|(r, _)| *r <= target).max_by_key(|(r, _)| *r).or_else(|| ranked.iter().min_by_key(|(r, _)| r.abs_diff(target))).map(|(_, o)| (*o).clone())
}

/// winfer's MCP servers (`name → { command, args, env }`, or `{ type: "http", url }`) as ACP's `mcpServers`.
pub fn mcp_servers(servers: &serde_json::Map<String, Value>) -> Value {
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

/// The text parts of a tool call's ACP `content`.
pub fn content_text(content: &Value) -> String {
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

/// The diff a finished edit made: the agent's own, else the file before and after.
fn edit_diff(call: &Call, u: &Value) -> Option<String> {
    if let Some(d) = content_diff(&u["content"]) {
        return Some(d);
    }
    // OpenCode's patches.
    let patches: String = u["rawOutput"]["metadata"]["files"].as_array().into_iter().flatten().filter_map(|f| f["patch"].as_str()).collect();
    if !patches.is_empty() {
        return Some(patches);
    }
    if call.diff.is_some() {
        return call.diff.clone();
    }
    let (path, old) = call.before.as_ref()?;
    let new = std::fs::read_to_string(path).ok()?;
    (new != *old).then(|| diff::unified(&short_path(path), old, &new))
}

/// Sorts form keys naturally (`q2` before `q10`, a field before its `_other`).
fn natural_key(key: &str) -> (String, u64, String) {
    let start = key.find(|c: char| c.is_ascii_digit()).unwrap_or(key.len());
    let end = key[start..].find(|c: char| !c.is_ascii_digit()).map_or(key.len(), |e| start + e);
    (key[..start].to_string(), key[start..end].parse().unwrap_or(0), key[end..].to_string())
}

/// The questions an `elicitation/create` form asks, and its fields to answer them in.
fn form(schema: &Value) -> (Vec<Question>, Vec<Field>) {
    let Some(props) = schema["properties"].as_object() else { return (Vec::new(), Vec::new()) };
    let mut keys: Vec<&String> = props.keys().collect();
    keys.sort_by_key(|k| natural_key(k));
    let label = |v: &Value, fallback: &str| v["title"].as_str().filter(|t| !t.trim().is_empty()).unwrap_or(fallback).trim().to_string();
    let choices = |list: &Value| -> Vec<(Value, String)> {
        list.as_array().into_iter().flatten().map(|o| (o["const"].clone(), label(o, o["const"].as_str().unwrap_or("")))).filter(|(v, l)| !v.is_null() && !l.is_empty()).collect()
    };
    let enums = |p: &Value| -> Vec<(Value, String)> {
        let names = p["enumNames"].as_array();
        p["enum"].as_array().into_iter().flatten().enumerate().filter_map(|(i, v)| Some((v.clone(), names.and_then(|n| n.get(i)?.as_str()).or(v.as_str())?.to_string()))).collect()
    };
    let mut questions = Vec::new();
    let mut fields = Vec::new();
    for key in &keys {
        // A free-form companion of another field (`q1_other`).
        if let Some(base) = key.strip_suffix("_other") {
            if props.contains_key(base) {
                continue;
            }
        }
        let p = &props[key.as_str()];
        let (kind, options) = match p["type"].as_str() {
            Some("array") => {
                let items = &p["items"];
                let opts = [choices(&items["anyOf"]), choices(&items["oneOf"]), enums(items)].into_iter().find(|o| !o.is_empty()).unwrap_or_default();
                (FieldKind::Many, opts)
            }
            Some("boolean") => (FieldKind::Bool, vec![(json!(true), "Yes".to_string()), (json!(false), "No".to_string())]),
            Some("number" | "integer") => (FieldKind::Number, Vec::new()),
            _ => match [choices(&p["oneOf"]), choices(&p["anyOf"]), enums(p)].into_iter().find(|o| !o.is_empty()) {
                Some(opts) => (FieldKind::One, opts),
                None => (FieldKind::Text, Vec::new()),
            },
        };
        let other = format!("{key}_other");
        let question = label(p, key);
        let mut shown: Vec<(String, String)> = options.iter().map(|(_, l)| (l.clone(), String::new())).collect();
        if shown.is_empty() {
            shown.push((SKIP.to_string(), p["description"].as_str().unwrap_or("").to_string()));
        }
        questions.push(Question { header: String::new(), question, options: shown, multi: kind == FieldKind::Many });
        fields.push(Field { key: key.to_string(), kind, options, other: props.contains_key(&other).then_some(other) });
    }
    (questions, fields)
}

/// A form's `content` from the picker's answers (one per question: a label, labels joined by
/// ", " for several, or typed text).
fn form_content(fields: &[Field], answers: &[String]) -> Value {
    let mut content = serde_json::Map::new();
    for (field, answer) in fields.iter().zip(answers) {
        let answer = answer.trim();
        let pick = |a: &str| field.options.iter().find(|(_, l)| l == a).map(|(v, _)| v.clone());
        let mut typed = Vec::new();
        match field.kind {
            FieldKind::Text => {
                if answer != SKIP && !answer.is_empty() {
                    content.insert(field.key.clone(), json!(answer));
                }
            }
            FieldKind::Number => match answer.parse::<f64>() {
                Ok(n) => {
                    content.insert(field.key.clone(), json!(n));
                }
                Err(_) => typed.push(answer),
            },
            FieldKind::One | FieldKind::Bool => match pick(answer) {
                Some(v) => {
                    content.insert(field.key.clone(), v);
                }
                None => typed.push(answer),
            },
            FieldKind::Many => {
                let mut picked = Vec::new();
                for part in answer.split(", ").map(str::trim).filter(|p| !p.is_empty()) {
                    match pick(part) {
                        Some(v) => picked.push(v),
                        None => typed.push(part),
                    }
                }
                content.insert(field.key.clone(), Value::Array(picked));
            }
        }
        let typed = typed.join(", ");
        if !typed.is_empty() && typed != SKIP {
            match &field.other {
                Some(other) => {
                    content.insert(other.clone(), json!(typed));
                }
                None if field.kind != FieldKind::Many => {
                    content.insert(field.key.clone(), json!(typed));
                }
                None => {}
            }
        }
    }
    Value::Object(content)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::sync::mpsc::channel;

    /// A test agent with OpenCode-like defaults.
    pub struct Plain;

    impl Agent for Plain {
        fn name(&self) -> &'static str {
            "Agent"
        }
        fn command(&self, _: &Opts) -> (String, Vec<String>, Vec<(String, String)>) {
            ("agent".into(), vec!["acp".into()], Vec::new())
        }
        fn mode_value(&self, mode: Mode) -> &'static str {
            if mode.plans() { "plan" } else { "build" }
        }
        fn tool_title(&self, _: &str, input: &Value) -> String {
            input["command"].as_str().unwrap_or("").to_string()
        }
        fn steers(&self) -> bool {
            true
        }
    }

    pub fn opts(mode: Mode) -> Opts {
        Opts {
            cwd: "/tmp".into(),
            model: String::new(),
            effort: None,
            ultracode: false,
            mode,
            resume: None,
            system: None,
            mcp: Default::default(),
            allowed_commands: Vec::new(),
            trim_at: 0,
            compact_at: 0,
            bg_owner: String::new(),
            sub_model: None,
            sub_effort: None,
            account: None,
        }
    }

    fn client(mode: Mode) -> (Client<Plain>, Receiver<Ev>) {
        let (tx, rx) = channel();
        let mut c = Client::new(Plain, &opts(mode), tx);
        c.session = Some("s1".into());
        (c, rx)
    }

    fn update(update: Value) -> Value {
        json!({ "jsonrpc": "2.0", "method": "session/update", "params": { "sessionId": "s1", "update": update } })
    }

    #[test]
    fn opens_a_session_and_applies_its_settings() {
        let (tx, rx) = channel();
        let mut o = opts(Mode::AutoEdit);
        o.model = "big#high".into();
        let mut c = Client::new(Plain, &o, tx);
        c.start();
        let init = c.outbox.pop().unwrap();
        assert_eq!(init["method"], "initialize");
        assert!(init["params"]["clientCapabilities"]["elicitation"]["form"].is_object());
        c.on_message(&json!({ "jsonrpc": "2.0", "id": init["id"], "result": { "agentCapabilities": { "sessionCapabilities": { "resume": {} } } } }));
        let new = c.outbox.pop().unwrap();
        assert_eq!(new["method"], "session/new");
        assert!(c.resumable);
        let options = json!([
            { "id": "model", "currentValue": "small", "options": [{ "value": "small" }, { "value": "big" }] },
            { "id": "effort", "currentValue": "low", "options": [{ "value": "low" }, { "value": "medium" }] },
            { "id": "mode", "currentValue": "plan", "options": [{ "value": "plan" }, { "value": "build" }] },
        ]);
        c.on_message(&json!({ "jsonrpc": "2.0", "id": new["id"], "result": { "sessionId": "s9", "configOptions": options } }));
        let sent: Vec<Value> = std::mem::take(&mut c.outbox);
        assert_eq!(sent[0]["params"]["configId"], "model");
        assert_eq!(sent[0]["params"]["value"], "big");
        assert_eq!(sent[1]["params"]["configId"], "mode");
        assert_eq!(sent[1]["params"]["value"], "build");
        assert!(!c.ready(), "waits for its settings");
        c.on_message(&json!({ "jsonrpc": "2.0", "id": sent[0]["id"], "result": {} }));
        // `high` isn't offered: the closest below goes.
        let effort = c.outbox.pop().unwrap();
        assert_eq!(effort["params"]["configId"], "effort");
        assert_eq!(effort["params"]["value"], "medium");
        assert!(rx.try_iter().any(|e| matches!(e, Ev::Session(s) if s == "s9")));
    }

    #[test]
    fn a_question_form_goes_to_the_picker_and_back() {
        let (mut c, rx) = client(Mode::Ask);
        let schema = json!({ "type": "object", "properties": {
            "q1": { "type": "string", "title": "Which color?", "oneOf": [{ "const": "1", "title": "Red" }, { "const": "2", "title": "Blue" }] },
            "q1_other": { "type": "string", "title": "Other" },
            "q2": { "type": "array", "title": "Which sizes?", "items": { "anyOf": [{ "const": "s", "title": "Small" }, { "const": "l", "title": "Large" }] } },
            "q10": { "type": "boolean", "title": "Sure?" },
        } });
        c.on_message(&json!({ "jsonrpc": "2.0", "id": "7", "method": "elicitation/create", "params": { "sessionId": "s1", "mode": "form", "message": "The agent has a question.", "requestedSchema": schema } }));
        let Some(Ev::Approval(a)) = rx.try_iter().find(|e| matches!(e, Ev::Approval(_))) else { panic!() };
        assert_eq!(a.title, "Which color?");
        assert_eq!(a.questions.len(), 3);
        assert_eq!(a.questions[0].options[1].0, "Blue");
        assert!(a.questions[1].multi);
        assert_eq!(a.questions[2].question, "Sure?");
        c.on_cmd(Cmd::Answer(a.id, vec!["Green".into(), "Small, Large".into(), "Yes".into()]));
        let reply = c.outbox.pop().unwrap();
        assert_eq!(reply["id"], "7");
        assert_eq!(reply["result"], json!({ "action": "accept", "content": { "q1_other": "Green", "q2": ["s", "l"], "q10": true } }));
    }

    #[test]
    fn plans_reject_workspace_edits_and_yolo_allows_the_rest() {
        let (mut c, rx) = client(Mode::YoloPlan);
        let ask = |id: u64, path: &str| json!({ "jsonrpc": "2.0", "id": id, "method": "session/request_permission", "params": { "sessionId": "s1",
            "toolCall": { "toolCallId": format!("c{id}"), "name": "write", "kind": "edit", "rawInput": { "path": path } },
            "options": [{ "optionId": "y", "kind": "allow_once" }, { "optionId": "n", "kind": "reject_once" }] } });
        c.on_message(&ask(1, "/tmp/plan-x.txt"));
        assert_eq!(c.outbox.pop().unwrap()["result"]["outcome"]["optionId"], "n");
        c.on_message(&ask(2, "/elsewhere/plan.md"));
        assert_eq!(c.outbox.pop().unwrap()["result"]["outcome"]["optionId"], "y");
        assert!(!rx.try_iter().any(|e| matches!(e, Ev::Approval(_))));
    }

    /// An agent with several accounts, like Antigravity.
    struct Many;

    impl Agent for Many {
        fn name(&self) -> &'static str {
            "Antigravity"
        }
        fn command(&self, _: &Opts) -> (String, Vec<String>, Vec<(String, String)>) {
            ("agent".into(), Vec::new(), Vec::new())
        }
        fn mode_value(&self, _: Mode) -> &'static str {
            "build"
        }
        fn tool_title(&self, _: &str, _: &Value) -> String {
            String::new()
        }
        fn accounts(&self) -> Option<&'static str> {
            Some("agy")
        }
    }

    fn many(session: Option<&str>) -> (Client<Many>, Receiver<Ev>) {
        let (tx, rx) = channel();
        let mut c = Client::new(Many, &opts(Mode::Ask), tx);
        c.session = session.map(String::from);
        (c, rx)
    }

    fn msg(text: &str) -> UserMsg {
        UserMsg { text: text.into(), ..Default::default() }
    }

    const QUOTA: &str = "Individual quota reached. Resets in 73h57m49s.";

    #[test]
    fn a_session_out_of_quota_goes_on_with_another_account() {
        let (mut c, rx) = many(Some("s1"));
        c.on_cmd(Cmd::Send(msg("Fix it")));
        c.on_cmd(Cmd::Send(msg("Then test it")));
        let id = c.prompts[0];
        c.outbox.clear();
        c.on_message(&json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32603, "message": QUOTA } }));
        assert!(matches!(c.leaving, Some(Leave::Limit(_, Some(_)))));
        assert!(c.outbox.is_empty(), "the next message waits for the account");
        let (to, go_on) = c.leave_with("agy", None, false, |_| Some("agy:account-2".into())).unwrap();
        assert_eq!((to.as_str(), go_on.as_ref().map(|m| m.text.as_str())), ("agy:account-2", Some(super::super::CONTINUE_PROMPT)));
        let evs: Vec<Ev> = rx.try_iter().collect();
        assert!(!evs.iter().any(|e| matches!(e, Ev::Error(_))), "worked around, not reported");
        assert!(evs.iter().any(|e| matches!(e, Ev::Account { id, from } if id == "agy:account-2" && from.as_deref() == Some("agy:default"))));
        // The new process resumes the same session, and what was queued follows.
        c.restart(go_on);
        c.on_message(&json!({ "jsonrpc": "2.0", "id": c.seq, "result": { "agentCapabilities": { "sessionCapabilities": { "resume": {} } } } }));
        let last = c.outbox.last().unwrap().clone();
        assert_eq!((last["method"].as_str(), last["params"]["sessionId"].as_str()), (Some("session/resume"), Some("s1")));
        c.on_message(&json!({ "jsonrpc": "2.0", "id": last["id"], "result": {} }));
        assert_eq!(c.outbox.last().unwrap()["params"]["prompt"][0]["text"], super::super::CONTINUE_PROMPT);
        assert_eq!(c.queue.len(), 1);
    }

    #[test]
    fn without_another_account_the_error_shows() {
        let (mut c, rx) = many(Some("s1"));
        c.on_cmd(Cmd::Send(msg("Fix it")));
        let id = c.prompts[0];
        c.on_message(&json!({ "jsonrpc": "2.0", "id": id, "error": { "message": QUOTA } }));
        assert!(c.leave_with("agy", None, false, |_| None).is_none());
        let evs: Vec<Ev> = rx.try_iter().collect();
        assert!(evs.iter().any(|e| matches!(e, Ev::Error(t) if t.contains("quota"))));
        assert!(c.leaving.is_none() && !c.busy);
        // An agent without accounts reports it as before.
        let (mut c, rx) = client(Mode::Ask);
        c.on_cmd(Cmd::Send(msg("Fix it")));
        let id = c.prompts[0];
        c.on_message(&json!({ "jsonrpc": "2.0", "id": id, "error": { "message": QUOTA } }));
        assert!(c.leaving.is_none() && rx.try_iter().any(|e| matches!(e, Ev::Error(_))));
    }

    #[test]
    fn a_signed_out_account_hands_the_first_message_on() {
        let (mut c, rx) = many(None);
        c.start();
        c.on_cmd(Cmd::Send(msg("Hello")));
        c.on_message(&json!({ "jsonrpc": "2.0", "id": 1, "result": { "agentCapabilities": {} } }));
        c.on_message(&json!({ "jsonrpc": "2.0", "id": 2, "error": { "code": -32000, "message": "Authentication required" } }));
        assert!(matches!(c.leaving, Some(Leave::SignedOut(_))));
        let (_, again) = c.leave_with("agy", None, false, |_| Some("agy:account-2".into())).unwrap();
        assert!(again.is_none(), "it's still queued");
        c.restart(again);
        c.on_message(&json!({ "jsonrpc": "2.0", "id": c.seq, "result": { "agentCapabilities": {} } }));
        c.on_message(&json!({ "jsonrpc": "2.0", "id": c.seq, "result": { "sessionId": "s2" } }));
        assert_eq!(c.outbox.last().unwrap()["params"]["prompt"][0]["text"], "Hello");
        assert_eq!(rx.try_iter().filter(|e| matches!(e, Ev::TurnStart)).count(), 1);
    }

    #[test]
    fn the_app_moves_an_idle_session_only() {
        let (mut c, rx) = many(Some("s1"));
        c.on_cmd(Cmd::Failover("agy:account-2".into()));
        assert_eq!(c.leaving, Some(Leave::Sent("agy:account-2".into())));
        // Where it already is: nothing to do.
        assert!(c.leave(Some("agy:account-2"), false).is_none() && c.leaving.is_none());
        c.on_cmd(Cmd::Send(msg("Fix it")));
        c.on_cmd(Cmd::Failover("agy:account-2".into()));
        assert!(c.leaving.is_none() && rx.try_iter().any(|e| matches!(e, Ev::Notice(t) if t.contains("working"))));
    }

    #[test]
    fn a_steered_prompt_keeps_the_turn_and_counts_both() {
        let (mut c, rx) = client(Mode::Yolo);
        c.on_cmd(Cmd::Send(UserMsg { text: "one".into(), ..Default::default() }));
        let p1 = c.outbox.pop().unwrap();
        c.on_cmd(Cmd::Steer(UserMsg { text: "two".into(), ..Default::default() }));
        let p2 = c.outbox.pop().unwrap();
        assert_eq!(p2["params"]["prompt"][0]["text"], "two");
        c.on_message(&json!({ "jsonrpc": "2.0", "id": p1["id"], "result": { "stopReason": "end_turn", "usage": { "inputTokens": 10, "outputTokens": 5 } } }));
        assert!(c.busy, "the steered prompt goes on");
        c.on_message(&json!({ "jsonrpc": "2.0", "id": p2["id"], "result": { "stopReason": "end_turn", "usage": { "inputTokens": 20, "outputTokens": 7 } } }));
        let evs: Vec<Ev> = rx.try_iter().collect();
        assert_eq!(evs.iter().filter(|e| matches!(e, Ev::TurnStart)).count(), 1);
        assert_eq!(evs.iter().filter(|e| matches!(e, Ev::TurnDone)).count(), 1);
        let last = evs.iter().filter_map(|e| if let Ev::Usage(u) = e { Some(u) } else { None }).last().unwrap();
        assert_eq!((last.input, last.output, last.turn), (30, 12, 12));
    }

    #[test]
    fn an_unprompted_turn_opens_and_ends_when_quiet() {
        let (mut c, rx) = client(Mode::Yolo);
        c.on_message(&update(json!({ "sessionUpdate": "agent_message_chunk", "messageId": "m", "content": { "type": "text", "text": "woke up" } })));
        assert!(c.busy && c.unprompted.is_some());
        c.unprompted = Some(Instant::now() - UNPROMPTED_QUIET);
        c.tick();
        let evs: Vec<Ev> = rx.try_iter().collect();
        assert!(matches!(evs.first(), Some(Ev::TurnStart)));
        assert!(matches!(evs.last(), Some(Ev::TurnDone)));
    }

    #[test]
    fn live_turn_usage_counts_as_it_comes() {
        let (mut c, rx) = client(Mode::Yolo);
        c.on_cmd(Cmd::Send(UserMsg { text: "go".into(), ..Default::default() }));
        c.on_message(&update(json!({ "sessionUpdate": "usage_update", "used": 500, "size": 1000,
            "_meta": { "antigravity": { "turnUsage": { "inputTokens": 400, "outputTokens": 90, "cachedReadTokens": 10, "thoughtTokens": 60, "totalTokens": 500 } } } })));
        let u = rx.try_iter().filter_map(|e| if let Ev::Usage(u) = e { Some(u) } else { None }).last().unwrap();
        assert_eq!((u.context, u.window, u.turn), (500, 1000, 90));
    }

    #[test]
    fn sleeping_holds_settings_for_the_resumed_session() {
        let (mut c, _rx) = client(Mode::Ask);
        c.resumable = true;
        c.config = json!([{ "id": "model", "currentValue": "a", "options": [] }]);
        assert!(c.can_sleep());
        c.sleep();
        c.on_cmd(Cmd::SetModel("b".into()));
        assert!(c.outbox.is_empty(), "nothing goes to a sleeping process");
        c.wake();
        assert_eq!(c.outbox.pop().unwrap()["method"], "initialize");
        c.on_message(&json!({ "jsonrpc": "2.0", "id": c.seq, "result": { "agentCapabilities": { "sessionCapabilities": { "resume": {} } } } }));
        let resume = c.outbox.pop().unwrap();
        assert_eq!(resume["method"], "session/resume");
        assert_eq!(resume["params"]["sessionId"], "s1");
        c.on_message(&json!({ "jsonrpc": "2.0", "id": resume["id"], "result": { "configOptions": [{ "id": "model", "currentValue": "a", "options": [] }] } }));
        let set = c.outbox.pop().unwrap();
        assert_eq!((set["params"]["configId"].as_str(), set["params"]["value"].as_str()), (Some("model"), Some("b")));
    }

    #[test]
    fn closest_effort_clamps_down_then_up() {
        let offered: Vec<String> = ["low", "medium", "high"].map(String::from).into();
        assert_eq!(closest_effort("max", &offered).as_deref(), Some("high"));
        assert_eq!(closest_effort("minimal", &offered).as_deref(), Some("low"));
        assert_eq!(closest_effort("medium", &offered).as_deref(), Some("medium"));
        assert_eq!(closest_effort("turbo", &offered), None);
    }
}
