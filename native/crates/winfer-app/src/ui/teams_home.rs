//! Quick questions from Teams, answered in Home's own chat instead of a thread each
//! (docs/plans/teams-integration.md). Home can do far more than such a question may ask for, so for
//! that one turn its session asks before every tool and the app answers: it may look things up in the
//! project and draft the reply to that chat, nothing else. Commands and the web only if the user
//! allows them ([`teams::commands`]). One at a time, when Home is free.

use super::*;
use crate::code::state::Item as Row;
use crate::voice::CONDUCTOR;
use std::collections::VecDeque;
use crate::code::protocol::{Approval, Cmd, Mode as Permission};
use std::path::Path;
use winfer_backend::harness::backend::{Kind, parse_spec};
use winfer_core::teams::{self, desk};

#[derive(Default)]
pub(super) struct TeamsHome {
    queue: VecDeque<Job>,
    now: Option<Running>,
    /// Whether Home's running session has the draft tool; None until it has listed its tools.
    offered: Option<bool>,
}

struct Job {
    item: desk::Item,
    project: String,
    root: String,
}

struct Running {
    item: String,
    /// The project it's about.
    root: String,
    /// The message in Home's chat.
    key: Option<String>,
}

/// Refused by Claude Code itself during such a turn without [`teams::commands`]: it runs commands it
/// takes for harmless, and those the user's own settings allow, without asking.
const DENY: &[&str] = &["Bash", "PowerShell", "Monitor", "WebFetch", "WebSearch"];
/// Asked about even in Home's own folder, which is the user's.
const ASK: &[&str] = &["Read", "Grep", "Glob"];

/// How Home's session runs such a turn.
fn narrowed(commands: bool) -> Cmd {
    if commands { Cmd::SetModeOnce(Permission::Ask) } else { Cmd::SetRulesOnce { mode: Permission::Ask, deny: DENY, ask: ASK } }
}

/// Whether a session on this model can be held to [`DENY`].
fn holds(model: &str) -> bool {
    parse_spec(model).0 == Kind::Claude
}

/// What Home's session may run by itself during such a turn, by what it asks permission for.
/// Without `commands`, only files of the project in `root` are read.
fn may_run(asked: &str, input: &Value, root: &str, commands: bool) -> bool {
    if let Some((server, tool)) = asked.split_once(" · ") {
        return server == "winfer" && (tool == desk::COMPOSE || tool == desk::STATUS);
    }
    if commands {
        return matches!(asked, "Bash" | "bash" | "Run" | "PowerShell" | "Read" | "Grep" | "Glob" | "WebFetch" | "WebSearch");
    }
    let within = |key: &str| input[key].as_str().is_some_and(|path| inside(root, path));
    match asked {
        "Read" => within("file_path"),
        "Grep" => within("path"),
        // Its pattern can lead elsewhere too.
        "Glob" => within("path") && input["pattern"].as_str().is_some_and(|p| !p.starts_with(['/', '\\', '~']) && !p.contains("..") && !p.contains(':')),
        _ => false,
    }
}

/// Whether `path` really is in `root`, links followed. Home runs elsewhere, so only a full path counts.
fn inside(root: &str, path: &str) -> bool {
    let (root, path) = (Path::new(root), Path::new(path));
    path.is_absolute() && matches!((root.canonicalize(), path.canonicalize()), (Ok(root), Ok(path)) if path.starts_with(&root))
}

/// Someone else's text as it goes into Home's chat: an `@path` in it attaches no file.
fn harmless(text: &str) -> String {
    text.replace('@', "@\u{2060}")
}

impl Root {
    /// Leaves `item` to Home; false when Home can't take it.
    pub(super) fn teams_ask_home(&mut self, item: &desk::Item, project: &str, root: String, reason: String, cx: &mut Context<Self>) -> bool {
        let Some(t) = teams::get() else { return false };
        if crate::local_tier::on() || self.teams_home.offered == Some(false) {
            return false;
        }
        let Ok(home) = self.conductor(cx) else { return false };
        if !teams::commands() && !holds(&home.read(cx).state.model) {
            return false;
        }
        t.desk(|d| d.working_at_home(item, reason, winfer_core::reminders::now_ms()));
        self.teams_home.queue.push_back(Job { item: item.clone(), project: project.to_string(), root });
        self.teams_home_next(cx);
        true
    }

