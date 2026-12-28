//! `winfer code --serve`: the session without the terminal UI, for winfer's web UI pane.
//! Every backend event goes out on stdout as one JSON line (the shape of `--print --json`, see
//! [`super::event_json`]), and commands come in on stdin as JSON lines (`{"type":"send","text":…}`,
//! see `src/features/code/protocol.ts`). The web UI uses pipes to preserve JSON bytes; when
//! invoked in a terminal, stdin is put in raw mode to avoid echo and line-length limits.
//!
//! Like the TUI it saves the session (so `--continue`/`--resume` and the app's session tracking
//! work) and reports turns, approvals and the session id through winfer's hooks.

use std::collections::HashMap;
use std::io::{Read, Write};
use std::path::PathBuf;
use std::sync::mpsc::{channel, Sender};

use serde_json::{json, Value};

use super::backend::{self, Kind, Opts};
use super::compaction;
use super::config::{self, Config};
use super::event::{Cmd, Compaction, Decision, Ev, Events, Mode, Todo, UserMsg};
use super::handoff::{self, HandoffContext};
use super::session::{self, Entry, PendingHandoff, Saved};
use super::tui::app::{hook, mentions, project_files, Launch};

enum In {
    Ev(u64, Ev),
    Line(String),
    Out(Value),
    Eof,
}

struct Serve {
    tx: Sender<In>,
    cwd: PathBuf,
    kind: Kind,
    model: String,
    actual_model: String,
    /// The mode running now. The chat's own is [`Saved::mode`].
    mode: Mode,
    /// This launch's `--mode`/`--yolo`.
    launch_mode: Option<Mode>,
    /// While an app narrows `mode` for a turn (`persist: false`): what to go back to.
    narrowed_from: Option<Mode>,
    /// Ultracode for this session only: off on launch, new and resume, never persisted to the config.
    ultracode: bool,
    system: Option<String>,
    handle: Option<backend::Handle>,
    /// [`backend::start`]; tests put a stand-in here.
    starter: fn(Kind, Opts, Events) -> backend::Handle,
    generation: u64,
    /// The backend's process ended: it takes no more commands (see [`Serve::revive`]).
    exited: bool,
    saved: Saved,
    /// Assistant messages by id: their entry in `saved.transcript`.
    assistant: HashMap<String, usize>,
    /// Tool calls by id: their entry in `saved.transcript` (upserted as streaming titles arrive).
    tools: HashMap<String, usize>,
    busy: bool,
    /// A compaction was asked for: its turn's end mustn't start another one.
    compacting: bool,
    /// The running or latest compaction, as its backend tells of it.
    compaction: compaction::Tracker,
    /// Approvals waiting for an answer, oldest first.
    pending: Vec<String>,
    /// Background tasks' output files, for `task_log`.
    task_files: HashMap<String, String>,
    /// What the subagents said and did, for `sub_log`.
    sub_logs: super::subagents::Logs,
    /// Since when the running turn's time counts.
    turn_from: Option<std::time::Instant>,
    usage_sent: Option<std::time::Instant>,
    /// Latest plan/todos from the backend, included in cross-backend context handoffs.
    todos: Vec<Todo>,
    /// Short failure/outcome notes for tool entries (keyed by `saved.transcript` index), kept in
    /// memory so saved session files stay small while handoffs retain error details.
    tool_notes: HashMap<usize, String>,
    /// Previous backend's `(kind, session_id)` while a cross-backend handoff is still uncommitted,
    /// so switching back before sending a message resumes the original session seamlessly.
    origin_session: Option<(Kind, String)>,
}

/// Tokens of the system prompt and tools in a `context` of that many, from the backend's session
/// log. It's read off the main loop (logs can be large), while the compaction runs.
fn measure_setup(kind: Kind, session: Option<String>, cwd: String, context: u64) -> compaction::Setup {
    let setup = compaction::Setup::default();
    if let Some(session) = session.filter(|_| context > 0) {
        let setup = setup.clone();
        std::thread::spawn(move || {
            let parts = super::tui::app::session_log(kind, &session, &cwd).and_then(|src| crate::context_breakdown::breakdown(kind.id(), &src, context));
            let fixed: u64 = parts.iter().flatten().filter(|p| matches!(p.kind, "system" | "tools" | "mcp")).map(|p| p.tokens).sum();
            if fixed > 0 {
                let _ = setup.set(fixed);
            }
        });
    }
    setup
}

fn out(v: &Value) {
    let mut o = std::io::stdout().lock();
    let _ = writeln!(o, "{v}");
    let _ = o.flush();
}

impl Serve {
    fn spec(&self) -> String {
        if self.model.is_empty() { self.kind.id().to_string() } else { format!("{}/{}", self.kind.id(), self.model) }
    }

