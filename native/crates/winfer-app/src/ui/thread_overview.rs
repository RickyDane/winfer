//! Multi-tile Thread Overview: every active thread (1 tile per thread, never N sub-agent panes)
//! plus every manual shell / standalone agent / explicitly popped-out pane, reusing the existing
//! overview `LayoutNode` tree so resize, zoom, presets, drag, keyboard focus, and pane numbering
//! shortcuts keep working seamlessly.

use crate::theme::T_SM;
use super::commands::{Command, PaneRef, ViewTarget};
use super::home::{HomeTask, TaskMode};
use super::home_view::{DEMO_PEER, machine_name};
use super::pane_header::ThreadHeaderData;
use super::review::DiffStats;
use super::thread_view::{
    SubThreadActionKind, compact_option_label, render_model_stack, sub_dot_color, sub_state_color,
    sub_threads_state_line, visible_sub_threads,
};
use super::threads::{SubThread, ThreadId, ThreadList, ThreadStatus, ThreadSubagent};
use super::*;
use crate::code::protocol::Cmd;
use crate::model::{AgentStatus, AppState, Pane, THREAD_TILE_PREFIX, View, WorktreeInfo, is_thread_tile_id};
use crate::ui::code_view::{CodeView, spinner};
use crate::voice::task_pane;
use gpui_kit::component::tooltip::Tooltip;
use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

const DIFF_REFRESH_WORKING: Duration = Duration::from_secs(15);
const DIFF_REFRESH_IDLE: Duration = Duration::from_secs(60);

/// Returns the overview layout leaf id for a thread (task).
pub fn thread_tile_id(task_id: &str) -> String {
    format!("{THREAD_TILE_PREFIX}{task_id}")
}

/// Extracts the task id from a thread tile leaf id (`"thread:<task_id>"`).
pub fn parse_thread_tile_id(tile_id: &str) -> Option<&str> {
    tile_id.strip_prefix(THREAD_TILE_PREFIX)
}

/// Whether `tile_id` refers to a thread tile rather than a raw pane tile.
pub fn is_thread_tile(tile_id: &str) -> bool {
    is_thread_tile_id(tile_id)
}

/// The panes that make `task` an archived thread: every one of its agents still open is in the
/// archive (a remote thread: its mirror here). Empty: the thread is live.
pub(super) fn archived_thread_panes<'a>(state: &'a AppState, task: &HomeTask) -> Vec<&'a Pane> {
    // A forked thread's orchestrator runs while the task is open: it's archived only once that
    // stopped too, not when just its agents went to the archive.
    if task.mode == TaskMode::Fork && task.stage.open() {
        return Vec::new();
    }
    let own = task.panes.iter().filter_map(|id| state.pane(id));
    if task.mode != TaskMode::Remote {
        let own: Vec<&Pane> = own.collect();
        return if own.iter().all(|p| p.archived) { own } else { Vec::new() };
    }
    let (Some(peer), Some(there)) = (task.machine.as_deref(), task.remote_pane.as_deref()) else {
        return Vec::new();
    };
    let mirror = state.all_panes().find(|p| p.remote.as_ref().is_some_and(|r| r.peer == peer && r.pane == there));
    let Some(mirror) = mirror.filter(|p| p.archived) else { return Vec::new() };
    std::iter::once(mirror).chain(own.filter(|p| p.archived && p.id != mirror.id)).collect()
}

/// Computes the effective header status for an Overview thread tile:
/// - When drilled into a sub-thread: that sub-thread pane's own status.
/// - When on Main: preserves thread-level `NeedsYou` / `Failed` / `Working` (including asking sub-threads).
pub fn thread_header_status(
    thread_status: ThreadStatus,
    drilled: bool,
    active_pane_status: Option<AgentStatus>,
) -> AgentStatus {
    if drilled {
        return active_pane_status.unwrap_or(AgentStatus::Idle);
    }
    match thread_status {
        ThreadStatus::NeedsYou => AgentStatus::NeedsInput,
        ThreadStatus::Failed => AgentStatus::Error,
        ThreadStatus::Working => AgentStatus::Working,
        ThreadStatus::Ready => active_pane_status.unwrap_or(AgentStatus::Done),
        ThreadStatus::Idle => active_pane_status.unwrap_or(AgentStatus::Idle),
    }
}

/// Computes the authoritative ordered set of Overview tile ids:
/// Archived threads aren't in `threads.live()`, so they get no tile.
/// - Every active (non-settled) thread from `threads` -> ONE `"thread:<task_id>"` tile (never N sub-agent panes).
/// - Every standalone manual shell or direct agent pane -> `<pane_id>`.
/// - Any standalone remote workspace tile not owned by an open task -> `<pane_id>`.
/// - Any explicitly popped-out sub-thread pane (`state.popped_out_panes`) -> `<pane_id>`.
pub fn overview_tile_ids(state: &AppState, tasks: &[HomeTask], threads: &ThreadList) -> Vec<String> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for item in threads.live() {
        match &item.id {
            ThreadId::Task(tid) => {
                let id = thread_tile_id(tid);
                if seen.insert(id.clone()) {
                    out.push(id);
                }
            }
            ThreadId::Pane(pid) => {
                if seen.insert(pid.clone()) {
                    out.push(pid.clone());
                }
            }
        }
    }

    // Standalone panes in remote workspaces (not owned by any open task).
    for pid in state.overview_order() {
        if seen.contains(&pid) {
            continue;
        }
        let Some(pane) = state.pane(&pid) else { continue };
        let is_remote_ws = state.workspaces.iter().any(|w| w.id == pane.workspace_id && w.remote.is_some());
        if !is_remote_ws {
            continue;
        }
        let remote = pane.remote.as_ref().map(|r| (r.peer.as_str(), r.pane.as_str()));
        let owned_by_open = home_nav::owning_task(tasks, &pane.id, remote)
            .and_then(|tid| tasks.iter().find(|t| t.id == tid))
            .is_some_and(|t| t.stage.open());
        if !owned_by_open && seen.insert(pid.clone()) {
            out.push(pid);
        }
    }

    // Explicitly popped-out panes remain visible as their own tiles until folded back or closed.
    for pid in &state.popped_out_panes {
        if state.pane(pid).is_some_and(|p| !p.headless && !p.archived) && seen.insert(pid.clone()) {
            out.push(pid.clone());
        }
    }

    out
}

/// What a leaf of a project's own pane layout shows as in the project tab: the thread (task id)
/// whose own agent the pane is, drawn as that thread's tile (the one the Overview draws, in the
/// pane's place in the project's layout), or None to keep the plain pane.
/// - A thread's own agent (a Light thread's first open agent, a remote thread's mirror) -> its thread.
/// - Shells and direct agents of no thread -> plain panes.
/// - A thread's other agents tiled in the project (sub-threads opened as panes, or popped out)
///   -> plain panes, as the Overview shows popped-out ones; by default sub-agents run headless
///   and show inside their thread's tile, never as their own tile.
/// - A Fork thread has no own pane (its orchestrator is headless), so it never claims a leaf.
pub fn project_leaf_thread<'a>(state: &AppState, tasks: &'a [HomeTask], pane_id: &str) -> Option<&'a str> {
    let pane = state.pane(pane_id).filter(|p| !p.archived)?;
    let remote = pane.remote.as_ref().map(|r| (r.peer.as_str(), r.pane.as_str()));
    let tid = home_nav::owning_task(tasks, pane_id, remote)?;
    let task = tasks.iter().find(|t| t.id == tid)?;
    let own = match task.mode {
        TaskMode::Light => task.panes.iter().find(|p| state.pane(p).is_some_and(|p| !p.archived)).is_some_and(|p| p == pane_id),
        TaskMode::Remote => remote.is_some_and(|(peer, there)| task.machine.as_deref() == Some(peer) && task.remote_pane.as_deref() == Some(there)),
        TaskMode::Fork => false,
    };
    own.then_some(tid)
}

/// The project tab's panes that belong to a settled thread (settled by the user or on its own, or
/// a merged or cancelled task): hidden there as in the Overview and the sidebar's live sections,
/// until the thread is moved out of settled. A thread's own agent and its tiled sub-agents alike.
pub fn settled_project_panes(state: &AppState, tasks: &[HomeTask], threads: &ThreadList, panes: &[String]) -> HashSet<String> {
    let live = |id: &ThreadId| threads.items.iter().find(|t| t.id == *id).is_none_or(|t| t.is_live());
    panes
        .iter()
        .filter(|id| {
            let Some(pane) = state.pane(id) else { return false };
            let remote = pane.remote.as_ref().map(|r| (r.peer.as_str(), r.pane.as_str()));
            let thread = match home_nav::owning_task(tasks, id, remote) {
                Some(tid) => ThreadId::Task(tid.to_string()),
                None => ThreadId::Pane((*id).clone()),
            };
            !live(&thread)
        })
        .cloned()
        .collect()
}

/// The diff-stats cache key of a paired machine's pane (its worktree path there may match one here).
pub(super) fn remote_diff_key(peer: &str, pane: &str) -> String {
    format!("remote:{peer}:{pane}")
}

/// Sums cached diff stats across unique worktree paths so shared worktrees aren't double-counted.
#[cfg(test)]
pub fn aggregate_diff_stats<'a>(paths: impl IntoIterator<Item = &'a str>, cache: &HashMap<String, DiffStats>) -> Option<DiffStats> {
    aggregate_diff_stats_with(paths, |p| cache.get(p))
}

/// Zero-copy variant of [`aggregate_diff_stats`] taking a lookup closure.
pub(super) fn aggregate_diff_stats_with<'a, 'b>(
    paths: impl IntoIterator<Item = &'a str>,
    lookup: impl Fn(&str) -> Option<&'b DiffStats>,
) -> Option<DiffStats> {
    let mut seen = HashSet::new();
    let mut total = DiffStats::default();
    let mut any = false;
    for path in paths {
        if seen.insert(path)
            && let Some(st) = lookup(path)
        {
            total.files.extend(st.files.iter().cloned());
            total.adds += st.adds;
            total.dels += st.dels;
            any = true;
        }
    }
    any.then_some(total)
}

/// What a thread's "…" menu can merge while `shown` is on screen, as (pane, label): the shown
/// agent's worktree, and on Main also every other agent's (a fork's Main has none of its own).
pub fn thread_merge_targets(state: &AppState, task: &HomeTask, shown: Option<&str>) -> Vec<(String, String)> {
    let main = shown.is_none_or(|id| task.panes.first().is_some_and(|p| p == id));
    let worktree = |id: &str| state.pane(id).filter(|p| p.remote.is_none()).and_then(|p| p.worktree.as_ref());
    let mut paths = HashSet::new();
    let mut out = Vec::new();
    if let Some((id, wt)) = shown.and_then(|id| worktree(id).map(|wt| (id, wt))) {
        paths.insert(wt.path.as_str());
        out.push((id.to_string(), format!("Merge into {}", wt.base)));
    }
    for id in task.panes.iter().filter(|_| main) {
        if let Some(wt) = worktree(id)
            && paths.insert(wt.path.as_str())
        {
            out.push((id.clone(), format!("Merge {} into {}", wt.branch, wt.base)));
        }
    }
    out
}

/// Which underlying session an Overview thread tile renders in its body.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OverviewTileSurface {
    /// Drilled into a specific sub-thread pane inside the tile.
    SubThread(String),
    /// Forked task's Main orchestrator (`task_pane(task_id)`).
    ForkOrchestrator,
    /// Light or Remote task's Main agent pane (or local remote-mirror tile).
    MainPane(String),
    /// Remote task whose orchestrator is currently starting on the paired machine.
    PendingRemote,
    /// Remote task whose machine is offline or orchestrator pane closed.
    UnreachableRemote,
    /// Local task with no live agent pane remaining.
    NoAgent,
}

