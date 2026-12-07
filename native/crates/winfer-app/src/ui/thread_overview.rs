//! Multi-tile Thread Overview: every active thread (1 tile per thread, never N sub-agent panes)
//! plus every manual shell / standalone agent / explicitly popped-out pane, reusing the existing
//! overview `LayoutNode` tree so resize, zoom, presets, drag, keyboard focus, and pane numbering
//! shortcuts keep working seamlessly.

use super::commands::{Command, PaneRef};
use super::home::{HomeTask, TaskMode};
use super::home_nav::{self, Who};
use super::home_view::{home_mark, machine_chip};
use super::model_badge::Family;
use super::review::DiffStats;
use super::sidebar::monogram_tile;
use super::thread_view::{
    SubThreadActionKind, compact_option_label, render_model_stack, sub_dot_color, visible_sub_threads,
};
use super::threads::{LifecycleBucket, SubThread, ThreadId, ThreadItem, ThreadList, ThreadStatus, sub_thread_summary};
use super::*;
use crate::code::protocol::Cmd;
use crate::model::{AgentStatus, AppState, THREAD_TILE_PREFIX, View, WorktreeInfo, is_thread_tile_id};
use crate::ui::code_view::spinner;
use crate::voice::task_pane;
use gpui_kit::component::input::{Input, InputEvent, InputState};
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

/// Picks a concise preview line for a thread tile's Main chat area.
pub fn tile_main_preview(reply: Option<&str>, summary: &str, goal: &str) -> String {
    if let Some(r) = reply.map(str::trim).filter(|s| !s.is_empty()) {
        return r.to_string();
    }
    let s = home_nav::one_line(summary);
    if !s.is_empty() {
        return s;
    }
    home_nav::one_line(goal)
}

