//! Settled threads stand by: their agents' processes end and start again, on the same session,
//! when the thread is moved out of settled or someone writes to it. This decides which threads
//! may ([`decide`]) and whose conversation is safely on disk ([`resumable`]), and reads a past
//! conversation back for a thread opened without a process ([`history`]). Ending and starting
//! the process is `terminal::stand_by` and `terminal::wake`.

use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

use parking_lot::Mutex;
use serde_json::{Value, json};
use winfer_backend::harness::backend::{self as agents, Kind};
use winfer_backend::harness::{handoff, session, subagents, tui};

use crate::model::{AgentProvider, Pane};

/// Shown where a chat or terminal stopped.
pub const NOTE: &str = "Settled: the agent is standing by. Write to it and it picks up where it left off.";

/// What deciding needs to know about one agent pane of a thread (shells and other machines'
/// panes are left out: they stay as they are).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PaneFacts {
    pub id: String,
    /// Its process is up.
    pub running: bool,
    /// It stands by already.
    pub standby: bool,
    /// It is starting, works, asks something, waits for a limit, has unsent text, or has a
    /// sub-agent, background task or watcher running.
    pub busy: bool,
    /// Its conversation continues after a restart.
    pub resumable: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Action {
    Nothing,
    /// End these panes' processes.
    StandBy(Vec<String>),
    /// Start these panes' processes again.
    Wake(Vec<String>),
}

/// What to do with a thread's agents. A settled thread stands by as a whole or not at all: one
/// agent that is busy, or whose conversation would be lost, keeps all of them running.
pub fn decide(settled: bool, panes: &[PaneFacts]) -> Action {
    let ids = |f: &dyn Fn(&PaneFacts) -> bool| panes.iter().filter(|p| f(p)).map(|p| p.id.clone()).collect::<Vec<_>>();
    if !settled {
        let asleep = ids(&|p| p.standby);
        return if asleep.is_empty() { Action::Nothing } else { Action::Wake(asleep) };
    }
    let up = |p: &PaneFacts| p.running && !p.standby;
    if panes.iter().any(|p| p.busy || (up(p) && !p.resumable)) {
        return Action::Nothing;
    }
    let running = ids(&up);
    if running.is_empty() { Action::Nothing } else { Action::StandBy(running) }
}

/// Whether `pane`'s agent takes up this very conversation again after a restart: the agent can
/// resume a session by id, and (where winfer knows where it is kept) that session is on disk.
/// Reads files.
pub fn resumable(pane: &Pane, providers: &[AgentProvider]) -> bool {
    let by_id = providers.iter().any(|p| p.id == pane.provider && !p.resume_session_args.is_empty());
    let Some(id) = pane.session_id.as_deref().filter(|id| by_id && !id.is_empty()) else { return false };
    match pane.provider.as_str() {
        "winfer" => session::load(id).is_some_and(|s| chat_continues(&s)),
        "claude" | "codex" => transcript_of(pane).is_some(),
        _ => true,
    }
}

/// Whether the model behind a saved WinferCode chat still has the conversation. Without its own
/// session it would only get a digest of the chat.
fn chat_continues(saved: &session::Saved) -> bool {
    if !handoff::has_context(&saved.transcript) {
        return false;
    }
    let Some(backend) = saved.backend_session.as_deref() else { return saved.pending_handoff.is_some() };
    let (kind, _) = agents::parse_spec(&saved.model);
    match kind {
        Kind::Claude | Kind::Codex | Kind::ChatGpt | Kind::Local => tui::app::session_log(kind, backend, &saved.cwd).is_some_and(|p| std::path::Path::new(&p).is_file()),
        _ => true,
    }
}

/// Where a terminal agent keeps the conversation, as `mobile_thread` takes it.
fn transcript_of(pane: &Pane) -> Option<String> {
    let id = pane.session_id.as_deref().filter(|id| !id.is_empty())?;
    match pane.provider.as_str() {
        "claude" => tui::app::session_log(Kind::Claude, id, &pane.cwd),
        "codex" => tui::app::session_log(Kind::Codex, id, &pane.cwd),
        "opencode" => Some(id.to_string()),
        _ => None,
    }
}

