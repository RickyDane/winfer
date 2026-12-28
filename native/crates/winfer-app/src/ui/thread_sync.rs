//! The same threads on every paired machine. A machine shares its own thread list
//! (`winfer_core::thread_share`) and the others keep a copy of each thread as a remote task that
//! says what its owner says: ready, working, settled, archived, done. Settling, archiving or
//! closing a copy asks the owner, whose next list brings the change to everyone.

use super::closing::{hides_pane, hides_thread};
use super::connect_ui::{Mirror, RemotePane, parse_status};
use super::home::{HomeTask, Stage, TaskMode};
use super::threads::{LifecycleBucket, ThreadId, ThreadItem, ThreadList, ThreadStatus};
use super::*;
use crate::voice::{HomePane, home_pane, task_pane};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::HashSet;
use std::time::Instant;
use winfer_core::settle::{self, Settled};
use winfer_core::thread_share::{Bucket, SharedThread};

/// Threads are told to the other machines at most this often.
const SHARE_EVERY: Duration = Duration::from_millis(250);
/// Looks for changes to share this often while the window isn't drawn.
const UNDRAWN_EVERY: Duration = Duration::from_secs(1);
/// How long a thread closed here stays away while its machine closes it.
pub(super) const CLOSING: Duration = Duration::from_secs(15);
/// A thread just started there is kept this long before its machine's list has it.
const STARTING_SECS: u64 = 30;

/// A remote task that is another machine's thread: what its owner last said about it.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Copied {
    /// Its key on that machine.
    pub key: String,
    pub bucket: Bucket,
    pub settled: Option<Settled>,
    pub status: String,
}

impl Copied {
    /// Settled or brought back, as its owner will say: one that works or asks stays live.
    fn settle(&mut self, settled: bool) {
        let live = matches!(self.status.as_str(), "working" | "needs-you");
        self.settled = (settled && !live).then_some(Settled { auto: false });
        self.bucket = match self.status.as_str() {
            _ if self.settled.is_some() => Bucket::Settled,
            "ready" => Bucket::Ready,
            _ => Bucket::Working,
        };
    }

    pub fn bucket(&self) -> LifecycleBucket {
        match self.bucket {
            Bucket::Ready => LifecycleBucket::Ready,
            Bucket::Working => LifecycleBucket::Working,
            Bucket::Settled => LifecycleBucket::Settled,
        }
    }

    pub fn status(&self) -> (ThreadStatus, &'static str) {
        match self.status.as_str() {
            "needs-you" => (ThreadStatus::NeedsYou, "needs you"),
            "working" => (ThreadStatus::Working, "running"),
            "ready" => (ThreadStatus::Ready, "ready"),
            "failed" => (ThreadStatus::Failed, "failed"),
            _ => (ThreadStatus::Idle, "idle"),
        }
    }
}

impl HomeTask {
    /// Purely another machine's thread: its owner decides about it, nothing here does.
    pub fn is_copy(&self) -> bool {
        self.copied.is_some() && !self.managed()
    }
}

fn status_word(s: ThreadStatus) -> &'static str {
    match s {
        ThreadStatus::NeedsYou => "needs-you",
        ThreadStatus::Working => "working",
        ThreadStatus::Ready => "ready",
        ThreadStatus::Failed => "failed",
        ThreadStatus::Idle => "idle",
    }
}

/// This machine's own threads, as the others get them: not its copies of theirs, nor terminals.
pub fn shared_threads(list: &ThreadList, s: &AppState, tasks: &[HomeTask]) -> Vec<SharedThread> {
    // A finished task's agent that is listed as a thread of its own goes with that one.
    let listed: HashSet<&str> = list.items.iter().filter_map(|i| i.id.pane_id()).collect();
    let mut taken: HashSet<String> = HashSet::new();
    let mut out = Vec::new();
    let all = || list.items.iter().map(|i| (i, false)).chain(list.archived.iter().map(|i| (i, true)));
    let base = |item: &ThreadItem, archived: bool| SharedThread {
        key: super::settle_ui::item_key(item),
        title: item.title.clone(),
        bucket: match item.bucket {
            LifecycleBucket::Ready => Bucket::Ready,
            LifecycleBucket::Working => Bucket::Working,
            LifecycleBucket::Settled => Bucket::Settled,
        },
        settled: item.settled,
        archived,
        status: status_word(item.status).into(),
        workspace: item.workspace.clone(),
        workspace_id: item.workspace_id.clone().unwrap_or_default(),
        updated: item.updated,
        ..Default::default()
    };
    for (item, archived) in all() {
        let ThreadId::Task(id) = &item.id else { continue };
        let Some(task) = tasks.iter().find(|t| t.id == *id).filter(|t| t.mode != TaskMode::Remote) else { continue };
        let mut t = base(item, archived);
        let mut own: Vec<&Pane> = Vec::new();
        for p in task.panes.iter().filter_map(|p| s.pane(p)) {
            match &p.remote {
                Some(r) => t.away.push((r.peer.clone(), r.pane.clone())),
                None if listed.contains(p.id.as_str()) || !taken.insert(p.id.clone()) => {}
                None => own.push(p),
            }
        }
        if task.mode == TaskMode::Fork && task.stage.open() {
            t.main = Some(task_pane(id));
            t.provider = "winfer".into();
        } else if let Some(main) = own.iter().find(|p| !p.archived).or(own.first()).copied() {
            t.main = Some(main.id.clone());
            t.provider = main.provider.clone();
            t.model = main.current_model.clone().or_else(|| main.model.clone());
            own.retain(|p| p.id != main.id);
        }
        t.panes = own.iter().map(|p| p.id.clone()).collect();
        t.model = t.model.or_else(|| task.model.clone());
        t.stage = serde_json::to_value(task.stage).ok().and_then(|v| v.as_str().map(str::to_string));
        if t.provider.is_empty() {
            t.provider = task.agent.clone().unwrap_or_else(|| "winfer".into());
        }
        out.push(t);
    }
    for (item, archived) in all() {
        let Some(pane) = item.id.pane_id().and_then(|p| s.pane(p)) else { continue };
        if pane.remote.is_some() || pane.provider == "shell" || !taken.insert(pane.id.clone()) {
            continue;
        }
        out.push(SharedThread { main: Some(pane.id.clone()), provider: pane.provider.clone(), model: pane.current_model.clone().or_else(|| pane.model.clone()), ..base(item, archived) });
    }
    out
}

