//! Root-side handlers for worktree/thread setup actions (collapse/expand, details toggle,
//! Cancel with confirmation + safe cleanup, Retry, Start anyway, and Close thread).

use super::*;
use crate::ui::setup_view::SetupActionEvent;
use winfer_core::setup::SetupPhase;

/// Confirmation prompt copy for cancelling a setup run.
pub fn cancel_setup_confirm_copy(branch: Option<&str>, has_created_worktree: bool) -> (&'static str, String) {
    let title = "Cancel worktree setup?";
    let detail = match (has_created_worktree, branch.filter(|b| !b.is_empty())) {
        (true, Some(b)) => format!(
            "Stop setup and remove the half-made worktree ({b})? Only the worktree and branch created by this setup will be removed; any pre-existing branch or commits are kept."
        ),
        (true, None) => "Stop setup and remove the half-made worktree created by this setup? Nothing outside it will be touched.".into(),
        (false, _) => "Stop setting up this thread? The agent will not be started.".into(),
    };
    (title, detail)
}

impl Root {
    /// Handles a setup action from a view without a `&mut Window` (e.g., `TerminalView`);
    /// defers the confirmation modal on `Cancel` to `Root::render`.
    pub(super) fn handle_setup_action_deferred(&mut self, event: SetupActionEvent, cx: &mut Context<Self>) {
        match event {
            SetupActionEvent::Cancel(pane_id) => {
                self.thread_ui.pending_setup_cancel = Some(pane_id);
                cx.notify();
            }
            SetupActionEvent::ToggleCollapsed(pane_id) => {
                self.state.update(cx, |s, cx| {
                    if let Some(setup) = s.pane_setups.get_mut(&pane_id) {
                        setup.collapsed = !setup.collapsed;
                        cx.notify();
                    }
                });
            }
            SetupActionEvent::ToggleDetails(pane_id) => {
                self.state.update(cx, |s, cx| {
                    if let Some(setup) = s.pane_setups.get_mut(&pane_id) {
                        setup.details_open = !setup.details_open;
                        cx.notify();
                    }
                });
            }
            SetupActionEvent::Retry(pane_id) => self.trigger_setup_retry(&pane_id, false, cx),
            SetupActionEvent::StartAnyway(pane_id) => self.trigger_setup_retry(&pane_id, true, cx),
            SetupActionEvent::CloseThread(pane_id) => self.close_setup_thread(&pane_id, cx),
        }
    }

    fn close_setup_thread(&mut self, pane_id: &str, cx: &mut Context<Self>) {
        let task_id = self
            .home
            .tasks
            .iter()
            .find(|t| t.panes.iter().any(|p| p == pane_id))
            .map(|t| t.id.clone());
        if let Some(task_id) = task_id {
            self.close_task_with(&task_id, false, cx);
        } else {
            self.close_pane(pane_id, cx);
        }
    }

    pub(super) fn handle_setup_action(&mut self, event: SetupActionEvent, window: &mut Window, cx: &mut Context<Self>) {
        match event {
            SetupActionEvent::ToggleCollapsed(pane_id) => {
                self.state.update(cx, |s, cx| {
                    if let Some(setup) = s.pane_setups.get_mut(&pane_id) {
                        setup.collapsed = !setup.collapsed;
                        cx.notify();
                    }
                });
            }
            SetupActionEvent::ToggleDetails(pane_id) => {
                self.state.update(cx, |s, cx| {
                    if let Some(setup) = s.pane_setups.get_mut(&pane_id) {
                        setup.details_open = !setup.details_open;
                        cx.notify();
                    }
                });
            }
            SetupActionEvent::Cancel(pane_id) => {
                let (remote, branch, has_created) = {
                    let s = self.state.read(cx);
                    let remote = s.pane(&pane_id).and_then(|p| p.remote.clone());
                    let setup = s.pane_setups.get(&pane_id);
                    let created = setup.and_then(|st| st.created.as_ref());
                    (
                        remote,
                        created.map(|c| c.branch.clone()),
                        created.is_some_and(|c| c.created_worktree || c.created_branch),
                    )
                };
                if let Some(rem) = remote {
                    if !crate::connect::get().is_some_and(|c| c.is_up(&rem.peer)) {
                        self.toast(format!("{} is offline.", rem.machine), cx);
                        return;
                    }
                    if !self.peer_supports_setup(&rem.peer) {
                        self.toast(format!("{} runs an older winferd that doesn't support cancelling setup.", rem.machine), cx);
                        return;
                    }
                    let (title, detail) = cancel_setup_confirm_copy(branch.as_deref(), has_created);
                    self.confirm(title, detail, "Cancel setup", window, cx, move |this, cx| {
                        this.connect_request(
                            &rem.peer,
                            serde_json::json!({"t": "pane.setup.cancel", "paneId": rem.pane}),
                            Some("Couldn't cancel remote setup.".into()),
                        );
                        cx.notify();
                    });
                    return;
                }
                let (title, detail) = cancel_setup_confirm_copy(branch.as_deref(), has_created);
                self.confirm(title, detail, "Cancel setup", window, cx, move |this, cx| {
                    let setup = this.state.read(cx).pane_setups.get(&pane_id).cloned();
                    if let Some(setup) = setup {
                        terminal::cancel_and_cleanup_setup(pane_id.clone(), setup, this.events.clone());
                    }
                    cx.notify();
                });
            }
            SetupActionEvent::Retry(pane_id) => {
                self.trigger_setup_retry(&pane_id, false, cx);
            }
            SetupActionEvent::StartAnyway(pane_id) => {
                self.trigger_setup_retry(&pane_id, true, cx);
            }
            SetupActionEvent::CloseThread(pane_id) => {
                self.close_setup_thread(&pane_id, cx);
            }
        }
    }

