//! Settled threads stand by (`winfer_core::standby`): once a second, the agents of threads that
//! settled end, and those of threads moved back start again. Here: which panes make up a thread,
//! what keeps one running, and how a pane starts again.

use super::*;
use crate::terminal::SpawnSettings;
use crate::voice::{HomePane, home_pane, task_pane};
use std::collections::HashSet;
use std::time::Instant;
use winfer_core::settle;
use winfer_core::standby::{self, Action, PaneFacts};

/// How long until a thread that couldn't stand by (a conversation not on disk) is looked at again.
const RETRY: Duration = Duration::from_secs(60);

#[derive(Default)]
pub(super) struct StandbyUi {
    /// Conversations are being looked for on disk.
    checking: bool,
    /// Threads that can't stand by for now, and since when.
    kept: HashMap<String, Instant>,
}

/// A thread with something to decide: settled, or with agents standing by.
struct StandbyThread {
    key: String,
    settled: bool,
    panes: Vec<PaneFacts>,
}

/// Panes' facts (with their thread's key) by thread, in the order they come.
fn by_thread(facts: Vec<(String, PaneFacts)>, settled: impl Fn(&str) -> bool) -> Vec<StandbyThread> {
    let mut out: Vec<StandbyThread> = Vec::new();
    for (key, fact) in facts {
        match out.iter_mut().find(|t| t.key == key) {
            Some(t) => t.panes.push(fact),
            None => out.push(StandbyThread { settled: settled(&key), key, panes: vec![fact] }),
        }
    }
    out.retain(|t| t.settled || t.panes.iter().any(|p| p.standby));
    out
}

impl Root {
    /// Every thread's agents as deciding needs them. `resumable` is taken as given here: finding
    /// out reads files.
    fn standby_threads(&self, cx: &App) -> Vec<StandbyThread> {
        let s = self.state.read(cx);
        let mut facts = Vec::new();
        for pane in s.workspaces.iter().flat_map(|w| &w.panes).filter(|p| p.provider != "shell") {
            let standby = terminal::is_standby(&pane.id);
            // Archived while it stood by: it starts once it's back (or is written to).
            if standby && pane.archived {
                continue;
            }
            let mut fact = if pane.remote.is_some() { PaneFacts { id: pane.id.clone(), ..Default::default() } } else { self.standby_fact(&pane.id, cx) };
            fact.busy |= matches!(pane.status, AgentStatus::Working | AgentStatus::NeedsInput);
            facts.push((self.pane_thread_key(&pane.id), fact));
        }
        for task in self.open_forks() {
            let id = task_pane(&task);
            let mut fact = self.standby_fact(&id, cx);
            // A merged or cancelled task's stays down.
            if fact.standby && self.task(&task).is_none_or(|t| !t.stage.open()) {
                continue;
            }
            fact.busy |= self.fork_queued(&task);
            facts.push((settle::task_key(&task), fact));
        }
        by_thread(facts, |key| s.thread_marks.settled(key).is_some())
    }

    fn standby_fact(&self, id: &str, cx: &App) -> PaneFacts {
        let session = SESSIONS.get(id);
        let has = |f: &dyn Fn(&terminal::Session) -> bool| session.as_ref().is_some_and(|s| f(s));
        let chat = self.chat_model(id).is_some_and(|m| {
            let m = m.read(cx);
            m.unsent() || standby::chat_busy(&m.state)
        });
        PaneFacts {
            id: id.to_string(),
            running: has(&|s| s.running()),
            standby: has(&|s| s.is_standby()),
            busy: chat
                || has(&|s| s.is_waking() || s.has_unsent())
                || self.state.read(cx).starting.contains_key(id)
                || self.has_bg_items(id, cx)
                || self.moving_off(id)
                || self.usage.wakes.iter().any(|w| w.pane_id == id),
            resumable: true,
        }
    }

    /// Once a second.
    pub(super) fn tick_standby(&mut self, cx: &mut Context<Self>) {
        self.load_home(cx);
        if !self.home_loaded() {
            return;
        }
        let threads = self.standby_threads(cx);
        self.standby.kept.retain(|key, at| at.elapsed() < RETRY && threads.iter().any(|t| t.settled && t.key == *key));
        let mut ask = Vec::new();
        for t in threads {
            match standby::decide(t.settled, &t.panes) {
                Action::Wake(panes) => panes.iter().for_each(|p| self.wake_pane(p, cx)),
                Action::StandBy(panes) if !self.standby.checking && !self.standby.kept.contains_key(&t.key) => ask.extend(panes),
                _ => {}
            }
        }
        if ask.is_empty() {
            return;
        }
        let panes: Vec<Pane> = ask.iter().filter_map(|id| self.pane_to_start(id, cx)).map(|(pane, _)| pane).collect();
        let providers = self.state.read(cx).providers.clone();
        self.standby.checking = true;
        cx.spawn(async move |this, cx| {
            let found = cx.background_executor().spawn(async move { panes.into_iter().filter(|p| standby::resumable(p, &providers)).map(|p| p.id).collect::<HashSet<String>>() }).await;
            let _ = this.update(cx, |this, cx| {
                this.standby.checking = false;
                this.stand_by(&ask, &found, cx);
            });
        })
        .detach();
    }