/// Panes here that are agents of another machine's thread: listed in that one, not on their own.
pub fn lent_panes<'a>(s: &AppState, tasks: &'a [HomeTask]) -> HashSet<&'a str> {
    tasks.iter().filter(|t| t.is_copy()).flat_map(|t| &t.panes).map(String::as_str).filter(|p| s.pane(p).is_some_and(|p| p.remote.is_none())).collect()
}

/// Forked tasks' orchestrators run in no workspace, so the pane list lacks them: added from the
/// threads, for their chats to open here.
pub fn add_orchestrators(mirror: &mut Mirror) {
    mirror.panes.retain(|p| !p.orchestrator);
    for t in mirror.threads.iter().flatten() {
        let Some(main) = t.main.as_deref().filter(|m| matches!(home_pane(m), Some(HomePane::Task(_)))) else { continue };
        let status = match t.status.as_str() {
            "needs-you" => "needs-input",
            "ready" => "done",
            "failed" => "error",
            other => other,
        };
        mirror.panes.push(RemotePane {
            id: main.to_string(),
            title: t.title.clone(),
            workspace: t.workspace.clone(),
            workspace_id: t.workspace_id.clone(),
            provider: t.provider.clone(),
            status: parse_status(status),
            model: t.model.clone(),
            orchestrator: true,
            order: t.order.clone(),
            ..Default::default()
        });
    }
}

/// What one machine's thread list changes here.
#[derive(Debug, Default, PartialEq)]
pub struct CopyPlan {
    /// (index in its list, the task here that shows it; None: a new one).
    pub show: Vec<(usize, Option<String>)>,
    /// Tasks here whose thread is gone there, or which show one that another task shows.
    pub drop: Vec<String>,
}

/// `nested`: panes there that are agents of a thread of another machine; `closing`: main panes of
/// threads just closed here; `starting`: tasks whose session there was only just asked for.
pub fn plan_copies(peer: &str, threads: &[SharedThread], tasks: &[HomeTask], panes: &[RemotePane], nested: &HashSet<String>, closing: &HashSet<String>, starting: &HashSet<String>, up: bool) -> CopyPlan {
    let mut plan = CopyPlan::default();
    let theirs: Vec<&HomeTask> = tasks.iter().filter(|t| t.mode == TaskMode::Remote && t.machine.as_deref() == Some(peer)).collect();
    let mut used: HashSet<&str> = HashSet::new();
    for (i, th) in threads.iter().enumerate() {
        if th.main.as_ref().is_some_and(|m| nested.contains(m) || closing.contains(m)) {
            continue;
        }
        let fit = |t: &HomeTask| -> Option<u8> {
            let at = t.remote_pane.as_ref();
            if t.copied.as_ref().is_some_and(|c| c.key == th.key) {
                return Some(0);
            }
            if at.is_some() && at == th.main.as_ref() {
                return Some(1);
            }
            if at.is_some_and(|p| th.panes.contains(p)) {
                return Some(2);
            }
            // Asked for from here and not seen yet: found by its title.
            (at.is_none() && t.copied.is_none() && th.main.as_ref().and_then(|m| panes.iter().find(|p| p.id == *m)).is_some_and(|p| t.orchestrated_by(p))).then_some(3)
        };
        let best = theirs.iter().filter(|t| !used.contains(t.id.as_str())).filter_map(|t| Some((fit(t)?, t.created, t))).min_by_key(|(f, created, _)| (*f, *created));
        if let Some((_, _, t)) = best {
            used.insert(&t.id);
        }
        plan.show.push((i, best.map(|(_, _, t)| t.id.clone())));
    }
    if up {
        plan.drop = theirs.iter().filter(|t| !t.managed() && !used.contains(t.id.as_str()) && !starting.contains(&t.id) && (t.copied.is_some() || t.remote_pane.is_some())).map(|t| t.id.clone()).collect();
    }
    plan
}