/// Whether a thread tile's inline sub-threads pill is currently expanded.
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
    /// Per-thread sub-threads pill expand/collapse override in Overview.
    pub tile_expanded: HashMap<String, bool>,
    /// Per-thread in-tile drilled sub-thread pane id in Overview (`task_id -> pane_id`).
    pub tile_drill: HashMap<String, String>,
    /// Quick message input per Overview thread tile (`task_id -> (input, subscription, last_placeholder)`).
    tile_inputs: HashMap<String, (Entity<InputState>, Subscription, String)>,
    /// Terminal sub-thread pane id waiting to receive keyboard focus on drill-in.
    pub pending_terminal_focus: Option<String>,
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
        // Clean up tile UI state for tasks no longer active.
        let active_tasks: HashSet<&str> = ids.iter().filter_map(|id| parse_thread_tile_id(id)).collect();
        self.thread_ui.tile_drill.retain(|tid, _| active_tasks.contains(tid.as_str()));
        self.thread_ui.tile_inputs.retain(|tid, _| active_tasks.contains(tid.as_str()));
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

    /// Ensures a quick message input exists for an Overview thread tile and updates its placeholder
    /// only when it actually changed (avoiding redundant per-frame `InputState` notifications).
    fn tile_input(&mut self, task_id: &str, placeholder: &str, window: &mut Window, cx: &mut Context<Self>) -> Entity<InputState> {
        if let Some((input, _, last_ph)) = self.thread_ui.tile_inputs.get_mut(task_id) {
            let input = input.clone();
            if last_ph != placeholder {
                *last_ph = placeholder.to_string();
                input.update(cx, |s, cx| s.set_placeholder(placeholder.to_string(), window, cx));
            }
            return input;
        }
        let ph = placeholder.to_string();
        let input = cx.new(|cx| InputState::new(window, cx).placeholder(ph.clone()));
        let tid = task_id.to_string();
        let sub = cx.subscribe_in(&input, window, move |this, state, ev: &InputEvent, window, cx| {
            if matches!(ev, InputEvent::PressEnter { .. }) {
                let text = state.read(cx).value().trim().to_string();
                if !text.is_empty() {
                    state.update(cx, |s, cx| s.set_value("", window, cx));
                    this.send_tile_message(&tid, &text, cx);
                }
            }
        });
        self.thread_ui.tile_inputs.insert(task_id.to_string(), (input.clone(), sub, ph));
        input
    }

    /// Sends a quick message from an Overview thread tile's footer to Main (or to the in-tile drilled sub-thread).
    pub(super) fn send_tile_message(&mut self, task_id: &str, text: &str, cx: &mut Context<Self>) {
        let text = text.trim();
        if text.is_empty() {
            return;
        }
        if let Some(pid) = self.thread_ui.tile_drill.get(task_id).cloned() {
            if let Err(e) = self.send_text(&pid, text, true, cx) {
                self.toast(e, cx);
            }
            cx.notify();
            return;
        }
        let Some(t) = self.task(task_id).cloned() else { return };
        match t.mode {
            TaskMode::Fork => {
                if self.home_model(&task_pane(&t.id)).is_none()
                    && let Err(e) = self.open_fork(&t.id, cx)
                {
                    self.toast(e, cx);
                    return;
                }
                if let Some(m) = self.home_model(&task_pane(&t.id)) {
                    let msg = text.to_string();
                    m.update(cx, |m, cx| m.send(Cmd::Send { text: msg, images: Vec::new(), files: Vec::new(), skill: None, steer: false }, cx));
                    cx.notify();
                }
            }
            TaskMode::Light | TaskMode::Remote => {
                let who = self.home_who(&t, cx);
                if let Who::Pane(pid) = who {
                    if let Err(e) = self.send_text(&pid, text, true, cx) {
                        self.toast(e, cx);
                    }
                    cx.notify();
                } else {
                    self.toast(format!("{} has no active agent to message.", t.title()), cx);
                }
            }
        }
    }

    /// Stage header rendered above the Overview tile grid (matches Home header's `Chat | Overview` switch).
    pub(super) fn render_overview_header(&self, live_count: usize, c: &Colors, cx: &mut Context<Self>) -> Div {
        let c = *c;
        let title = div()
            .flex()
            .items_center()
            .gap_2()
            .px_1p5()
            .flex_shrink_0()
            .text_size(px(13.0))
            .text_color(c.fg)
            .font_weight(FontWeight::SEMIBOLD)
            .child(home_mark(c))
            .child("Home");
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
            .child(title)
            .child(self.render_home_mode_switch(live_count, c, cx))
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

    /// Renders a single Overview tile for a thread (`"thread:<task_id>"`).
    #[allow(clippy::too_many_arguments)]
    pub(super) fn render_thread_tile(
        &mut self,
        tile_id: &str,
        task_id: &str,
        threads: &ThreadList,
        index: usize,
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

        let main_pane_id = match task.mode {
            TaskMode::Fork => None,
            TaskMode::Light => {
                let s = self.state.read(cx);
                task.panes.iter().find(|p| s.pane(p).is_some()).cloned()
            }
            TaskMode::Remote => {
                let s = self.state.read(cx);
                task.machine.as_ref().zip(task.remote_pane.as_ref()).and_then(|(peer, rp)| {
                    s.all_panes()
                        .find(|p| p.remote.as_ref().is_some_and(|r| r.peer == *peer && r.pane == *rp))
                        .map(|p| p.id.clone())
                })
            }
        };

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

        let diff_stat = self.cached_thread_diff(&task, cx).filter(|d| d.adds > 0 || d.dels > 0);
        let badge: AnyElement = if item.is_no_project() {
            div()
                .size(px(16.0))
                .flex_shrink_0()
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(4.0))
                .bg(c.hover)
                .child(Icon::new(IconName::Sparkles).size(px(10.0)).text_color(c.subtle))
                .into_any_element()
        } else {
            monogram_tile(&item.workspace).size(px(16.0)).rounded(px(4.0)).text_size(px(8.5)).into_any_element()
        };

        let drag_id = tile_id.to_string();
        let focus_tid = task_id.to_string();
        let zoom_tid = tile_id.to_string();
        let click_tile_id = tile_id.to_string();

        // ---- Header ----
        let header = div()
            .id(SharedString::from(format!("ov-tile-hdr-{task_id}")))
            .h(px(36.0))
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_between()
            .gap_2()
            .px_2p5()
            .bg(c.raised)
            .border_b_1()
            .border_color(c.edge)
            .cursor(if dragged { CursorStyle::ClosedHand } else { CursorStyle::OpenHand })
            .on_mouse_down(MouseButton::Left, cx.listener(move |this, e: &MouseDownEvent, _, cx| {
                this.update_state(cx, |s| s.focus_pane(&drag_id));
                this.drag = Some(Drag::Pane { id: drag_id.clone(), start: e.position, at: e.position, active: false });
                cx.notify();
            }))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1p5()
                    .min_w_0()
                    .child(badge)
                    .child(div().min_w_0().truncate().text_size(px(12.5)).font_weight(FontWeight::SEMIBOLD).text_color(c.fg).child(item.title.clone()))
                    .children(item.remote_machine.as_deref().map(|m| machine_chip(m, c))),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1p5()
                    .flex_shrink_0()
                    .when_some(diff_stat, |d, stats| {
                        d.child(
                            div()
                                .flex()
                                .items_center()
                                .gap_1()
                                .font_family(mono.clone())
                                .text_size(px(10.5))
                                .child(div().text_color(c.success).child(format!("+{}", stats.adds)))
                                .child(div().text_color(c.danger).child(format!("-{}", stats.dels))),
                        )
                    })
                    .child(
                        div()
                            .id(SharedString::from(format!("ov-tile-zoom-{task_id}")))
                            .size(px(22.0))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded_md()
                            .text_color(c.subtle)
                            .cursor_pointer()
                            .hover(move |d| d.bg(c.hover).text_color(c.fg))
                            .tooltip(move |window, cx| Tooltip::new(if zoomed { "Restore tile" } else { "Zoom tile (⌘↩)" }).build(window, cx))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(cx.listener(move |this, _, window, cx| {
                                cx.stop_propagation();
                                this.execute(Command::Zoom(PaneRef::Id(zoom_tid.clone())), window, cx);
                            }))
                            .child(Icon::new(if zoomed { IconName::Minimize2 } else { IconName::Maximize2 }).size(px(11.5))),
                    )
                    .child(
                        div()
                            .id(SharedString::from(format!("ov-tile-focus-{task_id}")))
                            .h(px(22.0))
                            .px_1p5()
                            .flex()
                            .items_center()
                            .rounded_md()
                            .text_size(px(11.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(c.muted)
                            .cursor_pointer()
                            .hover(move |d| d.bg(c.hover).text_color(c.fg))
                            .tooltip(move |window, cx| Tooltip::new(format!("Focus thread (tile {index})")).build(window, cx))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.focus_thread_from_overview(&focus_tid, cx);
                            }))
                            .child("Focus ↗"),
                    ),
            );

        // ---- Body ----
        let body = if let Some(sub) = &drilled_sub {
            self.render_tile_sub_drill(task_id, sub, c, mono.clone(), cx)
        } else {
            self.render_tile_main_body(&task, &item, main_pane_id.as_deref(), &subs, c, mono.clone(), cx)
        };

        // ---- Footer ----
        let merge_pane = (item.bucket == LifecycleBucket::Ready && drilled_sub.is_none())
            .then(|| ready_merge_pane(self.state.read(cx), &task))
            .flatten();
        let footer = if let Some(merge_pid) = merge_pane {
            let branch_text = item.branch.clone().unwrap_or_else(|| "ready".to_string());
            div()
                .h(px(36.0))
                .flex_shrink_0()
                .px_2p5()
                .flex()
                .items_center()
                .justify_between()
                .gap_2()
                .border_t_1()
                .border_color(c.edge)
                .bg(Hsla { a: 0.5, ..c.raised })
                .child(div().min_w_0().truncate().font_family(mono.clone()).text_size(px(11.0)).text_color(c.subtle).child(branch_text))
                .child(
                    div()
                        .id(SharedString::from(format!("ov-tile-merge-{task_id}")))
                        .h(px(24.0))
                        .px_2p5()
                        .flex()
                        .items_center()
                        .rounded_md()
                        .border_1()
                        .border_color(Hsla { a: 0.45, ..c.success })
                        .bg(Hsla { a: 0.15, ..c.success })
                        .text_size(px(11.5))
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
        } else {
            let placeholder = match &drilled_sub {
                Some(sub) => format!("Message {}…", sub.name),
                None => "Message Main…".to_string(),
            };
            let input_state = self.tile_input(task_id, &placeholder, window, cx);
            div()
                .h(px(38.0))
                .flex_shrink_0()
                .px_2()
                .flex()
                .items_center()
                .gap_1p5()
                .border_t_1()
                .border_color(c.edge)
                .bg(Hsla { a: 0.4, ..c.raised })
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .h(px(26.0))
                        .px_2()
                        .flex()
                        .items_center()
                        .rounded_md()
                        .bg(c.app)
                        .border_1()
                        .border_color(c.edge)
                        .child(Input::new(&input_state).appearance(false).text_size(px(11.5))),
                )
        };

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
                .child(header)
                .child(body)
                .child(footer)
                // Paint the rounded border on top so inner scrolling regions never square off corners.
                .child(div().absolute().top_0().left_0().size_full().rounded_2xl().border_1().border_color(border_color))
                .into_any_element(),
        )
    }

    fn render_tile_main_body(
        &self,
        task: &HomeTask,
        item: &ThreadItem,
        main_pane_id: Option<&str>,
        subs: &[SubThread],
        c: Colors,
        mono: SharedString,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let latest = match task.mode {
            TaskMode::Fork => self
                .home_model(&task_pane(&task.id))
                .and_then(|m| home_nav::latest_reply(&m.read(cx).state.items)),
            TaskMode::Light | TaskMode::Remote => main_pane_id
                .and_then(|pid| self.code_models.get(pid))
                .and_then(|m| home_nav::latest_reply(&m.read(cx).state.items)),
        };
        let preview = tile_main_preview(latest.as_deref(), &task.summary, &task.goal);
        let step = (task.mode == TaskMode::Fork).then(|| self.fork_step(&task.id, cx)).flatten();

        let status_color = match item.status {
            ThreadStatus::NeedsYou => c.warning,
            ThreadStatus::Working => c.accent,
            ThreadStatus::Ready => c.success,
            ThreadStatus::Failed => c.danger,
            ThreadStatus::Idle => c.subtle,
        };
        let status_lead: AnyElement = if item.status == ThreadStatus::Working {
            spinner(c.accent, 11.0, SharedString::from(format!("ov-sp-{}", task.id))).into_any_element()
        } else {
            div().size(px(6.0)).flex_shrink_0().rounded_full().bg(status_color).into_any_element()
        };
        let status_row = div()
            .flex()
            .items_center()
            .justify_between()
            .gap_2()
            .text_size(px(11.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1p5()
                    .min_w_0()
                    .child(status_lead)
                    .child(div().flex_shrink_0().font_weight(FontWeight::MEDIUM).text_color(status_color).child(item.status.label()))
                    .children(step.map(|s| div().min_w_0().truncate().text_color(c.subtle).child(format!("· {s}")))),
            )
            .child(div().flex_shrink_0().text_color(c.subtle).child(item.summary.elapsed.clone()));

        let mut body = div()
            .id(SharedString::from(format!("ov-tile-body-{}", task.id)))
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .p_2p5()
            .flex()
            .flex_col()
            .gap_2()
            .child(status_row)
            .child(div().text_size(px(12.0)).text_color(c.fg).whitespace_normal().child(preview));

        // If a single-agent thread (0 sub-threads) is asking right now, offer inline actions directly.
        if subs.is_empty()
            && let Some(mpid) = main_pane_id
            && let Some(action) = self.sub_thread_ask_action(mpid, cx)
        {
            body = body.child(self.render_tile_inline_actions(&task.id, mpid, &action, false, c, cx));
        }

        // Inline collapsible sub-threads pill when the thread has sub-threads.
        if !subs.is_empty() {
            let has_asks = subs.iter().any(|s| s.asks || s.status == AgentStatus::NeedsInput);
            let working = subs.iter().filter(|s| !s.asks && s.status == AgentStatus::Working).count();
            let expanded = tile_expanded_state(&self.thread_ui.tile_expanded, &task.id, has_asks);
            let sum = sub_thread_summary(subs);
            let sum_color = if has_asks { c.warning } else if working > 0 { c.accent } else { c.success };
            let families: Vec<Option<Family>> = subs.iter().map(|s| s.model.badge.as_ref().map(|b| b.family)).collect();
            let toggle_tid = task.id.clone();

            let pill_head = div()
                .id(SharedString::from(format!("ov-sub-pill-{}", task.id)))
                .px_2p5()
                .py_1p5()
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
                        .gap_1p5()
                        .min_w_0()
                        .child(render_model_stack(&families, 14.0, c.app, c))
                        .child(div().flex_shrink_0().text_size(px(11.5)).font_weight(FontWeight::SEMIBOLD).text_color(c.fg).child(format!("{} sub-thread{}", subs.len(), if subs.len() == 1 { "" } else { "s" })))
                        .when(!sum.is_empty(), |d| d.child(div().min_w_0().truncate().text_size(px(11.0)).text_color(sum_color).child(sum))),
                )
                .child(Icon::new(if expanded { IconName::ChevronDown } else { IconName::ChevronRight }).size(px(12.0)).text_color(c.subtle));

            let mut pill = div()
                .w_full()
                .flex()
                .flex_col()
                .rounded_lg()
                .border_1()
                .border_color(if has_asks { Hsla { a: 0.4, ..c.warning } } else { c.edge })
                .bg(c.app)
                .overflow_hidden()
                .child(pill_head);

            if expanded {
                let mut rows = div().w_full().flex().flex_col().border_t_1().border_color(c.edge);
                let total = subs.len();
                for (i, s) in subs.iter().enumerate() {
                    let is_last = i + 1 == total;
                    let action = self.sub_thread_ask_action(&s.pane_id, cx);
                    let asks = s.asks || action.is_some();
                    let dot = sub_dot_color(s.status, asks, c);
                    let model_short = s
                        .model
                        .badge
                        .as_ref()
                        .map(|b| b.name.clone())
                        .unwrap_or_else(|| self.state.read(cx).provider_name(&s.provider));
                    let (drill_tid, drill_pid) = (task.id.clone(), s.pane_id.clone());

                    let right: AnyElement = if let Some(act) = &action {
                        self.render_tile_inline_actions(&task.id, &s.pane_id, act, true, c, cx).into_any_element()
                    } else {
                        let diff = self.cached_pane_diff(&s.pane_id, cx).filter(|d| d.adds > 0 || d.dels > 0);
                        div()
                            .flex()
                            .items_center()
                            .gap_1p5()
                            .flex_shrink_0()
                            .when_some(diff, |d, st| {
                                d.child(
                                    div()
                                        .flex()
                                        .gap_0p5()
                                        .font_family(mono.clone())
                                        .text_size(px(10.0))
                                        .child(div().text_color(c.success).child(format!("+{}", st.adds)))
                                        .child(div().text_color(c.danger).child(format!("-{}", st.dels))),
                                )
                            })
                            .child(div().text_size(px(10.5)).text_color(c.subtle).child(model_short))
                            .into_any_element()
                    };

                    rows = rows.child(
                        div()
                            .id(SharedString::from(format!("ov-sub-{}-{i}", task.id)))
                            .px_2p5()
                            .py_1p5()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .when(!is_last, |d| d.border_b_1().border_color(Hsla { a: 0.45, ..c.edge }))
                            .cursor_pointer()
                            .hover(move |d| d.bg(c.hover))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.thread_ui.tile_drill.insert(drill_tid.clone(), drill_pid.clone());
                                cx.notify();
                            }))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .items_center()
                                    .gap_1p5()
                                    .child(div().size(px(6.0)).flex_shrink_0().rounded_full().bg(dot))
                                    .child(div().min_w_0().truncate().text_size(px(11.5)).text_color(c.fg).child(s.name.clone())),
                            )
                            .child(right),
                    );
                }
                pill = pill.child(rows);
            }
            body = body.child(pill);
        }

        body
    }

    /// Renders the in-tile drill-in view for one sub-thread inside an Overview tile, with `"← Main"`.
    fn render_tile_sub_drill(
        &self,
        task_id: &str,
        sub: &SubThread,
        c: Colors,
        mono: SharedString,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let model_name = sub
            .model
            .badge
            .as_ref()
            .map(|b| b.name.clone())
            .unwrap_or_else(|| self.state.read(cx).provider_name(&sub.provider));
        let action = self.sub_thread_ask_action(&sub.pane_id, cx);
        let asks = sub.asks || action.is_some();
        let dot = sub_dot_color(sub.status, asks, c);
        let back_tid = task_id.to_string();

        let bar = div()
            .flex()
            .items_center()
            .justify_between()
            .gap_2()
            .px_2()
            .py_1()
            .rounded_lg()
            .bg(c.app)
            .border_1()
            .border_color(c.edge)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1p5()
                    .min_w_0()
                    .child(div().size(px(6.0)).flex_shrink_0().rounded_full().bg(dot))
                    .child(div().min_w_0().truncate().text_size(px(11.5)).font_weight(FontWeight::MEDIUM).text_color(c.fg).child(format!("{} · {model_name}", sub.name))),
            )
            .child(
                div()
                    .id(SharedString::from(format!("ov-tile-back-{task_id}")))
                    .h(px(20.0))
                    .px_1p5()
                    .flex()
                    .items_center()
                    .rounded_md()
                    .border_1()
                    .border_color(c.edge)
                    .bg(c.raised)
                    .text_size(px(10.5))
                    .text_color(c.muted)
                    .cursor_pointer()
                    .hover(move |d| d.bg(c.hover).text_color(c.fg))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.thread_ui.tile_drill.remove(&back_tid);
                        cx.notify();
                    }))
                    .child("← Main"),
            );

        // Live preview: chat reply / ask text for WinferCode, or terminal tail lines for CLI sub-agents.
        let (content, is_term) = if let Some(model) = self.code_models.get(&sub.pane_id) {
            let st = &model.read(cx).state;
            let text = st
                .approvals
                .first()
                .map(home_nav::ask_text)
                .or_else(|| home_nav::latest_reply(&st.items))
                .unwrap_or_else(|| sub.detail.clone());
            (text, false)
        } else if let Some(sess) = SESSIONS.get(&sub.pane_id) {
            let raw = sess.read_text(16);
            let tail: Vec<&str> = raw.lines().map(str::trim_end).filter(|l| !l.trim().is_empty()).collect();
            let start = tail.len().saturating_sub(8);
            let joined = tail[start..].join("\n");
            (if joined.is_empty() { sub.detail.clone() } else { joined }, true)
        } else {
            (sub.detail.clone(), false)
        };

        let mut body = div()
            .id(SharedString::from(format!("ov-tile-drill-{task_id}")))
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .p_2p5()
            .flex()
            .flex_col()
            .gap_2()
            .child(bar);

        if is_term {
            body = body.child(
                div()
                    .p_2()
                    .rounded_lg()
                    .bg(c.app)
                    .border_1()
                    .border_color(c.edge)
                    .font_family(mono)
                    .text_size(px(11.0))
                    .text_color(c.muted)
                    .whitespace_normal()
                    .child(content),
            );
        } else {
            body = body.child(div().text_size(px(12.0)).text_color(if asks { c.warning } else { c.fg }).whitespace_normal().child(content));
        }

        if let Some(act) = &action {
            body = body.child(self.render_tile_inline_actions(task_id, &sub.pane_id, act, false, c, cx));
        }

        body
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
                            this.drill_into_sub_thread(&tid, &pid, cx);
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
}
