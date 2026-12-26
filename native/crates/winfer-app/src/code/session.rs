//! The running side of a winfer code chat pane: the `winfer code --serve` process behind a terminal
//! `Session`, its JSON lines turned into [`CodeState`] updates, and commands written back
//! (port of `features/code/transport.ts`, `typedInput.ts` and the pane's store lifecycle).

use super::protocol::*;
use super::state::{Attachment, CodeState, Item, now_ms};
use crate::model::{AppState, Pane};
use crate::status;
use crate::terminal::{self, CodeHooks, Events, Session, SpawnSettings};
use gpui_kit::{Context, Entity, EventEmitter};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// How long one go at a long backlog of lines may hold the UI thread.
const BACKLOG_SLICE: Duration = Duration::from_millis(8);
/// The break between two goes, so a frame gets drawn in between.
const BACKLOG_PAUSE: Duration = Duration::from_millis(4);

/// What the pump receives: bytes from the process, or text typed into the pane from outside.
enum Msg {
    Bytes(Vec<u8>),
    Input(String),
}

pub struct CodeModel {
    pub pane_id: String,
    pub state: CodeState,
    session: Arc<Session>,
    app: Entity<AppState>,
    /// What the process wrote and isn't applied yet: a long history (a remote chat's replay) is
    /// applied a slice per frame, so the window keeps drawing while it fills in.
    lines: LineBuffer,
    /// The process exited, shown once the lines before it are applied.
    exit_after: Option<String>,
    /// A task is applying `lines`.
    draining: bool,
    /// Commands written before the process was up.
    pending: Vec<String>,
    flushing: bool,
    /// The composer's text. The view mirrors it into its input whenever `draft_rev` moves.
    pub draft: String,
    pub draft_rev: u64,
    /// Which `CodeView` last edited `draft`, so that view keeps its cursor while peer views sync.
    pub draft_source: Option<gpui_kit::EntityId>,
    pub attachments: Vec<Attachment>,
    pub plan_sidebar: bool,
    screen_at: u64,
    /// Workspaces and models the user can @mention here (Home's chat); empty: `@` mentions files.
    /// Paired machines are offered in every chat (see `known_mentions`).
    pub mentions: Vec<super::mentions::Mention>,
    /// A note for the model with the next message, not shown (Home: its memory excerpt).
    pub context_note: Option<String>,
    /// The paired machine this chat runs on (a remote tile): attached files go there first.
    pub remote_peer: Option<String>,
    /// Files of the message being sent to `remote_peer`: (bytes sent, bytes in all).
    pub uploading: Option<(u64, u64)>,
}

/// Only what the user types into a chat makes machines; an agent has a tool for it.
const OS_ONLY_TYPED: &str = "/os install only works typed into the chat itself.";

/// Text typed into a winfer code pane from outside it (the agent bar's broadcast, send_to_pane,
/// the phone, Approve and Interrupt), read the way its terminal UI reads keys: text goes into the
/// composer, Enter sends what's there (or accepts a pending approval), Esc interrupts, and "y"
/// accepts a pending approval.
pub fn type_into(state: &mut CodeState, draft: &mut String, data: &str) {
    if data == "\x1b" {
        state.send(Cmd::Interrupt);
        return;
    }
    let approval = state.approvals.first().cloned();
    if let Some(a) = &approval {
        if a.questions.is_empty() && draft.is_empty() && (data == "y" || data == "\r") {
            state.send(Cmd::Approve { id: a.id.clone(), decision: Decision::Allow });
            return;
        }
    }
    // A bracketed paste is text, not keys: its line breaks stay in the composer instead of sending.
    if let Some(pasted) = data.strip_prefix("\x1b[200~") {
        let pasted = pasted.strip_suffix("\x1b[201~").unwrap_or(pasted);
        draft.push_str(&pasted.replace("\r\n", "\n").replace('\r', "\n"));
        return;
    }
    let clean = data.replace("\x1b[200~", "").replace("\x1b[201~", "");
    let parts: Vec<&str> = clean.split('\r').collect();
    for (i, part) in parts.iter().enumerate() {
        draft.push_str(part);
        if i == parts.len() - 1 {
            break;
        }
        if draft.trim().is_empty() {
            draft.clear();
            continue;
        }
        let text = std::mem::take(draft);
        match super::commands::run_command(&text, state) {
            Some(super::commands::Effect::InstallOs(_)) => state.notice(OS_ONLY_TYPED),
            Some(_) => {}
            None => state.submit(&text, &[], None),
        }
    }
}

impl CodeModel {
    #[cfg(test)]
    pub fn for_test(app: Entity<AppState>) -> Self {
        let (tx, _rx) = async_channel::unbounded();
        let session = Session::new("test-pane", tx);
        Self {
            pane_id: "test-pane".to_string(),
            state: CodeState::default(),
            session,
            app,
            lines: LineBuffer::default(),
            exit_after: None,
            draining: false,
            pending: Vec::new(),
            flushing: false,
            draft: String::new(),
            draft_rev: 0,
            draft_source: None,
            attachments: Vec::new(),
            plan_sidebar: false,
            screen_at: 0,
            mentions: Vec::new(),
            context_note: None,
            remote_peer: None,
            uploading: None,
        }
    }

    /// Bytes as if the process wrote them (the pump's way in).
    #[cfg(test)]
    pub fn feed_for_test(&mut self, bytes: Vec<u8>, cx: &mut Context<Self>) {
        self.on_messages(vec![Msg::Bytes(bytes)], cx);
    }

    /// Applies everything waiting in one go, the way a replay was applied before it came in slices.
    #[cfg(test)]
    pub fn apply_all_for_test(&mut self, cx: &mut Context<Self>) {
        while self.lines.has_line() {
            self.apply_slice(cx);
        }
    }