    fn start_backend(&mut self, resume: Option<String>) {
        self.actual_model.clear();
        self.close_compaction();
        if let Some(h) = self.handle.take() {
            h.send(Cmd::Shutdown);
        }
        self.generation += 1;
        let generation = self.generation;
        let (etx, erx) = channel::<Ev>();
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            for ev in erx {
                if tx.send(In::Ev(generation, ev)).is_err() {
                    break;
                }
            }
        });
        let cfg = Config::load();
        let opts = Opts {
            cwd: self.cwd.clone(),
            model: self.model.clone(),
            effort: self.saved.effort_level(),
            ultracode: self.ultracode,
            mode: self.mode,
            resume,
            system: self.system.clone(),
            mcp: config::mcp_servers(&cfg),
            allowed_commands: cfg.allowed_commands.clone(),
            trim_at: cfg.trim_at,
            compact_at: cfg.compact_at,
            bg_owner: String::new(),
            sub_model: cfg.subagent_for(self.kind.id()).0,
            sub_effort: cfg.subagent_for(self.kind.id()).1,
            account: backend::account_for(self.kind, &self.model, self.saved.account.as_deref()),
        };
        self.saved.account = opts.account.clone();
        // Which account it runs on, if its agent has accounts (empty: not an account's agent).
        let account = opts.account.as_deref().unwrap_or_default();
        out(&json!({ "type": "account", "id": account, "label": if account.is_empty() { String::new() } else { crate::accounts::label(account) } }));
        self.handle = Some((self.starter)(self.kind, opts, etx));
        self.exited = false;
        self.busy = false;
    }

    fn send(&self, cmd: Cmd) {
        if let Some(h) = &self.handle {
            h.send(cmd);
        }
    }

    /// Starts the backend again if its process ended (out of quota, a crash, a failed start):
    /// a command sent to the dead one would vanish without a turn or an error. If it ends again,
    /// that shows why.
    fn revive(&mut self) {
        if !self.exited {
            return;
        }
        // It never named its conversation, so there's none to resume: carry the chat over.
        if lost_conversation(&self.saved, false) {
            self.saved.pending_handoff = Some(PendingHandoff { from_spec: self.spec(), from_actual: None, to_spec: self.spec(), marker_index: None });
        }
        self.start_backend(self.saved.backend_session.clone());
        // Clears the UI's "stopped" state.
        self.ready();
    }

    fn compact(&mut self) {
        self.revive();
        // The others only say that they can't: no turn starts that would end.
        if self.kind.compacts() {
            self.compacting = true;
            self.busy = true;
        }
        self.send(Cmd::Compact);
    }

    fn on_compaction(&mut self, c: Compaction) {
        let context = self.saved.usage.as_ref().map_or(0, |u| u.context);
        let (kind, cwd, backend) = (self.kind, &self.saved.cwd, &self.saved.backend_session);
        let line = self.compaction.on(c, context, &mut self.saved.transcript, || measure_setup(kind, backend.clone(), cwd.clone(), context));
        if let Some(mut line) = line {
            // Our own loop writes the summary in the open; the others hand it over, if at all.
            if line["compaction"]["state"] == "running" {
                line["compaction"]["streams"] = json!(kind.native());
            }
            out(&line);
        }
    }

    fn close_compaction(&mut self) {
        if let Some(line) = self.compaction.close() {
            out(&line);
        }
    }

    fn save(&mut self) {
        if self.saved.transcript.iter().all(|e| e.role != "user") {
            return;
        }
        self.saved.updated = session::now();
        self.saved.model = self.spec();
        self.saved.local_only |= crate::net_lock::locked();
        session::save(&self.saved);
    }

    fn report_usage(&mut self) {
        if let Some(u) = &self.saved.usage {
            let source = self.saved.backend_session.as_deref()
                .and_then(|s| super::tui::app::session_log(self.kind, s, &self.saved.cwd));
            let model = if self.actual_model.is_empty() { &self.model } else { &self.actual_model };
            super::tui::app::report_usage(self.kind, model, source, u);
            self.usage_sent = Some(std::time::Instant::now());
        }
    }

    /// The chat's process (re)started, or another chat took its place.
    fn ready(&self) {
        self.say_ready(false);
    }

    /// What it runs as changed: everyone showing the chat hears it, not only who asked.
    fn announce(&self) {
        self.say_ready(true);
    }

    fn say_ready(&self, again: bool) {
        let cfg = Config::load();
        out(&json!({
            "type": "ready",
            "again": again,
            "session": self.saved.id,
            "backend_session": self.saved.backend_session,
            "title": self.saved.title,
            "model": self.spec(),
            "mode": self.mode,
            "effort": self.saved.effort_level(),
            "ultracode": self.ultracode,
            "subagent_model": cfg.subagent_for(self.kind.id()).0,
            "subagent_effort": cfg.subagent_for(self.kind.id()).1,
            "cwd": self.cwd.to_string_lossy(),
            "branch": super::tui::app::git_branch(&self.cwd),
            "trim_at": cfg.trim_at,
            "compact_at": cfg.compact_at,
            "mcp": config::mcp_servers(&cfg).keys().cloned().collect::<Vec<_>>(),
        }));
    }

    /// Sets the mode a restored chat keeps and runs in (see [`session::pick_mode`]). A narrowing
    /// in force stays in force.
    fn restore_mode(&mut self, saved: &mut Saved, at_launch: bool) {
        let (own, live) = session::pick_mode(saved.mode, self.launch_mode, at_launch, Config::load().mode);
        saved.mode = Some(own);
        self.mode = match self.narrowed_from.as_mut() {
            Some(before) => {
                *before = live;
                self.mode.meet(live)
            }
            None => live,
        };
    }

    /// `set_mode`: the chat's own mode, kept with it (the global default is changed in Settings).
    /// `persist: false` is an app narrowing one turn instead, and without a `mode` ends that.
    fn set_mode(&mut self, mode: Option<Mode>, persist: bool) {
        let mode = match (mode, persist) {
            (Some(mode), true) => {
                self.narrowed_from = None;
                self.saved.mode = Some(mode);
                self.save();
                mode
            }
            (Some(mode), false) => {
                self.narrowed_from.get_or_insert(self.mode);
                mode
            }
            // The app doesn't know what ran before (the chat may have just been resumed).
            (None, false) => {
                let Some(before) = self.narrowed_from.take() else { return };
                out(&super::event_json(&Ev::Mode(before)));
                before
            }
            (None, true) => return,
        };
        self.mode = mode;
        self.send(Cmd::SetMode(mode));
    }

    /// Picks up a saved session: the web UI gets its transcript, the backend its conversation.
    /// `effort_flag` (the launch's `--effort`) only counts for a chat that never kept its own.
    /// `at_launch`: it's the chat the launch opens, not one resumed from inside the pane.
    fn restore(&mut self, mut saved: Saved, effort_flag: Option<&str>, at_launch: bool) {
        saved.effort = Some(session::pick_effort(saved.effort.as_deref(), effort_flag, Config::load().effort.as_deref()));
        self.restore_mode(&mut saved, at_launch);
        let (mut kind, mut model) = backend::parse_spec(&saved.model);
        if session::is_local(&saved) && kind != Kind::Local {
            (kind, model) = (Kind::Local, String::new());
        }
        self.kind = kind;
        self.model = model;
        self.actual_model.clear();
        self.assistant.clear();
        self.tools.clear();
        self.pending.clear();
        self.todos.clear();
        self.tool_notes.clear();
        self.compaction = Default::default();
        self.origin_session = None;
        self.sub_logs.clear();
        let mut subagents = saved.subagents.clone();
        super::subagents::settle(&mut subagents);
        out(&json!({
            "type": "restore",
            "subagents": subagents,
            "transcript": saved.transcript.iter().map(|e| json!({
                "role": e.role,
                "text": e.text,
                "state": e.state,
                "input": e.input,
                "output": e.output,
                "from_model": e.from_model,
                "from_actual": e.from_actual,
                "to_model": e.to_model,
                "ms": e.ms,
                "compaction": e.compaction,
            })).collect::<Vec<_>>()
        }));
        let mut resume = saved.backend_session.clone();
        // Claude Code's log of the conversation is gone: resuming it would only fail.
        let log_gone = kind == Kind::Claude && resume.as_deref().is_some_and(|s| super::tui::app::session_log(kind, s, &saved.cwd).is_none());
        self.ultracode = false;
        self.saved = saved;
        if lost_conversation(&self.saved, log_gone) {
            resume = None;
            self.saved.backend_session = None;
            self.saved.pending_handoff = Some(PendingHandoff { from_spec: self.spec(), from_actual: None, to_spec: self.spec(), marker_index: None });
            out(&json!({ "type": "notice", "text": "Couldn't resume the model's conversation. The chat above is passed along with your next message." }));
        }
        self.usage_sent = None;
        self.on_event(Ev::Usage(self.saved.restored_usage()));
        self.start_backend(resume);
    }

    /// `/btw`: a side question answered from the transcript by a one-off call, off the turn.
    fn btw(&self, id: String, question: String) {
        let mut context = String::new();
        for e in self.saved.transcript.iter().rev() {
            let line = format!("[{}] {}\n", e.role, e.text);
            if context.len() + line.len() > super::tui::app::BTW_CONTEXT_BYTES {
                break;
            }
            context.insert_str(0, &line);
        }
        let user = format!(
            "<session cwd=\"{}\" status=\"{}\">\n{context}\n</session>\n\nQuestion: {question}",
            self.cwd.to_string_lossy(),
            if self.busy { "the agent is still working on the last message" } else { "idle" },
        );
        let (provider, model, tx) = (self.kind.id(), self.model.clone(), self.tx.clone());
        std::thread::spawn(move || {
            let answer = crate::llm::respond(provider, &model, super::tui::app::BTW_SYSTEM, &user);
            let v = match answer {
                Ok(a) => json!({ "type": "btw", "id": id, "answer": a }),
                Err(e) => json!({ "type": "btw", "id": id, "error": e }),
            };
            let _ = tx.send(In::Out(v));
        });
    }

    fn diff(&self) {
        let o = crate::env::no_window(std::process::Command::new("git").args(["diff", "HEAD", "--no-color"]).current_dir(&self.cwd)).output();
        match o {
            Ok(o) if o.status.success() => {
                let d = String::from_utf8_lossy(&o.stdout).into_owned();
                if d.trim().is_empty() {
                    out(&json!({ "type": "notice", "text": "No uncommitted changes." }));
                    return;
                }
                let files = d.matches("\ndiff --git").count() + usize::from(d.starts_with("diff --git"));
                let id = format!("diff-{}", session::now());
                let title = format!("{files} file{}", if files == 1 { "" } else { "s" });
                out(&json!({ "type": "tool_start", "id": id, "name": "Diff", "title": title, "input": {} }));
                out(&json!({ "type": "tool_end", "id": id, "ok": true, "output": "", "diff": d }));
            }
            _ => out(&json!({ "type": "error", "text": "Not a git repository." })),
        }
    }

    fn fresh_session(&mut self) {
        // A new chat in this pane keeps the last one's model, effort and mode (as it runs, so
        // within this launch's flag; a turn's narrowing aside).
        let effort = self.saved.effort.take();
        let mode = Some(self.narrowed_from.unwrap_or(self.mode));
        self.sub_logs.clear();
        self.saved = Saved { id: session::new_id(), created: session::now(), cwd: self.cwd.to_string_lossy().into_owned(), model: self.spec(), effort, mode, ..Default::default() };
        self.assistant.clear();
        self.tools.clear();
        self.todos.clear();
        self.tool_notes.clear();
        self.compaction = Default::default();
        self.origin_session = None;
    }

    /// Adds the time since the turn last started counting to the newest user message.
    fn clock(&mut self) {
        if let Some(from) = self.turn_from.take()
            && let Some(e) = self.saved.transcript.iter_mut().rev().find(|e| e.role == "user")
        {
            e.ms = Some(e.ms.unwrap_or(0) + from.elapsed().as_millis() as u64);
        }
    }

    fn user_message(&mut self, text: &str) {
        // Steered into a running turn: this message takes the clock over.
        let steered = self.turn_from.is_some();
        self.clock();
        self.turn_from = steered.then(std::time::Instant::now);
        if self.saved.title.is_empty() {
            self.saved.title = text.lines().next().unwrap_or("").chars().take(80).collect();
        }
        self.saved.transcript.push(Entry { role: "user".into(), text: text.into(), ..Default::default() });
    }

    fn on_event(&mut self, ev: Ev) {
        let mut ev = match ev {
            Ev::Compaction(c) => return self.on_compaction(c),
            ev => ev,
        };
        match &mut ev {
            Ev::Usage(u) => {
                let (context, line) = self.compaction.usage(u.context, &mut self.saved.transcript);
                u.context = context;
                if let Some(line) = line {
                    out(&line);
                }
            }
            Ev::TurnDone | Ev::Exited(_) => self.close_compaction(),
            _ => {}
        }
        let mut line = super::event_json(&ev);
        match &ev {
            // Compacting on its own isn't work on the last message.
            Ev::TurnStart if !self.compacting => {
                self.turn_from.get_or_insert_with(std::time::Instant::now);
            }
            Ev::TurnDone if self.turn_from.is_some() => {
                self.clock();
                // How long it worked, for a chat that wasn't attached all along.
                line["ms"] = json!(self.saved.transcript.iter().rev().find(|e| e.role == "user").and_then(|e| e.ms));
            }
            // Waiting for the usage limit isn't work.
            Ev::LimitWait { until: Some(_), .. } | Ev::Exited(_) => self.clock(),
            _ => {}
        }
        out(&line);
        match ev {
            Ev::Session(id) => {
                self.saved.backend_session = Some(id);
                self.save();
            }
            Ev::Mode(mode) => {
                self.mode = mode;
                if self.narrowed_from.is_none() {
                    self.saved.mode = Some(mode);
                    self.save();
                }
            }
            Ev::Model(model) => self.actual_model = model,
            Ev::Account { id, .. } => {
                self.saved.account = Some(id);
                self.save();
            }
            Ev::Usage(u) => {
                self.saved.usage = Some(u);
                if self.usage_sent.is_none_or(|t| t.elapsed() >= std::time::Duration::from_millis(500)) {
                    self.report_usage();
                }
            }
            Ev::Task(t) => {
                let turn = self.saved.transcript.iter().filter(|e| e.role == "user").count() as u32;
                let changed = super::subagents::on_task(&mut self.saved.subagents, &t, turn, session::now());
                if let Some(prompt) = t.prompt.as_deref().filter(|_| super::subagents::is_subagent(&t)) {
                    self.sub_logs.prompt(&self.saved.id, &t.id, prompt);
                }
                if changed {
                    self.sub_logs.flush(&self.saved.id);
                    self.save();
                }
                if let Some(f) = t.output_file {
                    self.task_files.insert(t.id, f);
                }
            }
            Ev::Sub { task, ev } => {
                if self.sub_logs.apply(&self.saved.id, &task, &ev) {
                    self.sub_logs.flush(&self.saved.id);
                }
            }
            Ev::TextDelta { id, text } => match self.assistant.get(&id) {
                Some(&i) => self.saved.transcript[i].text.push_str(&text),
                None => {
                    self.assistant.insert(id, self.saved.transcript.len());
                    self.saved.transcript.push(Entry { role: "assistant".into(), text, ..Default::default() });
                }
            },
            Ev::Text { id, text } => match self.assistant.get(&id) {
                Some(&i) => self.saved.transcript[i].text = text,
                None => {
                    self.assistant.insert(id, self.saved.transcript.len());
                    self.saved.transcript.push(Entry { role: "assistant".into(), text, ..Default::default() });
                }
            },
            Ev::ToolStart { id, name, title, input } => {
                let text = format!("{name}\t{title}");
                let input = crate::media::only_shows(&name).then_some(input);
                match self.tools.get(&id).copied() {
                    Some(i) if i < self.saved.transcript.len() => {
                        self.saved.transcript[i].text = text;
                        self.saved.transcript[i].input = input;
                    }
                    _ => {
                        self.tools.insert(id, self.saved.transcript.len());
                        self.saved.transcript.push(Entry { role: "tool".into(), text, state: Some("done".into()), input, ..Default::default() });
                    }
                }
            }
            Ev::ToolEnd { id, ok, output, .. } => {
                if let Some(&i) = self.tools.get(&id) {
                    if let Some(entry) = self.saved.transcript.get_mut(i) {
                        entry.state = Some(if ok { "done" } else { "failed" }.into());
                        // The reply names the chat's copy of the picture or page.
                        if entry.input.is_some() {
                            entry.output = Some(output.clone());
                        }
                    }
                    if !ok {
                        let snippet = output.lines().find(|l| !l.trim().is_empty()).unwrap_or("").trim();
                        if !snippet.is_empty() {
                            self.tool_notes.insert(i, snippet.chars().take(200).collect());
                        }
                    }
                }
            }
            Ev::Todos(todos) => self.todos = todos,
            Ev::Approval(a) => {
                self.pending.push(a.id.clone());
                hook("needs_input", json!({ "session_id": self.saved.id, "message": a.title }));
            }
            Ev::TurnStart => {
                self.busy = true;
                hook("turn_start", json!({ "session_id": self.saved.id }));
            }
            Ev::TurnDone => {
                self.busy = false;
                self.pending.clear();
                // Some backends can reuse item ids across turns; these maps must not survive a turn boundary.
                self.assistant.clear();
                self.tools.clear();
                self.report_usage();
                self.save();
                let reply = self.saved.transcript.iter().rev().find(|e| e.role == "assistant").map(|e| e.text.clone());
                hook("turn_done", json!({ "session_id": self.saved.id, "last_assistant_message": reply.unwrap_or_default() }));
                // The ChatGPT backend compacts itself; the bridges are told to at the threshold.
                if !std::mem::take(&mut self.compacting) && !self.kind.native() && self.kind.compacts() {
                    let at = Config::load().compact_at as u64;
                    if self.saved.usage.as_ref().is_some_and(|u| at > 0 && u.window > 0 && u.context * 100 > u.window * at) {
                        self.compact();
                    }
                }
            }
            Ev::Undone(Ok(_)) => {
                if let Some(i) = self.saved.transcript.iter().rposition(|e| e.role == "user") {
                    self.saved.transcript.truncate(i);
                    let turns = self.saved.transcript.iter().filter(|e| e.role == "user").count() as u32;
                    super::subagents::keep_turns(&self.saved.id, &mut self.saved.subagents, turns);
                    self.assistant.retain(|_, v| *v < i);
                    self.tools.retain(|_, v| *v < i);
                    self.tool_notes.retain(|k, _| *k < i);
                    if self.saved.pending_handoff.as_ref().and_then(|p| p.marker_index).is_some_and(|m| m >= i) {
                        self.saved.pending_handoff = None;
                        self.origin_session = None;
                    }
                }
                self.save();
            }
            // The TUI sends these as the next message; so does the web UI's session.
            Ev::BgNote(note) => {
                let mut cmd = UserMsg { text: format!("[winfer] {note}"), images: Vec::new(), skill: None };
                if self.apply_pending_handoff(&mut cmd) {
                    self.save();
                }
                self.send(if self.busy { Cmd::Steer(cmd) } else { Cmd::Send(cmd) });
            }
            Ev::Exited(_) => {
                self.exited = true;
                self.busy = false;
                self.compacting = false;
                self.pending.clear();
            }
            _ => {}
        }
    }

    /// If a cross-backend handoff is pending, builds the context digest from the transcript so far
    /// and attaches it to `msg`. Must be called before pushing the new user turn to `transcript`.
    fn apply_pending_handoff(&mut self, msg: &mut UserMsg) -> bool {
        let Some(pending) = self.saved.pending_handoff.take() else {
            return false;
        };
        self.origin_session = None;
        let branch = super::tui::app::git_branch(&self.cwd);
        let git_status = handoff::git_status_short(&self.cwd);
        let digest = handoff::build_digest(&HandoffContext {
            from_spec: &pending.from_spec,
            from_actual: pending.from_actual.as_deref(),
            to_spec: &pending.to_spec,
            cwd: &self.cwd,
            branch: branch.as_deref(),
            git_status: git_status.as_deref(),
            todos: &self.todos,
            transcript: &self.saved.transcript,
            tool_notes: &self.tool_notes,
        });
        if let Some(digest) = digest {
            handoff::wrap_user_message(msg, &digest);
        }
        true
    }

    fn switch_model(&mut self, spec: &str) {
        let (kind, model) = backend::parse_spec(spec);
        if kind != backend::Kind::Local && (crate::net_lock::locked() || session::is_local(&self.saved)) {
            out(&json!({ "type": "notice", "text": "This chat stays on local models (“Alles lokal”). Start a new chat for a cloud model." }));
            return;
        }
        let spec = format!("{}/{}", kind.id(), model);
        if kind == self.kind {
            self.model = model.clone();
            self.send(Cmd::SetModel(model));
            // If an uncommitted handoff is still pending, keep its target model up to date.
            if let Some(pending) = self.saved.pending_handoff.as_mut() {
                pending.to_spec = spec.clone();
                if let Some(idx) = pending.marker_index {
                    if let Some(e) = self.saved.transcript.get_mut(idx).filter(|e| e.role == "handoff") {
                        e.to_model = Some(spec.clone());
                        e.text = handoff::fallback_text(&pending.from_spec, &spec);
                    }
                }
                let (from_model, from_actual, to_model) = (pending.from_spec.clone(), pending.from_actual.clone(), pending.to_spec.clone());
                out(&json!({
                    "type": "handoff",
                    "from_model": from_model,
                    "from_actual": from_actual,
                    "to_model": to_model,
                    "replace": true,
                }));
            }
            self.save();
        } else {
            let returning_to_origin = self
                .saved
                .pending_handoff
                .as_ref()
                .is_some_and(|p| backend::parse_spec(&p.from_spec).0 == kind)
                // Only with its conversation still at hand (not after a restart or a lost one).
                && self.origin_session.as_ref().is_some_and(|(k, _)| *k == kind);

            if returning_to_origin {
                if let Some(pending) = self.saved.pending_handoff.take() {
                    if let Some(idx) = pending.marker_index {
                        if idx + 1 == self.saved.transcript.len() && self.saved.transcript[idx].role == "handoff" {
                            self.saved.transcript.pop();
                        }
                    }
                }
                let resume = self.origin_session.take().filter(|(k, _)| *k == kind).map(|(_, s)| s);
                self.kind = kind;
                self.model = model;
                self.saved.backend_session = resume.clone();
                self.pending.clear();
                self.start_backend(resume);
                self.save();
                out(&json!({ "type": "handoff_cancel" }));
            } else if handoff::has_context(&self.saved.transcript) {
                let (from_spec, from_actual, replace, marker_index) = match self.saved.pending_handoff.take() {
                    Some(prev) => {
                        let idx = prev.marker_index.filter(|&i| i < self.saved.transcript.len() && self.saved.transcript[i].role == "handoff");
                        if let Some(i) = idx {
                            self.saved.transcript[i].to_model = Some(spec.clone());
                            self.saved.transcript[i].text = handoff::fallback_text(&prev.from_spec, &spec);
                        }
                        (prev.from_spec, prev.from_actual, idx.is_some(), idx)
                    }
                    None => {
                        let from_spec = self.spec();
                        let from_actual = (!self.actual_model.is_empty()).then(|| self.actual_model.clone());
                        if let Some(sess) = self.saved.backend_session.take() {
                            self.origin_session = Some((self.kind, sess));
                        }
                        let idx = self.saved.transcript.len();
                        self.saved.transcript.push(Entry {
                            role: "handoff".into(),
                            text: handoff::fallback_text(&from_spec, &spec),
                            from_model: Some(from_spec.clone()),
                            from_actual: from_actual.clone(),
                            to_model: Some(spec.clone()),
                            ..Default::default()
                        });
                        (from_spec, from_actual, false, Some(idx))
                    }
                };
                self.kind = kind;
                self.model = model;
                self.saved.backend_session = None;
                self.saved.usage = None;
                self.pending.clear();
                self.saved.pending_handoff = Some(PendingHandoff {
                    from_spec: from_spec.clone(),
                    from_actual: from_actual.clone(),
                    to_spec: spec.clone(),
                    marker_index,
                });
                self.start_backend(None);
                self.save();
                out(&json!({
                    "type": "handoff",
                    "from_model": from_spec,
                    "from_actual": from_actual,
                    "to_model": spec,
                    "replace": replace,
                }));
            } else {
                // Empty session: switch cleanly without cluttering the welcome screen.
                self.kind = kind;
                self.model = model;
                self.saved.backend_session = None;
                self.saved.pending_handoff = None;
                self.origin_session = None;
                self.pending.clear();
                self.start_backend(None);
            }
        }
        out(&json!({ "type": "model", "model": self.spec() }));
        // The subagent model is per backend.
        self.ready();
    }

    /// Text typed into the PTY by the app itself rather than the web UI (its broadcast bar, its
    /// "approve" button): `y`/`n` answer the oldest approval, anything else is a message.
    fn on_text(&mut self, text: &str) {
        let text = text.trim();
        if text.is_empty() {
            return;
        }
        if let (Some(id), true) = (self.pending.first().cloned(), matches!(text, "y" | "n" | "1" | "3")) {
            let decision = if matches!(text, "y" | "1") { "allow" } else { "deny" };
            self.on_line(&json!({ "type": "approve", "id": id, "decision": decision }).to_string());
            return;
        }
        out(&json!({ "type": "user", "text": text }));
        self.on_line(&json!({ "type": if self.busy { "steer" } else { "send" }, "text": text }).to_string());
    }

    fn on_line(&mut self, line: &str) {
        // A JSON command can follow stray keystrokes on the same line (a bare "y" with no Enter).
        let (stray, json_part) = match line.find('{') {
            Some(i) => (&line[..i], &line[i..]),
            None => (line, ""),
        };
        if !stray.trim().is_empty() {
            self.on_text(stray);
        }
        let Ok(v) = serde_json::from_str::<Value>(json_part) else { return };
        let s = |k: &str| v.get(k).and_then(Value::as_str).unwrap_or_default().to_string();
        let mut images = save_images(&v);
        match s("type").as_str() {
            "send" | "steer" => {
                let text = match save_files(&v) {
                    Ok(paths) => s("text") + &paths.iter().map(|p| format!("\n@\"{}\"", p.to_string_lossy().replace('"', "\\\""))).collect::<String>(),
                    Err(e) => { out(&json!({ "type": "error", "text": format!("Couldn't attach files: {e}") })); return; }
                };
                self.revive();
                let n = images.len();
                // `@path` mentions, as in the TUI: images attach, text files inline for ChatGPT.
                let full = text.clone() + &mentions(&self.cwd, self.kind, &text, &mut images);
                let mut msg = UserMsg { text: full, images, skill: v.get("skill").and_then(Value::as_str).map(String::from) };
                // Build any pending handoff digest BEFORE appending this turn to the transcript.
                self.apply_pending_handoff(&mut msg);
                self.user_message(&if n == 0 { text.clone() } else { format!("{text}{}[{n} image{}]", if text.is_empty() { "" } else { " " }, if n == 1 { "" } else { "s" }) });
                // Saved at once: the app may quit or crash before the turn ends.
                self.save();
                let steer = s("type") == "steer" && self.busy;
                self.send(if steer { Cmd::Steer(msg) } else { Cmd::Send(msg) });
            }
            // The `@` completion list for the composer, walked off the main loop.
            "files" => {
                let cwd = self.cwd.clone();
                std::thread::spawn(move || out(&json!({ "type": "files", "files": project_files(&cwd) })));
            }
            "failover" => self.send(Cmd::Failover(s("account"))),
            "interrupt" => {
                self.send(Cmd::Interrupt);
                hook("interrupted", json!({ "session_id": self.saved.id }));
            }
            "approve" => {
                let id = s("id");
                self.pending.retain(|p| *p != id);
                let decision = match s("decision").as_str() {
                    "allow" => Decision::Allow,
                    "always" => Decision::Always,
                    _ => Decision::Deny,
                };
                if decision != Decision::Deny {
                    hook("approved", json!({ "session_id": self.saved.id }));
                }
                if !id.is_empty() {
                    out(&json!({ "type": "answered", "id": id }));
                }
                self.send(Cmd::Approve(id, decision));
            }
            "answer" => {
                let id = s("id");
                self.pending.retain(|p| *p != id);
                let answers = v.get("answers").and_then(Value::as_array).map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect()).unwrap_or_default();
                hook("approved", json!({ "session_id": self.saved.id }));
                if !id.is_empty() {
                    out(&json!({ "type": "answered", "id": id }));
                }
                self.send(Cmd::Answer(id, answers));
            }
            "set_model" => self.switch_model(&s("model")),
            "set_effort" => {
                // This chat's only: the global default is changed in Settings.
                let effort = v.get("effort").and_then(Value::as_str).and_then(session::effort_level);
                self.saved.effort = Some(effort.clone().unwrap_or_else(|| "default".into()));
                self.save();
                self.send(Cmd::SetEffort(effort));
                self.announce();
            }
            "set_ultracode" => {
                let on = v.get("ultracode").and_then(Value::as_bool).unwrap_or(false);
                self.ultracode = on;
                self.send(Cmd::SetUltracode(on));
                self.announce();
            }
            "set_subagent" => {
                let get = |k: &str| v.get(k).and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty() && *s != "default").map(String::from);
                let model = get("model").map(|m| m.strip_prefix(&format!("{}/", self.kind.id())).map(String::from).unwrap_or(m));
                let effort = model.as_ref().and(get("effort"));
                let kind = self.kind.id();
                let (m, e) = (model.clone(), effort.clone());
                Config::update(|c| c.set_subagent(kind, m, e));
                self.send(Cmd::SetSubagent { model, effort });
                self.announce();
            }
            "set_mode" => {
                // They come and go with the mode of one turn; a mode the user picks leaves them.
                if v["persist"] == false {
                    let rules = Some(v["rules"].clone()).filter(Value::is_object);
                    if rules != config::turn_rules() {
                        config::set_turn_rules(rules.clone());
                        self.send(Cmd::SetTurnRules(rules));
                    }
                }
                self.set_mode(serde_json::from_value::<Mode>(v["mode"].clone()).ok(), v["persist"] != false);
                self.announce();
            }
            "compact" => self.compact(),
            "set_compaction" => {
                let pct = |k: &str| v.get(k).and_then(Value::as_u64).map(|p| p.min(99) as u8);
                let cfg = Config::update(|c| {
                    if let Some(p) = pct("trim") {
                        c.trim_at = p;
                    }
                    if let Some(p) = pct("compact") {
                        c.compact_at = p;
                    }
                });
                self.send(Cmd::SetCompaction { trim: cfg.trim_at, compact: cfg.compact_at });
                self.announce();
            }
            "diff" => self.diff(),
            // The tail of a background task's output, like the TUI's task view (the web UI asks
            // a few times a second while it's open and the task runs).
            "sub_log" => {
                let id = s("id");
                let entries: Vec<_> = self.sub_logs.entries(&self.saved.id, &id).iter().map(|e| json!({ "role": e.role, "text": e.text, "state": e.state })).collect();
                out(&json!({ "type": "sub_log", "id": id, "entries": entries }));
            }
            "task_log" => {
                let id = s("id");
                // `max`: only the end is wanted (another machine's preview of the log).
                let max = v.get("max").and_then(Value::as_u64);
                let text = self
                    .task_files
                    .get(&id)
                    .and_then(|f| read_task_log(std::path::Path::new(f), max.unwrap_or(super::tui::app::TASK_LOG_MAX)));
                // A swarm's board also goes out as posts, for the timeline.
                let posts = self.task_files.get(&id).filter(|f| f.ends_with("board.jsonl")).and_then(|f| read_board_posts(std::path::Path::new(f)));
                out(&json!({ "type": "task_log", "id": id, "text": text, "file": self.task_files.get(&id), "posts": posts, "tail": max.is_some() }));
            }
            "btw" => self.btw(s("id"), s("question")),
            "export" => {
                let path = self.cwd.join(format!("winfer-session-{}.md", self.saved.id));
                let text = match std::fs::write(&path, s("markdown")) {
                    Ok(_) => format!("Saved {}", path.display()),
                    Err(e) => format!("Couldn't save: {e}"),
                };
                out(&json!({ "type": "notice", "text": text }));
            }
            // The `/cost` sheet: what the context's `tokens` are made of, estimated from the
            // backend's session log off the main loop (logs can be large).
            "context_breakdown" => {
                let tokens = v["tokens"].as_u64().unwrap_or(0);
                let (kind, cwd) = (self.kind, self.saved.cwd.clone());
                let session = self.saved.backend_session.clone();
                std::thread::spawn(move || {
                    let parts = session
                        .and_then(|s| super::tui::app::session_log(kind, &s, &cwd))
                        .and_then(|src| crate::context_breakdown::breakdown(kind.id(), &src, tokens));
                    out(&json!({ "type": "context_breakdown", "tokens": tokens, "parts": parts }));
                });
            }
            "sessions" => {
                let cwd = self.cwd.to_string_lossy().into_owned();
                let list: Vec<Value> = session::list()
                    .into_iter()
                    .filter(|x| x.cwd == cwd)
                    .take(50)
                    .map(|x| json!({ "id": x.id, "title": x.title, "model": x.model, "updated": x.updated, "messages": x.transcript.iter().filter(|e| e.role == "user").count() }))
                    .collect();
                out(&json!({ "type": "sessions", "sessions": list }));
            }
            "resume" => {
                if let Some(saved) = session::load(&s("id")) {
                    if self.busy {
                        self.send(Cmd::Interrupt);
                    }
                    self.save();
                    out(&json!({ "type": "cleared" }));
                    self.restore(saved, None, false);
                    self.ready();
                    hook("session_start", json!({ "session_id": self.saved.id }));
                }
            }
            "undo" => {
                self.revive();
                self.send(Cmd::Undo { files: v.get("files").and_then(Value::as_bool).unwrap_or(true) });
            }
            "stop_task" => self.send(Cmd::StopTask(s("id"))),
            "new" => {
                self.pending.clear();
                self.fresh_session();
                self.ultracode = false;
                self.start_backend(None);
                out(&json!({ "type": "cleared" }));
                self.ready();
                hook("session_start", json!({ "session_id": self.saved.id }));
            }
            _ => {}
        }
    }
}