/// Resolves which session an Overview thread tile should render, keeping Overview's in-tile
/// drill-in (`drilled_sub`) independent of the Focused Thread View's selection.
pub fn resolve_tile_surface(
    mode: TaskMode,
    drilled_sub: Option<&str>,
    main_pane_id: Option<&str>,
    pending_remote: bool,
) -> OverviewTileSurface {
    if let Some(pid) = drilled_sub {
        return OverviewTileSurface::SubThread(pid.to_string());
    }
    match mode {
        TaskMode::Fork => OverviewTileSurface::ForkOrchestrator,
        TaskMode::Light => main_pane_id
            .map(str::to_string)
            .map_or(OverviewTileSurface::NoAgent, OverviewTileSurface::MainPane),
        TaskMode::Remote => {
            if let Some(pid) = main_pane_id {
                OverviewTileSurface::MainPane(pid.to_string())
            } else if pending_remote {
                OverviewTileSurface::PendingRemote
            } else {
                OverviewTileSurface::UnreachableRemote
            }
        }
    }
}

/// Action taken on `⌘[` or `Esc` while viewing Overview.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OverviewBackAction {
    None,
    /// Step back from an in-tile drilled sub-thread to that tile's Main chat.
    ToTileMain,
    /// Leave Overview and return to the previous non-overview view (Home or Workspace).
    ExitOverview,
}

/// Resolves `⌘[` / `Esc` back-navigation inside Overview:
/// - `⌘[` always steps back (drilled sub-thread -> Main -> exit Overview).
/// - `Esc` only steps back when the active tile's chat is idle (never steals `Esc` from typing,
///   a running turn, an approval, an open sheet/popup, or a terminal pane).
pub fn resolve_overview_back(drilled: bool, is_esc: bool, chat_idle: bool) -> OverviewBackAction {
    if is_esc && !chat_idle {
        return OverviewBackAction::None;
    }
    if drilled {
        OverviewBackAction::ToTileMain
    } else {
        OverviewBackAction::ExitOverview
    }
}

/// Whether Overview should lazily open a forked task's orchestrator session (spawning/resuming
/// once startup provider detection has finished, without sending a model turn or retrying in a loop).
pub fn should_lazy_open_fork(
    has_model: bool,
    has_error: bool,
    providers_ready: bool,
    task_open: bool,
    has_session: bool,
    demo: bool,
) -> bool {
    !has_model && !has_error && providers_ready && (task_open || has_session || demo)
}

/// Whether `pane_id` is simultaneously mounted as a standalone pane tile in the same Overview frame.
pub fn pane_is_dual_mounted(pane_id: &str, pane_tile_ids: &HashSet<String>) -> bool {
    pane_tile_ids.contains(pane_id)
}

/// Whether a thread tile's inline sub-threads strip is currently expanded.
pub fn tile_expanded_state(overrides: &HashMap<String, bool>, task_id: &str, has_asks: bool) -> bool {
    overrides.get(task_id).copied().unwrap_or(has_asks)
}

/// UI state for the Focused Thread View and Multi-Tile Thread Overview.
#[derive(Default)]
pub(super) struct ThreadUi {
    /// Cached worktree diff stats keyed by worktree path (refreshed asynchronously in background).
    diff_stats: HashMap<String, (DiffStats, Instant)>,
    /// Worktree paths currently being probed in the background.
    diff_in_flight: HashSet<String>,
    /// Per-thread sub-threads strip expand/collapse override in Overview.
    pub tile_expanded: HashMap<String, bool>,
    /// Per-thread in-tile drilled sub-thread pane id in Overview (`task_id -> pane_id`).
    pub tile_drill: HashMap<String, String>,
    /// Secondary `CodeView` instances for panes simultaneously mounted as popped-out pane tiles
    /// and inside a thread tile in the same Overview frame (both share one `CodeModel`).
    pub tile_code_views: HashMap<String, Entity<CodeView>>,
    /// Cached lazy-open failure per forked task so Overview never retries `open_fork` every frame.
    pub lazy_fork_errors: HashMap<String, String>,
    /// Terminal sub-thread or new terminal thread pane id waiting to receive keyboard focus.
    pub pending_terminal_focus: Option<String>,
    /// Home or a thread's full page was on screen last frame.
    pub paged: bool,
    /// WinferCode pane or task id waiting to focus its composer once rendered in Focused Thread View.
    pub pending_code_focus: Option<String>,
    /// Last non-overview view (`Home` or `Workspace`) so `ViewTarget::Toggle` returns cleanly.
    pub prev_non_overview: Option<View>,
    /// Sessions asked for where no window was at hand (after a worktree was made): opened on
    /// the next frame through `open_session`.
    pub pending_sessions: Vec<(String, crate::model::AddPane)>,
    /// The tiles the Overview shows under the sidebar's project filter (`None`: all of them).
    pub overview_only: Option<HashSet<String>>,
    /// The project tab's panes of settled threads, hidden there (display only: the project's
    /// saved layout keeps them, so they come back in place once moved out of settled).
    pub project_hidden: HashSet<String>,
    /// The archived pane of no thread open full size in the Archived view (`None`: its list).
    pub archive_open: Option<String>,
    /// Rows of the Archived view, counted on its title bar tab.
    pub archived_count: usize,
    /// Open threads whose own agent was saved headless (older versions) were tiled among their
    /// project's panes, once per launch (`thread_first::own_agents_to_tile`).
    pub own_agents_tiled: bool,
    /// Development aid (`WINFER_NATIVE_LAYER=keys:…`): shortcut ids to run once agents are detected.
    #[cfg(debug_assertions)]
    pub dev_keys: Vec<String>,
    /// Deferred setup-cancel confirmation triggered from a view without a `&mut Window` (e.g. `TerminalView`).
    pub pending_setup_cancel: Option<String>,
}

impl Root {
    /// Total live tile count from an already-computed `ThreadList`.
    pub(super) fn overview_tile_count_from(&self, threads: &ThreadList, cx: &App) -> usize {
        overview_tile_ids(self.state.read(cx), &self.home.tasks, threads).len()
    }

    /// Reconciles `AppState::overview.layout` against the live thread-first tile set.
    /// Safe to call during render (only mutates state when the tile set actually changed).
    pub(super) fn sync_thread_overview(&mut self, threads: &ThreadList, cx: &mut Context<Self>) {
        if !self.home.loaded {
            return;
        }
        let ids = overview_tile_ids(self.state.read(cx), &self.home.tasks, threads);
        let current = self.state.read(cx).overview.layout.as_ref().map(leaves).unwrap_or_default();
        let needs_sync = ids.len() != current.len()
            || !ids.iter().all(|id| current.contains(id))
            || self.state.read(cx).overview.zoomed_pane_id.as_ref().is_some_and(|z| !ids.contains(z));
        if needs_sync {
            self.state.update(cx, |s, _| {
                s.sync_overview_ids(&ids);
            });
        }
        // Clean up tile UI state for tasks and panes no longer active.
        let active_tasks: HashSet<&str> = ids.iter().filter_map(|id| parse_thread_tile_id(id)).collect();
        self.thread_ui.tile_drill.retain(|tid, _| active_tasks.contains(tid.as_str()));
        self.thread_ui.lazy_fork_errors.retain(|tid, _| active_tasks.contains(tid.as_str()));
        let pane_tiles: HashSet<&str> = ids.iter().filter(|id| !is_thread_tile(id)).map(String::as_str).collect();
        self.thread_ui.tile_code_views.retain(|pid, _| pane_tiles.contains(pid.as_str()) && self.code_models.contains_key(pid));
    }

    /// Cached diff stats for a single pane's worktree (pure memory read, never blocks).
    pub(super) fn cached_pane_diff(&self, pane_id: &str, cx: &App) -> Option<DiffStats> {
        let path = self.state.read(cx).pane(pane_id)?.worktree.as_ref()?.path.clone();
        self.thread_ui.diff_stats.get(&path).map(|(st, _)| st.clone())
    }

    /// Cached aggregated diff stats across all distinct worktrees of `task` (pure memory read, no map clone).
    pub(super) fn cached_thread_diff(&self, task: &HomeTask, cx: &App) -> Option<DiffStats> {
        let s = self.state.read(cx);
        let mut paths: Vec<String> = task
            .panes
            .iter()
            .filter_map(|pid| {
                let p = s.pane(pid)?;
                match &p.remote {
                    // A remote worktree's counts come over Connect, keyed by its machine and pane.
                    Some(rem) => Some(remote_diff_key(&rem.peer, &rem.pane)),
                    None => p.worktree.as_ref().map(|w| w.path.clone()),
                }
            })
            .collect();
        // A thread running on another machine: its pane there (its agents' stubs here, if any, above).
        if let (Some(peer), Some(pane)) = (&task.machine, &task.remote_pane) {
            paths.push(remote_diff_key(peer, pane));
        }
        if paths.is_empty() {
            paths.extend(task.worktrees.iter().cloned());
        }
        aggregate_diff_stats_with(paths.iter().map(String::as_str), |p| self.thread_ui.diff_stats.get(p).map(|(st, _)| st))
    }

    /// Asks paired machines for their worktree panes' changes, on the same refresh times as local ones.
    fn tick_remote_diffs(&mut self, now: Instant, cx: &mut Context<Self>) {
        // An unanswered ask (the machine went offline, or runs an older winfer) frees its pane after a minute.
        let expired: Vec<String> = self.connect.diff_stat_requests.iter().filter(|(_, (_, at))| now.duration_since(*at) >= DIFF_REFRESH_IDLE).map(|(id, _)| id.clone()).collect();
        for id in expired {
            self.remote_diff_stats_failed(&id);
        }
        let mut asks: Vec<(String, String, String)> = Vec::new();
        {
            let s = self.state.read(cx);
            for t in self.home.tasks.iter().filter(|t| t.stage.open()) {
                // Its agents' tiles here that run there, and a remote thread's own pane there.
                let stubs = t.panes.iter().filter_map(|pid| s.pane(pid).filter(|p| !p.archived)).filter_map(|p| p.remote.as_ref().map(|r| (r.peer.clone(), r.pane.clone())));
                let own = t.machine.clone().zip(t.remote_pane.clone());
                for (peer, pane) in stubs.chain(own) {
                    let Some(rp) = self.connect.mirrors.get(&peer).and_then(|m| m.panes.iter().find(|p| p.id == pane)) else { continue };
                    if rp.branch.is_none() || rp.archived {
                        continue;
                    }
                    let key = remote_diff_key(&peer, &pane);
                    if self.thread_ui.diff_in_flight.contains(&key) || asks.iter().any(|(k, ..)| *k == key) {
                        continue;
                    }
                    let ttl = if rp.status == AgentStatus::Working { DIFF_REFRESH_WORKING } else { DIFF_REFRESH_IDLE };
                    if self.thread_ui.diff_stats.get(&key).is_none_or(|(_, at)| now.duration_since(*at) >= ttl) {
                        asks.push((key, peer, pane));
                    }
                }
            }
        }
        for (key, peer, pane) in asks {
            self.thread_ui.diff_in_flight.insert(key.clone());
            let id = self.connect_request(&peer, serde_json::json!({"t": "review.diff", "paneId": pane}), None);
            self.connect.diff_stat_requests.insert(id, (key, now));
        }
    }

    pub(super) fn thread_ui_diff_in_flight_remove(&mut self, key: &str) {
        self.thread_ui.diff_in_flight.remove(key);
    }

    /// Records a worktree's counts (under its path, or [`remote_diff_key`]), repainting when they changed.
    pub(super) fn store_diff_stats(&mut self, key: String, st: DiffStats, cx: &mut Context<Self>) {
        let changed = self.thread_ui.diff_stats.get(&key).is_none_or(|(prev, _)| prev.files != st.files || prev.adds != st.adds || prev.dels != st.dels);
        self.thread_ui.diff_stats.insert(key, (st, Instant::now()));
        if changed {
            cx.notify();
        }
    }

    /// A failed remote counts request: wait out the refresh time before asking again.
    pub(super) fn remote_diff_stats_failed(&mut self, id: &str) {
        if let Some((key, _)) = self.connect.diff_stat_requests.remove(id) {
            self.thread_ui.diff_in_flight.remove(&key);
            self.thread_ui.diff_stats.entry(key).or_insert_with(|| (DiffStats::default(), Instant::now())).1 = Instant::now();
        }
    }

