//! Orchestrators answering their agents' questions (`answer_agent`): a WinferCode chat's
//! AskUserQuestion, winfer's `ask_user`, and Claude Code's single-choice picker in a terminal.

use super::*;
use crate::code::protocol::Cmd;
use serde_json::Value;
use winfer_core::question::{self, Asked, PICKER_UNSUPPORTED, Picker};

/// Where a pane's open questions are answered.
pub(super) enum Via {
    /// The chat's approval id, and the answers a phone already gave to its first questions.
    Chat(String, Vec<String>),
    /// An `ask_user` call's id.
    Tool(String),
    Picker(Picker),
    /// A picker winfer can't fill in.
    Unsupported,
}

pub(super) struct PaneAsk {
    /// The questions still open.
    pub asked: Vec<Asked>,
    pub via: Via,
}

impl PaneAsk {
    /// The question as `read_pane` appends it.
    pub fn describe(&self) -> String {
        match self.via {
            Via::Unsupported => PICKER_UNSUPPORTED.to_string(),
            _ => question::describe(&self.asked),
        }
    }
}

fn asked_by_tool(q: &agent_api::Ask) -> Asked {
    Asked {
        header: q.header.clone().unwrap_or_default(),
        question: q.question.clone(),
        options: q.options.iter().map(|o| (o.label.clone(), o.description.clone().unwrap_or_default())).collect(),
        multi: q.multi,
    }
}

impl Root {
    /// What a pane's agent asks, when it waits on a question (not on a permission).
    pub(super) fn pane_asks(&self, id: &str, cx: &App) -> Option<PaneAsk> {
        if let Some(model) = self.code_models.get(id)
            && let Some(a) = model.read(cx).state.approvals.first().filter(|a| !a.questions.is_empty())
        {
            let done = self.chat_answered(id, cx).min(a.questions.len() - 1);
            let prior = self.mobile.answers.get(id).filter(|(aid, _)| *aid == a.id).map(|(_, v)| v[..done].to_vec()).unwrap_or_default();
            return Some(PaneAsk { asked: a.questions[done..].iter().map(Asked::from).collect(), via: Via::Chat(a.id.clone(), prior) });
        }
        if let Some(p) = self.questions.iter().find(|q| q.pane_id == id) {
            return Some(PaneAsk { asked: p.questions.iter().skip(p.answers.len()).map(asked_by_tool).collect(), via: Via::Tool(p.call.clone()) });
        }
        let pane = self.state.read(cx).pane(id)?;
        if pane.provider != "claude" || pane.remote.is_some() {
            return None;
        }
        let screen = SESSIONS.get(id).filter(|s| !s.exited.load(std::sync::atomic::Ordering::Relaxed))?.read_text(40);
        Some(match question::claude_picker(&screen)? {
            Ok(p) => PaneAsk { asked: vec![p.asked.clone()], via: Via::Picker(p) },
            Err(_) => PaneAsk { asked: Vec::new(), via: Via::Unsupported },
        })
    }

    /// Whether a pane's agent waits on the user's answer to a question (not on a permission):
    /// a chat's AskUserQuestion (an orchestrator's too), `ask_user`, or Claude Code's picker.
    pub(super) fn pane_has_question(&self, id: &str, cx: &App) -> bool {
        if let Some(m) = self.code_models.get(id).cloned().or_else(|| self.home_model(id))
            && m.read(cx).state.approvals.first().is_some_and(|a| !a.questions.is_empty())
        {
            return true;
        }
        if self.questions.iter().any(|q| q.pane_id == id) {
            return true;
        }
        // A terminal's screen is read only while its pane waits on the user.
        self.state.read(cx).pane(id).is_some_and(|p| p.status == AgentStatus::NeedsInput && p.provider == "claude" && p.remote.is_none() && !self.code_models.contains_key(id))
            && self.pane_asks(id, cx).is_some()
    }

    /// `answer_agent` on a pane of this machine. `who`: the orchestrator answering.
    pub(super) fn answer_pane(&mut self, id: &str, answers: &Value, who: &str, window: &mut Window, cx: &mut Context<Self>) -> Result<String, String> {
        self.answer_pane_inner(id, answers, Some(who), window, cx)
    }

    /// Direct user click on an inline quick-answer button: uses the exact same answer paths as
    /// `answer_pane`, keeping user attribution for `ask_user` tool responses.
    pub(super) fn answer_pane_by_user(&mut self, id: &str, answers: &Value, window: &mut Window, cx: &mut Context<Self>) -> Result<String, String> {
        self.answer_pane_inner(id, answers, None, window, cx)
    }