impl Root {
    /// [`shared_threads`], with the servers their orchestrators want to order.
    fn threads_to_share(&self, list: &ThreadList, cx: &App) -> Vec<SharedThread> {
        let mut threads = shared_threads(list, self.state.read(cx), &self.home.tasks);
        for t in &mut threads {
            t.order = t.main.as_deref().filter(|m| home_pane(m).is_some()).and_then(|m| self.order_waits(m, cx)).and_then(|(id, _)| super::server_card::read(|s| s.get(&id).cloned()));
        }
        threads
    }

    /// Tells the paired machines this one's threads, when they changed.
    pub(super) fn share_threads(&mut self, list: &ThreadList, cx: &mut Context<Self>) {
        self.connect.share_checked = Some(Instant::now());
        if !self.home.loaded || crate::connect::subscribers().is_empty() {
            return;
        }
        let threads = self.threads_to_share(list, cx);
        if self.connect.shared.as_ref() == Some(&threads) {
            return;
        }
        if let Some(left) = self.connect.shared_at.and_then(|at| SHARE_EVERY.checked_sub(at.elapsed())) {
            if !std::mem::replace(&mut self.connect.share_waits, true) {
                cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(left).await;
                    let _ = this.update(cx, |this, cx| {
                        this.connect.share_waits = false;
                        let list = this.threads(cx);
                        this.share_threads(&list, cx);
                    });
                })
                .detach();
            }
            return;
        }
        self.connect.shared_at = Some(Instant::now());
        crate::connect::broadcast(&json!({"t": "threads", "threads": threads}));
        self.connect.shared = Some(threads);
    }

    /// Frames tell the paired machines what changed, but a covered window (or a locked screen)
    /// draws none: then this does.
    pub(super) fn start_sharing(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(UNDRAWN_EVERY).await;
                let checked = this.update(cx, |this, cx| {
                    let drawn = this.connect.share_checked.is_some_and(|at| at.elapsed() < UNDRAWN_EVERY);
                    if !drawn && !crate::connect::subscribers().is_empty() {
                        this.share_now(cx);
                    }
                });
                if checked.is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    /// Sends the paired machines what changed here, without waiting for a frame.
    fn share_now(&mut self, cx: &mut Context<Self>) {
        self.sync_mobile(cx);
        let list = self.threads(cx);
        self.share_threads(&list, cx);
    }

    /// This machine's threads for the mirror a peer asks for; null until the saved ones are read.
    pub(super) fn shared_threads_json(&self, cx: &App) -> Value {
        if !self.home.loaded {
            return Value::Null;
        }
        json!(self.threads_to_share(&self.threads(cx), cx))
    }

    /// A machine's `threads`.
    pub(super) fn on_remote_threads(&mut self, peer: &str, msg: &Value, cx: &mut Context<Self>) {
        let Some(threads) = SharedThread::parse_all(&msg["threads"]) else { return };
        let Some(mirror) = self.connect.mirrors.get_mut(peer) else { return };
        mirror.threads = Some(threads);
        mirror.waits_for_threads = false;
        add_orchestrators(mirror);
        let orchestrators: Vec<RemotePane> = mirror.panes.iter().filter(|p| p.orchestrator).cloned().collect();
        for p in &orchestrators {
            self.sync_remote_tiles(peer, p, cx);
        }
        self.send_closings(peer, cx);
        self.sync_remote_threads(peer, cx);
        cx.notify();
    }

    /// Makes the threads of `peer` here what that machine says they are.
    pub(super) fn sync_copies(&mut self, peer: &str, cx: &mut Context<Self>) {
        self.copy_threads(peer, cx);
        // Other machines' threads may have agents on this one, which can only be shown now.
        let others: Vec<String> = self
            .connect
            .mirrors
            .iter()
            .filter(|(p, m)| p.as_str() != peer && m.loaded && m.threads.iter().flatten().any(|t| t.away.iter().any(|(at, _)| at == peer)))
            .map(|(p, _)| p.clone())
            .collect();
        for other in others {
            self.copy_threads(&other, cx);
        }
    }

    fn copy_threads(&mut self, peer: &str, cx: &mut Context<Self>) {
        let Some(mirror) = self.connect.mirrors.get(peer).filter(|m| m.loaded).cloned() else { return };
        let Some(mut threads) = mirror.threads.clone() else { return };
        threads.retain(|t| !hides_thread(&self.home.closing, peer, t));
        let connect = crate::connect::get();
        let up = connect.is_some_and(|c| c.is_up(peer));
        let me = connect.map(|c| c.status().instance_id).unwrap_or_default();
        let machine = crate::connect::peer_name(peer).unwrap_or_else(|| "another machine".into());
        let hidden = !self.state.read(cx).open_sub_threads_as_panes();
        let before = self.home.tasks.clone();

        let closing: HashSet<String> = self.connect.dismissed.iter().filter(|((p, _), at)| p == peer && at.elapsed() < CLOSING).map(|((_, id), _)| id.clone()).collect();
        let nested: HashSet<String> = {
            let s = self.state.read(cx);
            let other = |t: &&HomeTask| t.mode != TaskMode::Remote || t.machine.as_deref() != Some(peer);
            self.home.tasks.iter().filter(other).flat_map(|t| &t.panes).filter_map(|p| s.pane(p)?.remote.as_ref()).filter(|r| r.peer == peer).map(|r| r.pane.clone()).collect()
        };
        let now = super::home::now_secs();
        let starting: HashSet<String> = self
            .home
            .tasks
            .iter()
            .filter(|t| self.home.pending_remote.contains_key(&t.id) || (t.copied.is_none() && now.saturating_sub(t.updated.max(t.created)) < STARTING_SECS))
            .map(|t| t.id.clone())
            .collect();
        let plan = plan_copies(peer, &threads, &self.home.tasks, &mirror.panes, &nested, &closing, &starting, up);

        // Gone there (or shown twice here). Their tiles go below, with every pane that's no
        // thread's anymore.
        for id in &plan.drop {
            if self.home.thread.as_deref() == Some(id.as_str()) {
                self.home.thread = None;
            }
            self.home.remote_watch.remove(id);
            self.home.tasks.retain(|t| t.id != *id);
        }
        // A task Home runs there: closed once its orchestrator is gone.
        let lost: Vec<String> = self
            .home
            .tasks
            .iter()
            .filter(|t| up && t.managed() && t.stage.open() && t.mode == TaskMode::Remote && t.machine.as_deref() == Some(peer) && !self.home.pending_remote.contains_key(&t.id))
            .filter(|t| t.remote_pane.as_ref().is_some_and(|p| !mirror.panes.iter().any(|m| m.id == *p)))
            .map(|t| t.id.clone())
            .collect();
        for id in lost {
            self.close_task(&id, Stage::Cancelled, cx);
        }

        let mut kept: HashSet<String> = nested;
        for (i, task) in plan.show {
            let th = &threads[i];
            kept.extend(th.main.iter().chain(&th.panes).cloned());
            let rp = th.main.as_deref().and_then(|m| mirror.panes.iter().find(|p| p.id == m));
            let id = task.unwrap_or_else(|| {
                let number = super::home::free_number(&self.home.tasks);
                let id = super::home::new_task_id(number);
                self.home.tasks.push(HomeTask { id: id.clone(), number, machine: Some(peer.to_string()), mode: TaskMode::Remote, created: now, updated: now, managed_by_home: Some(false), ..Default::default() });
                id
            });
            // Its panes: the main chat's tile, then its sub-threads, then agents elsewhere.
            let main_tile = th.main.as_deref().and_then(|m| self.copy_tile(peer, m, None, hidden, cx));
            let mut tiles: Vec<String> = Vec::new();
            for p in &th.panes {
                // Closed here by hand: only that thread's row would bring it back.
                if !self.connect.dismissed.contains_key(&(peer.to_string(), p.clone())) && !hides_pane(&self.home.closing, peer, p) {
                    tiles.extend(self.copy_tile(peer, p, main_tile.as_deref(), hidden, cx));
                }
            }
            for (at, pane) in &th.away {
                if *at == me {
                    tiles.extend(self.state.read(cx).pane(pane).filter(|p| p.remote.is_none()).map(|p| p.id.clone()));
                } else {
                    tiles.extend(self.copy_tile(at, pane, main_tile.as_deref(), hidden, cx));
                }
            }
            let Some(t) = self.task_mut(&id) else { continue };
            t.copied = Some(Copied { key: th.key.clone(), bucket: th.bucket, settled: th.settled, status: th.status.clone() });
            t.workspace = format!("{machine}/{}", th.workspace);
            t.agent = Some(th.provider.clone());
            if t.managed() {
                if th.main.is_some() {
                    t.remote_pane = th.main.clone();
                }
                tiles.retain(|p| !t.panes.contains(p));
                t.panes.extend(tiles);
                continue;
            }
            t.remote_pane = th.main.clone();
            t.panes = tiles;
            if !t.custom_name {
                t.name = th.title.clone();
            }
            t.stage = match th.stage.as_deref().and_then(Stage::parse) {
                Some(stage) => stage,
                None => super::home::stage_from_remote_status(rp.map(|p| p.status).unwrap_or_default(), Some(t.stage)),
            };
            if th.updated > 0 {
                t.updated = th.updated;
            }
        }

        // Terminals there are panes here; archived ones are in the Archive here too.
        for p in mirror.panes.iter().filter(|p| p.provider == "shell" && !self.connect.dismissed.contains_key(&(peer.to_string(), p.id.clone())) && !hides_pane(&self.home.closing, peer, &p.id)).map(|p| p.id.clone()).collect::<Vec<_>>() {
            self.copy_tile(peer, &p, None, false, cx);
        }
        if up {
            let stale: Vec<(String, (String, String))> = self
                .state
                .read(cx)
                .all_panes()
                .filter_map(|p| Some((p, p.remote.as_ref().filter(|r| r.peer == peer)?)))
                .filter(|(p, r)| !mirror.panes.iter().any(|m| m.id == r.pane) || (p.provider != "shell" && !kept.contains(&r.pane)))
                .map(|(p, r)| (p.id.clone(), (r.peer.clone(), r.pane.clone())))
                .collect();
            for (local, there) in stale {
                let known = self.connect.dismissed.get(&there).copied();
                self.close_pane(&local, cx);
                // Not closed by the user: it may be a thread again.
                if known.is_none() {
                    self.connect.dismissed.remove(&there);
                }
            }
        }
        self.connect.dismissed.retain(|(p, id), _| p != peer || mirror.panes.iter().any(|m| m.id == *id));
        self.follow_remote_tiles(peer, &mirror, cx);
        if self.home.tasks != before {
            self.save_home(cx);
            self.reconcile_orphan_headless(cx);
            cx.notify();
        }
    }

    /// The tile of a pane on another machine, in the Archive here when it is there.
    fn copy_tile(&mut self, peer: &str, pane: &str, parent: Option<&str>, hidden: bool, cx: &mut Context<Self>) -> Option<String> {
        let id = self.remote_tile_for(peer, pane, parent, hidden, true, cx)?;
        let archived = self.connect.mirrors.get(peer).and_then(|m| m.panes.iter().find(|p| p.id == pane)).map(|p| p.archived);
        let here = self.state.read(cx).pane(&id).map(|p| p.archived);
        if let (Some(there), Some(here)) = (archived, here)
            && there != here
        {
            self.update_state(cx, |s| if there { s.archive_pane(&id) } else { s.unarchive_pane(&id) });
        }
        Some(id)
    }

    /// The copied thread `id`: its machine and its key there.
    fn copied_key(&self, id: &str) -> Option<(String, String)> {
        let t = self.task(id)?;
        Some((t.machine.clone()?, t.copied.as_ref()?.key.clone()))
    }

    /// Asks a copied thread's machine to do something with it; false when it can't be reached.
    fn ask_owner(&mut self, peer: &str, msg: Value, what: &str, cx: &mut Context<Self>) -> bool {
        let name = crate::connect::peer_name(peer).unwrap_or_else(|| "the other machine".into());
        if !crate::connect::get().is_some_and(|c| c.is_up(peer)) {
            self.toast(format!("{name} is offline: couldn't {what} its thread."), cx);
            return false;
        }
        self.connect_request(peer, msg, Some(format!("Couldn't {what} the thread on {name}")));
        true
    }

    /// Settles a thread or moves it back, on the machine it belongs to.
    pub(super) fn settle_thread(&mut self, key: &str, settled: bool, cx: &mut Context<Self>) {
        let copy = key.strip_prefix("task:").and_then(|id| Some((id.to_string(), self.copied_key(id)?)));
        let Some((id, (peer, there))) = copy else {
            let now = crate::code::state::now_ms();
            self.state.update(cx, |s, cx| {
                if settled {
                    s.thread_marks.settle(key, now, false);
                } else {
                    s.thread_marks.touch(key, now);
                }
                cx.notify();
            });
            return;
        };
        if !self.ask_owner(&peer, json!({"t": "thread.settle", "key": there, "settled": settled}), if settled { "settle" } else { "bring back" }, cx) {
            return;
        }
        // Shown right away; the owner's next list has the last word.
        if let Some(c) = self.task_mut(&id).and_then(|t| t.copied.as_mut()) {
            c.settle(settled);
        }
        self.save_home(cx);
        cx.notify();
    }

    /// Archives or restores a whole copied thread whose main chat is `pane`; false when that pane
    /// is none's (an older machine, a sub-thread, a terminal).
    pub(super) fn archive_copy(&mut self, peer: &str, pane: &str, restore: bool, cx: &mut Context<Self>) -> bool {
        let owned = |t: &&HomeTask| t.copied.is_some() && t.machine.as_deref() == Some(peer) && t.remote_pane.as_deref() == Some(pane);
        let Some(key) = self.home.tasks.iter().find(owned).and_then(|t| t.copied.as_ref()).map(|c| c.key.clone()) else { return false };
        self.ask_owner(peer, json!({"t": "thread.archive", "key": key, "restore": restore}), if restore { "restore" } else { "archive" }, cx);
        true
    }

    /// Closes a copied thread where it runs, with its agents' worktrees when `remove_worktrees`;
    /// false when `id` is no copy. While its machine is offline it goes here, and there later.
    pub(super) fn close_copy(&mut self, id: &str, keep_agents: bool, remove_worktrees: bool, cx: &mut Context<Self>) -> bool {
        if !self.task(id).is_some_and(HomeTask::is_copy) {
            return false;
        }
        let Some((peer, key)) = self.copied_key(id) else { return false };
        if !crate::connect::get().is_some_and(|c| c.is_up(&peer)) {
            self.close_copy_offline(id, &peer, key, keep_agents, remove_worktrees, cx);
            return true;
        }
        self.ask_owner(&peer, json!({"t": "thread.close", "key": key, "keepAgents": keep_agents, "removeWorktree": remove_worktrees}), "close", cx);
        if !keep_agents && let Some(main) = self.task(id).and_then(|t| t.remote_pane.clone()) {
            self.connect.dismissed.insert((peer.clone(), main), Instant::now());
        }
        if self.home.thread.as_deref() == Some(id) {
            self.home.thread = None;
        }
        self.home.tasks.retain(|t| t.id != id);
        self.save_home(cx);
        self.sync_copies(&peer, cx);
        // Still there after a while (it didn't close): shown again.
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(CLOSING + Duration::from_secs(1)).await;
            let _ = this.update(cx, |this, cx| this.sync_copies(&peer, cx));
        })
        .detach();
        cx.notify();
        true
    }

    /// Takes a finished thread off the list, on the machine it belongs to.
    pub(super) fn forget_thread(&mut self, id: &str, cx: &mut Context<Self>) {
        if self.close_copy(id, true, false, cx) {
            return;
        }
        if self.home.thread.as_deref() == Some(id) {
            self.home.thread = None;
        }
        self.home.tasks.retain(|t| t.id != id);
        self.save_home(cx);
        self.reconcile_orphan_headless(cx);
        cx.notify();
    }

    /// `thread.settle`, `thread.archive` and `thread.close` from a paired machine. The task is done
    /// once the worktrees it closes with (`removeWorktree`) are removed.
    pub(super) fn on_thread_action(&mut self, kind: &str, msg: &Value, cx: &mut Context<Self>) -> Result<Task<Result<(), String>>, String> {
        self.load_home(cx);
        let key = msg["key"].as_str().unwrap_or_default().to_string();
        let gone = || "That thread is gone.".to_string();
        let task = key.strip_prefix("task:").map(|id| self.task(id).filter(|t| t.mode != TaskMode::Remote).cloned().ok_or_else(gone)).transpose()?;
        let panes: Vec<String> = {
            let s = self.state.read(cx);
            let ids: Vec<String> = match &task {
                Some(t) => t.panes.clone(),
                None => vec![key.strip_prefix("pane:").ok_or_else(gone)?.to_string()],
            };
            ids.into_iter().filter(|p| s.pane(p).is_some_and(|p| p.remote.is_none())).collect()
        };
        if task.is_none() && panes.is_empty() {
            return Err(gone());
        }
        let mut done = Task::ready(Ok(()));
        let keep_agents = msg["keepAgents"] == true;
        let remove = !keep_agents && msg["removeWorktree"] == true;
        match kind {
            "thread.settle" => self.settle_thread(&key, msg["settled"] != false, cx),
            "thread.archive" => {
                if task.as_ref().is_some_and(|t| t.mode == TaskMode::Fork && t.stage.open()) {
                    return Err("Task orchestrators can't be archived.".into());
                }
                let restore = msg["restore"] == true;
                self.update_state(cx, |s| {
                    for p in &panes {
                        if restore { s.unarchive_pane(p) } else { s.archive_pane(p) }
                    }
                });
            }
            _ => match &task {
                Some(t) if t.stage.open() => done = self.close_thread_with(&t.id, keep_agents, remove, cx),
                finished => {
                    let s = self.state.read(cx);
                    let trees: Vec<Pane> = panes.iter().filter(|_| remove).filter_map(|p| s.pane(p)).filter(|p| p.worktree.is_some()).cloned().collect();
                    match finished {
                        Some(t) => self.forget_thread(&t.id, cx),
                        None => panes.iter().for_each(|p| self.close_pane(p, cx)),
                    }
                    done = self.discard_all(trees, cx);
                }
            },
        }
        // Told even if nothing changed: the one who asked already shows it done.
        self.connect.shared = None;
        self.share_now(cx);
        Ok(done)
    }

    /// A task Home ran on another machine is done: that machine's thread settles too.
    pub(super) fn settle_remote_task(&mut self, id: &str, cx: &mut Context<Self>) {
        let open = self.task(id).filter(|t| t.managed() && t.copied.as_ref().is_some_and(|c| c.bucket != Bucket::Settled)).and_then(|t| t.machine.clone());
        if open.is_some_and(|peer| crate::connect::get().is_some_and(|c| c.is_up(&peer))) {
            self.settle_thread(&settle::task_key(id), true, cx);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::connect_ui::Mirror;
    use super::super::home::{HomeTask, Stage, TaskMode};
    use super::super::threads::{LifecycleBucket, TaskRuntime, ThreadList, build_threads};
    use super::{Copied, CopyPlan, add_orchestrators, plan_copies, shared_threads};
    use crate::model::{AgentStatus, AppState, Pane, RemoteRef};
    use crate::voice::task_pane;
    use std::collections::{HashMap, HashSet};
    use winfer_core::settle;
    use winfer_core::thread_share::{Bucket, SharedThread};

    fn pane(s: &mut AppState, id: &str, provider: &str, status: AgentStatus) {
        let workspace_id = s.workspaces[0].id.clone();
        s.workspaces[0].panes.push(Pane { id: id.into(), provider: provider.into(), status, workspace_id, ..Default::default() });
    }

    fn task(id: &str, n: u32, mode: TaskMode, stage: Stage, panes: &[&str]) -> HomeTask {
        HomeTask { id: id.into(), number: n, name: id.into(), mode, stage, panes: panes.iter().map(|p| p.to_string()).collect(), managed_by_home: Some(false), ..Default::default() }
    }

    fn machine() -> AppState {
        let mut s = AppState::default();
        if s.workspaces.is_empty() {
            s.remote_workspace("x", "w", "web");
            s.workspaces[0].remote = None;
        }
        s.workspaces[0].panes.clear();
        s
    }

    fn counts(l: &ThreadList) -> (usize, usize, usize, usize) {
        let n = |b| l.items.iter().filter(|i| i.bucket == b && !i.is_shell()).count();
        (n(LifecycleBucket::Ready), n(LifecycleBucket::Working), n(LifecycleBucket::Settled), l.archived.iter().filter(|i| !i.is_shell()).count())
    }

    fn list(s: &AppState, tasks: &[HomeTask]) -> ThreadList {
        build_threads(s, tasks, &HashMap::<String, TaskRuntime>::new(), 1000)
    }

    /// The machine the threads run on: one of every kind.
    fn owner() -> (AppState, Vec<HomeTask>) {
        let mut s = machine();
        pane(&mut s, "ready", "claude", AgentStatus::Done);
        pane(&mut s, "busy", "winfer", AgentStatus::Working);
        pane(&mut s, "sub", "winfer", AgentStatus::Idle);
        pane(&mut s, "quiet", "winfer", AgentStatus::Done);
        pane(&mut s, "stowed", "winfer", AgentStatus::Idle);
        pane(&mut s, "stowed-sub", "winfer", AgentStatus::Idle);
        pane(&mut s, "bare", "codex", AgentStatus::Done);
        pane(&mut s, "sh", "shell", AgentStatus::Idle);
        for p in ["stowed", "stowed-sub"] {
            s.pane_mut(p).unwrap().archived = true;
        }
        s.pane_mut("sub").unwrap().headless = true;
        let tasks = vec![
            task("t-ready", 1, TaskMode::Light, Stage::Ready, &["ready"]),
            task("t-busy", 2, TaskMode::Light, Stage::Running, &["busy", "sub"]),
            task("t-quiet", 3, TaskMode::Light, Stage::Ready, &["quiet"]),
            task("t-stowed", 4, TaskMode::Light, Stage::Running, &["stowed", "stowed-sub"]),
            task("t-merged", 5, TaskMode::Light, Stage::Merged, &[]),
            task("t-fork", 6, TaskMode::Fork, Stage::Running, &[]),
        ];
        s.thread_marks.settle(&settle::task_key("t-quiet"), 1, false);
        (s, tasks)
    }

    /// What `copy_threads` leaves on a machine with nothing of its own.
    fn copy(threads: &[SharedThread], from: &AppState, plan: &CopyPlan) -> (AppState, Vec<HomeTask>) {
        let mut s = machine();
        let mut tasks = Vec::new();
        let mut tile = |id: &String| {
            let there = from.pane(id);
            let here = format!("tile-{id}");
            s.workspaces[0].panes.push(Pane {
                id: here.clone(),
                provider: there.map_or("winfer".into(), |p| p.provider.clone()),
                archived: there.is_some_and(|p| p.archived),
                headless: true,
                remote: Some(RemoteRef { peer: "a".into(), pane: id.clone(), machine: "A".into(), parent: None, told: None }),
                ..Default::default()
            });
            here
        };
        for (i, _) in &plan.show {
            let t = &threads[*i];
            t.main.iter().for_each(|m| {
                tile(m);
            });
            tasks.push(HomeTask {
                id: format!("copy-{i}"),
                machine: Some("a".into()),
                remote_pane: t.main.clone(),
                panes: t.panes.iter().map(&mut tile).collect(),
                stage: t.stage.as_deref().and_then(Stage::parse).unwrap_or(Stage::Running),
                copied: Some(Copied { key: t.key.clone(), bucket: t.bucket, settled: t.settled, status: t.status.clone() }),
                ..task("", *i as u32 + 1, TaskMode::Remote, Stage::Running, &[])
            });
        }
        (s, tasks)
    }

    fn plan(threads: &[SharedThread], tasks: &[HomeTask]) -> CopyPlan {
        let none = HashSet::new();
        plan_copies("a", threads, tasks, &[], &none, &none, &none, true)
    }

    #[test]
    fn another_machine_counts_the_same_threads() {
        let (s, tasks) = owner();
        let here = list(&s, &tasks);
        assert_eq!(counts(&here), (2, 2, 2, 1), "ready+bare, busy+fork, quiet+merged, stowed");
        let threads = shared_threads(&here, &s, &tasks);
        let (there, copies) = copy(&threads, &s, &plan(&threads, &[]));
        let seen = list(&there, &copies);
        assert_eq!(counts(&seen), counts(&here));
        // Archived rows in the sidebar count the same too (the main and sub tile are one thread).
        let rows = super::super::sidebar::filter_archived_panes(&there, &copies, "", None);
        assert_eq!(super::super::sidebar::one_per_thread(rows, |(_, e)| e.task_id.clone()).len(), 1);
        // It doesn't pass its copies on as its own.
        assert!(shared_threads(&seen, &there, &copies).is_empty());
    }

    #[test]
    fn a_fork_opens_its_orchestrator_and_sub_agents_stay_in_their_thread() {
        let (s, tasks) = owner();
        let threads = shared_threads(&list(&s, &tasks), &s, &tasks);
        let by = |k: &str| threads.iter().find(|t| t.key == k).unwrap();
        assert_eq!((by("task:t-busy").main.as_deref(), by("task:t-busy").panes.as_slice()), (Some("busy"), ["sub".to_string()].as_slice()));
        assert_eq!(by("pane:bare").main.as_deref(), Some("bare"));
        assert_eq!(by("task:t-merged").main, None);
        let mut m = Mirror { threads: Some(threads.clone()), ..Default::default() };
        add_orchestrators(&mut m);
        add_orchestrators(&mut m);
        assert_eq!(m.panes.iter().map(|p| p.id.clone()).collect::<Vec<_>>(), [task_pane("t-fork")]);
        assert!(m.ordered().is_empty(), "never numbered");
        // The server it wants to order gets its card here too.
        let mut setups = winfer_core::cloud::setup::Setups::default();
        let id = setups.add(winfer_core::cloud::api::Provider::Vultr, "box", Default::default(), Vec::new(), false, None, 1);
        m.threads.as_mut().unwrap().iter_mut().find(|t| t.key == "task:t-fork").unwrap().order = setups.get(&id).cloned();
        let sent = serde_json::json!(m.threads);
        m.threads = SharedThread::parse_all(&sent);
        add_orchestrators(&mut m);
        assert_eq!(m.panes[0].order.as_ref(), setups.get(&id));
    }

    #[test]
    fn settling_a_copy_shows_what_its_owner_will_say() {
        let settled = |status: &str| {
            let mut c = Copied { status: status.into(), bucket: Bucket::Working, ..Default::default() };
            c.settle(true);
            c.bucket
        };
        assert_eq!(settled("ready"), Bucket::Settled);
        assert_eq!(settled("working"), Bucket::Working);
        assert_eq!(settled("needs-you"), Bucket::Working);
    }

    #[test]
    fn the_plan_keeps_drops_and_merges_copies() {
        let th = |key: &str, main: &str, panes: &[&str]| SharedThread { key: key.into(), main: Some(main.into()), panes: panes.iter().map(|p| p.to_string()).collect(), ..Default::default() };
        let at = |id: &str, pane: &str| HomeTask { machine: Some("a".into()), remote_pane: Some(pane.into()), ..task(id, 1, TaskMode::Remote, Stage::Running, &[]) };
        // Before threads were shared each agent was one here: the sub-agent's goes into its thread's.
        let tasks = [at("sub", "p2"), at("main", "p1"), at("gone", "p9")];
        let threads = [th("task:x", "p1", &["p2"]), th("pane:p3", "p3", &[])];
        let p = plan(&threads, &tasks);
        assert_eq!(p.show, vec![(0, Some("main".into())), (1, None)]);
        assert_eq!(p.drop, vec!["sub".to_string(), "gone".to_string()]);
        // Offline, nothing is gone. One being closed, or that another thread has, isn't shown.
        let set = |ids: &[&str]| ids.iter().map(|i| i.to_string()).collect::<HashSet<String>>();
        assert!(plan_copies("a", &threads, &tasks, &[], &set(&[]), &set(&[]), &set(&[]), false).drop.is_empty());
        assert!(plan_copies("a", &threads, &[], &[], &set(&["p1"]), &set(&["p3"]), &set(&[]), true).show.is_empty());
        // One only just started there waits for its machine to list it.
        assert_eq!(plan_copies("a", &threads, &tasks, &[], &set(&[]), &set(&[]), &set(&["gone"]), true).drop, vec!["sub".to_string()]);
    }

    #[test]
    fn an_agent_lent_to_another_machines_thread_is_listed_once() {
        let mut s = machine();
        pane(&mut s, "mine", "winfer", AgentStatus::Working);
        let own = task("own", 1, TaskMode::Light, Stage::Running, &["mine"]);
        assert_eq!(list(&s, std::slice::from_ref(&own)).items.len(), 1);
        let theirs = HomeTask { machine: Some("a".into()), copied: Some(Copied { key: "task:z".into(), ..Default::default() }), ..task("theirs", 2, TaskMode::Remote, Stage::Running, &["mine"]) };
        let tasks = [own, theirs];
        let l = list(&s, &tasks);
        assert_eq!(l.items.iter().map(|i| i.id.as_str()).collect::<Vec<_>>(), ["theirs"]);
        assert!(shared_threads(&l, &s, &tasks).is_empty());
    }
}