    pub(super) fn trigger_setup_retry(&mut self, pane_id: &str, start_anyway: bool, cx: &mut Context<Self>) {
        let (pane, settings, setup) = {
            let s = self.state.read(cx);
            let Some(pane) = s.pane(pane_id).cloned() else { return };
            let Some(setup) = s.pane_setups.get(pane_id).cloned() else { return };
            let settings = terminal::SpawnSettings::of(s, &pane);
            (pane, settings, setup)
        };
        if start_anyway && setup.can_start_anyway().is_none() {
            return;
        }
        if let Some(rem) = pane.remote.clone() {
            if !crate::connect::get().is_some_and(|c| c.is_up(&rem.peer)) {
                self.toast(format!("{} is offline.", rem.machine), cx);
                return;
            }
            if !self.peer_supports_setup(&rem.peer) {
                self.toast(format!("{} runs an older winferd that doesn't support retrying setup.", rem.machine), cx);
                return;
            }
            self.connect_request(
                &rem.peer,
                serde_json::json!({"t": "pane.setup.retry", "paneId": rem.pane, "startAnyway": start_anyway}),
                Some("Couldn't retry remote setup.".into()),
            );
            return;
        }
        let session = SESSIONS.get_or_create(pane_id, &self.events);
        self.state.update(cx, |s, cx| {
            s.starting.insert(pane_id.to_string(), "worktree");
            s.set_pane_status(pane_id, AgentStatus::Idle, false);
            cx.notify();
        });
        terminal::retry_setup(session, pane, settings, setup, start_anyway, self.events.clone());
    }

    pub(super) fn on_setup_event(&mut self, pane_id: String, setup: winfer_core::setup::ThreadSetup, cx: &mut Context<Self>) {
        let phase = setup.phase;
        self.state.update(cx, |s, cx| {
            let mut next = setup;
            if let Some(prev) = s.pane_setups.get(&pane_id) {
                next.details_open = prev.details_open;
            }
            match phase {
                SetupPhase::Running => {
                    s.starting.insert(pane_id.clone(), "worktree");
                }
                SetupPhase::Done => {
                    s.starting.remove(&pane_id);
                }
                SetupPhase::Failed | SetupPhase::Interrupted => {
                    s.starting.remove(&pane_id);
                    s.set_pane_status(&pane_id, AgentStatus::Error, crate::status::window_focused());
                }
                SetupPhase::Cancelled => {
                    s.starting.remove(&pane_id);
                    s.set_pane_status(&pane_id, AgentStatus::Idle, false);
                }
            }
            s.pane_setups.insert(pane_id.clone(), next);
            cx.notify();
        });
        // Persist important setup transitions so a restart mid-setup recovers as interrupted.
        self.schedule_save(cx);
    }

    pub(super) fn on_setup_cleared_worktree(&mut self, pane_id: String, cwd: String, cx: &mut Context<Self>) {
        self.state.update(cx, |s, cx| {
            if let Some(p) = s.pane_mut(&pane_id) {
                p.worktree = None;
                p.cwd = cwd;
            }
            cx.notify();
        });
        self.schedule_save(cx);
    }
}

#[cfg(test)]
mod tests {
    use super::cancel_setup_confirm_copy;

    #[test]
    fn cancel_confirm_mentions_branch_and_safety_guarantee() {
        let (title, detail) = cancel_setup_confirm_copy(Some("feat/login"), true);
        assert_eq!(title, "Cancel worktree setup?");
        assert!(detail.contains("feat/login"));
        assert!(detail.contains("kept"));

        let (_, no_wt) = cancel_setup_confirm_copy(None, false);
        assert!(no_wt.contains("will not be started"));
    }
}