/// A standing-by pane's past conversation as its process would have put it out: a chat's events
/// (`chat`) or a terminal's text, with the [`NOTE`]. Reads files; blocks.
pub fn history(pane: &Pane, chat: bool) -> Vec<u8> {
    if chat {
        let saved = pane.session_id.as_deref().and_then(session::find);
        return chat_history(pane, saved).into_bytes();
    }
    let messages = transcript_of(pane)
        .and_then(|source| tauri::async_runtime::block_on(winfer_backend::mobile::mobile_thread(pane.provider.clone(), source, Some(200))))
        .and_then(|m| serde_json::to_value(m).ok());
    terminal_history(messages.as_ref().and_then(Value::as_array).map_or(&[], Vec::as_slice)).into_bytes()
}

fn chat_history(pane: &Pane, saved: Option<session::Saved>) -> String {
    let mut lines = Vec::new();
    let mode = saved.as_ref().and_then(|s| serde_json::to_value(s.mode).ok()).filter(|m| !m.is_null()).unwrap_or_else(|| json!(pane.mode.as_deref().unwrap_or("ask")));
    let model = saved.as_ref().map(|s| s.model.clone()).or_else(|| pane.model.clone()).unwrap_or_default();
    if let Some(saved) = &saved {
        let mut subs = saved.subagents.clone();
        subagents::settle(&mut subs);
        // The same event winfer code starts a resumed chat with.
        let entries: Vec<Value> = saved
            .transcript
            .iter()
            .map(|e| json!({ "role": e.role, "text": e.text, "state": e.state, "from_model": e.from_model, "from_actual": e.from_actual, "to_model": e.to_model, "ms": e.ms }))
            .collect();
        lines.push(json!({ "type": "restore", "quiet": true, "transcript": entries, "subagents": subs }));
        if let Some(u) = saved.usage.as_ref().and_then(|_| serde_json::to_value(saved.restored_usage()).ok()).and_then(|u| u.as_object().cloned()) {
            let mut u = u;
            u.insert("type".into(), json!("usage"));
            lines.push(Value::Object(u));
        }
    }
    lines.push(json!({
        "type": "ready",
        "session": saved.as_ref().map(|s| s.id.clone()).or_else(|| pane.session_id.clone()).unwrap_or_default(),
        "backend_session": saved.as_ref().and_then(|s| s.backend_session.clone()),
        "title": saved.as_ref().map(|s| s.title.clone()),
        "model": model,
        "mode": mode,
        "effort": saved.as_ref().and_then(|s| s.effort_level()),
        "cwd": pane.cwd,
    }));
    lines.iter().map(|l| format!("{l}\n")).collect::<String>() + &chat_note()
}

pub fn chat_note() -> String {
    format!("{}\n", json!({ "type": "notice", "text": NOTE }))
}

/// The [`NOTE`] below whatever the agent last drew. Its mouse reporting ends with it, so the
/// wheel scrolls again, and the cursor is hidden.
pub fn terminal_note() -> String {
    format!("\x1b[?1000l\x1b[?1002l\x1b[?1003l\x1b[?1006l\x1b[?25l\x1b[0m\x1b[999;1H\r\n\x1b[2m[{NOTE}]\x1b[0m\r\n")
}

/// Clears what a standing-by terminal shows: the resumed agent draws its conversation itself.
pub fn terminal_reset() -> &'static str {
    "\x1b[?1049l\x1b[?2004l\x1b[?25h\x1b[0m\x1b[2J\x1b[3J\x1b[H"
}

fn terminal_history(messages: &[Value]) -> String {
    let mut out = String::new();
    for m in messages {
        // A transcript's text isn't the agent's drawing: no escape codes from it.
        let text: String = m["text"].as_str().unwrap_or_default().chars().filter(|c| !c.is_control() || matches!(c, '\n' | '\t')).collect();
        let text = text.trim().replace('\n', "\r\n");
        if text.is_empty() {
            continue;
        }
        match m["role"].as_str().unwrap_or_default() {
            "user" => out.push_str(&format!("\x1b[1m> {text}\x1b[0m\r\n\r\n")),
            "assistant" => out.push_str(&format!("{text}\r\n\r\n")),
            "tool" => out.push_str(&format!("\x1b[2m{text}\x1b[0m\r\n\r\n")),
            _ => {}
        }
    }
    out + &format!("\x1b[?25l\x1b[2m[{NOTE}]\x1b[0m\r\n")
}