/// A saved chat whose backend can't continue it: no session of its own to resume (or its log is
/// gone) and no handoff already waiting to carry the transcript over.
fn lost_conversation(saved: &Saved, log_gone: bool) -> bool {
    saved.pending_handoff.is_none() && (log_gone || saved.backend_session.is_none()) && handoff::has_context(&saved.transcript)
}

/// Browser uploads get their own directory; never trust a supplied filename as a path.
fn save_files(v: &Value) -> Result<Vec<PathBuf>, String> {
    use base64::Engine;
    let Some(files) = v.get("files").and_then(Value::as_array) else { return Ok(Vec::new()) };
    files.iter().map(|file| {
        if let Some(path) = file.get("path").and_then(Value::as_str) {
            let path = PathBuf::from(path);
            return if path.is_file() { Ok(path) } else { Err(format!("Not a file: {}", path.display())) };
        }
        let data = file.get("data").and_then(Value::as_str).ok_or("Missing file data")?;
        let bytes = base64::engine::general_purpose::STANDARD.decode(data).map_err(|e| e.to_string())?;
        let name = file.get("name").and_then(Value::as_str).unwrap_or("attachment");
        let name: String = name.chars().map(|c| if c.is_alphanumeric() || ".-_".contains(c) { c } else { '_' }).collect();
        let name = if name.is_empty() || name == "." || name == ".." { "attachment" } else { &name };
        let dir = std::env::temp_dir().join("winfer-code").join(format!("drop-{:016x}", rand::random::<u64>()));
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        let path = dir.join(name);
        std::fs::write(&path, bytes).map_err(|e| e.to_string())?;
        Ok(path)
    }).collect()
}