    /// Background tick: refreshes cached worktree diff stats without blocking the render path.
    pub(super) fn tick_thread_diffs(&mut self, cx: &mut Context<Self>) {
        let view = self.state.read(cx).view();
        if view != View::Overview && !(view == View::Home && self.home.thread.is_some()) {
            return;
        }
        let now = Instant::now();
        let mut candidates: Vec<(WorktreeInfo, bool)> = Vec::new();
        let mut seen = HashSet::new();
        {
            let s = self.state.read(cx);
            for t in self.home.tasks.iter().filter(|t| t.stage.open()) {
                for pid in &t.panes {
                    if let Some(p) = s.pane(pid).filter(|p| !p.archived && p.remote.is_none())
                        && let Some(wt) = &p.worktree
                        && seen.insert(wt.path.clone())
                    {
                        candidates.push((wt.clone(), p.status == AgentStatus::Working));
                    }
                }
            }
        }
        self.tick_remote_diffs(now, cx);
        for (wt, working) in candidates {
            if self.thread_ui.diff_in_flight.contains(&wt.path) {
                continue;
            }
            let ttl = if working { DIFF_REFRESH_WORKING } else { DIFF_REFRESH_IDLE };
            let stale = self.thread_ui.diff_stats.get(&wt.path).is_none_or(|(_, at)| now.duration_since(*at) >= ttl);
            if !stale {
                continue;
            }
            let path = wt.path.clone();
            self.thread_ui.diff_in_flight.insert(path.clone());
            cx.spawn(async move |this, cx| {
                let (_, stats) = super::landing::probe(wt).await;
                let _ = this.update(cx, |this, cx| {
                    this.thread_ui.diff_in_flight.remove(&path);
                    if let Some(st) = stats {
                        let changed = this.thread_ui.diff_stats.get(&path).is_none_or(|(prev, _)| {
                            prev.files != st.files || prev.adds != st.adds || prev.dels != st.dels
                        });
                        this.thread_ui.diff_stats.insert(path, (st, Instant::now()));
                        if changed {
                            cx.notify();
                        }
                    } else {
                        // Record an empty probe timestamp so missing/clean repos aren't re-probed every second.
                        this.thread_ui.diff_stats.entry(path).or_insert_with(|| (DiffStats::default(), Instant::now()));
                    }
                });
            })
            .detach();
        }
    }

    /// Opens the Focused Thread View from an Overview tile, preserving any in-tile drill-in.
    pub(super) fn focus_thread_from_overview(&mut self, task_id: &str, cx: &mut Context<Self>) {
        let drill = self.thread_ui.tile_drill.get(task_id).cloned();
        match drill {
            Some(pid) => self.drill_into_sub_thread(task_id, &pid, cx),
            None => self.home_drill(task_id, Some(None), cx),
        }
    }

    /// The thread a leaf of the project tab shows as (see [`project_leaf_thread`]); None outside
    /// the project tab, where thread tiles have their own `"thread:<id>"` ids.
    pub(super) fn project_thread_tile(&self, pane_id: &str, cx: &App) -> Option<String> {
        let s = self.state.read(cx);
        if s.view() != View::Workspace {
            return None;
        }
        project_leaf_thread(s, &self.home.tasks, pane_id).map(str::to_string)
    }

    /// The thread a focused tile id stands for: a `"thread:<id>"` tile, or in the project tab a
    /// thread's own agent pane drawn as its thread.
    pub(super) fn focused_thread_tile(&self, tile_id: &str, cx: &App) -> Option<String> {
        parse_thread_tile_id(tile_id).map(str::to_string).or_else(|| self.project_thread_tile(tile_id, cx))
    }

    /// The tile id a thread's tile has in the current view: its own agent's pane in the project
    /// tab (the leaf it takes the place of), else `"thread:<id>"`.
    fn thread_tile_leaf(&self, task_id: &str, cx: &App) -> String {
        let main = self.task(task_id).and_then(|t| self.overview_main_pane_id_readonly(t, cx));
        main.filter(|p| self.project_thread_tile(p, cx).as_deref() == Some(task_id))
            .unwrap_or_else(|| thread_tile_id(task_id))
    }

    /// Drills into a sub-thread inside an Overview tile without leaving Overview.
    pub(super) fn drill_overview_sub_thread(&mut self, task_id: &str, pane_id: &str, cx: &mut Context<Self>) {
        self.thread_ui.tile_drill.insert(task_id.to_string(), pane_id.to_string());
        let tile_id = self.thread_tile_leaf(task_id, cx);
        self.update_state(cx, |s| {
            if s.focused_pane_id.as_deref() != Some(tile_id.as_str()) {
                s.focus_pane(&tile_id);
            }
        });
        // Reset focused_view so `sync_focus` moves keyboard focus to the drilled sub-thread.
        self.focused_view = None;
        if let Some(v) = self.code_views.get(pane_id).cloned() {
            v.update(cx, |v, cx| v.show_latest(cx));
        }
        if let Some(v) = self.thread_ui.tile_code_views.get(pane_id).cloned() {
            v.update(cx, |v, cx| v.show_latest(cx));
        }
        cx.notify();
    }

    /// Returns an Overview thread tile from a drilled sub-thread back to Main.
    pub(super) fn exit_overview_sub_thread(&mut self, task_id: &str, cx: &mut Context<Self>) {
        if self.thread_ui.tile_drill.remove(task_id).is_some() {
            self.focused_view = None;
            cx.notify();
        }
    }

    /// Resolves a task's main pane id for Overview (attaching a remote mirror tile lazily if the
    /// remote orchestrator is online in `self.connect.mirrors`).
    fn overview_main_pane_id(&mut self, task: &HomeTask, cx: &mut Context<Self>) -> Option<String> {
        match task.mode {
            TaskMode::Fork => None,
            TaskMode::Light => {
                let s = self.state.read(cx);
                task.panes.iter().find(|p| s.pane(p).is_some_and(|pane| !pane.archived)).cloned()
            }
            TaskMode::Remote => {
                let (peer, remote_pane) = {
                    let peer = task.machine.clone()?;
                    let pane = task.remote_pane.clone().or_else(|| {
                        self.connect.mirrors.get(&peer)?.panes.iter().find(|p| task.orchestrated_by(p)).map(|p| p.id.clone())
                    })?;
                    (peer, pane)
                };
                if cfg!(debug_assertions) && peer == DEMO_PEER {
                    return self.state.read(cx).pane(&remote_pane).map(|_| remote_pane);
                }
                let existing = self
                    .state
                    .read(cx)
                    .all_panes()
                    .find(|p| p.remote.as_ref().is_some_and(|r| r.peer == peer && r.pane == remote_pane))
                    .map(|p| p.id.clone());
                existing.or_else(|| self.remote_tile(&peer, &remote_pane, cx))
            }
        }
    }

    /// Read-only main pane lookup (no lazy remote tile creation) for focus, shortcuts, and interrupt.
    pub(super) fn overview_main_pane_id_readonly(&self, task: &HomeTask, cx: &App) -> Option<String> {
        let s = self.state.read(cx);
        match task.mode {
            TaskMode::Fork => None,
            TaskMode::Light => task.panes.iter().find(|p| s.pane(p).is_some_and(|pane| !pane.archived)).cloned(),
            TaskMode::Remote => {
                let peer = task.machine.as_deref()?;
                let rp = task.remote_pane.as_deref().or_else(|| {
                    self.connect.mirrors.get(peer)?.panes.iter().find(|p| task.orchestrated_by(p)).map(|p| p.id.as_str())
                })?;
                if cfg!(debug_assertions) && peer == DEMO_PEER {
                    return s.pane(rp).map(|_| rp.to_string());
                }
                s.all_panes()
                    .find(|p| p.remote.as_ref().is_some_and(|r| r.peer == peer && r.pane == rp))
                    .map(|p| p.id.clone())
            }
        }
    }

    /// Active drilled sub-thread pane id for `task_id` in Overview (only if that pane still exists).
    fn overview_drilled_pane_id(&self, task: &HomeTask, cx: &App) -> Option<String> {
        let pid = self.thread_ui.tile_drill.get(&task.id)?;
        let s = self.state.read(cx);
        (task.panes.iter().any(|p| p == pid) && s.pane(pid).is_some_and(|p| !p.archived)).then(|| pid.clone())
    }

    /// Returns the real `AppState` pane id currently driving an Overview thread tile (the drilled
    /// sub-thread pane if drilled in, else the thread's main pane if backed by a pane).
    pub(super) fn overview_active_pane_id(&self, task_id: &str, cx: &App) -> Option<String> {
        let task = self.task(task_id)?;
        self.overview_drilled_pane_id(task, cx)
            .or_else(|| self.overview_main_pane_id_readonly(task, cx))
    }

    /// Tells the state which pane the selected tile shows if it's drawn as a thread, so that pane
    /// counts as looked at (`AppState::looked_at_pane_id`). Only while tiles are on screen, and in
    /// the project tab only the open project's.
    pub(super) fn sync_tile_pane(&mut self, cx: &mut Context<Self>) {
        let s = self.state.read(cx);
        let shown = s.focused_pane_id.clone().filter(|_| matches!(s.view(), View::Overview | View::Workspace)).and_then(|tile| {
            let pane = self.overview_active_pane_id(&self.focused_thread_tile(&tile, cx)?, cx)?;
            let here = s.view() == View::Overview || s.pane(&pane)?.workspace_id == s.active_workspace_id;
            here.then_some((tile, pane))
        });
        if s.tile_pane == shown {
            return;
        }
        let looking = crate::status::window_focused();
        self.state.update(cx, |s, cx| {
            s.tile_pane = shown;
            if looking && s.see_focused_pane() {
                cx.notify();
            }
        });
    }

    /// Handles `Command::Close` (e.g. `Mod+W`) when a thread tile is focused in Overview:
    /// closes only the drilled-in sub-thread when drilled, or opens the close-thread confirmation
    /// dialog when on Main (never silently cancelling the task or killing hidden sub-threads).
    pub(super) fn request_close_thread_tile(&mut self, task_id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(task) = self.task(task_id).cloned() else { return };
        if let Some(pid) = self.overview_drilled_pane_id(&task, cx) {
            self.close_pane(&pid, cx);
            self.exit_overview_sub_thread(task_id, cx);
            return;
        }
        if !task.stage.open() {
            return;
        }
        let main_id = self.overview_main_pane_id_readonly(&task, cx);
        let sub_count = {
            let s = self.state.read(cx);
            task.panes
                .iter()
                .filter(|pid| main_id.as_deref() != Some(pid.as_str()) && s.pane(pid).is_some_and(|p| !p.archived))
                .count()
        };
        let title = task.title();
        self.confirm_close_thread(task_id, &title, sub_count, window, cx);
    }

    /// Returns the `CodeModel` currently displayed inside an Overview thread tile (drilled sub-thread
    /// or Main orchestrator/agent), used by shortcuts (`⌘1`–`⌘9` model picker, `Esc` idle check).
    pub(super) fn overview_tile_code_model(&self, task_id: &str, cx: &App) -> Option<Entity<crate::code::session::CodeModel>> {
        let task = self.task(task_id)?;
        let drilled = self.overview_drilled_pane_id(task, cx);
        let main = self.overview_main_pane_id_readonly(task, cx);
        match resolve_tile_surface(task.mode, drilled.as_deref(), main.as_deref(), self.home.pending_remote.contains_key(task_id)) {
            OverviewTileSurface::ForkOrchestrator => self.home_model(&task_pane(task_id)),
            OverviewTileSurface::SubThread(pid) | OverviewTileSurface::MainPane(pid) => self.code_models.get(&pid).cloned(),
            _ => None,
        }
    }

    /// Returns the live `CodeView` currently shown inside an Overview thread tile (preferring the
    /// secondary dual-mounted view when the pane is also popped out as its own Overview tile).
    pub(super) fn overview_tile_active_code_view(&self, task_id: &str, cx: &App) -> Option<Entity<CodeView>> {
        let task = self.task(task_id)?;
        let drilled = self.overview_drilled_pane_id(task, cx);
        let main = self.overview_main_pane_id_readonly(task, cx);
        match resolve_tile_surface(task.mode, drilled.as_deref(), main.as_deref(), self.home.pending_remote.contains_key(task_id)) {
            OverviewTileSurface::ForkOrchestrator => self.home.views.get(&task_pane(task_id)).cloned(),
            OverviewTileSurface::SubThread(pid) | OverviewTileSurface::MainPane(pid) => self
                .thread_ui
                .tile_code_views
                .get(&pid)
                .or_else(|| self.code_views.get(&pid))
                .cloned(),
            _ => None,
        }
    }