/// What to do with input for a pane whose process stands by.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Held {
    /// Means nothing to an agent that isn't there (the mouse, an interrupt, a lone Enter).
    Drop,
    /// Goes in once it is up again, but doesn't start it.
    Keep,
    /// The user writes to the agent: start it, then this goes in.
    Wake,
}

/// `chat`: the pane's process takes WinferCode commands. `pending`: it already has input waiting
/// or is on its way up.
pub fn held(data: &str, chat: bool, pending: bool) -> Held {
    if chat && data.trim_start().starts_with('{') {
        let kinds: Vec<String> = data.lines().filter_map(|l| serde_json::from_str::<Value>(l).ok()).filter_map(|v| v["type"].as_str().map(str::to_string)).collect();
        // Nothing runs that could be stopped or that asked.
        if kinds.iter().all(|k| matches!(k.as_str(), "interrupt" | "approve" | "answer" | "stop_task" | "failover")) {
            return if pending { Held::Keep } else { Held::Drop };
        }
        return if kinds.iter().all(|k| k.starts_with("set_")) { Held::Keep } else { Held::Wake };
    }
    let pasted = data.starts_with("\x1b[200~");
    let writes = (pasted || !data.starts_with('\x1b')) && data.chars().any(|c| !c.is_control() && !c.is_whitespace());
    let mouse = data.starts_with("\x1b[<") || data.starts_with("\x1b[M");
    match (writes, pending && !mouse) {
        (true, _) => Held::Wake,
        (false, true) => Held::Keep,
        (false, false) => Held::Drop,
    }
}

/// Held terminal input as it is typed in again: runs of keys together, Enter on its own (agents
/// take an Enter that comes with a text as part of a paste).
pub fn keystrokes(held: Vec<String>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for data in held {
        match out.last_mut() {
            Some(last) if data != "\r" && last != "\r" => last.push_str(&data),
            _ => out.push(data),
        }
    }
    out
}

/// Whether a terminal agent asks to pick something before it takes text (Claude Code: whether to
/// resume a long conversation in full, or whether to trust the folder).
pub fn shows_picker(screen: &str) -> bool {
    let picks = |l: &str| ["❯ 1.", "› 1."].iter().any(|p| l.starts_with(p)) || l.to_lowercase().starts_with("enter to confirm");
    screen.lines().map(|l| l.trim_start_matches([' ', '│', '|'])).any(picks)
}

/// Takes the history out of a resumed chat's output, up to and including the event that carries
/// it: the pane shows that conversation already.
#[derive(Default)]
pub struct ReplayFilter {
    line: Vec<u8>,
    done: bool,
}

impl ReplayFilter {
    pub fn feed(&mut self, bytes: &[u8]) -> Vec<u8> {
        if self.done {
            return bytes.to_vec();
        }
        self.line.extend_from_slice(bytes);
        let mut out = Vec::new();
        while !self.done
            && let Some(end) = self.line.iter().position(|b| *b == b'\n')
        {
            let line: Vec<u8> = self.line.drain(..=end).collect();
            let kind = serde_json::from_slice::<Value>(&line).ok().and_then(|v| v["type"].as_str().map(str::to_string));
            match kind.as_deref() {
                Some("restore") => self.done = true,
                // Past the history without any: there was none to resume.
                Some("ready") => {
                    self.done = true;
                    out.extend(line);
                }
                _ => out.extend(line),
            }
        }
        if self.done {
            out.append(&mut self.line);
        }
        out
    }

    pub fn done(&self) -> bool {
        self.done
    }
}

/// Background tasks agents started through winfer's `bg` tool that still run, by pane.
static BACKGROUND: LazyLock<Mutex<HashMap<String, HashSet<String>>>> = LazyLock::new(Mutex::default);

/// A `bg://task` event.
pub fn note_background(payload: &Value) {
    let (Some(pane), Some(id)) = (payload["paneId"].as_str(), payload["id"].as_str()) else { return };
    let mut all = BACKGROUND.lock();
    if payload["status"] == "running" {
        all.entry(pane.to_string()).or_default().insert(id.to_string());
    } else if let Some(tasks) = all.get_mut(pane) {
        tasks.remove(id);
        if tasks.is_empty() {
            all.remove(pane);
        }
    }
}

