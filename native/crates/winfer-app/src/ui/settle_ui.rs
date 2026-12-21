//! Auto-settle: threads nobody has touched for a while move to Settled by themselves. The rules
//! and the saved times are `winfer_core::settle`; this wires them to the running app: what counts
//! as activity, the periodic check and the thread menu's Settle / Move out of settled.

use super::threads::{LifecycleBucket, ThreadItem, ThreadKind, ThreadStatus};
use super::menu::MenuItem;
use super::*;
use crate::code::state::now_ms;
use winfer_core::settle::{self, Candidate};

/// A thread's key in the saved marks.
pub(super) fn item_key(item: &ThreadItem) -> String {
    match &item.kind {
        ThreadKind::Task { task_id, .. } => settle::task_key(task_id),
        ThreadKind::Pane { pane_id, .. } => settle::pane_key(pane_id),
    }
}

impl Root {
    /// Everything the check needs to know about each listed thread.
    fn settle_candidates(&self, cx: &App) -> Vec<Candidate> {
        let s = self.state.read(cx);
        let focused = s.focused_pane_id.clone();
        self.threads(cx)
            .items
            .iter()
            .map(|item| {
                let panes: Vec<&str> = item.id.pane_id().into_iter().chain(item.sub_threads.iter().map(|t| t.pane_id.as_str())).collect();
                let task = match &item.id {
                    super::threads::ThreadId::Task(id) => Some(id.as_str()),
                    _ => None,
                };
                let viewed = task.is_some_and(|id| self.home.thread.as_deref() == Some(id))
                    || focused.as_deref().is_some_and(|f| panes.contains(&f) || task.zip(super::thread_overview::parse_thread_tile_id(f)).is_some_and(|(id, tile)| id == tile));
                let background = panes.iter().any(|p| self.bg_tasks.get(*p).is_some_and(|t| t.iter().any(|t| t.status == "running")));
                let active = matches!(item.status, ThreadStatus::Working | ThreadStatus::NeedsYou) || item.summary.working > 0 || item.summary.asks > 0 || background;
                // Closed by stage already, a shell, or on another machine (which settles it itself).
                let exempt = (item.bucket == LifecycleBucket::Settled && item.settled.is_none()) || item.is_shell() || item.remote_machine.is_some();
                Candidate { key: item_key(item), exempt, active, viewed }
            })
            .collect()
    }

    /// Settles what has been quiet long enough. Runs at launch and every few minutes, never while
    /// drawing.
    pub(super) fn auto_settle_sweep(&mut self, cx: &mut Context<Self>) {
        self.load_home(cx);
        if !self.home.loaded || !self.state.read(cx).hydrated {
            return;
        }
        let now = now_ms();
        let candidates = self.settle_candidates(cx);
        let checked_ago = self.settle_checked.replace(now).map(|at| now.saturating_sub(at));
        let (enabled, hours) = {
            let s = self.state.read(cx);
            (s.auto_settle, s.auto_settle_hours)
        };
        let before = self.state.read(cx).thread_marks.clone();
        let mut after = before.clone();
        after.sweep(&candidates, now, hours, enabled, checked_ago);
        if after != before {
            self.state.update(cx, |s, cx| {
                s.thread_marks = after;
                cx.notify();
            });
        }
    }