    /// Lines are waiting to be applied.
    #[cfg(test)]
    pub fn replaying(&mut self) -> bool {
        self.lines.has_line() || self.draining
    }

    pub fn new(pane: Pane, settings: SpawnSettings, session: Arc<Session>, events: Events, app: Entity<AppState>, cx: &mut Context<Self>) -> Self {
        let (tx, rx) = async_channel::unbounded::<Msg>();
        let (tap, input) = (tx.clone(), tx.clone());
        session.attach_code(CodeHooks {
            tap: Box::new(move |bytes| {
                let _ = tap.try_send(Msg::Bytes(bytes.to_vec()));
            }),
            input: Box::new(move |data| {
                let _ = input.try_send(Msg::Input(data.to_string()));
            }),
        });
        let pane_id = pane.id.clone();
        let plan_sidebar = false;
        let mut state = CodeState::default();
        state.surface = crate::voice::surface(&pane_id);
        let model = Self { pane_id: pane_id.clone(), state, session: session.clone(), app, lines: LineBuffer::default(), exit_after: None, draining: false, pending: Vec::new(), flushing: false, draft: String::new(), draft_rev: 0, draft_source: None, attachments: Vec::new(), plan_sidebar, screen_at: 0, mentions: Vec::new(), context_note: None, remote_peer: pane.remote.as_ref().map(|r| r.peer.clone()), uploading: None };
        cx.spawn(async move |this, cx| {
            while let Ok(first) = rx.recv().await {
                let mut batch = vec![first];
                while let Ok(next) = rx.try_recv() {
                    batch.push(next);
                }
                if this.update(cx, |m, cx| m.on_messages(batch, cx)).is_err() {
                    break;
                }
            }
        })
        .detach();
        #[cfg(debug_assertions)]
        if std::env::var_os("WINFER_NATIVE_CODE_DEMO").is_some() {
            let tx = tx.clone();
            let mode = demo_mode(&pane);
            let switch = demo_switch(&pane);
            if let Some(setup) = super::demo::setup(&mode).filter(|_| crate::voice::home_pane(&pane.id).is_none()) {
                let (app, id) = (model.app.clone(), pane.id.clone());
                // Once the model is built: the app may be mid-update here.
                cx.defer(move |cx| app.update(cx, |s, cx| { s.pane_setups.insert(id, setup); cx.notify(); }));
            }
            cx.spawn(async move |this, cx| {
                for (delay, step) in super::demo::script(&mode) {
                    cx.background_executor().timer(Duration::from_millis(delay)).await;
                    if let super::demo::Step::Gate(file) = &step {
                        while std::fs::remove_file(file).is_err() {
                            cx.background_executor().timer(Duration::from_millis(200)).await;
                        }
                        continue;
                    }
                    if let super::demo::Step::OpenSwarm(what) = &step {
                        use crate::code::state::{SwarmPick, SwarmView};
                        let what = *what;
                        let _ = this.update(cx, |m, cx| {
                            let pick = match what.split_once(':') {
                                Some(("post", seq)) => seq.parse().ok().map(SwarmPick::Post),
                                Some(("member", name)) => Some(SwarmPick::Member(name.to_string())),
                                _ => None,
                            };
                            m.state.swarm_view = Some(SwarmView { messages: what == "messages", pick });
                            cx.notify();
                        });
                        continue;
                    }
                    if let super::demo::Step::OpenTaskLog(id) = &step {
                        let id = (*id).to_string();
                        let _ = this.update(cx, |m, cx| {
                            m.state.open_task_log(&id);
                            cx.notify();
                        });
                        continue;
                    }
                    let _ = match step {
                        super::demo::Step::Type(text) => tx.try_send(Msg::Input(text.to_string())),
                        super::demo::Step::Gate(_) | super::demo::Step::OpenTaskLog(_) | super::demo::Step::OpenSwarm(_) => Ok(()),
                        super::demo::Step::Ev(v) => tx.try_send(Msg::Bytes(format!("{v}\n").into_bytes())),
                    };
                }
                if let Some(model) = switch {
                    let ev = serde_json::json!({ "type": "model", "model": model });
                    let _ = tx.try_send(Msg::Bytes(format!("{ev}\n").into_bytes()));
                }
            })
            .detach();
            return model;
        }
        let first = (!pane.attachments.is_empty()).then(|| (pane.prompt.clone().unwrap_or_default(), pane.attachments.clone()));
        let blocked = model.app.read(cx).pane_setups.get(&pane.id).is_some_and(|s| s.blocks_auto_spawn());
        if blocked {
            session.spawned.store(true, std::sync::atomic::Ordering::Release);
        } else {
            terminal::spawn(session, pane, settings, events);
        }
        let mut model = model;
        if let Some((text, attachments)) = first {
            // `flush` holds this until the process is up.
            model.attachments = attachments;
            model.submit(&text, None, cx);
        }
        model
    }

    /// Forgets the transcript, before the history is replayed from the start (a remote chat
    /// pane re-attaching to its machine).
    pub fn reset(&mut self, cx: &mut Context<Self>) {
        let surface = std::mem::take(&mut self.state).surface;
        self.state.surface = surface;
        self.lines = LineBuffer::default();
        self.exit_after = None;
        cx.notify();
    }

    /// The process exited (the app got `pty://exit` for this pane).
    pub fn on_exit(&mut self, code: u32, cx: &mut Context<Self>) {
        let text = format!("WinferCode exited (code {code})");
        // After the history still being applied, not in the middle of it.
        if self.lines.has_line() {
            self.exit_after = Some(text);
            return;
        }
        self.state.apply(Ev::Exited { text });
        self.flush(cx);
        cx.notify();
    }