    /// Moves keyboard focus into the active composer or terminal of an Overview thread tile.
    pub(super) fn focus_overview_thread_tile(&mut self, task_id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(task) = self.task(task_id).cloned() else { return };
        let drilled = self.overview_drilled_pane_id(&task, cx);
        let main = self.overview_main_pane_id_readonly(&task, cx);
        let surface = resolve_tile_surface(task.mode, drilled.as_deref(), main.as_deref(), self.home.pending_remote.contains_key(task_id));
        match surface {
            OverviewTileSurface::ForkOrchestrator => {
                if let Some(view) = self.home.views.get(&task_pane(task_id)).cloned() {
                    view.update(cx, |v, cx| v.focus_composer(window, cx));
                }
            }
            OverviewTileSurface::SubThread(pid) | OverviewTileSurface::MainPane(pid) => {
                let provider = self.state.read(cx).pane(&pid).map(|p| p.provider.clone()).unwrap_or_default();
                if self.uses_code(&provider, &pid, cx) {
                    let view = self
                        .thread_ui
                        .tile_code_views
                        .get(&pid)
                        .cloned()
                        .or_else(|| self.code_view(&pid, window, cx));
                    if let Some(view) = view {
                        view.update(cx, |v, cx| v.focus_composer(window, cx));
                    }
                } else {
                    // Also tiled on its own (popped out): that tile owns the terminal. In the
                    // project tab the thread's own pane is the thread tile's leaf, not a second tile.
                    let dual = {
                        let s = self.state.read(cx);
                        let tree = if s.view() == View::Workspace { s.active().and_then(|w| w.layout.as_ref()) } else { s.overview.layout.as_ref() };
                        tree.is_some_and(|l| leaves(l).iter().any(|id| id == &pid))
                    } && self.project_thread_tile(&pid, cx).is_none();
                    if !dual {
                        let term = self.terminal(&pid, cx);
                        term.read(cx).focus.clone().focus(window, cx);
                    }
                }
            }
            _ => {}
        }
    }

    /// Interrupts the active agent or orchestrator inside an Overview thread tile (`⌘.`).
    pub(super) fn interrupt_overview_thread_tile(&mut self, task_id: &str, cx: &mut Context<Self>) {
        let Some(task) = self.task(task_id).cloned() else { return };
        let drilled = self.overview_drilled_pane_id(&task, cx);
        let main = self.overview_main_pane_id_readonly(&task, cx);
        match resolve_tile_surface(task.mode, drilled.as_deref(), main.as_deref(), self.home.pending_remote.contains_key(task_id)) {
            OverviewTileSurface::ForkOrchestrator => {
                if let Some(m) = self.home_model(&task_pane(task_id))
                    && m.read(cx).state.busy
                {
                    m.update(cx, |m, cx| m.send(Cmd::Interrupt, cx));
                }
            }
            OverviewTileSurface::SubThread(pid) | OverviewTileSurface::MainPane(pid) => {
                let _ = self.interrupt_pane(&pid, cx);
            }
            _ => {}
        }
    }

    /// Whether the currently focused tile in Overview is idle (no typing, running turn, approval,
    /// open sheet, or terminal session that owns `Esc`).
    fn overview_focused_idle(&mut self, cx: &App) -> bool {
        let Some(focused) = self.state.read(cx).focused_pane_id.clone() else { return true };
        if let Some(task_id) = parse_thread_tile_id(&focused) {
            let task_id = task_id.to_string();
            let Some(task) = self.task(&task_id).cloned() else { return true };
            let drilled = self.overview_drilled_pane_id(&task, cx);
            let main = self.overview_main_pane_id_readonly(&task, cx);
            return match resolve_tile_surface(task.mode, drilled.as_deref(), main.as_deref(), self.home.pending_remote.contains_key(&task_id)) {
                OverviewTileSurface::ForkOrchestrator => {
                    let quiet = self.home_model(&task_pane(&task_id)).is_none_or(|m| {
                        let st = &m.read(cx).state;
                        !st.busy && st.approvals.is_empty() && st.sheet.is_none()
                    });
                    let empty = self
                        .overview_tile_active_code_view(&task_id, cx)
                        .is_none_or(|v| v.read(cx).composer_empty(cx));
                    quiet && empty
                }
                OverviewTileSurface::SubThread(pid) | OverviewTileSurface::MainPane(pid) => {
                    let provider = self.state.read(cx).pane(&pid).map(|p| p.provider.clone()).unwrap_or_default();
                    if !self.uses_code(&provider, &pid, cx) {
                        false
                    } else {
                        let quiet = self.code_models.get(&pid).is_none_or(|m| {
                            let st = &m.read(cx).state;
                            !st.busy && st.approvals.is_empty() && st.sheet.is_none()
                        });
                        let empty = self
                            .overview_tile_active_code_view(&task_id, cx)
                            .is_none_or(|v| v.read(cx).composer_empty(cx));
                        quiet && empty
                    }
                }
                _ => true,
            };
        }
        let provider = self.state.read(cx).pane(&focused).map(|p| p.provider.clone()).unwrap_or_default();
        if !self.uses_code(&provider, &focused, cx) {
            return false;
        }
        let quiet = self.code_models.get(&focused).is_none_or(|m| {
            let st = &m.read(cx).state;
            !st.busy && st.approvals.is_empty() && st.sheet.is_none()
        });
        let empty = self.code_views.get(&focused).is_none_or(|v| v.read(cx).composer_empty(cx));
        quiet && empty
    }

    /// `⌘[` or idle `Esc` in Overview: steps back from a drilled sub-thread to Main, or exits
    /// Overview back to Home / the previous view without stealing `Esc` from active chat/terminal input.
    pub(super) fn overview_back_key(&mut self, e: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.state.read(cx).view() != View::Overview || self.menu.is_some() {
            return false;
        }
        let k = &e.keystroke;
        let cmd_bracket = k.key == "[" && k.modifiers.platform && !k.modifiers.shift && !k.modifiers.alt && !k.modifiers.control;
        let esc = k.key == "escape" && !k.modifiers.modified();
        if !cmd_bracket && !esc {
            return false;
        }
        let drilled_task = self
            .state
            .read(cx)
            .focused_pane_id
            .as_deref()
            .and_then(parse_thread_tile_id)
            .and_then(|tid| self.task(tid).filter(|t| self.overview_drilled_pane_id(t, cx).is_some()).map(|t| t.id.clone()));
        let idle = !esc || self.overview_focused_idle(cx);
        match resolve_overview_back(drilled_task.is_some(), esc, idle) {
            OverviewBackAction::None => false,
            OverviewBackAction::ToTileMain => {
                if let Some(tid) = drilled_task {
                    self.exit_overview_sub_thread(&tid, cx);
                }
                true
            }
            OverviewBackAction::ExitOverview => {
                self.execute(Command::View(ViewTarget::Toggle), window, cx);
                true
            }
        }
    }

    /// Returns a `CodeView` for `pane_id` inside an Overview thread tile. When `dual_mounted` is
    /// true (the pane is also rendered as a popped-out tile in the same Overview frame), returns a
    /// dedicated sibling `CodeView` sharing the same `CodeModel` so GPUI never mounts one entity twice.
    fn overview_pane_code_view(
        &mut self,
        pane_id: &str,
        dual_mounted: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Entity<CodeView>> {
        if !dual_mounted {
            return self.code_view(pane_id, window, cx);
        }
        if let Some(v) = self.thread_ui.tile_code_views.get(pane_id) {
            return Some(v.clone());
        }
        let model = self.code_model(pane_id, cx)?;
        let view = self.new_pane_code_view(pane_id, model, window, cx);
        self.thread_ui.tile_code_views.insert(pane_id.to_string(), view.clone());
        Some(view)
    }

    /// Renders a single Overview tile for a thread (`"thread:<task_id>"`) with the real live
    /// WinferCode (`CodeView`) or terminal (`TerminalView`) surface and a compact collapsible
    /// sub-threads strip with in-tile drill-in.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn render_thread_tile(
        &mut self,
        tile_id: &str,
        task_id: &str,
        threads: &ThreadList,
        pane_tile_ids: &HashSet<String>,
        _index: usize,
        zoomed: bool,
        bounds: Bounds<Pixels>,
        origin: Point<Pixels>,
        c: &Colors,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let task = self.task(task_id)?.clone();
        let item = threads.find(&ThreadId::Task(task_id.to_string()))?.clone();
        let c = *c;
        let mono = crate::fonts::mono(cx);

        let needs_you = item.status.needs_you();
        let focused = self.state.read(cx).focused_pane_id.as_deref() == Some(tile_id);
        let dragged = matches!(&self.drag, Some(Drag::Pane { id, active: true, .. }) if id == tile_id);

        let main_pane_id = self.overview_main_pane_id(&task, cx);
        let subs: Vec<SubThread> = visible_sub_threads(task.mode, &item.sub_threads, main_pane_id.as_deref())
            .into_iter()
            .cloned()
            .collect();

        // Validate in-tile drill-in target still exists.
        let drilled_sub = self
            .thread_ui
            .tile_drill
            .get(task_id)
            .and_then(|pid| subs.iter().find(|s| s.pane_id == *pid))
            .cloned();

        let surface = resolve_tile_surface(
            task.mode,
            drilled_sub.as_ref().map(|s| s.pane_id.as_str()),
            main_pane_id.as_deref(),
            self.home.pending_remote.contains_key(task_id),
        );

        let active_pane_id = match &surface {
            OverviewTileSurface::SubThread(pid) | OverviewTileSurface::MainPane(pid) => Some(pid.clone()),
            _ => None,
        };
        let active_pane = active_pane_id
            .as_deref()
            .and_then(|pid| self.state.read(cx).pane(pid).cloned());
        let drilled = drilled_sub.is_some();

        let diff_pane_id = if drilled {
            active_pane
                .as_ref()
                .filter(|p| self.pane_has_diff(&p.id, cx))
                .map(|p| p.id.clone())
        } else {
            active_pane
                .as_ref()
                .filter(|p| self.pane_has_diff(&p.id, cx))
                .map(|p| p.id.clone())
                .or_else(|| {
                    let s = self.state.read(cx);
                    task.panes.iter().find_map(|pid| {
                        let p = s.pane(pid)?;
                        (!p.archived && self.pane_has_diff(&p.id, cx)).then(|| p.id.clone())
                    })
                })
        };
        let diff_stats = if let Some(sub) = &drilled_sub {
            self.cached_pane_diff(&sub.pane_id, cx).filter(|d| d.adds > 0 || d.dels > 0)
        } else {
            self.cached_thread_diff(&task, cx).filter(|d| d.adds > 0 || d.dels > 0)
        };
        let bg_pane_id = match &surface {
            OverviewTileSurface::ForkOrchestrator => Some(task_pane(task_id)),
            OverviewTileSurface::SubThread(pid) | OverviewTileSurface::MainPane(pid) => Some(pid.clone()),
            _ => None,
        };
        let header_provider = active_pane
            .as_ref()
            .map(|p| p.provider.as_str())
            .or(task.agent.as_deref().filter(|a| !a.is_empty()))
            .unwrap_or("winfer");
        let header_status = thread_header_status(item.status, drilled, active_pane.as_ref().map(|p| p.status));

        let click_tile_id = tile_id.to_string();
        let body_tile_id = tile_id.to_string();

        // ---- Real Single Spatial Island pane header (reused from pane_header.rs) ----
        let header = self.render_thread_header(
            ThreadHeaderData {
                tile_id,
                task: &task,
                item: &item,
                active_pane: active_pane.as_ref(),
                drilled,
                sub_count: subs.len(),
                provider: header_provider,
                status: header_status,
                diff_pane_id,
                diff_stats,
                bg_pane_id,
                remote_machine: item.remote_machine.as_deref(),
            },
            bounds.size.width / px(1.0),
            zoomed,
            &c,
            cx,
        );

        // ---- Optional top strip (collapsible sub-threads) ----
        let sub_strip = (drilled_sub.is_none() && !subs.is_empty())
            .then(|| self.render_tile_sub_threads_strip(&task, &subs, &item.subagents, &item.summary.elapsed, c, mono.clone(), cx));

        // ---- Live body (real CodeView / TerminalView / Resume or Remote state) ----
        let live_body = self.render_tile_live_body(tile_id, &task, &surface, drilled_sub.as_ref(), pane_tile_ids, c, window, cx);

        let body_wrap = div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .rounded_b(crate::theme::R_LG)
            .overflow_hidden()
            .capture_any_mouse_down(cx.listener(move |this, e: &MouseDownEvent, _, cx| {
                if e.button == MouseButton::Left
                    && this.state.read(cx).focused_pane_id.as_deref() != Some(body_tile_id.as_str())
                {
                    this.update_state(cx, |s| s.focus_pane(&body_tile_id));
                }
            }))
            .children(sub_strip)
            .child(live_body);

        let border_color = if needs_you {
            Hsla { a: 0.72, ..c.warning }
        } else if focused {
            c.border_strong
        } else {
            c.border
        };

        Some(
            div()
                .id(SharedString::from(format!("ov-tile-{task_id}")))
                .absolute()
                .left(bounds.origin.x - origin.x)
                .top(bounds.origin.y - origin.y)
                .w(bounds.size.width)
                .h(bounds.size.height)
                .flex()
                .flex_col()
                .overflow_hidden()
                .rounded(crate::theme::R_LG)
                .bg(c.app)
                .when(focused && !needs_you, |d| {
                    d.shadow(vec![BoxShadow { color: crate::theme::alpha(c.accent, 0.35), offset: point(px(0.0), px(0.0)), blur_radius: px(0.0), spread_radius: px(1.0), inset: false }])
                })
                .when(dragged, |d| d.opacity(0.35))
                .on_mouse_down(MouseButton::Left, cx.listener(move |this, _, _, cx| {
                    if this.state.read(cx).focused_pane_id.as_deref() != Some(click_tile_id.as_str()) {
                        this.update_state(cx, |s| s.focus_pane(&click_tile_id));
                    }
                }))
                .child(header)
                .child(body_wrap)
                // Paint the rounded border on top so inner scrolling regions never square off corners.
                .child(div().absolute().top_0().left_0().size_full().rounded(crate::theme::R_LG).border_1().border_color(border_color))
                .into_any_element(),
        )
    }

