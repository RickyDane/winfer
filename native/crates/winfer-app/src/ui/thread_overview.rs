//! Multi-tile Thread Overview: every active thread (1 tile per thread, never N sub-agent panes)
//! plus every manual shell / standalone agent / explicitly popped-out pane, reusing the existing
//! overview `LayoutNode` tree so resize, zoom, presets, drag, keyboard focus, and pane numbering
//! shortcuts keep working seamlessly.

use super::commands::{Command, PaneRef, ViewTarget};
use super::home::{HomeTask, TaskMode};
use super::home_view::{DEMO_PEER, machine_name};
use super::model_badge::Family;
use super::pane_header::ThreadHeaderData;
use super::review::DiffStats;
use super::thread_view::{
    SubThreadActionKind, compact_option_label, render_model_stack, sub_dot_color, sub_state_color,
    sub_threads_state_line, visible_sub_threads,
};
use super::threads::{LifecycleBucket, SubThread, ThreadId, ThreadList, ThreadStatus};
use super::*;
use crate::code::protocol::Cmd;
use crate::model::{AgentStatus, AppState, THREAD_TILE_PREFIX, View, WorktreeInfo, is_thread_tile_id};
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

/// Whether every existing pane of a Light task is currently archived (so the thread rests in
/// Archive and returns to Overview as soon as any pane is restored).
fn light_task_all_panes_archived(state: &AppState, task: &HomeTask) -> bool {
    if task.mode != TaskMode::Light || task.panes.is_empty() {
        return false;
    }
    let mut found = false;
    for pid in &task.panes {
        if let Some(p) = state.pane(pid) {
            found = true;
            if !p.archived {
                return false;
            }
        }
    }
    found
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
                if tasks.iter().find(|t| t.id == *tid).is_some_and(|t| light_task_all_panes_archived(state, t)) {
                    continue;
                }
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

/// Finds the mergeable local worktree pane for a Ready task (if any).
pub fn ready_merge_pane(state: &AppState, task: &HomeTask) -> Option<String> {
    task.panes.iter().find_map(|pid| {
        let p = state.pane(pid)?;
        let wt = p.worktree.as_ref()?;
        (!p.archived && p.remote.is_none() && !task.merged.contains(&wt.path)).then(|| p.id.clone())
    })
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
    /// WinferCode pane or task id waiting to focus its composer once rendered in Focused Thread View.
    pub pending_code_focus: Option<String>,
    /// Last non-overview view (`Home` or `Workspace`) so `ViewTarget::Toggle` returns cleanly.
    pub prev_non_overview: Option<View>,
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
            .filter_map(|pid| s.pane(pid).and_then(|p| p.worktree.as_ref()).map(|w| w.path.clone()))
            .collect();
        if paths.is_empty() {
            paths.extend(task.worktrees.iter().cloned());
        }
        aggregate_diff_stats_with(paths.iter().map(String::as_str), |p| self.thread_ui.diff_stats.get(p).map(|(st, _)| st))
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

    /// Drills into a sub-thread inside an Overview tile without leaving Overview.
    pub(super) fn drill_overview_sub_thread(&mut self, task_id: &str, pane_id: &str, cx: &mut Context<Self>) {
        self.thread_ui.tile_drill.insert(task_id.to_string(), pane_id.to_string());
        let tile_id = thread_tile_id(task_id);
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
    fn overview_main_pane_id_readonly(&self, task: &HomeTask, cx: &App) -> Option<String> {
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
    fn overview_tile_active_code_view(&self, task_id: &str, cx: &App) -> Option<Entity<CodeView>> {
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
                    let dual = self
                        .state
                        .read(cx)
                        .overview
                        .layout
                        .as_ref()
                        .is_some_and(|l| leaves(l).iter().any(|id| id == &pid));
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

    /// Stage header rendered above the Overview tile grid, with a direct back button and layout controls.
    pub(super) fn render_overview_header(&self, c: &Colors, cx: &mut Context<Self>) -> Div {
        let c = *c;
        let back_label = match &self.thread_ui.prev_non_overview {
            Some(View::Workspace) => "← Back",
            _ => "← Home",
        };
        let ghost = |id: &'static str| {
            div()
                .id(id)
                .flex()
                .items_center()
                .gap_1()
                .h(px(24.0))
                .px_2()
                .rounded_md()
                .text_size(px(11.5))
                .text_color(c.muted)
                .cursor_pointer()
                .hover(move |d| d.bg(c.hover).text_color(c.fg))
        };
        let title = div()
            .flex()
            .items_center()
            .gap_1p5()
            .px_1()
            .flex_shrink_0()
            .text_size(px(13.0))
            .text_color(c.fg)
            .font_weight(FontWeight::SEMIBOLD)
            .child(Icon::new(IconName::Layers).size(px(13.0)).text_color(c.muted))
            .child("Overview");
        div()
            .h(px(40.0))
            .mb_2()
            .flex_shrink_0()
            .flex()
            .items_center()
            .gap_2()
            .px_2()
            .rounded_xl()
            .border_1()
            .border_color(c.edge)
            .bg(c.panel)
            .child(
                ghost("ov-back")
                    .border_1()
                    .border_color(c.edge)
                    .bg(c.app)
                    .font_weight(FontWeight::MEDIUM)
                    .tooltip(|window, cx| Tooltip::new("Exit Overview (⇧⌘O, ⌘[, or Esc)").build(window, cx))
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.execute(Command::View(ViewTarget::Toggle), window, cx);
                    }))
                    .child(back_label),
            )
            .child(title)
            .child(div().flex_1())
            .child(
                div()
                    .text_size(px(11.0))
                    .text_color(c.subtle)
                    .child("All threads & shells · sub-threads folded inline"),
            )
            .child(
                ghost("ov-equalize")
                    .tooltip(|window, cx| Tooltip::new("Equalize tile sizes (⌘⌃=)").build(window, cx))
                    .on_click(cx.listener(|this, _, window, cx| this.execute(Command::LayoutEqualize, window, cx)))
                    .child(Icon::new(IconName::LayoutGrid).size(px(12.0))),
            )
            .child(
                ghost("ov-preset")
                    .tooltip(|window, cx| Tooltip::new("Cycle layout preset (⌘⌃L)").build(window, cx))
                    .on_click(cx.listener(|this, _, window, cx| this.execute(Command::LayoutPreset(None), window, cx)))
                    .child(Icon::new(IconName::Columns2).size(px(12.0))),
            )
    }

    /// Renders a single Overview tile for a thread (`"thread:<task_id>"`) with the real live
    /// WinferCode (`CodeView`) or terminal (`TerminalView`) surface, a slim Ready/Merge bar when
    /// mergeable, and a compact collapsible sub-threads strip with in-tile drill-in.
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
                .filter(|p| p.remote.is_none() && p.worktree.is_some())
                .map(|p| p.id.clone())
        } else {
            active_pane
                .as_ref()
                .filter(|p| p.remote.is_none() && p.worktree.is_some())
                .map(|p| p.id.clone())
                .or_else(|| {
                    let s = self.state.read(cx);
                    task.panes.iter().find_map(|pid| {
                        let p = s.pane(pid)?;
                        (!p.archived && p.remote.is_none() && p.worktree.is_some()).then(|| p.id.clone())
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

        // ---- Optional top strips (drill breadcrumb, Ready/Merge bar, collapsible sub-threads strip) ----
        let drill_bar = drilled_sub.as_ref().map(|sub| self.render_tile_drill_bar(task_id, sub, c, cx));
        let merge_bar = if drilled_sub.is_none() && item.bucket == LifecycleBucket::Ready {
            ready_merge_pane(self.state.read(cx), &task).map(|merge_pid| {
                let branch_text = item.branch.clone().unwrap_or_else(|| "ready".to_string());
                self.render_tile_merge_bar(task_id, &branch_text, merge_pid, c, mono.clone(), cx)
            })
        } else {
            None
        };
        let sub_strip = (drilled_sub.is_none() && !subs.is_empty())
            .then(|| self.render_tile_sub_threads_strip(&task, &subs, &item.summary.elapsed, c, mono.clone(), cx));

        // ---- Live body (real CodeView / TerminalView / Resume or Remote state) ----
        let (sky, live_body) = self.render_tile_live_body(tile_id, &task, &surface, drilled_sub.as_ref(), pane_tile_ids, c, window, cx);

        let body_wrap = div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .rounded_b(px(15.0))
            .overflow_hidden()
            .capture_any_mouse_down(cx.listener(move |this, e: &MouseDownEvent, _, cx| {
                if e.button == MouseButton::Left
                    && this.state.read(cx).focused_pane_id.as_deref() != Some(body_tile_id.as_str())
                {
                    this.update_state(cx, |s| s.focus_pane(&body_tile_id));
                }
            }))
            .children(drill_bar)
            .children(merge_bar)
            .children(sub_strip)
            .child(live_body);

        let border_color = if needs_you {
            Hsla { a: 0.72, ..c.warning }
        } else if focused {
            Hsla { a: 0.75, ..c.accent }
        } else {
            c.edge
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
                .rounded_2xl()
                .bg(c.panel)
                .when(dragged, |d| d.opacity(0.4))
                .on_mouse_down(MouseButton::Left, cx.listener(move |this, _, _, cx| {
                    if this.state.read(cx).focused_pane_id.as_deref() != Some(click_tile_id.as_str()) {
                        this.update_state(cx, |s| s.focus_pane(&click_tile_id));
                    }
                }))
                .children(sky)
                .child(header)
                .child(body_wrap)
                // Paint the rounded border on top so inner scrolling regions never square off corners.
                .child(div().absolute().top_0().left_0().size_full().rounded_2xl().border_1().border_color(border_color))
                .into_any_element(),
        )
    }

    /// Slim branch + Merge bar shown below the header on Ready threads while preserving the real composer.
    fn render_tile_merge_bar(
        &self,
        task_id: &str,
        branch_text: &str,
        merge_pid: String,
        c: Colors,
        mono: SharedString,
        cx: &mut Context<Self>,
    ) -> Div {
        div()
            .h(px(30.0))
            .flex_shrink_0()
            .mx_2()
            .mt_1p5()
            .px_2p5()
            .rounded_lg()
            .flex()
            .items_center()
            .justify_between()
            .gap_2()
            .border_1()
            .border_color(Hsla { a: 0.35, ..c.success })
            .bg(Hsla { a: 0.08, ..c.success })
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1p5()
                    .min_w_0()
                    .child(Icon::new(IconName::GitBranch).size(px(11.0)).flex_shrink_0().text_color(c.success))
                    .child(div().min_w_0().truncate().font_family(mono).text_size(px(11.0)).text_color(c.muted).child(branch_text.to_string())),
            )
            .child(
                div()
                    .id(SharedString::from(format!("ov-tile-merge-{task_id}")))
                    .h(px(21.0))
                    .px_2()
                    .flex()
                    .items_center()
                    .flex_shrink_0()
                    .rounded_md()
                    .border_1()
                    .border_color(Hsla { a: 0.45, ..c.success })
                    .bg(Hsla { a: 0.15, ..c.success })
                    .text_size(px(11.0))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(c.success)
                    .cursor_pointer()
                    .hover(move |d| d.bg(Hsla { a: 0.25, ..c.success }))
                    .tooltip(|window, cx| Tooltip::new("Review and merge worktree branch").build(window, cx))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        this.execute(Command::MergeWorktree(PaneRef::Id(merge_pid.clone())), window, cx);
                    }))
                    .child("Merge"),
            )
    }

    /// Calm "T3 Code" style collapsible sub-threads strip compactly scaled for Overview tiles,
    /// aligned to the chat column width with borderless header + overlapping dark discs + indented rows.
    fn render_tile_sub_threads_strip(
        &self,
        task: &HomeTask,
        subs: &[SubThread],
        elapsed: &str,
        c: Colors,
        mono: SharedString,
        cx: &mut Context<Self>,
    ) -> Div {
        let asks_count = subs.iter().filter(|s| s.asks || s.status == AgentStatus::NeedsInput).count();
        let has_asks = asks_count > 0;
        let working_count = subs.iter().filter(|s| !s.asks && s.status == AgentStatus::Working).count();
        let failed_count = subs.iter().filter(|s| !s.asks && s.status == AgentStatus::Error).count();
        let done_count = subs.iter().filter(|s| !s.asks && s.status == AgentStatus::Done).count();
        let expanded = tile_expanded_state(&self.thread_ui.tile_expanded, &task.id, has_asks);
        let (state_text, state_tone) = sub_threads_state_line(working_count, asks_count, failed_count, done_count, subs.len());
        let state_color = sub_state_color(state_tone, c);
        let families: Vec<Option<Family>> = subs.iter().map(|s| s.model.badge.as_ref().map(|b| b.family)).collect();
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
                    .child(render_model_stack(&families, 18.0, c.panel, c))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(0.5))
                            .min_w_0()
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(12.0))
                                    .line_height(px(15.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(c.fg)
                                    .child(format!("{} sub-thread{}", subs.len(), if subs.len() == 1 { "" } else { "s" })),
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
            let total = subs.len();
            for (i, s) in subs.iter().enumerate() {
                let is_last = i + 1 == total;
                let action = self.sub_thread_ask_action(&s.pane_id, cx);
                let asks = s.asks || action.is_some();
                let dot = sub_dot_color(s.status, asks, c);
                let fam = s.model.badge.as_ref().map(|b| b.family).unwrap_or(Family::Other);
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
                                .child(super::model_badge::calm_disc(c, fam, c.panel, 14.0))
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

    /// Compact `"← Back to Main"` breadcrumb bar shown at the top of a tile when drilled into a sub-thread.
    fn render_tile_drill_bar(&self, task_id: &str, sub: &SubThread, c: Colors, cx: &mut Context<Self>) -> Div {
        let model_name = sub
            .model
            .badge
            .as_ref()
            .map(|b| b.name.clone())
            .unwrap_or_else(|| self.state.read(cx).provider_name(&sub.provider));
        let asks = sub.asks || sub.status == AgentStatus::NeedsInput;
        let dot = sub_dot_color(sub.status, asks, c);
        let back_tid = task_id.to_string();

        div()
            .h(px(30.0))
            .flex_shrink_0()
            .mx_2()
            .mt_1p5()
            .px_2()
            .rounded_lg()
            .flex()
            .items_center()
            .justify_between()
            .gap_2()
            .bg(Hsla { a: 0.75, ..c.raised })
            .border_1()
            .border_color(c.edge)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1p5()
                    .min_w_0()
                    .child(
                        div()
                            .id(SharedString::from(format!("ov-tile-back-{task_id}")))
                            .h(px(21.0))
                            .px_1p5()
                            .flex()
                            .items_center()
                            .flex_shrink_0()
                            .rounded_md()
                            .border_1()
                            .border_color(c.edge)
                            .bg(c.app)
                            .text_size(px(11.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(c.muted)
                            .cursor_pointer()
                            .hover(move |d| d.bg(c.hover).text_color(c.fg))
                            .tooltip(|window, cx| Tooltip::new("Back to Main (⌘[ or Esc)").build(window, cx))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.exit_overview_sub_thread(&back_tid, cx);
                            }))
                            .child("← Back to Main"),
                    )
                    .child(div().flex_shrink_0().text_size(px(11.0)).text_color(c.subtle).child("/"))
                    .child(div().size(px(6.0)).flex_shrink_0().rounded_full().bg(dot))
                    .child(div().min_w_0().truncate().text_size(px(11.5)).font_weight(FontWeight::MEDIUM).text_color(c.fg).child(sub.name.clone())),
            )
            .child(div().flex_shrink_0().text_size(px(10.5)).text_color(c.subtle).child(model_name))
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
    ) -> (Option<AnyElement>, AnyElement) {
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
                .text_size(px(12.0))
                .text_color(c.muted)
                .child(div().text_center().child(text))
        };

        let sky_for = |view: &Entity<CodeView>, cx: &App| {
            div()
                .absolute()
                .inset_0()
                .rounded_2xl()
                .overflow_hidden()
                .child(view.read(cx).sky_view())
                .into_any_element()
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
                    let sky = sky_for(&view, cx);
                    return (Some(sky), div().flex_1().min_h_0().overflow_hidden().child(view).into_any_element());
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
                        .text_size(px(12.0))
                        .text_color(c.muted)
                        .child(spinner(c.accent, 14.0, SharedString::from(format!("ov-fork-sp-{}", task.id))))
                        .child(div().text_center().child("Loading orchestrator…"))
                        .into_any_element();
                    return (None, loading);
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
                            .text_size(px(12.0))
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
                (None, card)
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
                    let sky = sky_for(&view, cx);
                    return (Some(sky), div().flex_1().min_h_0().overflow_hidden().child(view).into_any_element());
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
                    return (None, card);
                }
                let term = self.terminal(pid, cx);
                term.update(cx, |t, _| t.host_tile_id = Some(tile_id.to_string()));
                (
                    None,
                    div()
                        .flex_1()
                        .min_h_0()
                        .overflow_hidden()
                        .pt_1p5()
                        .pb_1p5()
                        .pl_2p5()
                        .pr_1()
                        .child(term)
                        .into_any_element(),
                )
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
                    .text_size(px(12.0))
                    .text_color(c.muted)
                    .child(spinner(c.accent, 14.0, SharedString::from(format!("ov-rem-sp-{}", task.id))))
                    .child(div().text_center().child(format!("Starting {}'s orchestrator on {machine}…", task.title())))
                    .into_any_element();
                (None, card)
            }
            OverviewTileSurface::UnreachableRemote => (
                None,
                note(format!("{}'s orchestrator isn't reachable: its machine is offline or the pane closed there.", task.title())).into_any_element(),
            ),
            OverviewTileSurface::NoAgent => (
                None,
                note(format!("No agent of {} is open anymore.", task.title())).into_any_element(),
            ),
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
                            .when(primary, |d| d.bg(c.warning).text_color(crate::theme::hex("#151008")).hover(|d| d.opacity(0.9)))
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
                        .text_color(crate::theme::hex("#151008"))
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
        s.hydrate(serde_json::json!({ "workspaces": [], "ui": null }));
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
        s.pane_mut(&rpane).unwrap().remote = Some(RemoteRef { peer: "peer-1".into(), pane: "rp-1".into(), machine: "win".into() });
        let rshell = s.add_pane("shell", AddPane { workspace_id: Some(rws), ..Default::default() });
        s.pane_mut(&rshell).unwrap().remote = Some(RemoteRef { peer: "peer-1".into(), pane: "rp-sh".into(), machine: "win".into() });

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
    fn ready_merge_pane_skips_merged_worktrees_and_tile_defaults_expand_on_asks() {
        let (mut s, ws) = make_state();
        let p1 = s.add_pane("winfer", AddPane {
            workspace_id: Some(ws.clone()),
            headless: true,
            existing_worktree: Some(WorktreeInfo { repo: "/r".into(), path: "/wt/1".into(), branch: "feat/a".into(), base: "main".into() }),
            ..Default::default()
        });
        let p2 = s.add_pane("winfer", AddPane {
            workspace_id: Some(ws.clone()),
            headless: true,
            existing_worktree: Some(WorktreeInfo { repo: "/r".into(), path: "/wt/2".into(), branch: "feat/b".into(), base: "main".into() }),
            ..Default::default()
        });
        let mut t = task("t1", 1, Some(&ws), TaskMode::Fork, Stage::Ready, vec![p1.clone(), p2.clone()]);
        assert_eq!(ready_merge_pane(&s, &t), Some(p1.clone()));
        t.merged.push("/wt/1".into());
        assert_eq!(ready_merge_pane(&s, &t), Some(p2));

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
        s.hydrate(serde_json::json!({ "workspaces": [], "ui": null }));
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
}