    /// Starts the next question when Home is free.
    pub(super) fn teams_home_next(&mut self, cx: &mut Context<Self>) {
        if self.teams_home.now.is_some() || self.teams_home.queue.is_empty() {
            return;
        }
        let (Some(t), Some(model)) = (teams::get(), self.home_model(CONDUCTOR)) else { return };
        {
            let m = model.read(cx);
            if m.state.busy || m.unsent() || crate::voice::stream::voice_waiting(&m.state.items) {
                return;
            }
        }
        while let Some(job) = self.teams_home.queue.pop_front() {
            // Dismissed, or answered in Teams, while it waited.
            if !t.desk(|d| d.at_home(&job.item.id)) {
                continue;
            }
            let commands = teams::commands();
            // Home was switched to another model while it waited.
            if !commands && !holds(&model.read(cx).state.model) {
                self.teams_home_failed(&job.item.id, "Home runs on a model that can't be kept from running commands. “Draft again” starts an agent instead.", cx);
                continue;
            }
            let (text, note) = (harmless(&desk::agent_prompt(&job.item, false)), desk::home_note(&job.project, &job.root, commands));
            model.update(cx, |m, cx| {
                m.send(narrowed(commands), cx);
                m.submit_from_others(&text, &note, cx);
            });
            let key = model.read(cx).state.items.iter().rev().find(|i| matches!(i, Row::User { .. })).map(|i| i.key().to_string());
            self.teams_home.now = Some(Running { item: job.item.id, root: job.root, key });
            cx.notify();
            return;
        }
    }

    /// Commands were switched on or off: a running answer follows when they're off now.
    pub(super) fn teams_home_commands(&mut self, on: bool, cx: &mut Context<Self>) {
        if !on
            && self.teams_home.now.is_some()
            && let Some(model) = self.home_model(CONDUCTOR)
        {
            model.update(cx, |m, cx| m.send(narrowed(false), cx));
        }
    }

    /// The project Home is answering about, for its lookup.
    pub(super) fn teams_home_root(&self, pane: &str) -> Option<String> {
        self.teams_home.now.as_ref().filter(|_| pane == CONDUCTOR).map(|r| r.root.clone())
    }

    /// A turn of Home's ended: if it was for a Teams message, Home may do everything again.
    pub(super) fn teams_home_turn_ended(&mut self, cx: &mut Context<Self>) {
        let (Some(now), Some(model)) = (self.teams_home.now.as_ref(), self.home_model(CONDUCTOR)) else { return };
        let ended = {
            let items = &model.read(cx).state.items;
            match now.key.as_ref().and_then(|k| items.iter().position(|i| i.key() == k)) {
                Some(at) => crate::voice::stream::ended_turn(items).is_some_and(|(user, _)| user >= at) || !model.read(cx).state.busy,
                None => true,
            }
        };
        if !ended {
            return;
        }
        let id = now.item.clone();
        self.teams_home.now = None;
        model.update(cx, |m, cx| m.send(Cmd::EndModeOnce, cx));
        self.teams_home_failed(&id, "Home stopped without a draft.", cx);
    }

    /// Home's session is gone, and what it was to answer with it.
    pub(super) fn teams_home_forget(&mut self, cx: &mut Context<Self>) {
        let gone = std::mem::take(&mut self.teams_home);
        for id in gone.now.map(|r| r.item).into_iter().chain(gone.queue.into_iter().map(|j| j.item.id)) {
            self.teams_home_failed(&id, "Home was closed before it was done.", cx);
        }
    }

    /// Nothing when there is a draft already.
    fn teams_home_failed(&mut self, id: &str, why: &str, cx: &mut Context<Self>) {
        if let Some(t) = teams::get()
            && t.desk(|d| d.at_home(id))
        {
            t.desk(|d| d.fail(id, why.into()));
            self.teams_say_waiting(id, cx);
            cx.notify();
        }
    }

    /// Whether what Home's session asks permission for may run; None outside such a turn.
    pub(super) fn teams_home_decides(&self, pane: &str, asked: &Approval) -> Option<bool> {
        let root = self.teams_home_root(pane)?;
        Some(may_run(&asked.tool, asked.input.as_ref().unwrap_or(&Value::Null), &root, teams::commands()))
    }