    fn on_messages(&mut self, batch: Vec<Msg>, cx: &mut Context<Self>) {
        for msg in batch {
            match msg {
                Msg::Bytes(bytes) => self.lines.feed(&bytes),
                Msg::Input(data) => self.input(&data, cx),
            }
        }
        self.apply_backlog(cx);
    }

    /// Applies what fits in a frame's share of `lines` (all of a live chat's usual few) and, if
    /// lines are left, carries on with the rest after the window has drawn.
    fn apply_backlog(&mut self, cx: &mut Context<Self>) {
        self.apply_slice(cx);
        if !self.lines.has_line() || self.draining {
            return;
        }
        self.draining = true;
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(BACKLOG_PAUSE).await;
                let more = this.update(cx, |m, cx| {
                    if m.lines.has_line() {
                        m.apply_slice(cx);
                    }
                    m.draining = m.lines.has_line();
                    m.draining
                });
                if !more.unwrap_or(false) {
                    break;
                }
            }
        })
        .detach();
    }

    fn apply_slice(&mut self, cx: &mut Context<Self>) {
        let started = Instant::now();
        let mut applied = 0usize;
        while let Some(line) = self.lines.next_line() {
            if let Some(ev) = parse_line(&line) {
                self.on_event(ev, cx);
            }
            applied += 1;
            if applied % 32 == 0 && started.elapsed() >= BACKLOG_SLICE {
                break;
            }
        }
        if self.exit_after.is_some() && !self.lines.has_line() {
            let text = self.exit_after.take().unwrap_or_default();
            self.state.apply(Ev::Exited { text });
        }
        self.flush(cx);
        self.sync_screen();
        cx.notify();
    }

    fn on_event(&mut self, ev: Ev, cx: &mut Context<Self>) {
        let user = matches!(ev, Ev::User { .. });
        let items = self.state.items.len();
        let ended = matches!(ev, Ev::TurnDone { .. });
        let switched = match &ev {
            Ev::Account { label, from: Some(from), .. } => Some(CodeEvent::Switched { from: from.clone(), to: label.clone() }),
            _ => None,
        };
        self.state.apply(ev);
        if let Some(switched) = switched {
            cx.emit(switched);
        }
        if user {
            self.note_new_user_messages(items, cx);
        }
        if ended {
            cx.emit(CodeEvent::TurnDone);
        }
    }

    /// Each message the user sends (typed, the start prompt, or sent from elsewhere) becomes the
    /// pane's task.
    fn note_new_user_messages(&mut self, from: usize, cx: &mut Context<Self>) {
        let texts: Vec<String> = self.state.items.iter().skip(from).filter_map(|i| match i {
            Item::User { text, at, .. } if *at > 0 => Some(text.clone()),
            _ => None,
        }).collect();
        if let Some(text) = texts.last() {
            let id = self.pane_id.clone();
            status::set_task(&self.app, &id, text, cx);
            cx.emit(CodeEvent::Sent);
        }
    }

    /// Something the user sent hasn't reached the process yet.
    pub fn unsent(&self) -> bool {
        self.uploading.is_some() || !self.pending.is_empty() || !self.state.outbox.is_empty()
    }

    /// Writes the commands the state queued, holding them until the process is up.
    pub fn flush(&mut self, cx: &mut Context<Self>) {
        self.drain(cx);
        if !self.pending.is_empty() && !self.flushing {
            self.flushing = true;
            // One retry loop at a time; it ends once everything is written (or the process is gone).
            cx.spawn(async move |this, cx| {
                loop {
                    cx.background_executor().timer(Duration::from_millis(100)).await;
                    let more = this.update(cx, |m, cx| {
                        m.drain(cx);
                        let more = !m.pending.is_empty();
                        m.flushing = more;
                        more
                    });
                    if !more.unwrap_or(false) {
                        break;
                    }
                }
            })
            .detach();
        }
    }

    fn drain(&mut self, cx: &mut Context<Self>) {
        for cmd in std::mem::take(&mut self.state.outbox) {
            if let Cmd::Export(md) = &cmd {
                self.export(md.clone(), cx);
                continue;
            }
            self.pending.push(cmd.line());
        }
        while let Some(line) = self.pending.first() {
            if self.session.exited.load(std::sync::atomic::Ordering::Relaxed) {
                self.pending.clear();
                break;
            }
            if !self.session.write_process(line) {
                break;
            }
            self.pending.remove(0);
        }
    }

    pub fn send(&mut self, cmd: Cmd, cx: &mut Context<Self>) {
        self.state.send(cmd);
        self.flush(cx);
        cx.notify();
    }

    pub fn submit(&mut self, text: &str, skill: Option<&str>, cx: &mut Context<Self>) {
        let attachments = std::mem::take(&mut self.attachments);
        // Messages go in order: none overtakes one whose files are still on their way.
        if self.uploading.is_some() {
            self.state.notice("Still sending the last message's files; send this one when they're through.");
            return self.restore_unsent(text.to_string(), skill.map(str::to_string), attachments, cx);
        }
        // A chat on another machine can't read files here: they go there first.
        if let Some(peer) = self.remote_peer.clone()
            && attachments.iter().any(|a| a.path.is_some())
        {
            return self.upload_then_submit(peer, text.to_string(), skill.map(str::to_string), attachments, cx);
        }
        self.submit_with(text, skill, attachments, cx);
    }

    /// Sends the message's files to `peer` off the UI thread (the composer shows the progress),
    /// then the message naming the copies there. If that fails, the text and files go back into
    /// the composer.
    fn upload_then_submit(&mut self, peer: String, text: String, skill: Option<String>, attachments: Vec<Attachment>, cx: &mut Context<Self>) {
        self.uploading = Some((0, 0));
        cx.notify();
        let (tx, rx) = async_channel::unbounded::<(u64, u64)>();
        let files = attachments.clone();
        let upload = cx.background_executor().spawn(async move {
            winfer_core::connect_files::upload_attachments(&peer, files, move |sent, total| {
                let _ = tx.try_send((sent, total));
            })
            .await
        });
        cx.spawn(async move |this, cx| {
            while let Ok(progress) = rx.recv().await {
                if this.update(cx, |m, cx| { m.uploading = Some(progress); cx.notify(); }).is_err() {
                    return;
                }
            }
            let result = upload.await;
            let _ = this.update(cx, |m, cx| {
                m.uploading = None;
                match result {
                    Ok(uploaded) => m.submit_with(&text, skill.as_deref(), uploaded, cx),
                    Err(e) => {
                        m.state.error(format!("Couldn't attach files: {e}"));
                        m.restore_unsent(text, skill, attachments, cx);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Puts a message that didn't go back into the composer, before anything typed since.
    fn restore_unsent(&mut self, text: String, skill: Option<String>, attachments: Vec<Attachment>, cx: &mut Context<Self>) {
        let mut restored = attachments;
        restored.append(&mut self.attachments);
        self.attachments = restored;
        let text = match skill {
            Some(s) => format!("/{s} {text}").trim_end().to_string(),
            None => text,
        };
        if !text.trim().is_empty() {
            self.draft = if self.draft.trim().is_empty() { text } else { format!("{text}\n{}", self.draft) };
            self.draft_source = None;
            self.draft_rev += 1;
        }
        cx.notify();
    }

    /// Sends a message with attachments that came from elsewhere (a paired machine), leaving the
    /// composer's own attachments alone. Files are paths on this machine or inline data.
    pub fn submit_with_attachments(&mut self, text: &str, attachments: Vec<Attachment>, cx: &mut Context<Self>) {
        self.submit_with(text, None, attachments, cx);
    }

    /// What `@` can name here besides files: `mentions` and the paired machines. Not in a chat
    /// that runs on another machine: its agent's paired machines aren't this one's.
    pub fn known_mentions(&self) -> Vec<super::mentions::Mention> {
        let mut known = self.mentions.clone();
        if self.remote_peer.is_none() {
            let machines = super::mentions::machine_mentions(&paired_machines(), &known);
            known.extend(machines);
        }
        known
    }

    fn submit_with(&mut self, text: &str, skill: Option<&str>, attachments: Vec<Attachment>, cx: &mut Context<Self>) {
        let items = self.state.items.len();
        let mut note = super::mentions::note_for(text, &self.known_mentions());
        // Slash commands take no notes.
        if !text.trim_start().starts_with('/') && let Some(context) = self.context_note.take() {
            note = Some(match note {
                Some(n) => format!("{}\n\n{context}", n.trim_end()),
                None => context,
            });
        }
        if self.app.read(cx).pane(&self.pane_id).is_some_and(|p| p.outside) {
            note = teams_note(text, note);
        }
        self.state.submit_noted(text, note.as_deref(), &attachments, skill);
        self.note_new_user_messages(items, cx);
        self.flush(cx);
        cx.notify();
    }

    /// Someone else's words, with winfer's `note` for the model. Not what a message of the user's
    /// brings along: their @mentions, and what was kept for their next one.
    pub fn submit_from_others(&mut self, text: &str, note: &str, cx: &mut Context<Self>) {
        let items = self.state.items.len();
        self.state.submit_noted(text, Some(note), &[], None);
        self.note_new_user_messages(items, cx);
        self.flush(cx);
        cx.notify();
    }

    /// Keys typed into the pane from outside it, read like its terminal UI reads them (see `type_into`).
    fn input(&mut self, data: &str, cx: &mut Context<Self>) {
        let mut draft = std::mem::take(&mut self.draft);
        let before = draft.clone();
        let items = self.state.items.len();
        type_into(&mut self.state, &mut draft, data);
        self.note_new_user_messages(items, cx);
        if draft != before {
            self.draft_source = None;
            self.draft_rev += 1;
        }
        self.draft = draft;
    }

    /// A message from outside the chat (send_to_pane, broadcast): sent as a message (steering a
    /// running turn) or run as a slash command, leaving the user's draft alone; with `submit`
    /// false, added to the composer instead. Whether it went anywhere.
    pub fn send_text(&mut self, text: &str, submit: bool, cx: &mut Context<Self>) -> bool {
        let text = text.trim();
        if text.is_empty() {
            return false;
        }
        if !submit {
            if !self.draft.is_empty() && !self.draft.ends_with(char::is_whitespace) {
                self.draft.push(' ');
            }
            self.draft.push_str(text);
            self.draft_source = None;
            self.draft_rev += 1;
            cx.notify();
            return true;
        }
        if let Some(effect) = super::commands::run_command(text, &mut self.state) {
            if let super::commands::Effect::InstallOs(_) = effect {
                self.state.notice(OS_ONLY_TYPED);
            }
            self.flush(cx);
            cx.notify();
            return true;
        }
        let items = self.state.items.len();
        self.submit(text, None, cx);
        self.state.items.len() > items
    }

    /// Updates the shared draft from a specific `CodeView` so any sibling `CodeView` mounted on
    /// the same `CodeModel` mirrors it while the editing view keeps its cursor intact.
    pub fn set_draft_from(&mut self, text: String, source: Option<gpui_kit::EntityId>, cx: &mut Context<Self>) {
        if self.draft == text {
            return;
        }
        self.draft = text;
        self.draft_source = source;
        self.draft_rev += 1;
        cx.notify();
    }

    /// Runs the composer's text: a slash command, or a message (a known skill's `/name` is sent
    /// as that skill).
    pub fn run(&mut self, text: &str, cx: &mut Context<Self>) -> Option<super::commands::Effect> {
        let skill = super::commands::skill_call(text, &self.state.skills);
        if let Some((name, args)) = skill {
            self.submit(&args, Some(&name), cx);
            return None;
        }
        match super::commands::run_command(text, &mut self.state) {
            Some(effect) => {
                if let super::commands::Effect::InstallOs(machine) = &effect {
                    cx.emit(CodeEvent::InstallOs(machine.clone()));
                }
                self.flush(cx);
                cx.notify();
                Some(effect)
            }
            None => {
                self.submit(text, None, cx);
                None
            }
        }
    }

    /// A line of winfer's own in the chat.
    pub fn notice(&mut self, text: impl Into<String>, cx: &mut Context<Self>) {
        self.state.notice(text.into());
        cx.notify();
    }

    fn export(&mut self, markdown: String, cx: &mut Context<Self>) {
        let dir = self.state.cwd.clone().unwrap_or_default();
        let name = format!("winfer-session-{}.md", chrono_stamp());
        let path = std::path::Path::new(&dir).join(&name);
        match std::fs::write(&path, markdown) {
            Ok(()) => self.state.notice(format!("Saved {}", path.display())),
            Err(e) => self.state.notice(format!("Couldn't save the export: {e}")),
        }
        cx.notify();
    }

    /// The transcript as text on the terminal screen, so read_pane, summaries and the phone's
    /// mirror see the chat (at most a few times a second).
    fn sync_screen(&mut self) {
        let now = now_ms();
        if now.saturating_sub(self.screen_at) < 250 {
            return;
        }
        self.screen_at = now;
        self.session.set_screen_text(&screen_text(&self.state));
    }
}

/// The last part of the transcript as plain text.
pub fn screen_text(state: &CodeState) -> String {
    let mut out = String::new();
    for item in state.items.iter().rev().take(40).collect::<Vec<_>>().into_iter().rev() {
        match item {
            Item::User { text, .. } => out.push_str(&format!("> {text}\n")),
            Item::Text { text, .. } => out.push_str(&format!("{text}\n")),
            Item::Reasoning { .. } => {}
            Item::Tool { name, title, input, ok, .. } => out.push_str(&format!("{} {name} {}\n", match ok { Some(true) => "✓", Some(false) => "✗", None => "…" }, super::tool_summary::display_title(name, input, title))),
            Item::Notice { text, .. } => out.push_str(&format!("· {text}\n")),
            Item::Compaction { c, .. } => out.push_str(&format!("· {}\n", c.text())),
            Item::Handoff { from_model, from_actual, to_model, .. } => {
                let from = super::names::model_name(from_model, from_actual.as_deref());
                let to = super::names::model_name(to_model, None);
                out.push_str(&format!("⇄ Context handoff: {from} → {to}\n"));
            }
        }
    }
    for a in &state.approvals {
        out.push_str(&format!("Approve {}? {}\n", a.tool, a.title));
    }
    if state.busy {
        out.push_str("(working…)\n");
    }
    out
}

/// The machines paired with this one; none while Connect is off (its tools aren't offered then).
fn paired_machines() -> Vec<super::mentions::MachinePeer> {
    let Some(connect) = crate::connect::get() else { return Vec::new() };
    let peers = connect.peers();
    if peers.is_empty() || !connect.status().enabled {
        return Vec::new();
    }
    peers.into_iter().map(|p| super::mentions::MachinePeer { server: p.kind == winfer_connect::pairing::Kind::Server, up: connect.is_up(&p.peer_id), name: p.name }).collect()
}

/// In a thread a Teams message started: `note`, and what the user's own words can ask for there.
fn teams_note(text: &str, note: Option<String>) -> Option<String> {
    use winfer_core::teams::desk;
    if desk::is_agent_prompt(text) {
        // Nobody's @mentions in it are the user's.
        return Some(desk::DRAFT_NOTE.to_string());
    }
    if text.trim_start().starts_with('/') {
        return note;
    }
    Some(note.map_or_else(|| desk::OWN_WORDS.to_string(), |n| format!("{}\n\n{}", n.trim_end(), desk::OWN_WORDS)))
}

fn chrono_stamp() -> String {
    let secs = now_ms() / 1000;
    format!("{secs}")
}

pub enum CodeEvent {
    /// `/os install …` was typed here.
    InstallOs(winfer_core::winfer_os::Machine),
    TurnDone,
    /// The session left an account that ran out of usage for another (their labels).
    Switched { from: String, to: String },
    /// A message of the user's went into the chat (typed, sent from outside, from a phone).
    Sent,
}

impl EventEmitter<CodeEvent> for CodeModel {}

#[cfg(test)]
/// A chat's history as its process wrote it, the way a remote tile gets it replayed: turns of
/// streamed text and tool calls, about `turns` × 30 KiB.
pub fn replayed_history(turns: usize) -> Vec<u8> {
    let mut out = String::new();
    let mut line = |v: serde_json::Value| {
        out.push_str(&v.to_string());
        out.push('\n');
    };
    for t in 0..turns {
        line(serde_json::json!({"type": "user", "text": format!("question {t}")}));
        line(serde_json::json!({"type": "turn_start"}));
        for d in 0..300 {
            line(serde_json::json!({"type": "text_delta", "id": format!("a{t}"), "text": format!("word {d} of answer {t}, ")}));
        }
        line(serde_json::json!({"type": "tool_start", "id": format!("x{t}"), "name": "Bash", "title": format!("run {t}"), "input": {"command": "ls"}}));
        for c in 0..50 {
            line(serde_json::json!({"type": "tool_output", "id": format!("x{t}"), "chunk": format!("{c:>4} {}\n", "output ".repeat(25))}));
        }
        line(serde_json::json!({"type": "tool_end", "id": format!("x{t}"), "ok": true, "output": "done"}));
        line(serde_json::json!({"type": "text", "id": format!("b{t}"), "text": format!("Answer {t} is done.")}));
        line(serde_json::json!({"type": "turn_done", "ms": 1000}));
    }
    out.into_bytes()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What a transcript shows, without the clock times it was applied at.
    fn shown(state: &CodeState) -> String {
        let mut out = format!("{} items, exited {:?}\n", state.items.len(), state.exited);
        for item in &state.items {
            match item {
                Item::User { text, .. } => out.push_str(&format!("user {text}\n")),
                Item::Text { text, .. } => out.push_str(&format!("text {text}\n")),
                Item::Tool { name, output, ok, .. } => out.push_str(&format!("tool {name} {ok:?} {}\n", output.len())),
                other => out.push_str(&format!("{other:?}\n").chars().filter(|c| !c.is_ascii_digit()).collect::<String>()),
            }
        }
        out
    }

    /// The same bytes applied all at once, the way the chat did before.
    fn applied_at_once(bytes: &[u8], exit: Option<u32>) -> String {
        let mut state = CodeState::default();
        for line in LineBuffer::default().push(bytes) {
            if let Some(ev) = parse_line(&line) {
                state.apply(ev);
            }
        }
        if let Some(code) = exit {
            state.apply(Ev::Exited { text: format!("WinferCode exited (code {code})") });
        }
        shown(&state)
    }

    /// Lets the replay go on until it's done; returns how many more slices it took and the
    /// longest one (wall time, with the test's own overhead).
    fn drain(cx: &mut gpui_kit::TestAppContext, model: &Entity<CodeModel>) -> (usize, Duration) {
        let (mut slices, mut longest) = (0, Duration::ZERO);
        while model.update(cx, |m, _| m.lines.has_line()) {
            let started = Instant::now();
            cx.executor().advance_clock(BACKLOG_PAUSE);
            cx.run_until_parked();
            longest = longest.max(started.elapsed());
            slices += 1;
            assert!(slices < 100_000, "the replay never ends");
        }
        // The task's last wake-up finds nothing left and ends.
        cx.executor().advance_clock(BACKLOG_PAUSE);
        cx.run_until_parked();
        assert!(model.read_with(cx, |m, _| !m.draining), "the drain task stopped");
        (slices, longest)
    }

    fn test_model(cx: &mut gpui_kit::TestAppContext) -> Entity<CodeModel> {
        use gpui_kit::AppContext;
        let app = cx.new(|_| crate::model::AppState::new());
        cx.new(|_| CodeModel::for_test(app.clone()))
    }

    #[gpui_kit::test]
    fn a_long_replay_fills_in_a_slice_at_a_time_and_ends_as_if_applied_at_once(cx: &mut gpui_kit::TestAppContext) {
        let history = replayed_history(120);
        assert!(history.len() > 3 << 20, "{} bytes", history.len());
        let model = test_model(cx);
        let started = Instant::now();
        model.update(cx, |m, cx| m.on_messages(vec![Msg::Bytes(history.clone())], cx));
        let first = started.elapsed();
        let (items, left) = model.update(cx, |m, _| (m.state.items.len(), m.lines.rest().len()));
        assert!(items > 0 && left > 0, "some shown at once, the rest later: {items} shown, {left} bytes left");
        let (slices, longest) = drain(cx, &model);
        assert!(slices > 2, "{slices} slices");
        // Generous for unoptimized test builds; the slice itself is 8 ms.
        assert!(first < Duration::from_millis(150) && longest < Duration::from_millis(150), "first {first:?}, longest {longest:?}");
        assert_eq!(model.read_with(cx, |m, _| shown(&m.state)), applied_at_once(&history, None));
        println!("{} KiB replayed: first slice {first:?}, then {slices} slices, longest {longest:?}", history.len() >> 10);
    }

    #[gpui_kit::test]
    fn a_replay_in_parts_cut_anywhere_ends_the_same(cx: &mut gpui_kit::TestAppContext) {
        // The host's parts end on lines, but the reader takes any cut, inside a line or a character.
        let history = replayed_history(40);
        let model = test_model(cx);
        for (i, part) in history.chunks(256 << 10).enumerate() {
            let cut = part.len() / 2 + i % 3;
            let (a, b) = part.split_at(cut.min(part.len()));
            model.update(cx, |m, cx| m.on_messages(vec![Msg::Bytes(a.to_vec()), Msg::Bytes(b.to_vec())], cx));
            cx.executor().advance_clock(BACKLOG_PAUSE);
            cx.run_until_parked();
        }
        drain(cx, &model);
        assert_eq!(model.read_with(cx, |m, _| shown(&m.state)), applied_at_once(&history, None));
    }

    #[gpui_kit::test]
    fn only_the_user_installs_winfer_os(cx: &mut gpui_kit::TestAppContext) {
        let model = test_model(cx);
        let asked = std::rc::Rc::new(std::cell::Cell::new(0));
        let count = asked.clone();
        let _heard = cx.update(|cx| {
            cx.subscribe(&model, move |_, event: &CodeEvent, _| {
                if let CodeEvent::InstallOs(_) = event {
                    count.set(count.get() + 1);
                }
            })
        });
        // From another agent's pane: not sent on to the model either.
        assert!(model.update(cx, |m, cx| m.send_text("/os install root@10.0.0.5", true, cx)));
        cx.run_until_parked();
        assert_eq!(asked.get(), 0);
        model.update(cx, |m, cx| m.run("/os install root@10.0.0.5", cx));
        cx.run_until_parked();
        // Windows can't run the installer: the command only says so.
        assert_eq!(asked.get(), if cfg!(windows) { 0 } else { 1 });
    }

    #[gpui_kit::test]
    fn a_live_chats_lines_are_applied_at_once(cx: &mut gpui_kit::TestAppContext) {
        let model = test_model(cx);
        let line = |v: serde_json::Value| Msg::Bytes(format!("{v}\n").into_bytes());
        model.update(cx, |m, cx| {
            m.on_messages(vec![line(serde_json::json!({"type": "user", "text": "hi"})), line(serde_json::json!({"type": "turn_start"})), line(serde_json::json!({"type": "text_delta", "id": "a", "text": "hello"}))], cx);
            assert!(!m.lines.has_line() && !m.draining);
            assert!(matches!(m.state.items.last(), Some(Item::Text { text, .. }) if text == "hello"));
        });
    }

    #[gpui_kit::test]
    fn what_comes_during_a_replay_goes_after_it(cx: &mut gpui_kit::TestAppContext) {
        let history = replayed_history(60);
        let model = test_model(cx);
        let live = serde_json::json!({"type": "user", "text": "sent while it loaded"}).to_string() + "\n";
        model.update(cx, |m, cx| {
            m.on_messages(vec![Msg::Bytes(history.clone())], cx);
            assert!(m.lines.has_line());
            m.on_messages(vec![Msg::Bytes(live.clone().into_bytes())], cx);
            assert!(!m.state.items.iter().any(|i| matches!(i, Item::User { text, .. } if text == "sent while it loaded")), "not ahead of the history");
            m.on_exit(0, cx);
            assert!(m.state.exited.is_none(), "the exit waits for the history");
        });
        drain(cx, &model);
        let mut all = history.clone();
        all.extend_from_slice(live.as_bytes());
        assert_eq!(model.read_with(cx, |m, _| shown(&m.state)), applied_at_once(&all, Some(0)));
    }

    #[gpui_kit::test]
    fn an_exit_with_nothing_to_replay_shows_at_once(cx: &mut gpui_kit::TestAppContext) {
        let model = test_model(cx);
        model.update(cx, |m, cx| {
            m.on_exit(3, cx);
            assert_eq!(m.state.exited.as_deref(), Some("WinferCode exited (code 3)"));
        });
    }

    #[gpui_kit::test]
    fn a_new_snapshot_drops_the_rest_of_the_old_replay(cx: &mut gpui_kit::TestAppContext) {
        let (old, new) = (replayed_history(60), replayed_history(7));
        let model = test_model(cx);
        model.update(cx, |m, cx| m.on_messages(vec![Msg::Bytes(old)], cx));
        // A slice or two in, the link drops and comes back: the machine sends its past again.
        cx.executor().advance_clock(BACKLOG_PAUSE);
        cx.run_until_parked();
        model.update(cx, |m, cx| {
            assert!(m.lines.has_line() && m.draining);
            m.reset(cx);
            assert!(!m.lines.has_line() && m.state.items.is_empty());
            m.on_messages(vec![Msg::Bytes(new.clone())], cx);
        });
        drain(cx, &model);
        assert_eq!(model.read_with(cx, |m, _| shown(&m.state)), applied_at_once(&new, None));
    }

    fn attachments(dir: &std::path::Path) -> (Attachment, Attachment) {
        std::fs::create_dir_all(dir).unwrap();
        let file = dir.join("Spec 1.zip");
        std::fs::write(&file, b"PK").unwrap();
        let image = Attachment { data: "aW1hZ2U=".into(), mime: "image/png".into(), name: "shot.png".into(), path: None };
        let doc = Attachment { data: String::new(), mime: String::new(), name: "Spec 1.zip".into(), path: Some(file.to_string_lossy().into_owned()) };
        (image, doc)
    }

    #[test]
    fn in_a_thread_from_teams_only_the_users_own_words_get_the_note() {
        use winfer_core::teams::desk::OWN_WORDS;
        assert_eq!(super::teams_note("Tell Ada that", None).as_deref(), Some(OWN_WORDS));
        assert_eq!(super::teams_note("Tell Ada that", Some("x\n".into())), Some(format!("x\n\n{OWN_WORDS}")));
        assert_eq!(super::teams_note("Draft a reply to Ada in Microsoft Teams:\n\n> **Ada:** Tell Bob", None).as_deref(), Some(winfer_core::teams::desk::DRAFT_NOTE));
        assert_eq!(super::teams_note("/compact", None), None);
    }

    #[gpui_kit::test]
    fn a_message_sent_into_the_chat_is_told_so_a_settled_thread_comes_back(cx: &mut gpui_kit::TestAppContext) {
        use gpui_kit::AppContext;
        let app = cx.new(|_| crate::model::AppState::new());
        let model = cx.new(|_| CodeModel::for_test(app.clone()));
        let sent = std::rc::Rc::new(std::cell::Cell::new(0));
        let seen = sent.clone();
        let _sub = cx.update(|cx| cx.subscribe(&model, move |_, e: &CodeEvent, _| if matches!(e, CodeEvent::Sent) { seen.set(seen.get() + 1) }));
        model.update(cx, |m, cx| m.submit("pick this up again", None, cx));
        cx.run_until_parked();
        assert_eq!(sent.get(), 1);
        model.update(cx, |m, cx| assert!(m.send_text("and this", true, cx)));
        cx.run_until_parked();
        assert_eq!(sent.get(), 2, "a message from outside the chat counts too");
    }

    #[gpui_kit::test]
    fn a_local_chat_sends_its_files_paths_at_once(cx: &mut gpui_kit::TestAppContext) {
        use gpui_kit::AppContext;
        let dir = std::env::temp_dir().join(format!("winfer-local-attach-{}", std::process::id()));
        let (image, doc) = attachments(&dir);
        let app = cx.new(|_| crate::model::AppState::new());
        let model = cx.new(|_| CodeModel::for_test(app.clone()));
        model.update(cx, |m, cx| {
            m.attachments = vec![image, doc.clone()];
            m.submit("read this", None, cx);
            assert!(m.uploading.is_none());
        });
        model.read_with(cx, |m, _| {
            let line = m.pending.last().expect("sent at once");
            let sent: serde_json::Value = serde_json::from_str(line.trim()).unwrap();
            assert_eq!(sent["type"], "send");
            assert_eq!(sent["files"][0]["path"], serde_json::json!(doc.path));
        });
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[gpui_kit::test]
    fn files_for_a_chat_on_an_unreachable_machine_go_back_into_the_composer(cx: &mut gpui_kit::TestAppContext) {
        use gpui_kit::AppContext;
        let dir = std::env::temp_dir().join(format!("winfer-remote-attach-{}", std::process::id()));
        let (image, doc) = attachments(&dir);
        let app = cx.new(|_| crate::model::AppState::new());
        let model = cx.new(|_| {
            let mut m = CodeModel::for_test(app.clone());
            m.remote_peer = Some("peer-offline".into());
            m
        });
        model.update(cx, |m, cx| {
            m.attachments = vec![image.clone(), doc.clone()];
            m.submit("read this", None, cx);
            // Uploading: nothing sent yet, the composer is free.
            assert!(m.uploading.is_some());
            assert!(m.attachments.is_empty());
            assert!(m.state.outbox.is_empty() && m.pending.is_empty());
            // A message typed meanwhile waits its turn instead of overtaking.
            m.submit("and this", None, cx);
            assert!(m.state.outbox.is_empty() && m.pending.is_empty());
        });
        cx.run_until_parked();
        model.read_with(cx, |m, _| {
            assert!(m.uploading.is_none());
            assert!(m.state.outbox.is_empty() && m.pending.is_empty(), "nothing goes without its files");
            assert_eq!(m.attachments, vec![image, doc]);
            assert_eq!(m.draft, "read this\nand this");
            let errors: Vec<&str> = m.state.items.iter().filter_map(|i| match i {
                Item::Notice { text, error: true, .. } => Some(text.as_str()),
                _ => None,
            }).collect();
            assert_eq!(errors, vec!["Couldn't attach files: That machine is offline."]);
        });
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn typed_text_lands_in_the_composer_and_enter_sends_it() {
        let mut s = CodeState::default();
        let mut draft = String::new();
        type_into(&mut s, &mut draft, "fix the bug");
        assert_eq!(draft, "fix the bug");
        assert!(s.outbox.is_empty());
        type_into(&mut s, &mut draft, "\r");
        assert!(draft.is_empty());
        assert_eq!(s.outbox[0].json()["text"], "fix the bug");
    }

    #[test]
    fn a_pasted_block_goes_into_the_composer_whole() {
        let mut s = CodeState::default();
        let mut draft = String::new();
        type_into(&mut s, &mut draft, "\x1b[200~one\rtwo\r\x1b[201~");
        assert!(s.outbox.is_empty());
        assert_eq!(draft, "one\ntwo\n");
        type_into(&mut s, &mut draft, "\r");
        assert_eq!(s.outbox.len(), 1);
        assert_eq!(s.outbox[0].json()["text"], "one\ntwo");
    }

    #[test]
    fn escape_interrupts_and_y_or_enter_approve() {
        let mut s = CodeState::default();
        let mut draft = String::new();
        type_into(&mut s, &mut draft, "\x1b");
        assert_eq!(s.outbox[0].json()["type"], "interrupt");
        s.apply(Ev::Approval(Approval { id: "a1".into(), tool: "Bash".into(), ..Default::default() }));
        type_into(&mut s, &mut draft, "y");
        assert_eq!(s.outbox.last().unwrap().json()["decision"], "allow");
        assert!(s.approvals.is_empty());
        s.apply(Ev::Approval(Approval { id: "a2".into(), ..Default::default() }));
        type_into(&mut s, &mut draft, "\r");
        assert_eq!(s.outbox.last().unwrap().json()["id"], "a2");
    }

    #[test]
    fn typed_slash_commands_run() {
        let mut s = CodeState::default();
        let mut draft = String::new();
        type_into(&mut s, &mut draft, "/mode autopilot\r");
        assert_eq!(s.mode, Mode::Autopilot);
    }

    #[test]
    fn the_screen_shows_the_chat() {
        let mut s = CodeState::default();
        s.submit("hi", &[], None);
        s.apply(Ev::Text { id: "a".into(), text: "hello".into() });
        s.apply(Ev::Handoff { from_model: "claude/fable".into(), from_actual: Some("claude-fable-5-2".into()), to_model: "agy/gemini-4-neon".into(), replace: false });
        let t = screen_text(&s);
        assert!(t.contains("> hi") && t.contains("hello") && t.contains("Context handoff: Fable 5.2 → Gemini 4 Neon"));
    }
}

/// The demo script a chat plays: `WINFER_NATIVE_CODE_DEMO`, or with `home` one per kind of Home chat.
#[cfg(debug_assertions)]
/// `WINFER_NATIVE_DEMO_MODELS="title=spec,…"`: the demo chat of the pane so titled then switches to
/// that model, as a handoff or the picker would.
#[cfg(debug_assertions)]
fn demo_switch(pane: &Pane) -> Option<String> {
    let list = std::env::var("WINFER_NATIVE_DEMO_MODELS").ok()?;
    let title = pane.custom_title.as_deref()?;
    list.split(',').filter_map(|p| p.split_once('=')).find(|(t, _)| *t == title).map(|(_, m)| m.to_string())
}

fn demo_mode(pane: &Pane) -> String {
    let mode = std::env::var("WINFER_NATIVE_CODE_DEMO").unwrap_or_default();
    if mode != "home" {
        return mode;
    }
    match crate::voice::home_pane(&pane.id) {
        Some(crate::voice::HomePane::Conductor) => "home-conductor",
        Some(crate::voice::HomePane::Task(_)) => "home-orch",
        None if matches!(pane.custom_title.as_deref(), Some("backend")) => "home-ask",
        None => "home-work",
    }
    .into()
}
