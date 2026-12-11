//! Threads the user started themselves (New thread, the welcome screen) are theirs: Home's
//! conductor doesn't follow them, hears nothing of their agents and doesn't write into them,
//! until the user asks it to.

use super::*;

/// Pane ids of the user's own threads remembered (a reminder of a closed one stays off Home).
const MAX_DIRECT_PANES: usize = 500;

impl HomeTask {
    /// Whether Home's conductor follows this task.
    pub(in super::super) fn managed(&self) -> bool {
        self.managed_by_home != Some(false)
    }
}

/// Whether a task saved before `managed_by_home` was one Home started. `briefed`: for each of its
/// live panes, whether it was started with a goal or named by an orchestrator. Home's start_task
/// always has a goal; only direct threads start without one. A direct thread started with a
/// prompt looks like Home's and stays followed.
pub(super) fn legacy_managed(t: &HomeTask, briefed: &[bool]) -> bool {
    if t.mode == TaskMode::Fork || !t.model_note.is_empty() {
        return true;
    }
    if t.goal.trim().is_empty() {
        return false;
    }
    !(t.mode == TaskMode::Light && !briefed.is_empty() && briefed.iter().all(|b| !b))
}

/// Whether `pane` belongs to the user, not to Home.
pub(super) fn users_pane(tasks: &[HomeTask], direct: &[String], pane: &str) -> bool {
    match tasks.iter().find(|t| t.panes.iter().any(|p| p == pane)) {
        Some(t) => !t.managed(),
        None => direct.iter().any(|p| p == pane),
    }
}

/// Whether Home hears what was meant for `pane` once it's gone: itself, an orchestrator of a task
/// it follows, or an agent of one. Any other pane (the user's threads, plain panes) isn't Home's.
pub(super) fn homes_pane(tasks: &[HomeTask], pane: &str) -> bool {
    match home_pane(pane) {
        Some(HomePane::Conductor) => true,
        Some(HomePane::Task(id)) => tasks.iter().any(|t| t.id == id && t.managed()),
        None => tasks.iter().any(|t| t.managed() && t.panes.iter().any(|p| p == pane)),
    }
}

/// The agents the conductor follows again once it starts.
pub(super) fn conductor_panes(tasks: &[HomeTask]) -> Vec<String> {
    tasks.iter().filter(|t| t.managed() && t.mode == TaskMode::Light && t.stage.open()).flat_map(|t| t.panes.clone()).collect()
}

/// Task panes an orchestrator tells the user about (so winfer doesn't announce them itself).
pub(super) fn reported_panes(tasks: &[HomeTask]) -> impl Iterator<Item = String> + '_ {
    tasks.iter().filter(|t| t.managed() || t.mode == TaskMode::Fork).flat_map(|t| t.panes.iter().cloned())
}

/// A user's own light thread's stage: nobody checks it, so its agent's status says it all.
pub(super) fn direct_stage(current: Stage, statuses: &[AgentStatus]) -> Option<Stage> {
    let next = if statuses.contains(&AgentStatus::NeedsInput) {
        Stage::NeedsYou
    } else if statuses.contains(&AgentStatus::Working) {
        Stage::Running
    } else if statuses.contains(&AgentStatus::Error) {
        Stage::Failed
    } else if matches!(current, Stage::Running | Stage::NeedsYou | Stage::Checking) && statuses.contains(&AgentStatus::Done) {
        Stage::Ready
    } else if current == Stage::NeedsYou && !statuses.is_empty() {
        Stage::Running
    } else {
        return None;
    };
    (next != current).then_some(next)
}

impl Root {
    /// Whether `pane` belongs to a thread the user started themselves.
    pub(in super::super) fn is_users_pane(&self, pane: &str) -> bool {
        users_pane(&self.home.tasks, &self.home.direct, pane)
    }

    /// Whether news for `pane`, which is gone, goes to Home.
    pub(in super::super) fn is_homes_pane(&self, pane: &str) -> bool {
        homes_pane(&self.home.tasks, pane)
    }