    /// Once the saved state and the tasks are in: a check shortly after launch, then regularly.
    pub(super) fn start_auto_settle(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            // Remote machines and chats report in over the first moments.
            cx.background_executor().timer(Duration::from_secs(20)).await;
            loop {
                if this.update(cx, |this, cx| this.auto_settle_sweep(cx)).is_err() {
                    break;
                }
                cx.background_executor().timer(Duration::from_millis(settle::CHECK_EVERY_MS)).await;
            }
        })
        .detach();
    }

    /// The thread a pane belongs to, as a key.
    pub(super) fn pane_thread_key(&self, pane: &str) -> String {
        if let Some(crate::voice::HomePane::Task(task)) = crate::voice::home_pane(pane) {
            return settle::task_key(task);
        }
        match super::home_nav::owning_task(&self.home.tasks, pane, None) {
            Some(task) => settle::task_key(task),
            None => settle::pane_key(pane),
        }
    }

    /// Work or a question in a pane's chat: its thread was touched, and is no longer settled.
    /// Opening or viewing a chat is not this.
    pub(super) fn note_chat_activity(&mut self, pane: &str, cx: &mut Context<Self>) {
        let active = self.chat(pane).is_some_and(|m| {
            let st = &m.read(cx).state;
            st.busy || !st.approvals.is_empty()
        });
        if active {
            self.touch_thread(&self.pane_thread_key(pane), cx);
        }
    }

    /// A message went to a pane's chat: a settled thread is in use again and moves out of
    /// settled right away (a copied one on the machine it belongs to), its agents waking.
    pub(super) fn bring_back_on_message(&mut self, pane: &str, cx: &mut Context<Self>) {
        let key = self.message_thread_key(pane, cx);
        let settled = match key.strip_prefix("task:").and_then(|id| self.task(id)).and_then(|t| t.copied.as_ref()) {
            Some(c) => c.settled.is_some(),
            None => self.state.read(cx).thread_marks.settled(&key).is_some(),
        };
        if settled {
            self.settle_thread(&key, false, cx);
            self.tick_standby(cx);
        }
    }

    /// The thread a pane belongs to, as a key; a tile of another machine's pane finds the copied
    /// thread it mirrors.
    fn message_thread_key(&self, pane: &str, cx: &App) -> String {
        let s = self.state.read(cx);
        let remote = s.pane(pane).and_then(|p| p.remote.as_ref()).map(|r| (r.peer.as_str(), r.pane.as_str()));
        match remote.and_then(|r| super::home_nav::owning_task(&self.home.tasks, pane, Some(r))) {
            Some(task) => settle::task_key(task),
            None => self.pane_thread_key(pane),
        }
    }

    /// Output of a terminal pane.
    pub(super) fn note_pane_output(&mut self, pane: &str, cx: &mut Context<Self>) {
        // What it still said as it was put on standby.
        if terminal::is_standby(pane) {
            return;
        }
        self.touch_thread(&self.pane_thread_key(pane), cx);
    }

    pub(super) fn touch_thread(&mut self, key: &str, cx: &mut Context<Self>) {
        let now = now_ms();
        if !self.state.read(cx).thread_marks.stale(key, now) {
            return;
        }
        self.state.update(cx, |s, cx| {
            s.thread_marks.touch(key, now);
            cx.notify();
        });
    }

    /// The thread menu's entry: Settle a live thread, or move a settled one back.
    pub(super) fn settle_menu_item(&self, item: &ThreadItem) -> Option<MenuItem> {
        if item.is_shell() {
            return None;
        }
        let key = item_key(item);
        if item.settled.is_some() {
            return Some(MenuItem::run("Move out of settled", move |this, _, cx| this.settle_thread(&key, false, cx)));
        }
        (item.bucket != LifecycleBucket::Settled).then(|| {
            MenuItem::run("Settle", move |this, _, cx| {
                this.settle_thread(&key, true, cx);
            })
        })
    }

    /// Settle / Move out of settled menu item for a task's focused-thread `⋯` menu.
    pub(super) fn task_settle_menu_item(&self, task_id: &str, open: bool, cx: &App) -> Option<MenuItem> {
        if !open {
            return None;
        }
        let key = settle::task_key(task_id);
        let settled = match self.task(task_id).and_then(|t| t.copied.as_ref()) {
            Some(c) => c.settled.is_some(),
            None => self.state.read(cx).thread_marks.settled(&key).is_some(),
        };
        if settled {
            Some(MenuItem::run("Move out of settled", move |this, _, cx| this.settle_thread(&key, false, cx)))
        } else {
            Some(MenuItem::run("Settle", move |this, _, cx| {
                this.settle_thread(&key, true, cx);
            }))
        }
    }
}