/// Images the web UI pasted (base64 in the command) as files, where the TUI keeps its pasted
/// ones: `<temp>/winfer-code/paste-<millis>-<n>.<ext>`. Backends take image paths.
fn save_images(v: &Value) -> Vec<PathBuf> {
    use base64::Engine;
    let Some(list) = v.get("images").and_then(Value::as_array) else { return Vec::new() };
    let dir = std::env::temp_dir().join("winfer-code");
    let _ = std::fs::create_dir_all(&dir);
    let ms = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0);
    list.iter()
        .enumerate()
        .filter_map(|(i, img)| {
            let data = base64::engine::general_purpose::STANDARD.decode(img.get("data")?.as_str()?).ok()?;
            let ext = match img.get("mime").and_then(Value::as_str).unwrap_or("image/png") {
                "image/jpeg" | "image/jpg" => "jpg",
                "image/gif" => "gif",
                "image/webp" => "webp",
                _ => "png",
            };
            let path = dir.join(format!("paste-{ms}-{i}.{ext}"));
            std::fs::write(&path, data).ok()?;
            Some(path)
        })
        .collect()
}

/// Reads a background task's output tail: Antigravity's `board.jsonl` and worker
/// `transcript.jsonl` files are formatted into readable logs; shell logs are cleaned of ANSI.
fn read_task_log(path: &std::path::Path, max: u64) -> Option<String> {
    let raw = super::tui::app::read_tail(path, max.min(super::tui::app::TASK_LOG_MAX)).ok()?;
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
    let formatted = match name {
        "board.jsonl" => backend::agy::format_board_log(&raw),
        "transcript.jsonl" => backend::agy::format_transcript_log(&raw),
        _ => super::tui::app::clean_log(&raw),
    };
    Some(formatted)
}