    /// Remembers the user's own panes (kept after they close).
    pub(in super::super) fn note_direct_pane(&mut self, pane: &str) {
        if !self.home.direct.iter().any(|p| p == pane) {
            self.home.direct.push(pane.to_string());
            let over = self.home.direct.len().saturating_sub(MAX_DIRECT_PANES);
            self.home.direct.drain(..over);
        }
    }

    /// Whether the conductor's current turn answers the user (typed or said), not an app event.
    fn user_asked_home(&self, cx: &App) -> bool {
        let Some(o) = &self.home.conductor else { return false };
        let last = o.model.read(cx).state.items.iter().rev().find_map(|i| match i {
            Item::User { text, .. } => Some(crate::voice::stream::origin(text)),
            _ => None,
        });
        last.is_some_and(|o| o != Origin::Event)
    }

    /// The conductor is about to write to a task's agent or orchestrator. A thread of the user's
    /// becomes Home's to follow, but only when the user asked for this.
    pub(super) fn conductor_takes(&mut self, task_id: &str, cx: &mut Context<Self>) -> Result<(), String> {
        let Some(t) = self.task(task_id).filter(|t| !t.managed()) else { return Ok(()) };
        let (title, light, panes) = (t.title(), t.mode == TaskMode::Light, t.panes.clone());
        if !self.user_asked_home(cx) {
            return Err(format!("Not done: {title} is the user's own thread. Leave it alone unless they ask you to."));
        }
        if let Some(t) = self.task_mut(task_id) {
            t.managed_by_home = Some(true);
        }
        self.home.direct.retain(|p| !panes.contains(p));
        if light {
            for p in &panes {
                self.home_owns(CONDUCTOR, p, cx);
            }
        }
        self.save_home(cx);
        Ok(())
    }

    /// [`Self::conductor_takes`] for a pane here.
    pub(in super::super) fn conductor_takes_pane(&mut self, pane: &str, cx: &mut Context<Self>) -> Result<(), String> {
        self.load_home(cx);
        if !self.is_users_pane(pane) {
            return Ok(());
        }
        match self.home.tasks.iter().find(|t| t.panes.iter().any(|p| p == pane)).map(|t| t.id.clone()) {
            Some(task) => self.conductor_takes(&task, cx),
            None if self.user_asked_home(cx) => {
                self.home.direct.retain(|p| p != pane);
                self.home_owns(CONDUCTOR, pane, cx);
                self.save_home(cx);
                Ok(())
            }
            None => Err("Not done: that's the user's own thread. Leave it alone unless they ask you to.".into()),
        }
    }

    /// [`Self::conductor_takes`] for a pane on a paired machine (a remote thread's orchestrator).
    pub(in super::super) fn conductor_takes_remote(&mut self, peer: &str, pane: &RemotePane, cx: &mut Context<Self>) -> Result<(), String> {
        self.load_home(cx);
        let task = self.home.tasks.iter().find(|t| !t.managed() && t.machine.as_deref() == Some(peer) && t.orchestrated_by(pane)).map(|t| t.id.clone());
        task.map_or(Ok(()), |t| self.conductor_takes(&t, cx))
    }
}

#[cfg(test)]
mod tests {
    use super::{AgentStatus, HomeTask, Stage, TaskMode, conductor_panes, direct_stage, homes_pane, legacy_managed, reported_panes, users_pane};

    fn task(id: &str, mode: TaskMode, managed: Option<bool>, panes: &[&str]) -> HomeTask {
        HomeTask { id: id.into(), goal: "Fix it".into(), mode, stage: Stage::Running, managed_by_home: managed, panes: panes.iter().map(|p| p.to_string()).collect(), ..Default::default() }
    }