    /// Calm "T3 Code" style collapsible sub-threads strip compactly scaled for Overview tiles,
    /// aligned to the chat column width with borderless header + overlapping dark discs + indented rows.
    fn render_tile_sub_threads_strip(
        &self,
        task: &HomeTask,
        subs: &[SubThread],
        subagents: &[ThreadSubagent],
        elapsed: &str,
        c: Colors,
        mono: SharedString,
        cx: &mut Context<Self>,
    ) -> Div {
        let states: Vec<(AgentStatus, bool)> = subs.iter().map(|s| (s.status, s.asks)).chain(subagents.iter().map(|s| (s.row.status, s.row.asks))).collect();
        let count = states.len();
        let asks_count = states.iter().filter(|(s, a)| *a || *s == AgentStatus::NeedsInput).count();
        let has_asks = asks_count > 0;
        let working_count = states.iter().filter(|(s, a)| !a && *s == AgentStatus::Working).count();
        let failed_count = states.iter().filter(|(s, a)| !a && *s == AgentStatus::Error).count();
        let done_count = states.iter().filter(|(s, a)| !a && *s == AgentStatus::Done).count();
        let expanded = tile_expanded_state(&self.thread_ui.tile_expanded, &task.id, has_asks);
        let (state_text, state_tone) = sub_threads_state_line(working_count, asks_count, failed_count, done_count, count);
        let state_color = sub_state_color(state_tone, c);
        let marks: Vec<&str> = subs.iter().map(|s| s.model.mark.as_str()).chain(subagents.iter().map(|s| s.row.mark.as_str())).collect();
        let toggle_tid = task.id.clone();

        let head = div()
            .id(SharedString::from(format!("ov-sub-pill-{}", task.id)))
            .w_full()
            .px_2()
            .py_1()
            .rounded_lg()
            .flex()
            .items_center()
            .justify_between()
            .gap_2()
            .cursor_pointer()
            .hover(move |d| d.bg(c.hover))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |this, _, _, cx| {
                cx.stop_propagation();
                this.thread_ui.tile_expanded.insert(toggle_tid.clone(), !expanded);
                cx.notify();
            }))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .min_w_0()
                    .child(render_model_stack(&marks, 18.0, c.panel, c))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(0.5))
                            .min_w_0()
                            .child(
                                div()
                                    .truncate()
                                    .text_size(T_SM)
                                    .line_height(px(15.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(c.fg)
                                    .child(format!("{count} sub-agent{}", if count == 1 { "" } else { "s" })),
                            )
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(10.5))
                                    .line_height(px(13.5))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(state_color)
                                    .child(state_text),
                            ),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .flex_shrink_0()
                    .when(!elapsed.is_empty(), |d| d.child(div().text_size(px(10.5)).text_color(c.subtle).child(elapsed.to_string())))
                    .child(Icon::new(if expanded { IconName::ChevronDown } else { IconName::ChevronRight }).size(px(12.0)).text_color(c.subtle)),
            );

        let mut col = div()
            .w_full()
            .max_w(px(760.0))
            .flex()
            .flex_col()
            .gap_0p5()
            .child(head);

        if expanded {
            let mut rows = div()
                .id(SharedString::from(format!("ov-sub-rows-{}", task.id)))
                .w_full()
                .max_h(px(156.0))
                .overflow_y_scroll()
                .pl(px(24.0))
                .pr_1()
                .flex()
                .flex_col();
            let total = count;
            for (i, s) in subs.iter().enumerate() {
                let is_last = i + 1 == total;
                let action = self.sub_thread_ask_action(&s.pane_id, cx);
                let asks = s.asks || action.is_some();
                let dot = sub_dot_color(s.status, asks, c);
                let (drill_tid, drill_pid) = (task.id.clone(), s.pane_id.clone());

                let mut right = div().flex().items_center().gap_1p5().flex_shrink_0();
                if let Some(st) = self.cached_pane_diff(&s.pane_id, cx).filter(|d| d.adds > 0 || d.dels > 0) {
                    right = right.child(
                        div()
                            .flex()
                            .gap_0p5()
                            .font_family(mono.clone())
                            .text_size(px(10.0))
                            .child(div().text_color(c.success).child(format!("+{}", st.adds)))
                            .child(div().text_color(c.danger).child(format!("-{}", st.dels))),
                    );
                }
                if let Some(act) = &action {
                    right = right.child(self.render_tile_inline_actions(&task.id, &s.pane_id, act, true, c, cx));
                }

                rows = rows.child(
                    div()
                        .id(SharedString::from(format!("ov-sub-{}-{i}", task.id)))
                        .px_2()
                        .py_1()
                        .rounded_md()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap_2()
                        .when(!is_last, |d| d.border_b_1().border_color(Hsla { a: 0.35, ..c.edge }))
                        .cursor_pointer()
                        .hover(move |d| d.bg(c.hover))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.drill_overview_sub_thread(&drill_tid, &drill_pid, cx);
                        }))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .items_center()
                                .gap_1p5()
                                .child(div().size(px(5.5)).flex_shrink_0().rounded_full().bg(dot))
                                .child(super::model_badge::calm_disc(c, &s.model.mark, c.panel, 14.0))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .flex()
                                        .flex_col()
                                        .child(div().min_w_0().truncate().text_size(px(11.5)).font_weight(FontWeight::MEDIUM).text_color(c.fg).child(s.name.clone()))
                                        .when(!s.detail.is_empty(), |d| {
                                            d.child(div().min_w_0().truncate().text_size(px(10.5)).text_color(if asks { c.warning } else { c.muted }).child(s.detail.clone()))
                                        }),
                                ),
                        )
                        .child(right),
                );
            }
            // Subagents have no pane: their row opens them inside the chat that started them,
            // which also holds what they ask.
            for (i, s) in subagents.iter().enumerate() {
                let (tid, pane, sub) = (task.id.clone(), s.pane_id.clone(), s.row.sub.as_ref().map(|r| r.id.clone()).unwrap_or_default());
                let depth = s.row.sub.as_ref().map_or(0, |r| r.depth.min(4));
                let dot = sub_dot_color(s.row.status, s.row.asks, c);
                rows = rows.child(
                    div()
                        .id(SharedString::from(format!("ov-agent-{}-{i}", task.id)))
                        .px_2()
                        .py_1()
                        .pl(px(8.0 + 14.0 * depth as f32))
                        .rounded_md()
                        .flex()
                        .items_center()
                        .gap_1p5()
                        .when(subs.len() + i + 1 < total, |d| d.border_b_1().border_color(Hsla { a: 0.35, ..c.edge }))
                        .cursor_pointer()
                        .hover(move |d| d.bg(c.hover))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            let main = this.task(&tid).cloned().and_then(|t| this.overview_main_pane_id(&t, cx));
                            let fork = pane == task_pane(&tid);
                            if !fork && main.as_deref() != Some(pane.as_str()) {
                                this.drill_overview_sub_thread(&tid, &pane, cx);
                            }
                            let view = this.overview_tile_active_code_view(&tid, cx).or_else(|| (!fork).then(|| this.code_view(&pane, window, cx)).flatten());
                            if let Some(view) = view {
                                view.update(cx, |v, cx| v.open_sub(Some(sub.clone()), window, cx));
                            }
                        }))
                        .child(div().size(px(5.5)).flex_shrink_0().rounded_full().bg(dot))
                        .child(super::model_badge::calm_disc(c, &s.row.mark, c.panel, 14.0))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .child(div().min_w_0().truncate().text_size(px(11.5)).font_weight(FontWeight::MEDIUM).text_color(c.fg).child(s.row.name.clone()))
                                .when(!s.row.detail.is_empty(), |d| d.child(div().min_w_0().truncate().text_size(px(10.5)).text_color(if s.row.asks { c.warning } else { c.muted }).child(s.row.detail.clone()))),
                        ),
                );
            }
            col = col.child(rows);
        }

        div()
            .w_full()
            .flex_shrink_0()
            .flex()
            .justify_center()
            .px_2p5()
            .py_1()
            .border_b_1()
            .border_color(Hsla { a: 0.4, ..c.edge })
            .child(col)
    }

    /// Renders the live chat (`CodeView`) or terminal (`TerminalView`) body for an Overview thread tile.
    #[allow(clippy::too_many_arguments)]
    fn render_tile_live_body(
        &mut self,
        tile_id: &str,
        task: &HomeTask,
        surface: &OverviewTileSurface,
        drilled_sub: Option<&SubThread>,
        pane_tile_ids: &HashSet<String>,
        c: Colors,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let note = |text: String| {
            div()
                .flex_1()
                .min_h_0()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap_2p5()
                .p_4()
                .text_size(T_SM)
                .text_color(c.muted)
                .child(div().text_center().child(text))
        };

        match surface {
            OverviewTileSurface::ForkOrchestrator => {
                let pane = task_pane(&task.id);
                let has_model = self.home_model(&pane).is_some();
                let providers_ready = !self.state.read(cx).providers.is_empty();
                let has_err = self.thread_ui.lazy_fork_errors.contains_key(&task.id);
                let demo = cfg!(debug_assertions) && std::env::var_os("WINFER_NATIVE_CODE_DEMO").is_some();
                if should_lazy_open_fork(has_model, has_err, providers_ready, task.stage.open(), task.session.is_some(), demo)
                    && let Err(e) = self.open_fork(&task.id, cx)
                {
                    self.thread_ui.lazy_fork_errors.insert(task.id.clone(), e);
                }
                if self.home_model(&pane).is_some()
                    && let Some(view) = self.home_view_for(&pane, window, cx)
                {
                    let hint = format!("Message Orchestrator ({})…", task.title());
                    view.update(cx, |v, cx| {
                        v.set_host_tile(Some(tile_id.to_string()));
                        v.set_placeholder(&hint, window, cx);
                        v.set_sub_threads(None, cx);
                    });
                    return div().flex_1().min_h_0().overflow_hidden().child(view).into_any_element();
                }
                if !providers_ready {
                    let loading = div()
                        .flex_1()
                        .min_h_0()
                        .flex()
                        .flex_col()
                        .items_center()
                        .justify_center()
                        .gap_2()
                        .p_4()
                        .text_size(T_SM)
                        .text_color(c.muted)
                        .child(spinner(c.accent, 14.0, SharedString::from(format!("ov-fork-sp-{}", task.id))))
                        .child(div().text_center().child("Loading orchestrator…"))
                        .into_any_element();
                    return loading;
                }
                let reason = self
                    .thread_ui
                    .lazy_fork_errors
                    .get(&task.id)
                    .cloned()
                    .unwrap_or_else(|| format!("{}'s orchestrator isn't running.", task.title()));
                let resume_tid = task.id.clone();
                let card = note(reason)
                    .child(
                        div()
                            .id(SharedString::from(format!("ov-resume-{}", task.id)))
                            .h(px(26.0))
                            .px_3()
                            .flex()
                            .items_center()
                            .rounded_lg()
                            .border_1()
                            .border_color(c.edge)
                            .bg(c.raised)
                            .text_size(T_SM)
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(c.fg)
                            .cursor_pointer()
                            .hover(move |d| d.bg(c.hover))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.thread_ui.lazy_fork_errors.remove(&resume_tid);
                                if let Err(e) = this.open_fork(&resume_tid, cx) {
                                    this.thread_ui.lazy_fork_errors.insert(resume_tid.clone(), e.clone());
                                    this.toast(e, cx);
                                }
                                cx.notify();
                            }))
                            .child("Resume orchestrator"),
                    )
                    .into_any_element();
                card
            }
            OverviewTileSurface::MainPane(pid) | OverviewTileSurface::SubThread(pid) => {
                let (provider, label) = {
                    let s = self.state.read(cx);
                    match s.pane(pid) {
                        Some(p) => (p.provider.clone(), s.pane_label(p)),
                        None => (String::new(), "agent".to_string()),
                    }
                };
                let dual = pane_is_dual_mounted(pid, pane_tile_ids);
                if self.uses_code(&provider, pid, cx)
                    && let Some(view) = self.overview_pane_code_view(pid, dual, window, cx)
                {
                    let hint = match drilled_sub {
                        Some(s) => format!("Steer {}…", s.name),
                        None => format!("Message {label} ({})…", task.title()),
                    };
                    view.update(cx, |v, cx| {
                        v.set_host_tile(Some(tile_id.to_string()));
                        v.set_placeholder(&hint, window, cx);
                        v.set_sub_threads(None, cx);
                    });
                    return div().flex_1().min_h_0().overflow_hidden().child(view).into_any_element();
                }
                if dual {
                    // Never mount two TerminalViews for the same PTY (they would fight over PTY size).
                    let focus_pid = pid.clone();
                    let fold_pid = pid.clone();
                    let card = note(format!("{label} is open in its popped-out tile beside this thread."))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .child(
                                    div()
                                        .id(SharedString::from(format!("ov-dual-focus-{pid}")))
                                        .h(px(26.0))
                                        .px_2p5()
                                        .flex()
                                        .items_center()
                                        .rounded_lg()
                                        .border_1()
                                        .border_color(c.edge)
                                        .bg(c.raised)
                                        .text_size(px(11.5))
                                        .text_color(c.fg)
                                        .cursor_pointer()
                                        .hover(move |d| d.bg(c.hover))
                                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            cx.stop_propagation();
                                            this.execute(Command::Focus(PaneRef::Id(focus_pid.clone())), window, cx);
                                        }))
                                        .child("Focus tile"),
                                )
                                .child(
                                    div()
                                        .id(SharedString::from(format!("ov-dual-fold-{pid}")))
                                        .h(px(26.0))
                                        .px_2p5()
                                        .flex()
                                        .items_center()
                                        .rounded_lg()
                                        .border_1()
                                        .border_color(c.edge)
                                        .text_size(px(11.5))
                                        .text_color(c.muted)
                                        .cursor_pointer()
                                        .hover(move |d| d.bg(c.hover).text_color(c.fg))
                                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            cx.stop_propagation();
                                            this.fold_back_pane(&fold_pid, cx);
                                        }))
                                        .child("Fold back"),
                                ),
                        )
                        .into_any_element();
                    return card;
                }
                let term = self.terminal(pid, cx);
                term.update(cx, |t, _| t.host_tile_id = Some(tile_id.to_string()));
                div()
                    .flex_1()
                    .min_h_0()
                    .overflow_hidden()
                    .pt_1p5()
                    .pb_1p5()
                    .pl_2p5()
                    .pr_1()
                    .child(term)
                    .into_any_element()
            }
            OverviewTileSurface::PendingRemote => {
                let machine = task.machine.as_deref().and_then(machine_name).unwrap_or_else(|| "the remote machine".into());
                let card = div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .gap_2()
                    .p_4()
                    .text_size(T_SM)
                    .text_color(c.muted)
                    .child(spinner(c.accent, 14.0, SharedString::from(format!("ov-rem-sp-{}", task.id))))
                    .child(div().text_center().child(format!("Starting {}'s orchestrator on {machine}…", task.title())))
                    .into_any_element();
                card
            }
            OverviewTileSurface::UnreachableRemote => note(format!("{}'s orchestrator isn't reachable: its machine is offline or the pane closed there.", task.title())).into_any_element(),
            OverviewTileSurface::NoAgent => note(format!("No agent of {} is open anymore.", task.title())).into_any_element(),
        }
    }

    /// Renders inline QuickAnswer / Approve / Review buttons inside an Overview tile.
    fn render_tile_inline_actions(
        &self,
        task_id: &str,
        pane_id: &str,
        action: &SubThreadActionKind,
        compact: bool,
        c: Colors,
        cx: &mut Context<Self>,
    ) -> Div {
        let mut row = div().flex().items_center().gap_1().flex_shrink_0();
        match action {
            SubThreadActionKind::QuickAnswer { ask_key, options } => {
                let take = if compact { 1 } else { 2 };
                for (oi, opt) in options.iter().take(take).enumerate() {
                    let pid = pane_id.to_string();
                    let expected_key = ask_key.clone();
                    let ans = opt.clone();
                    let primary = oi == 0;
                    row = row.child(
                        div()
                            .id(SharedString::from(format!("ov-ans-{pane_id}-{oi}")))
                            .h(px(20.0))
                            .px_1p5()
                            .flex()
                            .items_center()
                            .rounded_md()
                            .text_size(px(10.5))
                            .font_weight(if primary { FontWeight::SEMIBOLD } else { FontWeight::MEDIUM })
                            .cursor_pointer()
                            .when(primary, |d| d.bg(c.warning).text_color(c.ink).hover(|d| d.opacity(0.9)))
                            .when(!primary, |d| d.border_1().border_color(c.edge).bg(c.raised).text_color(c.fg).hover(move |d| d.bg(c.hover)))
                            .tooltip({
                                let full = opt.clone();
                                move |window, cx| Tooltip::new(format!("Answer: {full}")).build(window, cx)
                            })
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(cx.listener(move |this, _, window, cx| {
                                cx.stop_propagation();
                                this.answer_sub_thread(&pid, &expected_key, &ans, window, cx);
                            }))
                            .child(compact_option_label(opt)),
                    );
                }
            }
            SubThreadActionKind::Approve { approval_id } => {
                let pid = pane_id.to_string();
                let expected_id = approval_id.clone();
                row = row.child(
                    div()
                        .id(SharedString::from(format!("ov-appr-{pane_id}")))
                        .h(px(20.0))
                        .px_1p5()
                        .flex()
                        .items_center()
                        .rounded_md()
                        .bg(c.warning)
                        .text_color(c.ink)
                        .text_size(px(10.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .cursor_pointer()
                        .hover(|d| d.opacity(0.9))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            this.approve_sub_thread(&pid, &expected_id, window, cx);
                        }))
                        .child("Approve"),
                );
            }
            SubThreadActionKind::ReviewInSubThread { label } => {
                let (tid, pid) = (task_id.to_string(), pane_id.to_string());
                row = row.child(
                    div()
                        .id(SharedString::from(format!("ov-rev-{pane_id}")))
                        .h(px(20.0))
                        .px_1p5()
                        .flex()
                        .items_center()
                        .rounded_md()
                        .bg(Hsla { a: 0.16, ..c.warning })
                        .border_1()
                        .border_color(Hsla { a: 0.45, ..c.warning })
                        .text_color(c.warning)
                        .text_size(px(10.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .cursor_pointer()
                        .hover(move |d| d.bg(Hsla { a: 0.25, ..c.warning }))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.drill_overview_sub_thread(&tid, &pid, cx);
                        }))
                        .child(format!("{label} →")),
                );
            }
        }
        row
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{AddPane, RemoteRef};
    use super::super::home::Stage;
    use super::super::threads::{TaskRuntime, build_threads};

    fn make_state() -> (AppState, String) {
        let mut s = AppState::new();
        s.seed_home_workspace();
        let ws = s.workspaces[0].id.clone();
        s.workspaces[0].name = "winfer".into();
        (s, ws)
    }

    fn task(id: &str, number: u32, ws_id: Option<&str>, mode: TaskMode, stage: Stage, panes: Vec<String>) -> HomeTask {
        HomeTask {
            id: id.into(),
            number,
            goal: format!("Goal {number}"),
            name: format!("Thread {number}"),
            workspace: "winfer".into(),
            workspace_id: ws_id.map(str::to_string),
            mode,
            stage,
            panes,
            updated: 1000 + u64::from(number),
            ..Default::default()
        }
    }

    #[::core::prelude::v1::test]
    fn overview_tile_set_folds_each_thread_into_one_tile_plus_shells_and_popped_out() {
        let (mut s, ws) = make_state();
        let sub1 = s.add_pane("winfer", AddPane { workspace_id: Some(ws.clone()), headless: true, ..Default::default() });
        let sub2 = s.add_pane("winfer", AddPane { workspace_id: Some(ws.clone()), headless: true, ..Default::default() });
        let sub3 = s.add_pane("winfer", AddPane { workspace_id: Some(ws.clone()), headless: true, ..Default::default() });
        let shell = s.add_pane("shell", AddPane { workspace_id: Some(ws.clone()), ..Default::default() });
        let direct = s.add_pane("claude", AddPane { workspace_id: Some(ws.clone()), ..Default::default() });

        let tasks = vec![
            task("t1", 1, Some(&ws), TaskMode::Fork, Stage::Running, vec![sub1.clone(), sub2.clone(), sub3.clone()]),
            task("t-settled", 2, Some(&ws), TaskMode::Light, Stage::Merged, vec![]),
        ];

        let threads = build_threads(&s, &tasks, &HashMap::new(), 2000);
        let ids = overview_tile_ids(&s, &tasks, &threads);
        // 1 tile for t1 (NOT 3 sub-agent tiles), plus shell and direct agent; settled task excluded.
        assert_eq!(ids, vec![thread_tile_id("t1"), shell.clone(), direct.clone()]);
        assert_eq!(parse_thread_tile_id(&ids[0]), Some("t1"));
        assert!(!is_thread_tile(&ids[1]));

        // Explicitly popping out sub2 adds sub2 as a popped-out pane tile; folding it back removes it.
        assert!(s.pop_out(&sub2));
        let threads2 = build_threads(&s, &tasks, &HashMap::new(), 2000);
        let ids2 = overview_tile_ids(&s, &tasks, &threads2);
        assert_eq!(ids2, vec![thread_tile_id("t1"), shell.clone(), direct.clone(), sub2.clone()]);

        assert!(s.fold_back(&sub2));
        let threads3 = build_threads(&s, &tasks, &HashMap::new(), 2000);
        let ids3 = overview_tile_ids(&s, &tasks, &threads3);
        assert_eq!(ids3, vec![thread_tile_id("t1"), shell, direct]);
    }

    #[::core::prelude::v1::test]
    fn the_project_tab_hides_settled_threads_panes_until_they_are_moved_out() {
        use winfer_core::settle;
        let (mut s, ws) = make_state();
        let pane = |s: &mut AppState, provider: &str| s.add_pane(provider, AddPane { workspace_id: Some(ws.clone()), ..Default::default() });
        let (direct, shell, own, popped, other) = (pane(&mut s, "claude"), pane(&mut s, "shell"), pane(&mut s, "winfer"), pane(&mut s, "winfer"), pane(&mut s, "winfer"));
        let tasks = vec![
            task("t1", 1, Some(&ws), TaskMode::Light, Stage::Running, vec![own.clone(), popped.clone()]),
            task("t2", 2, Some(&ws), TaskMode::Light, Stage::Running, vec![other.clone()]),
        ];
        let all = vec![direct.clone(), shell.clone(), own.clone(), popped.clone(), other.clone()];
        let hidden = |s: &AppState| settled_project_panes(s, &tasks, &build_threads(s, &tasks, &HashMap::new(), 2000), &all);
        assert!(hidden(&s).is_empty(), "nothing settled: every pane shows");

        // A settled agent of no thread, and a settled thread with its own and its popped-out agent.
        s.thread_marks.settle(&settle::pane_key(&direct), 1000, false);
        s.thread_marks.settle(&settle::task_key("t1"), 1000, true);
        assert_eq!(hidden(&s), HashSet::from([direct.clone(), own.clone(), popped.clone()]));

        // Moved out of settled: back in the project tab.
        s.thread_marks.touch(&settle::task_key("t1"), 2000);
        assert_eq!(hidden(&s), HashSet::from([direct]));
    }

    #[::core::prelude::v1::test]
    fn project_tab_draws_a_threads_own_pane_as_its_thread_and_keeps_shells_and_sub_agents_as_panes() {
        let (mut s, ws) = make_state();
        let pane = |s: &mut AppState, provider: &str, headless: bool| {
            s.add_pane(provider, AddPane { workspace_id: Some(ws.clone()), headless, ..Default::default() })
        };
        let own_a = pane(&mut s, "winfer", false);
        let sub_a = pane(&mut s, "winfer", true);
        let own_b = pane(&mut s, "claude", false);
        let sub_b = pane(&mut s, "winfer", false);
        let shell = pane(&mut s, "shell", false);
        let direct = pane(&mut s, "claude", false);
        let fork_sub = pane(&mut s, "winfer", false);
        let tasks = vec![
            task("ta", 1, Some(&ws), TaskMode::Light, Stage::Running, vec![own_a.clone(), sub_a.clone()]),
            // b's sub-agent is tiled in the project ("sub-threads as panes").
            task("tb", 2, Some(&ws), TaskMode::Light, Stage::Running, vec![own_b.clone(), sub_b.clone()]),
            task("tf", 3, Some(&ws), TaskMode::Fork, Stage::Running, vec![fork_sub.clone()]),
        ];
        let leaf = |s: &AppState, id: &str| project_leaf_thread(s, &tasks, id).map(str::to_string);
        // Each thread's own agent pane shows as that thread (one tile per thread).
        assert_eq!(leaf(&s, &own_a).as_deref(), Some("ta"));
        assert_eq!(leaf(&s, &own_b).as_deref(), Some("tb"));
        // Sub-agents never become a second tile of their thread: headless ones live in the
        // thread's tile, tiled ones stay plain panes (as popped-out panes on the Overview).
        assert_eq!(leaf(&s, &sub_a), None);
        assert_eq!(leaf(&s, &sub_b), None);
        // A fork thread's orchestrator is headless: its agents keep their plain panes.
        assert_eq!(leaf(&s, &fork_sub), None);
        // Shells and direct agents of no thread stay plain panes.
        assert_eq!(leaf(&s, &shell), None);
        assert_eq!(leaf(&s, &direct), None);
        // The project's layout keeps every tiled pane; one leaf per thread maps to its tile.
        let tiled = s.active().and_then(|w| w.layout.clone()).map(|l| leaves(&l)).unwrap_or_default();
        let threads: Vec<String> = tiled.iter().filter_map(|id| leaf(&s, id)).collect();
        assert_eq!(threads, vec!["ta".to_string(), "tb".to_string()]);
        // With a's own agent archived its next open agent becomes the thread's pane.
        s.pane_mut(&own_a).unwrap().archived = true;
        assert_eq!(leaf(&s, &own_a), None);
        assert_eq!(leaf(&s, &sub_a).as_deref(), Some("ta"));
    }

    #[::core::prelude::v1::test]
    fn no_project_thread_appears_as_thread_tile_only_not_raw_pane() {
        let (mut s, _ws) = make_state();
        let np_ws = s.ensure_no_project_workspace();
        let chore_pane = s.add_pane("winfer", AddPane {
            workspace_id: Some(np_ws.clone()),
            headless: true,
            worktree: Some(false),
            ..Default::default()
        });
        let mut chore = task("t-chore", 3, Some(&np_ws), TaskMode::Light, Stage::Running, vec![chore_pane.clone()]);
        chore.workspace = crate::model::NO_PROJECT_LABEL.into();
        let tasks = vec![chore];

        let threads = build_threads(&s, &tasks, &HashMap::new(), 2000);
        let ids = overview_tile_ids(&s, &tasks, &threads);
        assert_eq!(ids, vec![thread_tile_id("t-chore")]);
        assert!(threads.items[0].is_no_project());
        assert!(!s.workspaces.iter().filter(|w| w.is_user_workspace()).any(|w| w.id == np_ws));
    }

    #[::core::prelude::v1::test]
    fn overview_tile_set_deduplicates_remote_task_orchestrator_tiles() {
        let (mut s, _ws) = make_state();
        let rws = s.remote_workspace("peer-1", "w-rem", "MARGO · win");
        let rpane = s.add_pane("winfer", AddPane { workspace_id: Some(rws.clone()), ..Default::default() });
        s.pane_mut(&rpane).unwrap().remote = Some(RemoteRef { peer: "peer-1".into(), pane: "rp-1".into(), machine: "win".into(), parent: None, told: None });
        let rshell = s.add_pane("shell", AddPane { workspace_id: Some(rws), ..Default::default() });
        s.pane_mut(&rshell).unwrap().remote = Some(RemoteRef { peer: "peer-1".into(), pane: "rp-sh".into(), machine: "win".into(), parent: None, told: None });

        let mut rt = task("t-rem", 1, None, TaskMode::Remote, Stage::Ready, vec![]);
        rt.machine = Some("peer-1".into());
        rt.remote_pane = Some("rp-1".into());
        let tasks = vec![rt];

        let threads = build_threads(&s, &tasks, &HashMap::<String, TaskRuntime>::new(), 2000);
        let ids = overview_tile_ids(&s, &tasks, &threads);
        // Remote task gets ONE thread tile (not duplicated by its orchestrator tile rpane), while standalone rshell stays.
        assert_eq!(ids, vec![thread_tile_id("t-rem"), rshell]);
    }

    #[::core::prelude::v1::test]
    fn remote_diff_keys_never_meet_local_paths() {
        // The same worktree path on two machines (same user, same app folder) stays two entries.
        let path = "/Users/me/Library/Application Support/dev.winfer.native/worktrees/w/b";
        let (a, b) = (remote_diff_key("peer-a", "p1"), remote_diff_key("peer-b", "p1"));
        assert_ne!(a, b);
        assert_ne!(a, path);
        let mut cache = HashMap::new();
        cache.insert(path.to_string(), DiffStats { files: vec!["local.rs".into()], adds: 1, dels: 0, ahead: 0, dirty: true });
        cache.insert(a.clone(), DiffStats { files: vec!["remote.rs".into()], adds: 7, dels: 3, ahead: 1, dirty: false });
        let sum = aggregate_diff_stats([a.as_str()], &cache).unwrap();
        assert_eq!((sum.adds, sum.dels, sum.files.len()), (7, 3, 1));
        assert!(aggregate_diff_stats([b.as_str()], &cache).is_none());
    }

    #[::core::prelude::v1::test]
    fn aggregate_diff_stats_deduplicates_shared_worktree_paths() {
        let mut cache = HashMap::new();
        cache.insert("/wt/a".into(), DiffStats { files: vec!["a.rs".into(), "b.rs".into()], adds: 100, dels: 20, ahead: 1, dirty: false });
        cache.insert("/wt/b".into(), DiffStats { files: vec!["c.rs".into()], adds: 50, dels: 10, ahead: 1, dirty: false });
        let sum = aggregate_diff_stats(["/wt/a", "/wt/a", "/wt/b"], &cache).unwrap();
        assert_eq!(sum.files.len(), 3);
        assert_eq!((sum.adds, sum.dels), (150, 30));
        assert!(aggregate_diff_stats(["/wt/missing"], &cache).is_none());
    }

    #[::core::prelude::v1::test]
    fn a_threads_menu_merges_every_agents_worktree_and_tile_defaults_expand_on_asks() {
        let (mut s, ws) = make_state();
        let mut add = |n: u32| {
            s.add_pane("winfer", AddPane {
                workspace_id: Some(ws.clone()),
                headless: true,
                existing_worktree: Some(WorktreeInfo { repo: "/r".into(), path: format!("/wt/{n}"), branch: format!("feat/{n}"), base: "main".into() }),
                ..Default::default()
            })
        };
        let (p1, p2) = (add(1), add(2));
        let t = task("t1", 1, Some(&ws), TaskMode::Fork, Stage::Ready, vec![p1.clone(), p2.clone()]);
        // A fork's Main has no worktree: every agent's branch is offered.
        let all = vec![(p1.clone(), "Merge feat/1 into main".to_string()), (p2.clone(), "Merge feat/2 into main".to_string())];
        assert_eq!(thread_merge_targets(&s, &t, None), all);
        assert_eq!(thread_merge_targets(&s, &t, Some(&p1))[0], (p1.clone(), "Merge into main".to_string()));
        assert_eq!(thread_merge_targets(&s, &t, Some(&p1)).len(), 2);
        // Drilled into a sub-thread: only its own.
        assert_eq!(thread_merge_targets(&s, &t, Some(&p2)), vec![(p2, "Merge into main".to_string())]);

        let mut overrides = HashMap::new();
        assert!(tile_expanded_state(&overrides, "t1", true));
        assert!(!tile_expanded_state(&overrides, "t1", false));
        overrides.insert("t1".into(), false);
        assert!(!tile_expanded_state(&overrides, "t1", true));
    }

    #[::core::prelude::v1::test]
    fn resolve_tile_surface_routes_drilled_fork_light_and_remote() {
        // Drilled sub-thread always takes precedence regardless of task mode.
        assert_eq!(
            resolve_tile_surface(TaskMode::Fork, Some("sub-1"), None, false),
            OverviewTileSurface::SubThread("sub-1".into())
        );
        assert_eq!(
            resolve_tile_surface(TaskMode::Light, Some("sub-2"), Some("main-1"), false),
            OverviewTileSurface::SubThread("sub-2".into())
        );

        // Fork Main -> orchestrator; Light Main -> pane or NoAgent.
        assert_eq!(
            resolve_tile_surface(TaskMode::Fork, None, None, false),
            OverviewTileSurface::ForkOrchestrator
        );
        assert_eq!(
            resolve_tile_surface(TaskMode::Light, None, Some("p1"), false),
            OverviewTileSurface::MainPane("p1".into())
        );
        assert_eq!(
            resolve_tile_surface(TaskMode::Light, None, None, false),
            OverviewTileSurface::NoAgent
        );

        // Remote Main -> attached tile, pending startup, or unreachable.
        assert_eq!(
            resolve_tile_surface(TaskMode::Remote, None, Some("r1"), true),
            OverviewTileSurface::MainPane("r1".into())
        );
        assert_eq!(
            resolve_tile_surface(TaskMode::Remote, None, None, true),
            OverviewTileSurface::PendingRemote
        );
        assert_eq!(
            resolve_tile_surface(TaskMode::Remote, None, None, false),
            OverviewTileSurface::UnreachableRemote
        );
    }

    #[::core::prelude::v1::test]
    fn lazy_fork_open_avoids_retry_loops_and_closed_empty_tasks() {
        // Startup before providers finish detecting -> wait, don't cache a false error.
        assert!(!should_lazy_open_fork(false, false, false, true, true, true));

        // Already loaded or previously failed -> never re-open on render.
        assert!(!should_lazy_open_fork(true, false, true, true, true, false));
        assert!(!should_lazy_open_fork(false, true, true, true, true, false));

        // Open task or saved session or demo once providers are ready -> lazily opens once.
        assert!(should_lazy_open_fork(false, false, true, true, false, false));
        assert!(should_lazy_open_fork(false, false, true, false, true, false));
        assert!(should_lazy_open_fork(false, false, true, false, false, true));

        // Closed task with no saved session -> stays closed until explicit Resume.
        assert!(!should_lazy_open_fork(false, false, true, false, false, false));
    }

    #[::core::prelude::v1::test]
    fn dual_mounted_detection_matches_popped_out_pane_tiles() {
        let mut pane_tiles = HashSet::new();
        pane_tiles.insert("p-popped".to_string());
        assert!(pane_is_dual_mounted("p-popped", &pane_tiles));
        assert!(!pane_is_dual_mounted("p-headless", &pane_tiles));
    }

    #[::core::prelude::v1::test]
    fn overview_back_key_steps_from_drilled_to_main_then_exits_overview_when_idle() {
        // Esc while typing/busy/terminal -> never steals Esc.
        assert_eq!(resolve_overview_back(true, true, false), OverviewBackAction::None);
        assert_eq!(resolve_overview_back(false, true, false), OverviewBackAction::None);

        // Esc when idle -> drilled steps back to Main; Main exits Overview.
        assert_eq!(resolve_overview_back(true, true, true), OverviewBackAction::ToTileMain);
        assert_eq!(resolve_overview_back(false, true, true), OverviewBackAction::ExitOverview);

        // Cmd+[ always steps back regardless of chat busy/typing state.
        assert_eq!(resolve_overview_back(true, false, false), OverviewBackAction::ToTileMain);
        assert_eq!(resolve_overview_back(false, false, false), OverviewBackAction::ExitOverview);
    }

    #[::core::prelude::v1::test]
    fn thread_header_status_preserves_needs_you_on_main_and_tracks_sub_when_drilled() {
        // On Main, NeedsYou elevates even if active pane is idle (e.g., asking sub-thread).
        assert_eq!(thread_header_status(ThreadStatus::NeedsYou, false, Some(AgentStatus::Idle)), AgentStatus::NeedsInput);
        assert_eq!(thread_header_status(ThreadStatus::Failed, false, Some(AgentStatus::Idle)), AgentStatus::Error);
        assert_eq!(thread_header_status(ThreadStatus::Working, false, Some(AgentStatus::Idle)), AgentStatus::Working);
        assert_eq!(thread_header_status(ThreadStatus::Ready, false, Some(AgentStatus::Done)), AgentStatus::Done);
        assert_eq!(thread_header_status(ThreadStatus::Idle, false, None), AgentStatus::Idle);

        // When drilled into a sub-thread, header status reflects that sub-thread pane directly.
        assert_eq!(thread_header_status(ThreadStatus::NeedsYou, true, Some(AgentStatus::Working)), AgentStatus::Working);
        assert_eq!(thread_header_status(ThreadStatus::Working, true, Some(AgentStatus::NeedsInput)), AgentStatus::NeedsInput);
    }

    #[::core::prelude::v1::test]
    fn archived_light_thread_leaves_overview_until_restored() {
        let mut s = AppState::new();
        s.seed_home_workspace();
        let ws = s.active_workspace_id.clone();
        let p_main = s.add_pane("winfer", AddPane { workspace_id: Some(ws.clone()), headless: true, ..Default::default() });
        let p_sub = s.add_pane("winfer", AddPane { workspace_id: Some(ws.clone()), headless: true, ..Default::default() });
        let tasks = vec![task("t1", 1, Some(&ws), TaskMode::Light, Stage::Running, vec![p_main.clone(), p_sub.clone()])];

        let threads = build_threads(&s, &tasks, &HashMap::new(), 1_000);
        assert_eq!(overview_tile_ids(&s, &tasks, &threads), vec!["thread:t1"]);

        // Archiving only the sub-thread keeps the thread live in Overview.
        s.archive_pane(&p_sub);
        let threads = build_threads(&s, &tasks, &HashMap::new(), 1_000);
        assert_eq!(overview_tile_ids(&s, &tasks, &threads), vec!["thread:t1"]);

        // Archiving all panes of the Light thread moves it out of Overview without cancelling it.
        s.archive_pane(&p_main);
        let threads = build_threads(&s, &tasks, &HashMap::new(), 1_000);
        assert!(overview_tile_ids(&s, &tasks, &threads).is_empty());

        // Restoring the main pane brings the thread straight back into Overview.
        s.unarchive_pane(&p_main);
        let threads = build_threads(&s, &tasks, &HashMap::new(), 1_000);
        assert_eq!(overview_tile_ids(&s, &tasks, &threads), vec!["thread:t1"]);
    }

    #[::core::prelude::v1::test]
    fn a_running_fork_is_not_archived_while_its_orchestrator_runs() {
        let mut s = AppState::new();
        s.seed_home_workspace();
        let ws = s.active_workspace_id.clone();
        let sub = s.add_pane("winfer", AddPane { workspace_id: Some(ws.clone()), headless: true, ..Default::default() });
        s.archive_pane(&sub);
        let running = task("f", 1, Some(&ws), TaskMode::Fork, Stage::Running, vec![sub.clone()]);
        assert!(archived_thread_panes(&s, &running).is_empty());
        let stopped = task("f", 1, Some(&ws), TaskMode::Fork, Stage::Cancelled, vec![sub.clone()]);
        assert_eq!(archived_thread_panes(&s, &stopped).len(), 1);
    }

    #[::core::prelude::v1::test]
    fn archived_threads_show_in_the_archive_only_until_restored() {
        let mut s = AppState::new();
        s.seed_home_workspace();
        let ws = s.active_workspace_id.clone();
        let mut add = |provider: &str, headless: bool| s.add_pane(provider, AddPane { workspace_id: Some(ws.clone()), headless, ..Default::default() });
        let (a, b, b_sub, shell, fork_sub) = (add("winfer", false), add("winfer", false), add("winfer", true), add("shell", false), add("winfer", true));
        let tasks = vec![
            task("a", 1, Some(&ws), TaskMode::Light, Stage::Running, vec![a.clone()]),
            task("b", 2, Some(&ws), TaskMode::Light, Stage::Merged, vec![b.clone(), b_sub.clone()]),
            // A fork whose orchestrator stopped (merged): archived once its agents are.
            task("f", 3, Some(&ws), TaskMode::Fork, Stage::Merged, vec![fork_sub.clone()]),
        ];
        let build = |s: &AppState| build_threads(s, &tasks, &HashMap::new(), 1_000);
        let ids = |items: &[super::super::threads::ThreadItem]| {
            let mut ids: Vec<String> = items.iter().map(|i| i.id.as_str().to_string()).collect();
            ids.sort();
            ids
        };
        let project = |s: &AppState| s.workspaces.iter().find(|w| w.id == ws).and_then(|w| w.layout.as_ref()).map(leaves).unwrap_or_default();

        let threads = build(&s);
        assert!(threads.archived.is_empty());
        s.sync_overview_ids(&overview_tile_ids(&s, &tasks, &threads));
        s.thread_groups.join("thread:f", "thread:a").unwrap();

        // "Archive thread" on each, and a shell of no thread.
        for p in [&a, &b, &b_sub, &fork_sub, &shell] {
            s.archive_pane(p);
        }
        let threads = build(&s);
        assert!(threads.items.is_empty(), "no sidebar section lists an archived thread, settled or not");
        assert_eq!(ids(&threads.archived), ids_of(&["a", "b", "f", &shell]));
        assert!(project(&s).is_empty());
        assert!(overview_tile_ids(&s, &tasks, &threads).is_empty());
        for p in [&a, &b, &shell] {
            assert_eq!(project_leaf_thread(&s, &tasks, p), None);
        }
        // The group drops its archived members, as `sync_thread_groups` does with these ids.
        let live = overview_tile_ids(&s, &tasks, &threads);
        s.thread_groups.retain_members(|m| live.iter().any(|id| id == m));
        assert!(s.thread_groups.is_empty());

        // Restoring puts a thread back in its project and the Overview; the rest stay.
        s.unarchive_pane(&a);
        let threads = build(&s);
        assert_eq!(ids(&threads.items), ["a"]);
        assert_eq!(ids(&threads.archived), ids_of(&["b", "f", &shell]));
        assert_eq!(project(&s), [a.clone()]);
        assert_eq!(project_leaf_thread(&s, &tasks, &a), Some("a"));
        assert_eq!(overview_tile_ids(&s, &tasks, &threads), ["thread:a"]);

        // An archived agent of a live thread is a row of its own there, and leaves the thread live.
        s.unarchive_pane(&b);
        let threads = build(&s);
        assert!(threads.find(&ThreadId::Task("b".into())).is_some());
        assert_eq!(ids(&threads.archived), ids_of(&["f", &shell, &b_sub]));
    }

    fn ids_of(ids: &[&str]) -> Vec<String> {
        let mut ids: Vec<String> = ids.iter().map(|i| i.to_string()).collect();
        ids.sort();
        ids
    }

    #[::core::prelude::v1::test]
    fn adopted_remote_thread_maps_to_thread_tile_and_remote_shell_stays_pane_tile() {
        let mut s = AppState::new();
        let rws = s.remote_workspace("peer-1", "rw-1", "home · dane-server");
        let agent_stub = s.add_pane("winfer", AddPane { workspace_id: Some(rws.clone()), headless: true, ..Default::default() });
        s.pane_mut(&agent_stub).unwrap().remote = Some(crate::model::RemoteRef {
            peer: "peer-1".into(),
            pane: "rp-agent".into(),
            machine: "dane-server".into(),
            parent: None,
            told: None,
        });
        let shell_stub = s.add_pane("shell", AddPane { workspace_id: Some(rws), headless: false, ..Default::default() });
        s.pane_mut(&shell_stub).unwrap().remote = Some(crate::model::RemoteRef {
            peer: "peer-1".into(),
            pane: "rp-shell".into(),
            machine: "dane-server".into(),
            parent: None,
            told: None,
        });

        let mut rt_task = task("t-rem", 1, None, TaskMode::Remote, Stage::Running, vec![]);
        rt_task.workspace = "dane-server/home".into();
        rt_task.machine = Some("peer-1".into());
        rt_task.remote_pane = Some("rp-agent".into());
        rt_task.managed_by_home = Some(false);
        let tasks = vec![rt_task];

        let mut runtime = HashMap::new();
        runtime.insert(
            "t-rem".into(),
            super::threads::TaskRuntime {
                remote_machine: Some("dane-server".into()),
                remote_status: Some(AgentStatus::Idle),
                ..Default::default()
            },
        );
        let threads = build_threads(&s, &tasks, &runtime, 1_000);
        let item = threads.find(&ThreadId::Task("t-rem".into())).expect("adopted remote thread");
        assert_eq!(item.status, ThreadStatus::Idle, "idle remote session must not spin as running");
        assert_eq!(item.workspace, "home");
        assert_eq!(item.remote_machine.as_deref(), Some("dane-server"));

        let tiles = overview_tile_ids(&s, &tasks, &threads);
        assert!(tiles.contains(&"thread:t-rem".to_string()));
        assert!(tiles.contains(&shell_stub));
        assert!(!tiles.contains(&agent_stub), "headless remote agent stub must not also appear as a raw pane tile");

        // Archiving the remote stub hides the remote thread from live Overview tiles.
        s.archive_pane(&agent_stub);
        let threads = build_threads(&s, &tasks, &runtime, 1_000);
        assert!(threads.find(&ThreadId::Task("t-rem".into())).is_none());
        assert!(threads.archived.iter().any(|i| i.id.as_str() == "t-rem"), "its row in the Archived view");
        let tiles_archived = overview_tile_ids(&s, &tasks, &threads);
        assert!(!tiles_archived.contains(&"thread:t-rem".to_string()));
    }
}