/// An Antigravity swarm's `board.jsonl` as posts (see [`backend::agy::board_posts`]).
fn read_board_posts(path: &std::path::Path) -> Option<Vec<Value>> {
    let raw = super::tui::app::read_tail(path, super::tui::app::TASK_LOG_MAX).ok()?;
    Some(backend::agy::board_posts(&raw))
}

/// Raw mode on the PTY: no echo of our own input, and no canonical-mode line limit.
fn raw_stdin() {
    use std::io::IsTerminal;
    if std::io::stdin().is_terminal() {
        let _ = ratatui::crossterm::terminal::enable_raw_mode();
    }
}

pub fn run(launch: Launch) -> i32 {
    raw_stdin();
    let cfg = Config::load();
    let spec = if launch.model.is_empty() { cfg.model.clone() } else { launch.model.clone() };
    let (kind, model) = backend::parse_spec(&spec);
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let (tx, rx) = channel::<In>();
    let mut app = Serve {
        tx: tx.clone(),
        cwd: cwd.clone(),
        kind,
        model,
        actual_model: String::new(),
        mode: launch.mode.unwrap_or(cfg.mode),
        launch_mode: launch.mode,
        narrowed_from: None,
        ultracode: false,
        system: launch.system.clone(),
        handle: None,
        starter: backend::start,
        generation: 0,
        exited: false,
        saved: Saved::default(),
        assistant: HashMap::new(),
        tools: HashMap::new(),
        busy: false,
        pending: Vec::new(),
        task_files: HashMap::new(),
        sub_logs: Default::default(),
        turn_from: None,
        usage_sent: None,
        compacting: false,
        compaction: Default::default(),
        todos: Vec::new(),
        tool_notes: HashMap::new(),
        origin_session: None,
    };
    app.saved.effort = Some(session::pick_effort(None, launch.effort.as_deref(), cfg.effort.as_deref()));
    app.fresh_session();

    let cwd_str = cwd.to_string_lossy().into_owned();
    let resume = launch.resume.clone().or_else(|| launch.cont.then(|| session::list().into_iter().find(|s| s.cwd == cwd_str).map(|s| s.id)).flatten());
    match resume.as_deref().and_then(session::find) {
        Some(saved) => app.restore(saved, launch.effort.as_deref(), true),
        None => {
            if let Some(id) = &resume {
                out(&json!({ "type": "notice", "text": format!("Couldn't resume the last chat ({id}): its saved file is missing or unreadable. This is a new chat.") }));
            }
            app.start_backend(None);
        }
    }
    app.ready();
    hook("session_start", json!({ "session_id": app.saved.id }));

    // Models load slowly (each backend asks its service): they follow when ready.
    let models = tx.clone();
    std::thread::spawn(move || {
        let list: Vec<Value> = backend::all_models().into_iter().map(|m| json!({ "spec": m.spec, "label": m.label, "detail": m.detail, "efforts": m.efforts })).collect();
        let _ = models.send(In::Out(json!({ "type": "models", "models": list })));
    });

    let input = tx.clone();
    std::thread::spawn(move || {
        let mut stdin = std::io::stdin().lock();
        let mut buf = Vec::new();
        let mut chunk = [0u8; 8192];
        loop {
            match stdin.read(&mut chunk) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    for &b in &chunk[..n] {
                        if b == b'\n' || b == b'\r' {
                            if !buf.is_empty() {
                                let line = String::from_utf8_lossy(&buf).into_owned();
                                buf.clear();
                                if input.send(In::Line(line)).is_err() {
                                    return;
                                }
                            }
                        } else if b == 3 || b == 4 {
                            // ctrl+c / ctrl+d typed into the raw PTY: quit like the TUI would.
                            let _ = input.send(In::Eof);
                            return;
                        } else {
                            buf.push(b);
                        }
                    }
                }
            }
        }
        let _ = input.send(In::Eof);
    });

    if let Some(p) = launch.prompt.filter(|p| !p.trim().is_empty()) {
        let mut msg = UserMsg { text: p.clone(), images: Vec::new(), skill: None };
        let had_handoff = app.apply_pending_handoff(&mut msg);
        app.user_message(&p);
        if had_handoff {
            app.save();
        }
        out(&json!({ "type": "user", "text": p }));
        app.send(Cmd::Send(msg));
    }

    for msg in rx {
        match msg {
            In::Ev(generation, ev) if generation == app.generation => app.on_event(ev),
            In::Ev(..) => {}
            In::Line(line) => app.on_line(&line),
            In::Out(v) => out(&v),
            In::Eof => break,
        }
    }
    app.save();
    app.send(Cmd::Shutdown);
    use std::io::IsTerminal;
    if std::io::stdin().is_terminal() {
        let _ = ratatui::crossterm::terminal::disable_raw_mode();
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_serve() -> Serve {
        let (tx, _rx) = channel();
        Serve {
            tx,
            cwd: std::env::temp_dir(),
            kind: Kind::Claude,
            model: "fable".into(),
            actual_model: "claude-fable-5-2".into(),
            mode: Mode::Ask,
            launch_mode: None,
            narrowed_from: None,
            ultracode: false,
            system: None,
            handle: None,
            starter: backend::start,
            generation: 0,
            exited: false,
            saved: Saved { id: "test-handoff".into(), cwd: std::env::temp_dir().to_string_lossy().into_owned(), model: "claude/fable".into(), ..Default::default() },
            assistant: HashMap::new(),
            tools: HashMap::new(),
            busy: false,
            pending: Vec::new(),
            task_files: HashMap::new(),
            sub_logs: Default::default(),
            turn_from: None,
            usage_sent: None,
            compacting: false,
            compaction: Default::default(),
            todos: Vec::new(),
            tool_notes: HashMap::new(),
            origin_session: None,
        }
    }

    /// A backend like Antigravity: out of quota on `claude-opus-5-5`, where its first message ends
    /// the process; any other model answers.
    fn quota_backend(_: Kind, opts: Opts, events: Events) -> backend::Handle {
        backend::Handle::fake(move |rx| {
            for msg in rx {
                let backend::In::Cmd(Cmd::Send(msg)) = msg else { continue };
                let _ = events.send(Ev::TurnStart);
                if opts.model == "claude-opus-5-5" {
                    let _ = events.send(Ev::Exited("Antigravity stopped: error: Third-party quota reached.".into()));
                    return;
                }
                let _ = events.send(Ev::Notice(format!("got {}", msg.text)));
            }
        })
    }

    /// Feeds the backend's events to `s` until one matches, as the main loop does.
    fn pump(s: &mut Serve, rx: &std::sync::mpsc::Receiver<In>, until: impl Fn(&Ev) -> bool) -> Ev {
        loop {
            let In::Ev(generation, ev) = rx.recv_timeout(std::time::Duration::from_secs(5)).expect("the message was swallowed") else { continue };
            if generation != s.generation {
                continue;
            }
            let hit = until(&ev).then(|| ev.clone());
            s.on_event(ev);
            if let Some(ev) = hit {
                return ev;
            }
        }
    }

    fn out_of_quota(id: &str) -> (Serve, std::sync::mpsc::Receiver<In>) {
        let (tx, rx) = channel();
        let mut s = test_serve();
        (s.tx, s.starter, s.kind, s.model) = (tx, quota_backend, Kind::Agy, "claude-opus-5-5".into());
        (s.saved.id, s.saved.model) = (id.into(), "agy/claude-opus-5-5".into());
        s.start_backend(None);
        s.on_line(r#"{"type":"send","text":"Overhaul the browser"}"#);
        pump(&mut s, &rx, |ev| matches!(ev, Ev::Exited(_)));
        (s, rx)
    }

    #[test]
    fn a_message_after_a_quota_stop_and_model_switch_starts_a_turn() {
        let (mut s, rx) = out_of_quota("test-quota-switch");
        s.on_line(r#"{"type":"set_model","model":"agy/gemini-4-neon"}"#);
        s.on_line(r#"{"type":"send","text":"Continue"}"#);
        let Ev::Notice(got) = pump(&mut s, &rx, |ev| matches!(ev, Ev::Notice(_))) else { unreachable!() };
        // The dead process never named its conversation: the chat so far goes along.
        assert!(got.contains("Continue") && got.contains("Overhaul the browser"), "{got}");
    }

    #[test]
    fn a_message_to_a_backend_that_died_again_shows_why() {
        let (mut s, rx) = out_of_quota("test-quota-again");
        s.on_line(r#"{"type":"send","text":"Continue"}"#);
        let Ev::Exited(why) = pump(&mut s, &rx, |ev| matches!(ev, Ev::Exited(_))) else { unreachable!() };
        assert!(why.contains("quota"), "{why}");
        // Compacting restarts it too, rather than waiting forever on the dead one.
        s.on_line(r#"{"type":"set_model","model":"agy/gemini-4-neon"}"#);
        s.on_line(r#"{"type":"compact"}"#);
        assert!(!s.exited);
    }

    #[test]
    fn a_chat_without_a_backend_conversation_carries_its_transcript_over() {
        let mut s = test_serve();
        assert!(!lost_conversation(&s.saved, false), "nothing was said yet");
        s.user_message("Remember the blue door");
        assert!(lost_conversation(&s.saved, false));
        s.saved.backend_session = Some("b1".into());
        assert!(!lost_conversation(&s.saved, false));
        assert!(lost_conversation(&s.saved, true));
        s.saved.pending_handoff = Some(PendingHandoff::default());
        assert!(!lost_conversation(&s.saved, true));
    }

    #[test]
    fn pending_handoff_injects_digest_once_without_polluting_transcript() {
        let mut s = test_serve();
        s.user_message("Add context handoff");
        s.saved.transcript.push(Entry { role: "assistant".into(), text: "Planned the digest builder.".into(), ..Default::default() });
        s.saved.pending_handoff = Some(PendingHandoff {
            from_spec: "claude/fable".into(),
            from_actual: Some("claude-fable-5-2".into()),
            to_spec: "agy/gemini-4-neon".into(),
            marker_index: None,
        });

        let mut msg = UserMsg { text: "Implement it now".into(), images: Vec::new(), skill: None };
        assert!(s.apply_pending_handoff(&mut msg));
        assert!(msg.text.contains("<context_handoff from=\"claude/fable (claude-fable-5-2)\" to=\"agy/gemini-4-neon\""));
        assert!(msg.text.contains("Add context handoff"));
        assert!(msg.text.contains("Planned the digest builder."));
        assert!(msg.text.ends_with("\n\nImplement it now"));
        assert!(s.saved.pending_handoff.is_none());

        // Subsequent message must not re-inject the handoff block.
        let mut next = UserMsg { text: "Looks good".into(), images: Vec::new(), skill: None };
        assert!(!s.apply_pending_handoff(&mut next));
        assert_eq!(next.text, "Looks good");
    }

    #[test]
    fn effort_and_fast_mode_are_saved_with_the_chat() {
        let mut s = test_serve();
        s.saved.id = "test-per-chat-effort".into();
        s.kind = Kind::Codex;
        s.model = "gpt-6.1-sol".into();
        s.user_message("hello");
        s.on_line(r#"{"type":"set_effort","effort":"high"}"#);
        s.on_line(r#"{"type":"set_model","model":"codex/gpt-6.1-sol-fast"}"#);
        let saved = session::load(&s.saved.id).unwrap();
        assert_eq!((saved.model.as_str(), saved.effort.as_deref()), ("codex/gpt-6.1-sol-fast", Some("high")));

        s.on_line(r#"{"type":"set_effort","effort":"default"}"#);
        assert_eq!(session::load(&s.saved.id).unwrap().effort.as_deref(), Some("default"));
        assert_eq!(s.saved.effort_level(), None);
        let _ = std::fs::remove_file(super::config::dir().join("sessions").join(format!("{}.json", s.saved.id)));

        // A new chat in the same pane keeps them.
        s.on_line(r#"{"type":"set_effort","effort":"low"}"#);
        s.fresh_session();
        assert_eq!((s.saved.model.as_str(), s.saved.effort.as_deref()), ("codex/gpt-6.1-sol-fast", Some("low")));
        let _ = std::fs::remove_file(super::config::dir().join("sessions").join("test-per-chat-effort.json"));
    }

    #[test]
    fn mode_is_saved_with_the_chat_and_a_narrowing_is_not() {
        let mut s = test_serve();
        s.saved.id = "test-per-chat-mode".into();
        s.user_message("hello");
        let global = Config::load().mode;
        let kept = || session::load("test-per-chat-mode").unwrap().mode;

        s.on_line(r#"{"type":"set_mode","mode":"yolo"}"#);
        assert_eq!((s.mode, kept()), (Mode::Yolo, Some(Mode::Yolo)));
        assert_eq!(Config::load().mode, global, "only Settings changes the default");

        // An app narrowing a turn, twice over, then handing back what was there.
        s.on_line(r#"{"type":"set_mode","mode":"ask","persist":false}"#);
        s.on_line(r#"{"type":"set_mode","mode":"ask","persist":false}"#);
        s.save();
        assert_eq!((s.mode, kept()), (Mode::Ask, Some(Mode::Yolo)));
        s.on_line(r#"{"type":"set_mode","persist":false}"#);
        assert_eq!(s.mode, Mode::Yolo);
        // With rules, which last as long as the narrowing, whatever mode is picked meanwhile.
        let rules = json!({ "deny": ["Bash"], "ask": ["Read"] });
        s.on_line(&json!({ "type": "set_mode", "mode": "ask", "persist": false, "rules": rules }).to_string());
        assert_eq!(config::turn_rules(), Some(rules.clone()));
        s.on_line(r#"{"type":"set_mode","mode":"yolo"}"#);
        assert_eq!(config::turn_rules(), Some(rules));
        s.on_line(r#"{"type":"set_mode","persist":false}"#);
        assert_eq!(config::turn_rules(), None);
        // Nothing narrowed: ending it changes nothing.
        s.on_line(r#"{"type":"set_mode","mode":"plan"}"#);
        s.on_line(r#"{"type":"set_mode","persist":false}"#);
        assert_eq!(s.mode, Mode::Plan);

        // The backend leaving plan mode on its own is the chat's mode from then on.
        s.on_event(Ev::Mode(Mode::Ask));
        assert_eq!((s.mode, kept()), (Mode::Ask, Some(Mode::Ask)));

        // A new chat in the pane keeps what runs, not a turn's narrowing.
        s.on_line(r#"{"type":"set_mode","mode":"auto-edit"}"#);
        s.on_line(r#"{"type":"set_mode","mode":"ask","persist":false}"#);
        s.fresh_session();
        assert_eq!((s.mode, s.saved.mode), (Mode::Ask, Some(Mode::AutoEdit)));
        let _ = std::fs::remove_file(super::config::dir().join("sessions").join("test-per-chat-mode.json"));
    }

    #[test]
    fn a_restored_chats_mode_stays_within_its_own_and_the_launch_flag() {
        let mut s = test_serve();
        let chat = |mode| Saved { mode, ..Default::default() };

        // `--yolo` (a pane with auto-approve) doesn't widen a stricter chat.
        s.launch_mode = Some(Mode::Yolo);
        let mut saved = chat(Some(Mode::Plan));
        s.restore_mode(&mut saved, true);
        assert_eq!((s.mode, saved.mode), (Mode::Plan, Some(Mode::Plan)));

        // A stricter flag narrows the run; the chat keeps its own, a new one stays narrowed.
        s.launch_mode = Some(Mode::Ask);
        let mut saved = chat(Some(Mode::Yolo));
        s.restore_mode(&mut saved, true);
        assert_eq!((s.mode, saved.mode), (Mode::Ask, Some(Mode::Yolo)));
        s.saved = saved;
        s.fresh_session();
        assert_eq!(s.saved.mode, Some(Mode::Ask));

        // A chat from before modes were kept.
        s.launch_mode = None;
        let mut saved = chat(None);
        s.restore_mode(&mut saved, true);
        assert_eq!((s.mode, saved.mode), (Config::load().mode, Some(Config::load().mode)));

        // Resuming another chat doesn't lift a narrowing in force.
        s.on_line(r#"{"type":"set_mode","mode":"ask","persist":false}"#);
        let mut saved = chat(Some(Mode::Yolo));
        s.restore_mode(&mut saved, false);
        assert_eq!(s.mode, Mode::Ask);
        s.on_line(r#"{"type":"set_mode","persist":false}"#);
        assert_eq!(s.mode, Mode::Yolo);
    }

    #[test]
    fn tool_end_records_failure_note_for_handoff() {
        let mut s = test_serve();
        s.user_message("Run tests");
        s.on_event(Ev::ToolStart { id: "t1".into(), name: "Bash".into(), title: "cargo test".into(), input: json!({}) });
        s.on_event(Ev::ToolEnd { id: "t1".into(), ok: false, output: "error[E0308]: mismatched types\nmore details".into(), diff: None });
        s.saved.pending_handoff = Some(PendingHandoff {
            from_spec: "claude/fable".into(),
            from_actual: None,
            to_spec: "codex/gpt-6.1-sol".into(),
            marker_index: None,
        });
        let mut msg = UserMsg { text: "Fix the type error".into(), images: Vec::new(), skill: None };
        assert!(s.apply_pending_handoff(&mut msg));
        assert!(msg.text.contains("Bash cargo test (failed) — error[E0308]: mismatched types"));
    }

    #[test]
    fn user_messages_keep_the_time_their_turns_worked() {
        let mut s = test_serve();
        s.saved.id = "test-turn-times".into();
        // Stands in for time passing since the clock last started.
        let ago = |s: &mut Serve, secs: u64| s.turn_from = s.turn_from.map(|_| std::time::Instant::now() - std::time::Duration::from_secs(secs));
        let about = |ms: Option<u64>, secs: u64| ms.is_some_and(|ms| (secs * 1000..secs * 1000 + 500).contains(&ms));

        s.user_message("one");
        s.on_event(Ev::TurnStart);
        ago(&mut s, 5);
        s.user_message("steer");
        ago(&mut s, 2);
        s.on_event(Ev::TurnDone);
        // A follow-up turn adds what it worked, not the pause before it.
        s.on_event(Ev::TurnStart);
        ago(&mut s, 3);
        s.on_event(Ev::TurnDone);
        // Neither does compacting once it's over, which is in the transcript with its size and time.
        s.compact();
        s.on_event(Ev::TurnStart);
        ago(&mut s, 9);
        s.on_event(Ev::Compaction(Compaction::Started));
        s.on_event(Ev::Compaction(Compaction::Done(super::super::event::Compacted { before: Some(116_000), after: Some(14_000), ms: Some(9_000), ..Default::default() })));
        s.on_event(Ev::TurnDone);
        let e = s.saved.transcript.last().and_then(|e| e.compaction.as_ref()).expect("the compaction");
        assert_eq!((e.before, e.after, e.ms), (Some(116_000), Some(14_000), Some(9_000)));
        // A turn that never started counts nothing.
        s.user_message("never started");
        s.on_event(Ev::TurnDone);

        let ms: Vec<Option<u64>> = s.saved.transcript.iter().filter(|e| e.role == "user").map(|e| e.ms).collect();
        assert!(about(ms[0], 5) && about(ms[1], 5) && ms[2].is_none(), "{ms:?}");
        let _ = std::fs::remove_file(super::config::dir().join("sessions").join(format!("{}.json", s.saved.id)));
    }

    #[test]
    fn reused_item_id_across_turns_does_not_merge_into_earlier_turn() {
        let mut s = test_serve();
        s.saved.id = "test-reused-item-id-across-turns".into();

        // Turn 1
        s.user_message("Create a simulation of a black hole");
        s.on_event(Ev::TurnStart);
        s.on_event(Ev::TextDelta { id: "msg_0".into(), text: "Building ".into() });
        s.on_event(Ev::TextDelta { id: "msg_0".into(), text: "black hole sim.".into() });
        s.on_event(Ev::ToolStart { id: "fc_0".into(), name: "write".into(), title: "sim.html".into(), input: json!({}) });
        s.on_event(Ev::ToolEnd { id: "fc_0".into(), ok: true, output: "ok".into(), diff: None });
        s.on_event(Ev::Text { id: "msg_0".into(), text: "Building black hole sim.".into() });
        s.on_event(Ev::TurnDone);

        // Turn 2 reuses the exact same item ids as turn 1.
        s.user_message("Make it interactive");
        s.on_event(Ev::TurnStart);
        s.on_event(Ev::TextDelta { id: "msg_0".into(), text: "Adding mouse controls.".into() });
        s.on_event(Ev::ToolStart { id: "fc_0".into(), name: "edit".into(), title: "sim.html".into(), input: json!({}) });
        s.on_event(Ev::ToolEnd { id: "fc_0".into(), ok: true, output: "ok".into(), diff: None });
        s.on_event(Ev::Text { id: "msg_0".into(), text: "Adding mouse controls.".into() });
        s.on_event(Ev::TurnDone);

        let _ = std::fs::remove_file(super::config::dir().join("sessions").join(format!("{}.json", s.saved.id)));

        let actual: Vec<(&str, &str)> = s.saved.transcript.iter().map(|e| (e.role.as_str(), e.text.as_str())).collect();
        assert_eq!(
            actual,
            vec![
                ("user", "Create a simulation of a black hole"),
                ("assistant", "Building black hole sim."),
                ("tool", "write\tsim.html"),
                ("user", "Make it interactive"),
                ("assistant", "Adding mouse controls."),
                ("tool", "edit\tsim.html"),
            ]
        );
    }

    #[test]
    fn same_message_id_within_one_turn_coalesces_across_tool_calls() {
        let mut s = test_serve();
        s.saved.id = "test-in-turn-coalesce-across-tools".into();

        // Turn 1: text deltas with the same id before and after a tool call stay in one assistant entry.
        s.user_message("Inspect the file");
        s.on_event(Ev::TurnStart);
        s.on_event(Ev::TextDelta { id: "msg_42_0".into(), text: "Checking... ".into() });
        s.on_event(Ev::ToolStart { id: "call_1".into(), name: "read".into(), title: "a.rs".into(), input: json!({}) });
        s.on_event(Ev::ToolEnd { id: "call_1".into(), ok: true, output: "ok".into(), diff: None });
        s.on_event(Ev::TextDelta { id: "msg_42_0".into(), text: "Done.".into() });
        s.on_event(Ev::TurnDone);

        // Turn 2: fresh turn starts a new assistant entry after the second user message.
        s.user_message("Next step");
        s.on_event(Ev::TurnStart);
        s.on_event(Ev::TextDelta { id: "msg_43_0".into(), text: "Proceeding.".into() });
        s.on_event(Ev::TurnDone);

        let _ = std::fs::remove_file(super::config::dir().join("sessions").join(format!("{}.json", s.saved.id)));

        let actual: Vec<(&str, &str)> = s.saved.transcript.iter().map(|e| (e.role.as_str(), e.text.as_str())).collect();
        assert_eq!(
            actual,
            vec![
                ("user", "Inspect the file"),
                ("assistant", "Checking... Done."),
                ("tool", "read\ta.rs"),
                ("user", "Next step"),
                ("assistant", "Proceeding."),
            ]
        );
    }
}