    #[test]
    fn home_hears_only_of_its_own_gone_panes() {
        use crate::voice::{CONDUCTOR, task_pane};
        let tasks = [task("h", TaskMode::Light, Some(true), &["a"]), task("u", TaskMode::Fork, Some(false), &["b"])];
        assert!(homes_pane(&tasks, CONDUCTOR) && homes_pane(&tasks, "a") && homes_pane(&tasks, &task_pane("h")));
        assert!(!homes_pane(&tasks, "b") && !homes_pane(&tasks, &task_pane("u")), "the user's own thread");
        assert!(!homes_pane(&tasks, "plain"), "a pane of no task");
    }

    fn reload(t: &HomeTask) -> HomeTask {
        serde_json::from_value(serde_json::to_value(t).unwrap()).unwrap()
    }

    #[test]
    fn home_follows_its_own_tasks_and_not_the_users_threads_also_after_a_reload() {
        let live = vec![task("home", TaskMode::Light, Some(true), &["a"]), task("mine", TaskMode::Light, Some(false), &["b", "c"])];
        let reloaded: Vec<HomeTask> = live.iter().map(reload).collect();
        for tasks in [live, reloaded] {
            assert_eq!(conductor_panes(&tasks), ["a"]);
            assert!(!users_pane(&tasks, &[], "a"));
            assert!(users_pane(&tasks, &[], "b") && users_pane(&tasks, &[], "c"), "sub-threads too");
            assert_eq!(reported_panes(&tasks).collect::<Vec<_>>(), ["a"], "the user's panes are announced as usual");
        }
    }

    #[test]
    fn a_closed_pane_of_the_users_stays_theirs() {
        let direct = vec!["gone".to_string()];
        assert!(users_pane(&[], &direct, "gone"));
        assert!(!users_pane(&[], &direct, "other"));
        // Handed to Home since: its task decides.
        assert!(!users_pane(&[task("t", TaskMode::Light, Some(true), &["gone"])], &direct, "gone"));
    }

    #[test]
    fn a_forked_threads_orchestrator_still_reports_its_agents() {
        let tasks = [task("f", TaskMode::Fork, Some(false), &["a"])];
        assert_eq!(reported_panes(&tasks).collect::<Vec<_>>(), ["a"]);
        assert!(conductor_panes(&tasks).is_empty());
    }

    #[test]
    fn tasks_saved_without_the_flag_are_classified_by_what_only_home_does() {
        let light = task("t", TaskMode::Light, None, &["a"]);
        assert!(reload(&light).managed_by_home.is_none() && light.managed());
        assert!(legacy_managed(&light, &[true]), "start_task's agents get the goal");
        assert!(legacy_managed(&light, &[]), "no live pane to tell by");
        assert!(!legacy_managed(&light, &[false]), "started empty, named later from its first message");
        let empty = HomeTask { goal: String::new(), ..light.clone() };
        assert!(!legacy_managed(&empty, &[false]));
        assert!(!legacy_managed(&HomeTask { mode: TaskMode::Remote, ..empty.clone() }, &[]));
        assert!(legacy_managed(&HomeTask { mode: TaskMode::Fork, ..empty.clone() }, &[]));
        assert!(legacy_managed(&HomeTask { model_note: "cheap and enough".into(), ..light }, &[false]));
    }

    #[test]
    fn a_users_thread_moves_its_own_stage() {
        use AgentStatus::{Done, Error, Idle, NeedsInput, Working};
        assert_eq!(direct_stage(Stage::Running, &[Idle]), None);
        assert_eq!(direct_stage(Stage::Running, &[NeedsInput]), Some(Stage::NeedsYou));
        assert_eq!(direct_stage(Stage::NeedsYou, &[Idle]), Some(Stage::Running));
        assert_eq!(direct_stage(Stage::Running, &[Done]), Some(Stage::Ready));
        assert_eq!(direct_stage(Stage::Running, &[Done, Working]), None);
        assert_eq!(direct_stage(Stage::Running, &[Error]), Some(Stage::Failed));
        assert_eq!(direct_stage(Stage::Ready, &[Working]), Some(Stage::Running));
        assert_eq!(direct_stage(Stage::Ready, &[Done]), None);
        assert_eq!(direct_stage(Stage::Failed, &[Working]), Some(Stage::Running));
    }
}