pub fn has_background(pane: &str) -> bool {
    BACKGROUND.lock().contains_key(pane)
}

/// Whether a chat has something going on that its process must be there for.
pub fn chat_busy(st: &crate::code::state::CodeState) -> bool {
    st.busy || !st.approvals.is_empty() || st.paused_until.is_some() || st.queued > 0 || st.tasks.iter().any(|t| t.running()) || st.btw.iter().any(|b| b.answer.is_none() && b.error.is_none())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn up(id: &str) -> PaneFacts {
        PaneFacts { id: id.into(), running: true, resumable: true, ..Default::default() }
    }

    fn provider(id: &str, args: &[&str]) -> AgentProvider {
        let info = serde_json::from_value(json!({ "id": id, "name": id, "args": [], "resumeArgs": ["--continue"], "resumeSessionArgs": args })).unwrap();
        AgentProvider { info, installed: true }
    }

    #[test]
    fn a_settled_thread_stands_by_with_all_its_agents_and_wakes_with_them() {
        let mut panes = vec![up("main"), up("sub")];
        assert_eq!(decide(false, &panes), Action::Nothing);
        assert_eq!(decide(true, &panes), Action::StandBy(vec!["main".into(), "sub".into()]));
        panes.iter_mut().for_each(|p| p.standby = true);
        assert_eq!(decide(true, &panes), Action::Nothing, "already standing by");
        assert_eq!(decide(false, &panes), Action::Wake(vec!["main".into(), "sub".into()]));
    }

    #[test]
    fn one_busy_agent_keeps_the_whole_thread_running() {
        assert_eq!(decide(true, &[up("main"), PaneFacts { busy: true, ..up("sub") }]), Action::Nothing);
        // Also one that only starts.
        assert_eq!(decide(true, &[up("main"), PaneFacts { busy: true, running: false, ..up("sub") }]), Action::Nothing);
    }

    #[test]
    fn a_conversation_that_would_be_lost_keeps_the_whole_thread_running() {
        let lost = PaneFacts { resumable: false, ..up("sub") };
        assert_eq!(decide(true, &[up("main"), lost.clone()]), Action::Nothing);
        // Without a process there's nothing to lose.
        assert_eq!(decide(true, &[up("main"), PaneFacts { running: false, ..lost }]), Action::StandBy(vec!["main".into()]));
        assert_eq!(decide(true, &[]), Action::Nothing);
    }

    #[test]
    fn only_agents_that_resume_a_session_by_id_are_resumable() {
        let providers = [provider("pi", &["--session", "{session}"]), provider("agy", &[])];
        let pane = |p: &str, session: Option<&str>| Pane { provider: p.into(), session_id: session.map(Into::into), ..Default::default() };
        assert!(resumable(&pane("pi", Some("s1")), &providers));
        assert!(!resumable(&pane("pi", None), &providers), "its session isn't known");
        assert!(!resumable(&pane("pi", Some("")), &providers));
        assert!(!resumable(&pane("agy", Some("s1")), &providers), "`--continue` may be another thread's chat");
        assert!(!resumable(&pane("gone", Some("s1")), &providers));
    }

    #[test]
    fn a_chat_whose_model_lost_the_conversation_is_not_resumable() {
        let said = session::Entry { role: "user".into(), text: "hi".into(), ..Default::default() };
        let saved = |model: &str, backend: Option<&str>| session::Saved { model: model.into(), backend_session: backend.map(Into::into), transcript: vec![said.clone()], ..Default::default() };
        assert!(chat_continues(&saved("cursor/auto", Some("b1"))));
        assert!(!chat_continues(&saved("cursor/auto", None)));
        assert!(!chat_continues(&saved("claude/opus", Some("no-such-session-on-disk"))));
        assert!(!chat_continues(&session::Saved { backend_session: Some("b1".into()), model: "cursor/auto".into(), ..Default::default() }), "nothing said yet");
    }

    #[test]
    fn writing_wakes_but_the_mouse_and_interrupts_do_not() {
        for data in ["h", "hello", "\x1b[200~several\rlines\x1b[201~"] {
            assert_eq!(held(data, false, false), Held::Wake, "{data:?}");
        }
        for data in ["\x1b[<35;10;20M", "\x1b", "\x03", "\r", "\x1b[A"] {
            assert_eq!(held(data, false, false), Held::Drop, "{data:?}");
        }
        // The Enter after a text belongs to it.
        assert_eq!(held("\r", false, true), Held::Keep);
        assert_eq!(held("\x1b[<35;10;20M", false, true), Held::Drop);
        let chat = |v: Value| held(&format!("{v}\n"), true, false);
        assert_eq!(chat(json!({ "type": "send", "text": "go on" })), Held::Wake);
        assert_eq!(chat(json!({ "type": "set_mode", "mode": "plan" })), Held::Keep);
        assert_eq!(chat(json!({ "type": "interrupt" })), Held::Drop);
        assert_eq!(held("go on\n", true, false), Held::Wake, "a line typed into a chat from outside");
    }

    #[test]
    fn held_keys_go_in_as_they_were_typed() {
        let keys = |list: &[&str]| keystrokes(list.iter().map(|s| s.to_string()).collect());
        assert_eq!(keys(&["h", "i", "\r", "y", "\r"]), ["hi", "\r", "y", "\r"]);
        assert!(shows_picker("Resume?\n  │ ❯ 1. Resume from summary\n    2. Resume in full"));
        assert!(shows_picker("❯ No, exit\n    Yes, I trust this folder\n\n  enter to confirm · esc to cancel"));
        assert!(!shows_picker("❯ \n  1. a list it wrote"));
    }

    #[test]
    fn a_resumed_chats_history_is_not_shown_twice() {
        let mut f = ReplayFilter::default();
        // Cut mid-line, as output comes.
        assert_eq!(f.feed(b"{\"transcript\":[{\"text\":\"say \\\"ready\\\"\"}],\"ty"), b"");
        let out = f.feed(b"pe\":\"restore\"}\n{\"type\":\"ready\"}\n{\"type\":");
        assert_eq!(out, b"{\"type\":\"ready\"}\n{\"type\":");
        assert!(f.done());
        assert_eq!(f.feed(b"\"restore\"}\n"), b"\"restore\"}\n", "a chat resumed in the pane later shows");
        let mut none = ReplayFilter::default();
        assert_eq!(none.feed(b"{\"type\":\"ready\"}\n"), b"{\"type\":\"ready\"}\n");
        assert!(none.done());
    }

    #[test]
    fn an_unopened_chat_shows_its_past_and_is_not_starting() {
        use crate::code::{protocol::parse_line, state::{CodeState, Item}};
        let pane = Pane { session_id: Some("s1".into()), cwd: "/x".into(), ..Default::default() };
        let entry = |role: &str, text: &str| session::Entry { role: role.into(), text: text.into(), ..Default::default() };
        let saved = session::Saved { id: "s1".into(), model: "claude/opus".into(), transcript: vec![entry("user", "fix it"), entry("assistant", "Fixed.")], ..Default::default() };
        let mut st = CodeState::default();
        for line in chat_history(&pane, Some(saved)).lines() {
            st.apply(parse_line(line).unwrap());
        }
        assert_eq!((st.session.as_deref(), st.model.as_str(), st.exited.clone()), (Some("s1"), "claude/opus", None));
        assert!(!chat_busy(&st));
        assert!(st.items.iter().any(|i| matches!(i, Item::User { text, .. } if text == "fix it")));
        let notes: Vec<&str> = st.items.iter().filter_map(|i| match i { Item::Notice { text, error, .. } if !error => Some(text.as_str()), _ => None }).collect();
        assert_eq!(notes, [NOTE]);
    }

    #[test]
    fn a_terminals_past_is_plain_text() {
        let text = terminal_history(&[json!({ "role": "user", "text": "run\nit" }), json!({ "role": "assistant", "text": "ok \x1b[2J" }), json!({ "role": "thinking", "text": "hm" })]);
        assert!(text.contains("> run\r\nit") && text.contains("ok [2J") && !text.contains("hm"), "{text:?}");
        assert!(text.contains(NOTE));
    }

    #[test]
    fn background_tasks_are_tracked_by_pane() {
        let ev = |id: &str, status: &str| note_background(&json!({ "paneId": "bg-test", "id": id, "status": status }));
        ev("1", "running");
        ev("2", "running");
        ev("1", "completed");
        assert!(has_background("bg-test"));
        ev("2", "stopped");
        assert!(!has_background("bg-test"));
    }
}
