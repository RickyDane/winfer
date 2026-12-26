//! Converting a pane: the session of an agent's own CLI (Claude Code, Codex, Antigravity) goes on
//! as a WinferCode chat in the same pane, with its worktree, name and thread. What's in the chat
//! is `winfer_backend::harness::convert`'s; here is the pane's side, shared by the app and winferd.
//!
//! [`Job::of`] on the thread that owns the state, [`Job::run`] off it, [`Ready::apply`] back on it.

use std::collections::HashSet;
use std::sync::LazyLock;

use parking_lot::Mutex;
use tauri::Manager;
use winfer_backend::harness::convert::{self, Converted, Source};

use crate::model::{AgentStatus, AppState, Pane};
use crate::terminal::{self, SESSIONS};

/// Panes being converted: a second go would stop the first one's chat.
static RUNNING: LazyLock<Mutex<HashSet<String>>> = LazyLock::new(Mutex::default);

struct Running(String);

impl Running {
    fn start(pane: &str) -> Option<Self> {
        RUNNING.lock().insert(pane.to_string()).then(|| Self(pane.to_string()))
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        RUNNING.lock().remove(&self.0);
    }
}

/// Whether `pane` can be converted on this machine.
pub fn offered(s: &AppState, pane: &Pane) -> bool {
    convert::converts(&pane.provider) && pane.remote.is_none() && !pane.archived && s.providers.iter().any(|p| p.id == "winfer" && p.installed)
}

pub struct Job {
    source: Source,
    running: Running,
}

/// A converted session whose CLI is gone: the pane can take the chat.
pub struct Ready {
    chat: Converted,
    running: Running,
}

fn folder(pane: &Pane) -> &str {
    pane.worktree.as_ref().map_or(&pane.cwd, |t| &t.path)
}

fn source(s: &AppState, pane: &Pane) -> Source {
    let session = pane.session_id.as_ref().and_then(|id| s.session_titles.get(id)).cloned();
    Source {
        provider: pane.provider.clone(),
        session: pane.session_id.clone(),
        cwd: folder(pane).to_string(),
        pid: None,
        // WinferCode runs the same CLIs, and their sessions there count as the folder's too.
        shared: s.all_panes().any(|p| p.id != pane.id && p.remote.is_none() && (p.provider == pane.provider || p.provider == "winfer") && folder(p) == folder(pane)),
        title: pane.custom_title.clone().or(session).or_else(|| pane.orchestrator_title.clone()).unwrap_or_default(),
        model: pane.model.clone(),
        effort: pane.effort.clone(),
        account: pane.account_id.clone(),
    }
}

impl Job {
    pub fn of(s: &AppState, id: &str) -> Result<Self, String> {
        let pane = s.pane(id).ok_or("That agent is gone.")?;
        if !offered(s, pane) {
            return Err("Only a Claude Code, Codex or Antigravity session can be converted.".into());
        }
        let running = Running::start(id).ok_or("It's already being converted.")?;
        let mut source = source(s, pane);
        // The account it was started on, also when the pane names none.
        source.account = source.account.or_else(|| SESSIONS.get(id)?.launched()?.0.account_id);
        Ok(Self { source, running })
    }

    /// Saves the chat, then ends the CLI. When it can't be converted, the CLI just runs on.
    /// Blocks for as long as both take.
    pub fn run(mut self) -> Result<Ready, String> {
        let pane = &self.running.0;
        self.source.pid = crate::backend::app().state::<winfer_backend::pty::PtyManager>().pid(pane);
        let chat = convert::convert(&self.source)?;
        terminal::vacate(pane);
        Ok(Ready { chat, running: self.running })
    }
}

impl Ready {
    /// Makes the pane the chat's. Its process is the caller's to start (`terminal::replaced`).
    pub fn apply(self, s: &mut AppState) -> Result<(), String> {
        apply(s, &self.running.0, &self.chat)
    }
}