    /// Ends the agents of settled threads as things are now; `found`: those of `asked` whose
    /// conversation is on disk.
    fn stand_by(&mut self, asked: &[String], found: &HashSet<String>, cx: &mut Context<Self>) {
        for mut t in self.standby_threads(cx) {
            if !t.settled || !t.panes.iter().any(|p| asked.contains(&p.id)) {
                continue;
            }
            t.panes.iter_mut().for_each(|p| p.resumable = found.contains(&p.id));
            if t.panes.iter().any(|p| asked.contains(&p.id) && !p.resumable) {
                self.standby.kept.insert(t.key.clone(), Instant::now());
            }
            if let Action::StandBy(panes) = standby::decide(true, &t.panes) {
                for p in panes {
                    terminal::stand_by(&p);
                }
                cx.notify();
            }
        }
    }

    /// Someone wrote to a pane that stands by: its thread is in use again.
    pub(super) fn on_standby_input(&mut self, id: &str, cx: &mut Context<Self>) {
        let key = self.pane_thread_key(id);
        self.touch_thread(&key, cx);
        self.tick_standby(cx);
        // Archived, or of a closed task: this one alone.
        self.wake_pane(id, cx);
    }

    /// The pane and settings its process starts with, resuming where it stopped.
    fn pane_to_start(&self, id: &str, cx: &App) -> Option<(Pane, SpawnSettings)> {
        let launched = SESSIONS.get(id).and_then(|s| s.launched());
        if let Some(HomePane::Task(task)) = home_pane(id) {
            let (mut pane, settings) = launched?;
            pane.session_id = self.fork_session(task).or(pane.session_id);
            return Some((pane, settings));
        }
        let s = self.state.read(cx);
        let mut pane = s.pane(id)?.clone();
        let mut settings = SpawnSettings::of(s, &pane);
        if self.code_models.contains_key(id)
            && let Some(split) = self.split_prompt(id, cx)
        {
            settings.system_prompt = format!("{}\n\n{split}", settings.system_prompt.trim());
        }
        // The account it ran on has its conversation, also when that was the default one (none
        // named): not the one a new agent would start on by now.
        if pane.account_id.is_none() {
            pane.account_id = match launched {
                Some((ran, _)) => ran.account_id,
                None => self.account_for_pane(&pane),
            };
        }
        Some((pane, settings))
    }

    fn wake_pane(&mut self, id: &str, cx: &mut Context<Self>) {
        if !terminal::is_standby(id) {
            return;
        }
        let Some((pane, settings)) = self.pane_to_start(id, cx) else { return };
        if terminal::wake(id, pane, settings, self.events.clone()) {
            self.state.update(cx, |s, cx| {
                s.starting.insert(id.to_string(), "process");
                cx.notify();
            });
        }
    }

    /// A session about to be opened for the first time (after a launch, say): a settled
    /// thread's shows its history and doesn't start.
    pub(super) fn keep_settled_down(&mut self, id: &str, session: &terminal::Session, cx: &mut Context<Self>) {
        self.load_home(cx);
        let s = self.state.read(cx);
        let old = match s.pane(id) {
            Some(p) => p.provider != "shell" && p.remote.is_none() && p.resume && !s.pane_setups.get(id).is_some_and(|x| x.blocks_auto_spawn()),
            None => matches!(home_pane(id), Some(HomePane::Task(t)) if self.fork_session(t).is_some()),
        };
        if old && s.thread_marks.settled(&self.pane_thread_key(id)).is_some() {
            session.keep_down();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pane(id: &str, standby: bool) -> PaneFacts {
        PaneFacts { id: id.into(), running: !standby, standby, resumable: true, ..Default::default() }
    }

    #[::core::prelude::v1::test]
    fn a_threads_panes_are_decided_together() {
        let facts = vec![
            ("task:a".to_string(), pane("a1", false)),
            ("pane:b".to_string(), pane("b", false)),
            ("task:c".to_string(), pane("c1", true)),
            ("task:a".to_string(), PaneFacts { busy: true, ..pane("a2", false) }),
            ("task:c".to_string(), pane("c2", false)),
            ("pane:d".to_string(), pane("d", false)),
        ];
        let threads = by_thread(facts, |key| matches!(key, "task:a" | "pane:b"));
        let got: Vec<(&str, Action)> = threads.iter().map(|t| (t.key.as_str(), standby::decide(t.settled, &t.panes))).collect();
        assert_eq!(got, [("task:a", Action::Nothing), ("pane:b", Action::StandBy(vec!["b".into()])), ("task:c", Action::Wake(vec!["c1".into()]))]);
    }
}
