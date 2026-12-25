//! Quick questions from Teams, answered in Home's own chat instead of a thread each
//! (docs/plans/teams-integration.md). Home can do far more than such a question may ask for, so for
//! that one turn its session asks before every tool and the app answers: it may look things up and
//! draft the reply to that chat, nothing else. One at a time, when Home is free.

use super::*;
use crate::code::state::Item as Row;
use crate::voice::CONDUCTOR;
use std::collections::VecDeque;
use crate::code::protocol::{Cmd, Mode as Permission};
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
    /// The message in Home's chat.
    key: Option<String>,
}

/// What Home's session may run by itself during such a turn, by what it asks permission for.
fn may_run(asked: &str) -> bool {
    match asked.split_once(" · ") {
        Some((server, tool)) => server == "winfer" && tool == desk::COMPOSE,
        None => matches!(asked, "Bash" | "bash" | "Run" | "PowerShell" | "Read" | "Grep" | "Glob" | "WebFetch" | "WebSearch"),
    }
}

/// Someone else's text as it goes into Home's chat: an `@path` in it attaches no file.
fn harmless(text: &str) -> String {
    text.replace('@', "@\u{2060}")
}

impl Root {
    /// Leaves `item` to Home; false when Home can't take it.
    pub(super) fn teams_ask_home(&mut self, item: &desk::Item, project: &str, root: String, reason: String, cx: &mut Context<Self>) -> bool {
        let Some(t) = teams::get() else { return false };
        if crate::local_tier::on() || self.teams_home.offered == Some(false) || self.conductor(cx).is_err() {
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
            let (text, note) = (harmless(&desk::agent_prompt(&job.item, false)), desk::home_note(&job.project, &job.root));
            model.update(cx, |m, cx| {
                m.send(Cmd::SetModeOnce(Permission::Ask), cx);
                m.submit_from_others(&text, &note, cx);
            });
            let key = model.read(cx).state.items.iter().rev().find(|i| matches!(i, Row::User { .. })).map(|i| i.key().to_string());
            self.teams_home.now = Some(Running { item: job.item.id, key });
            cx.notify();
            return;
        }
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
    pub(super) fn teams_home_decides(&self, pane: &str, asked: &str) -> Option<bool> {
        (pane == CONDUCTOR && self.teams_home.now.is_some()).then(|| may_run(asked))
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
    use super::{CONDUCTOR, desk, harmless, may_run};

    #[test]
    fn a_teams_message_gets_lookups_and_its_draft_only() {
        for asked in ["Bash", "Read", "WebFetch", "winfer · draft_teams_message"] {
            assert!(may_run(asked), "{asked}");
        }
        for asked in ["Edit", "Write", "MultiEdit", "NotebookEdit", "Task", "Agent", "winfer · start_task", "winfer · spawn_agent", "winfer · run_with_secrets", "winfer · read_chat", "winfer · bg", "winfer · memory_search", "winfer-browser · browser_navigate", "mail · draft_teams_message", ""] {
            assert!(!may_run(asked), "{asked}");
        }
        assert_eq!(desk::HOME, CONDUCTOR);
        assert!(!harmless("see @/etc/hosts and @~/.ssh/config").contains("@/") && !harmless("@~/x").contains("@~"));
    }
}