fn apply(s: &mut AppState, id: &str, chat: &Converted) -> Result<(), String> {
    let gone = "It was closed meanwhile.";
    let pane = s.pane_mut(id).ok_or(gone)?;
    let before = pane.session_id.take();
    pane.provider = "winfer".into();
    pane.model = Some(chat.model.clone());
    pane.effort = chat.effort.clone();
    // The chat keeps its own; a WinferCode pane names none.
    pane.account_id = None;
    pane.current_model = None;
    pane.mode = None;
    pane.resume = true;
    // Both went into the CLI when it started.
    pane.prompt = None;
    pane.attachments.clear();
    // Its smart name goes by session.
    if let Some(title) = before.and_then(|b| s.session_titles.get(&b).cloned()) {
        s.session_titles.insert(chat.session.clone(), title);
    }
    s.set_pane_session(id, &chat.session);
    s.set_pane_status(id, AgentStatus::Idle, true);
    s.status_messages.remove(id);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{AgentProvider, Workspace, WorktreeInfo};
    use serde_json::json;

    fn state(panes: Vec<Pane>) -> AppState {
        let mut s = AppState::new();
        let info = serde_json::from_value(json!({ "id": "winfer", "name": "WinferCode", "args": [], "resumeArgs": [] })).unwrap();
        s.providers = vec![AgentProvider { info, installed: true }];
        s.workspaces = vec![Workspace { id: "w".into(), panes, ..Default::default() }];
        s
    }

    fn pane(id: &str, provider: &str) -> Pane {
        Pane { id: id.into(), provider: provider.into(), cwd: "/r/api".into(), ..Default::default() }
    }

    #[test]
    fn only_the_three_clis_running_here_are_offered() {
        let mut s = state(vec![]);
        for (provider, yes) in [("claude", true), ("codex", true), ("agy", true), ("winfer", false), ("shell", false), ("opencode", false)] {
            assert_eq!(offered(&s, &pane("p", provider)), yes, "{provider}");
        }
        assert!(!offered(&s, &Pane { archived: true, ..pane("p", "claude") }));
        s.providers[0].installed = false;
        assert!(!offered(&s, &pane("p", "claude")), "without WinferCode there's nothing to go on in");
    }

    #[test]
    fn the_pane_becomes_the_chat_and_keeps_the_rest() {
        let tree = WorktreeInfo { path: "/r/api/.wt/fix".into(), branch: "fix".into(), ..Default::default() };
        let cli = Pane { session_id: Some("cli-1".into()), account_id: Some("claude:work".into()), model: Some("opus".into()), worktree: Some(tree), ..pane("p", "claude") };
        let mut s = state(vec![cli]);
        s.session_titles.insert("cli-1".into(), "Fix the login".into());
        let chat = Converted { session: "abc123".into(), model: "claude/opus".into(), effort: Some("high".into()) };
        apply(&mut s, "p", &chat).unwrap();
        let p = s.pane("p").unwrap().clone();
        assert_eq!((p.provider.as_str(), p.session_id.as_deref(), p.model.as_deref(), p.effort.as_deref()), ("winfer", Some("abc123"), Some("claude/opus"), Some("high")));
        assert!(p.resume && p.account_id.is_none());
        assert_eq!(p.worktree.as_ref().map(|w| w.branch.as_str()), Some("fix"));
        assert_eq!(s.pane_label(&p), "Fix the login");
        assert!(apply(&mut s, "gone", &chat).is_err());
        assert!(!offered(&s, &p), "once is enough");
    }

    #[test]
    fn knows_when_the_folder_has_other_sessions_too() {
        let tree = WorktreeInfo { path: "/r/api/.wt/fix".into(), ..Default::default() };
        let s = state(vec![pane("a", "agy"), pane("b", "agy"), Pane { worktree: Some(tree), ..pane("c", "agy") }, pane("d", "shell")]);
        let shared = |id: &str| source(&s, s.pane(id).unwrap()).shared;
        assert!(shared("a") && shared("b") && !shared("c"));
        assert_eq!(source(&s, s.pane("c").unwrap()).cwd, "/r/api/.wt/fix");
    }

    #[test]
    fn one_conversion_at_a_time() {
        let s = state(vec![pane("one-at-a-time", "claude")]);
        let first = Job::of(&s, "one-at-a-time").ok().unwrap();
        assert!(Job::of(&s, "one-at-a-time").is_err());
        drop(first);
        assert!(Job::of(&s, "one-at-a-time").is_ok());
        assert!(Job::of(&s, "gone").is_err());
    }
}