    fn answer_pane_inner(&mut self, id: &str, answers: &Value, who: Option<&str>, window: &mut Window, cx: &mut Context<Self>) -> Result<String, String> {
        let pane = self.state.read(cx).pane(id).cloned().ok_or_else(|| format!("No pane with id “{id}”."))?;
        let label = self.pane_label(id, cx);
        if pane.remote.is_some() {
            return Err(format!("{label} runs on another machine: address it as \"machine:N\" (list_remote_panes)."));
        }
        let Some(ask) = self.pane_asks(id, cx) else {
            return Err(format!("Not answered: {label} isn't waiting on a question winfer can answer (it's {}). Permission requests: approve_agent.", agent_api::status_name(pane.status)));
        };
        if matches!(ask.via, Via::Unsupported) {
            return Err(format!("Not answered: {PICKER_UNSUPPORTED}"));
        }
        let resolved = question::resolve(&ask.asked, answers)?;
        let said = question::answered(&ask.asked, &resolved);
        match ask.via {
            Via::Chat(aid, mut all) => {
                let model = self.code_models.get(id).cloned().ok_or("Its chat is gone.")?;
                all.extend(resolved);
                self.mobile.answers.remove(id);
                model.update(cx, |m, cx| m.send(Cmd::Answer { id: aid.clone(), answers: all }, cx));
                if model.read(cx).state.approvals.iter().any(|a| a.id == aid) {
                    return Err(format!("{label} still shows its question after answering."));
                }
            }
            Via::Tool(call) => {
                let i = self.questions.iter().position(|q| q.call == call).ok_or("That question is gone.")?;
                let mut done = self.questions.remove(i).ok_or("That question is gone.")?;
                done.answers.extend(resolved);
                let raw = agent_api::answers_text(&done.questions, &done.answers);
                let text = match who {
                    Some(w) => raw.replacen("The user answered:", &format!("{w} (winfer's orchestrator) answered for the user:"), 1),
                    None => raw,
                };
                agent_api::respond(&done.call, true, text);
                // Only the shown question's dialog starts over: the user may be typing into another.
                self.finish_question(&done.pane_id, i == 0, window, cx);
            }
            Via::Picker(picker) => {
                let (digit, typed) = picker.keys(&resolved[0])?;
                let session = SESSIONS.get(id).ok_or_else(|| format!("{label} isn't running."))?;
                session.send(&digit);
                // "Type something" opens a text field: type the answer into it.
                if let Some(typed) = typed {
                    let id = id.to_string();
                    cx.spawn(async move |this, cx| {
                        cx.background_executor().timer(Duration::from_millis(250)).await;
                        let _ = this.update(cx, |this, cx| this.type_into(&id, &typed, true, cx));
                    })
                    .detach();
                }
            }
            Via::Unsupported => {}
        }
        let actor = who.unwrap_or("You");
        let line: String = format!("{actor} answered {label}: {said}").chars().take(160).collect();
        self.update_state(cx, |s| s.log_activity(&pane.workspace_id, line, Some(pane.provider.clone())));
        Ok(format!("Answered {label}: {said}"))
    }
}

#[cfg(test)]
mod tests {
    use super::agent_api::parse_questions;
    use super::{asked_by_tool, question};
    use serde_json::json;

    #[test]
    fn ask_user_questions_are_answered_by_label_or_text() {
        let raw = json!([
            { "header": "DB", "question": "Which?", "options": [{ "label": "Postgres (Recommended)", "description": "d" }, "SQLite"] },
            { "question": "Extras?", "multiSelect": true, "options": ["Auth", "Logs"] },
        ]);
        let asked: Vec<_> = parse_questions(&raw).iter().map(asked_by_tool).collect();
        assert!(question::describe(&asked).contains("[DB] Which?"));
        assert_eq!(question::resolve(&asked, &json!([["postgres"], ["logs", "auth"]])).unwrap(), ["Postgres (Recommended)", "Logs, Auth"]);
    }

    /// Both orchestrators know the tool, and what they must leave to the user.
    #[test]
    fn orchestrator_roles_cover_agents_questions() {
        for role in [include_str!("../../assets/conductor-role.txt"), include_str!("../../assets/task-role.txt")] {
            for rule in [question::ANSWER_AGENT, "send_to_pane never answers a question", "destructive action", "in one line what you answered"] {
                assert!(role.contains(rule), "missing: {rule}");
            }
        }
    }
}