    /// Answers Home's call of a winfer tool during such a turn; None: it goes on as usual.
    pub(super) fn teams_home_call(&mut self, pane: &str, tool: &str, args: &Value, cx: &mut Context<Self>) -> Option<Result<String, String>> {
        if pane != CONDUCTOR {
            return None;
        }
        if tool == "__plugin_tools" {
            self.teams_home.offered = Some(teams::get().is_some_and(|t| t.connected()));
            return None;
        }
        let id = self.teams_home.now.as_ref()?.item.clone();
        if tool != desk::COMPOSE {
            return Some(Err(format!("Not available while you answer a Teams message: only looking things up, and {} for the reply. If the user asked for this meanwhile, finish the reply and ask them to say it again.", desk::COMPOSE)));
        }
        // The chat is the one the message came from, whatever it says.
        let made = teams::get().ok_or("The Teams connection isn't running.".to_string()).and_then(|t| t.desk(|d| d.submit_at_home(&id, args["text"].as_str().unwrap_or_default())));
        Some(made.map(|item| {
            self.teams_reply_ready(&item.id, cx);
            format!("Drafted for {}, NOT sent. The user sees it below your answer and decides whether to send it.", item.to())
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::{CONDUCTOR, desk, harmless, holds, may_run, narrowed};
    use serde_json::{Value, json};

    #[test]
    fn a_teams_message_gets_lookups_and_its_draft_only() {
        for asked in ["Bash", "Read", "WebFetch", "winfer · draft_teams_message", "winfer · project_status"] {
            assert!(may_run(asked, &Value::Null, "/", true), "{asked}");
            assert_eq!(may_run(asked, &Value::Null, "/", false), asked.starts_with("winfer"), "{asked}");
        }
        for asked in ["Edit", "Write", "MultiEdit", "NotebookEdit", "Task", "Agent", "winfer · start_task", "winfer · spawn_agent", "winfer · run_with_secrets", "winfer · read_chat", "winfer · bg", "winfer · memory_search", "winfer-browser · browser_navigate", "mail · draft_teams_message", ""] {
            assert!(!may_run(asked, &Value::Null, "/", true) && !may_run(asked, &Value::Null, "/", false), "{asked}");
        }
        assert_eq!(desk::HOME, CONDUCTOR);
        assert!(!harmless("see @/etc/hosts and @~/.ssh/config").contains("@/") && !harmless("@~/x").contains("@~"));
    }

    #[test]
    fn without_commands_it_reads_the_project_only() {
        let dir = std::env::temp_dir().join(format!("winfer-teams-home-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("shop/src")).unwrap();
        std::fs::create_dir_all(dir.join("shop-keys")).unwrap();
        std::fs::write(dir.join("shop/src/a.rs"), "").unwrap();
        std::fs::write(dir.join("shop-keys/key"), "").unwrap();
        let root = dir.join("shop").to_string_lossy().into_owned();
        let may = |tool: &str, input: Value| may_run(tool, &input, &root, false);
        let at = |path: &str| dir.join(path).to_string_lossy().into_owned();
        assert!(may("Read", json!({ "file_path": at("shop/src/a.rs") })));
        assert!(may("Grep", json!({ "pattern": "x", "path": root })) && may("Glob", json!({ "pattern": "**/*.rs", "path": root })));
        for path in [at("shop-keys/key"), at("shop/../shop-keys/key"), at("shop/missing"), "src/a.rs".into(), "/etc/hosts".into(), "~/.ssh/config".into()] {
            assert!(!may("Read", json!({ "file_path": path })) && !may("Grep", json!({ "pattern": "x", "path": path })), "{path}");
        }
        assert!(!may("Grep", json!({ "pattern": "x" })), "that's Home's own folder");
        for pattern in ["/etc/*", "../shop-keys/*", "~/*"] {
            assert!(!may("Glob", json!({ "pattern": pattern, "path": root })), "{pattern}");
        }
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(dir.join("shop-keys/key"), dir.join("shop/link")).unwrap();
            assert!(!may("Read", json!({ "file_path": at("shop/link") })));
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn without_commands_the_session_is_held_to_it() {
        let rules = narrowed(false).json();
        assert!(rules["persist"] == false && rules["mode"] == "ask");
        for tool in ["Bash", "PowerShell", "WebFetch", "WebSearch"] {
            assert!(rules["rules"]["deny"].as_array().unwrap().contains(&json!(tool)));
        }
        assert_eq!(rules["rules"]["ask"], json!(["Read", "Grep", "Glob"]));
        assert!(narrowed(true).json()["rules"].is_null());
        assert!(holds("claude/sonnet") && !holds("codex/gpt-6") && !holds("agy/gemini"));
    }
}
