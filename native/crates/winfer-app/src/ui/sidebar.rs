//! The threads-first sidebar (Layout #3, ultra-minimal):
//! - Top: full-width `Home` row (with compact "N needs you" badge when any thread awaits the user),
//!   borderless `Search threads…` row with `+` (new thread) and `◫` (Overview toggle), and in
//!   Lifecycle mode project filter: a button next to `+` opening a popover (`All projects`,
//!   `No project`, per workspace).
//! - Body: 100% threads (one calm row each, never expanding into pane trees), grouped either by
//!   Lifecycle (`Needs you` / `Ready` / `Working`) or by Workspace,
//!   with paired remote machines when present.
//! - Dock: the collapsible `Settled` and `Archived` sections, at the bottom in both groupings.
//! - Footer: quiet Sessions / Review / History / Add workspace utility strip above the brand row.
//! Collapsed, it is a 60 px icon rail.

use crate::theme::{H_BTN, H_BTN_SM, H_NAV, ICON, ICON_SM, ICON_XS, R_MD, R_SM, SP_1, SP_2, SP_3, SP_4, SP_5, T_MD, T_SM, T_XS};
use super::commands::{Command, PaneRef, ViewTarget};
use super::home::{HomeTask, Stage, TaskMode};
use super::menu::{Badge, MenuChoice, MenuItem, arrange, with_icons};
use super::model_badge::{ModelBadge, model_badge, pane_mark};
use super::review::ReviewStatus;
use super::threads::{self, LifecycleBucket, ThreadItem, ThreadKind, ThreadModel, ThreadStatus};
use super::*;
use crate::model::{AppState, NO_PROJECT_WORKSPACE_ID, Overlay, SIDEBAR_GROUP, ThreadDensity, ThreadGrouping, Workspace};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::tooltip::Tooltip;
use std::collections::HashSet;
use std::sync::Arc;

pub(super) static LOGO: std::sync::LazyLock<Arc<Image>> = std::sync::LazyLock::new(|| Arc::new(Image::from_bytes(ImageFormat::Svg, include_bytes!("../../assets/logo.svg").to_vec())));

/// A sidebar row being dragged to a new place.
#[derive(Clone)]
pub(super) struct DraggedRow {
    id: String,
    label: String,
    workspace: bool,
    c: Colors,
}

impl Render for DraggedRow {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let c = self.c;
        let _ = cx;
        div().rounded_md().border_1().border_color(c.accent).bg(c.raised).px_2().py_1().text_xs().text_color(c.fg).child(self.label.clone())
    }
}

/// Sidebar ephemeral UI state: inline rename, search input, Lifecycle project filter,
/// New Thread dialog, and lazily probed `git worktree list` per folder (for tooltips).
#[derive(Default)]
pub(super) struct SidebarUi {
    pub renaming: Option<(String, Entity<InputState>)>,
    /// True while `renaming` targets a workspace id instead of a pane id.
    pub renaming_workspace: bool,
    /// The rename field is drawn in the pane header, not the sidebar row (never both: one input can't be focused twice in a frame).
    pub rename_in_header: bool,
    /// Borderless "Search threads…" input.
    pub search_input: Option<Entity<InputState>>,
    /// A thread dragged onto another to group them (`thread_groups.rs`).
    pub group_drag: super::thread_groups::GroupDrag,
    /// Selected project filter key in Lifecycle mode (`None` = All projects). Not persisted; one
    /// that names a workspace that is gone counts as All (see `threads::active_filter`).
    pub filter_workspace: Option<String>,
    /// The filter's entries as of the last Lifecycle render (what its popover lists).
    pub filters: Vec<threads::WorkspaceFilter>,
    /// Direct `+` New Thread modal state.
    pub new_thread: Option<super::new_thread::NewThreadUi>,
    listings: HashMap<String, Option<Vec<Value>>>,
    /// When each folder's listing was last read: hovering rows re-reads only a stale one.
    listed_at: HashMap<String, std::time::Instant>,
    pending: HashSet<String>,
    /// The branch checked out in each local folder an agent works in without its own worktree.
    pub heads: HashMap<String, Option<String>>,
    heads_age: u32,
    reading_heads: bool,
    /// Pull requests of the threads' branches.
    pub(super) prs: super::pull_requests::PrCache,
}

/// Seconds between looks at those folders for a branch switch.
const HEADS_EVERY: u32 = 3;

/// How long a folder's `git worktree list` stays good for tooltips. Reading it spawns a git process
/// per worktree, so hovering rows must not re-read it every time.
const LISTING_TTL: std::time::Duration = std::time::Duration::from_secs(30);

/// Whether `dir`'s listing needs reading: never read, or older than `LISTING_TTL`.
fn listing_stale(read_at: Option<std::time::Instant>, now: std::time::Instant) -> bool {
    read_at.is_none_or(|t| now.saturating_duration_since(t) >= LISTING_TTL)
}

/// The folders thread rows may name a branch for: local workspaces and where their agents work.
fn head_dirs(s: &AppState) -> HashSet<String> {
    s.workspaces
        .iter()
        .filter(|w| w.remote.is_none())
        .flat_map(|w| {
            let root = w.is_user_workspace().then(|| w.root_dir.clone());
            let panes = w.panes.iter().filter(|p| p.remote.is_none() && !p.archived);
            root.into_iter().chain(panes.map(|p| p.worktree.as_ref().map_or_else(|| p.cwd.clone(), |w| w.path.clone())))
        })
        .filter(|d| !d.is_empty())
        .collect()
}

/// The most of the sidebar's height its bottom dock takes; longer sections scroll inside it.
const DOCK_MAX_HEIGHT: f32 = 0.5;
/// Rows an open docked section keeps when the other one needs the room, and their least height.
const DOCK_MIN_ROWS: usize = 3;
const DOCK_MIN_ROW_H: f32 = 28.0;

/// A section ("Settled", "Archived") docked to the bottom of the sidebar; no rows when collapsed.
struct DockSection {
    id: &'static str,
    header: AnyElement,
    rows: Vec<AnyElement>,
}

/// The sections docked above the bottom bar: as tall as their rows, so a section opens upwards
/// from the bottom, until `DOCK_MAX_HEIGHT`, where each one's rows scroll under its header.
/// A hairline between the dock's top and the list, and between its sections; when a section is
/// open the dock casts a shadow up onto the list it now covers.
fn render_dock(sections: Vec<DockSection>, row_gap: Pixels, c: Colors) -> Option<AnyElement> {
    if sections.is_empty() {
        return None;
    }
    let open = sections.iter().any(|s| !s.rows.is_empty());
    let mut dock = div()
        .id("sidebar-dock")
        .debug_selector(|| "sidebar-dock".to_string())
        .flex()
        .flex_col()
        .flex_shrink_0()
        .max_h(relative(DOCK_MAX_HEIGHT))
        .overflow_hidden()
        .bg(c.app)
        .border_t_1()
        .border_color(c.border)
        .when(open, |d| {
            d.shadow(vec![
                BoxShadow { color: c.shadow, offset: point(px(0.0), px(-10.0)), blur_radius: px(24.0), spread_radius: px(0.0), inset: false },
                BoxShadow { color: crate::theme::alpha(c.shadow, 0.6), offset: point(px(0.0), px(-2.0)), blur_radius: px(6.0), spread_radius: px(0.0), inset: false },
            ])
        })
        .py_1p5();
    for (i, DockSection { id, header, rows }) in sections.into_iter().enumerate() {
        if i > 0 {
            dock = dock.child(section_separator(c).my(px(SIDEBAR_LIST_INSET / 2.0)));
        }
        dock = dock.child(div().flex_shrink_0().child(header));
        if !rows.is_empty() {
            let min_h = px(rows.len().min(DOCK_MIN_ROWS) as f32 * DOCK_MIN_ROW_H);
            dock = dock.child(
                div()
                    .id(id)
                    .debug_selector(move || id.to_string())
                    .min_h(min_h)
                    .overflow_y_scroll()
                    .child(div().flex().flex_col().gap(row_gap).pt(row_gap).children(rows)),
            );
        }
    }
    Some(dock.into_any_element())
}

/// Whether a thread row has a third line: it has something to say there, or its folder's branch
/// isn't read yet (so the row doesn't grow a moment after it appears). Without one the model
/// discs move up to the title.
fn has_foot_line(foot: &str, branch_pending: bool) -> bool {
    !foot.is_empty() || branch_pending
}

/// The last word's first letter: "orbit-web" and "orbit-api" get W and A, not two O's.
pub fn monogram(name: &str) -> String {
    name.split(|c: char| "-_ ./".contains(c))
        .filter(|w| !w.is_empty())
        .last()
        .and_then(|w| w.chars().find(|c| c.is_ascii_alphanumeric()))
        .map_or("·".into(), |c| c.to_ascii_uppercase().to_string())
}

/// A stable hue per workspace name (same hash as the Tauri app's).
pub fn name_hue(name: &str) -> f32 {
    let mut hash: i32 = 0;
    for ch in name.encode_utf16() {
        hash = hash.wrapping_mul(31).wrapping_add(ch as i32);
    }
    (hash.unsigned_abs() % 360) as f32
}

/// Linear sRGB mix of `over` onto `base` (matches CSS `color-mix(in srgb, over t%, base)`).
fn mix_color(base: Hsla, over: Hsla, t: f32) -> Hsla {
    let a = Rgba::from(base);
    let b = Rgba::from(over);
    let inv = 1.0 - t;
    Rgba {
        r: a.r * inv + b.r * t,
        g: a.g * inv + b.g * t,
        b: a.b * inv + b.b * t,
        a: a.a * inv + b.a * t,
    }
    .into()
}

/// Uniform inset (px) on the top, left, and right edges of the scrollable sidebar list below the
/// search/filter divider so the first card or section sits equidistant from all three edges.
const SIDEBAR_LIST_INSET: f32 = 8.0;

/// Extra top spacing above a collapsible section header (`0` for the first section in the list so
/// the uniform [`SIDEBAR_LIST_INSET`] isn't doubled; `SIDEBAR_LIST_INSET` for subsequent sections).
/// The thin line between two sidebar sections.
fn section_separator(c: Colors) -> Div {
    div().flex_shrink_0().h(px(1.0)).mx(SP_3).bg(c.border)
}

fn section_header_top_pad(is_first: bool) -> f32 {
    if is_first { 0.0 } else { SIDEBAR_LIST_INSET }
}

/// Background of an opened (or active) card in the sidebar.
pub(super) fn card_bg(c: Colors) -> Hsla {
    mix_color(c.panel, c.app, 0.68)
}

/// Whether a "By Workspace" sidebar card renders its framed card surface (`border` + `card_bg`).
fn workspace_card_framed(expanded: bool, active: bool) -> bool {
    expanded || active
}

/// A workspace's letter on a tile in its own color.
pub(super) fn monogram_tile(name: &str) -> Div {
    let color = hsla(name_hue(name) / 360.0, 0.65, 0.62, 1.0);
    div().size(px(22.0)).flex_shrink_0().flex().items_center().justify_center().rounded(R_SM).bg(Hsla { a: 0.16, ..color })
        .text_size(T_XS).font_weight(FontWeight::SEMIBOLD).text_color(color).child(monogram(name))
}

fn status_urgency(status: AgentStatus) -> u8 {
    match status {
        AgentStatus::NeedsInput => 0,
        AgentStatus::Error => 1,
        AgentStatus::Working => 2,
        AgentStatus::Done => 3,
        AgentStatus::Idle => 4,
    }
}

/// Highest-urgency status across a workspace's agents: needs-input/error > working > done > idle.
pub(super) fn most_urgent_status(statuses: impl IntoIterator<Item = AgentStatus>) -> Option<AgentStatus> {
    statuses.into_iter().min_by_key(|s| status_urgency(*s))
}

pub(super) fn collapsed_agents_summary(statuses: &[AgentStatus]) -> Option<String> {
    if statuses.is_empty() {
        return None;
    }
    let count = |st: AgentStatus| statuses.iter().filter(|&&s| s == st).count();
    let mut parts = Vec::new();
    let waiting = count(AgentStatus::NeedsInput);
    let errors = count(AgentStatus::Error);
    let working = count(AgentStatus::Working);
    let done = count(AgentStatus::Done);
    if waiting > 0 {
        parts.push(format!("{waiting} need{} you", if waiting == 1 { "s" } else { "" }));
    }
    if errors > 0 {
        parts.push(format!("{errors} error{}", if errors == 1 { "" } else { "s" }));
    }
    if working > 0 {
        parts.push(format!("{working} working"));
    }
    if done > 0 {
        parts.push(format!("{done} done"));
    }
    let detail = if parts.is_empty() { "idle".to_string() } else { parts.join(" · ") };
    Some(format!("Agents: {} ({detail})", statuses.len()))
}

pub(super) fn workspace_tooltip(
    ws: &Workspace,
    listing: Option<&Option<Vec<Value>>>,
    expanded: bool,
    agent_statuses: &[AgentStatus],
    hint: &str,
) -> String {
    let mut tip = vec![ws.name.clone(), format!("Directory: {}", ws.root_dir)];
    tip.extend(checkout_details(&ws.root_dir, listing));
    if !expanded {
        if let Some(summary) = collapsed_agents_summary(agent_statuses) {
            tip.push(summary);
        }
    }
    tip.push(format!("New agents: {}", if ws.use_worktrees { "isolated worktrees" } else { "shared checkout" }));
    tip.push(hint.into());
    tip.join("\n")
}

fn normalize(path: &str) -> String {
    let value = path.replace('\\', "/").trim_end_matches('/').to_string();
    let bytes = value.as_bytes();
    if bytes.len() > 2 && bytes[1] == b':' && bytes[2] == b'/' { value.to_lowercase() } else { value }
}

fn matching_checkout<'a>(dir: &str, list: &'a [Value]) -> Option<&'a Value> {
    let path = normalize(dir);
    list.iter()
        .filter(|wt| wt["prunable"] != true)
        .filter(|wt| {
            let p = normalize(wt["info"]["path"].as_str().unwrap_or_default());
            !p.is_empty() && (path == p || path.starts_with(&format!("{p}/")))
        })
        .max_by_key(|wt| wt["info"]["path"].as_str().map_or(0, str::len))
}

/// Branch and checkout lines for a tooltip. Matches the directory, never a saved branch.
pub fn checkout_details(dir: &str, listing: Option<&Option<Vec<Value>>>) -> Vec<String> {
    let Some(listing) = listing else { return vec!["Branch: checking…".into()] };
    let Some(list) = listing else { return vec!["Branch / worktree: unavailable".into()] };
    let Some(wt) = matching_checkout(dir, list) else {
        return vec![if list.is_empty() { "Git: not a repository".into() } else { "Branch / worktree: unavailable for this directory".into() }];
    };
    let main = wt["isMain"] == true;
    let mut lines = vec![
        format!("Branch: {}", wt["info"]["branch"].as_str().unwrap_or_default()),
        format!("{}: {}", if main { "Project checkout" } else { "Worktree" }, wt["info"]["path"].as_str().unwrap_or_default()),
    ];
    if !main {
        lines.push(format!("Base branch: {}", wt["info"]["base"].as_str().unwrap_or_default()));
    }
    lines.push(format!("Changes: {}", if wt["dirty"] == true { "uncommitted changes" } else { "clean" }));
    lines
}

fn status_label(status: AgentStatus) -> &'static str {
    match status {
        AgentStatus::Idle => "Idle",
        AgentStatus::Working => "Working",
        AgentStatus::NeedsInput => "Needs your input",
        AgentStatus::Done => "Done",
        AgentStatus::Error => "Error",
    }
}

/// Moves `id` to `index` in `items` (the Tauri app's `moveItem`).
pub fn move_item<T>(items: &mut Vec<T>, from: usize, index: usize) {
    if from >= items.len() || from == index {
        return;
    }
    let item = items.remove(from);
    items.insert(index.min(items.len()), item);
}

pub(super) fn reveal_label() -> &'static str {
    if cfg!(target_os = "macos") { "Reveal in Finder" } else { "Show in Explorer" }
}

// ---------------------------------------------------------------------------------------------
// Threads-first sidebar grouping & persistence helpers.

fn sidebar_group(s: &mut AppState) -> &mut serde_json::Map<String, Value> {
    let entry = s.rest.entry(SIDEBAR_GROUP.to_string()).or_insert_with(|| Value::Object(Default::default()));
    if !entry.is_object() {
        *entry = Value::Object(Default::default());
    }
    entry.as_object_mut().expect("object")
}

/// Persisted list under `ui.sidebar.<key>` (collapsed/expanded sections, worktree disclosures).
pub(super) fn expanded_list(s: &AppState, key: &str) -> Vec<String> {
    s.rest.get(SIDEBAR_GROUP).and_then(|g| g.get(key)).and_then(|v| serde_json::from_value(v.clone()).ok()).unwrap_or_default()
}

pub(super) fn toggle_expanded(s: &mut AppState, key: &str, id: &str) {
    let mut list = expanded_list(s, key);
    match list.iter().position(|x| x == id) {
        Some(i) => {
            list.remove(i);
        }
        None => list.push(id.to_string()),
    }
    // Ids of closed tasks and removed workspaces linger; keep the newest.
    let extra = list.len().saturating_sub(100);
    list.drain(..extra);
    sidebar_group(s).insert(key.into(), serde_json::json!(list));
}

const COLLAPSED_SECTIONS: &str = "collapsedSections";
const EXPANDED_SECTIONS: &str = "expandedSections";
const EXPANDED_WORKTREES: &str = "expandedWorktrees";

/// Whether a collapsible sidebar section is currently open, persisted under `ui.sidebar`.
/// Sections that default open (`ready`, `working`, `ws:<id>`) store overrides in
/// `collapsedSections`; sections that default closed (`settled`, `archived`) store overrides in
/// `expandedSections`.
pub(super) fn section_open(s: &AppState, key: &str, default_open: bool) -> bool {
    if default_open {
        !expanded_list(s, COLLAPSED_SECTIONS).iter().any(|x| x == key)
    } else {
        expanded_list(s, EXPANDED_SECTIONS).iter().any(|x| x == key)
    }
}

/// Toggles a collapsible sidebar section's persisted open/closed state.
pub(super) fn toggle_section(s: &mut AppState, key: &str, default_open: bool) {
    let list_key = if default_open { COLLAPSED_SECTIONS } else { EXPANDED_SECTIONS };
    toggle_expanded(s, list_key, key);
}

/// An open task and its live panes in one workspace.
pub(super) struct TaskGroup<'a> {
    pub task: &'a HomeTask,
    pub panes: Vec<&'a Pane>,
}

/// An expanded workspace's live panes: by open task (in task number order), then the rest.
pub(super) struct PaneGroups<'a> {
    pub tasks: Vec<TaskGroup<'a>>,
    pub other: Vec<&'a Pane>,
}

pub(super) fn group_panes<'a>(ws: &'a Workspace, tasks: &'a [HomeTask]) -> PaneGroups<'a> {
    let live: Vec<&Pane> = ws.panes.iter().filter(|p| !p.archived).collect();
    let mut open: Vec<&HomeTask> = tasks
        .iter()
        .filter(|t| t.stage.open())
        .filter(|t| (t.machine.is_none() && t.workspace_id.as_deref() == Some(ws.id.as_str())) || live.iter().any(|p| t.panes.contains(&p.id)))
        .collect();
    open.sort_by_key(|t| (t.number, t.created));
    let mut taken: HashSet<&str> = HashSet::new();
    let mut groups = Vec::new();
    for task in open {
        // A pane two tasks list belongs to the lower-numbered one.
        let panes: Vec<&Pane> = live.iter().copied().filter(|p| task.panes.contains(&p.id) && !taken.contains(p.id.as_str())).collect();
        taken.extend(panes.iter().map(|p| p.id.as_str()));
        groups.push(TaskGroup { task, panes });
    }
    let other = live.into_iter().filter(|p| !taken.contains(p.id.as_str())).collect();
    PaneGroups { tasks: groups, other }
}

/// An archived pane in a workspace, with the lowest-numbered task that owns it (if any).
pub(super) struct ArchivedPane<'a> {
    pub pane: &'a Pane,
    pub task_number: Option<u32>,
    /// That task's id: numbers repeat among finished tasks.
    pub task_id: Option<String>,
}

/// A workspace's archived panes, in workspace order, with their owning task number (if any).
pub(super) fn archived_panes<'a>(ws: &'a Workspace, tasks: &'a [HomeTask]) -> Vec<ArchivedPane<'a>> {
    ws.panes
        .iter()
        .filter(|p| p.archived)
        .map(|pane| {
            // Another machine's thread: its main pane is the task's, though not among its agents.
            let main = |t: &HomeTask| pane.remote.as_ref().is_some_and(|r| t.mode == TaskMode::Remote && t.machine.as_deref() == Some(&r.peer) && t.remote_pane.as_deref() == Some(&r.pane));
            let task = tasks.iter().filter(|t| t.panes.contains(&pane.id) || main(t)).min_by_key(|t| (!t.is_copy(), t.number));
            ArchivedPane { pane, task_number: task.map(|t| t.number), task_id: task.map(|t| t.id.clone()) }
        })
        .collect()
}

/// Open tasks no local workspace lists (another machine's, or whose workspace is gone), by number.
pub(super) fn tasks_elsewhere<'a>(workspaces: &[Workspace], tasks: &'a [HomeTask]) -> Vec<&'a HomeTask> {
    let shown: HashSet<&str> = workspaces.iter().filter(|w| w.remote.is_none()).flat_map(|w| group_panes(w, tasks).tasks.into_iter().map(|g| g.task.id.as_str())).collect();
    let mut rest: Vec<&HomeTask> = tasks.iter().filter(|t| t.stage.open() && !shown.contains(t.id.as_str())).collect();
    rest.sort_by_key(|t| (t.number, t.created));
    rest
}

/// A task row's dot (as an agent status, for its color) and label: its most urgent agent, else
/// its stage.
/// `asks`: something of it (its orchestrator too) waits for the user. `working`: something of it
/// (its orchestrator too) works right now; only waiting and a failed agent come before that.
pub(super) fn task_row_state(stage: Stage, statuses: &[AgentStatus], asks: bool, working: bool) -> (AgentStatus, &'static str) {
    if asks {
        return (AgentStatus::NeedsInput, "needs you");
    }
    let urgent = most_urgent_status(statuses.iter().copied());
    match urgent {
        Some(AgentStatus::NeedsInput) => return (AgentStatus::NeedsInput, "needs you"),
        Some(AgentStatus::Error) => return (AgentStatus::Error, "failed"),
        _ => {}
    }
    if working || urgent == Some(AgentStatus::Working) {
        let label = match stage {
            Stage::Checking => "checking",
            Stage::Planning if statuses.is_empty() => "planning",
            _ => "running",
        };
        return (AgentStatus::Working, label);
    }
    match stage {
        Stage::NeedsYou => (AgentStatus::NeedsInput, "needs you"),
        Stage::Failed => (AgentStatus::Error, "failed"),
        Stage::Ready | Stage::Merged => (AgentStatus::Done, "ready"),
        Stage::Cancelled => (AgentStatus::Idle, "cancelled"),
        // Nothing of it works here: its orchestrator may still be planning.
        Stage::Planning if statuses.is_empty() => (AgentStatus::Working, "planning"),
        Stage::Running | Stage::Checking if statuses.is_empty() => (AgentStatus::Working, if stage == Stage::Checking { "checking" } else { "running" }),
        _ if statuses.contains(&AgentStatus::Done) => (AgentStatus::Done, "done"),
        _ => (AgentStatus::Idle, "idle"),
    }
}

/// A task row's title: its smart name, else its goal on one line ("Task N" sits below it).
pub(super) fn task_row_title(t: &HomeTask) -> String {
    let name = t.name.trim();
    let title = if name.is_empty() { short_goal(&t.goal) } else { name.to_string() };
    if title.is_empty() { t.title() } else { title }
}

/// The key a task's name animates under (smart naming's dust swap), apart from pane ids.
pub(super) fn task_swap_key(id: &str) -> String {
    format!("task:{id}")
}

/// A task's goal on one short line.
pub(super) fn short_goal(goal: &str) -> String {
    let line = goal.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or_default();
    let mut out: String = line.chars().take(60).collect();
    if line.chars().count() > 60 {
        out = format!("{}…", out.trim_end());
    }
    out
}

/// Most model discs shown on a calm thread row before "+N".
const THREAD_DISCS_MAX: usize = 3;

/// Whether a thread row should be highlighted as the active item.
pub(super) fn thread_row_active(item: &ThreadItem, view: View, home_thread: Option<&str>, focused_pane: Option<&str>) -> bool {
    match &item.kind {
        ThreadKind::Task { task_id, .. } => {
            if view == View::Home {
                home_thread == Some(task_id.as_str())
            } else if matches!(view, View::Overview | View::Workspace) {
                let tile = super::thread_overview::thread_tile_id(task_id);
                focused_pane.is_some_and(|fp| fp == tile || item.sub_threads.iter().any(|s| s.pane_id == fp))
            } else {
                false
            }
        }
        ThreadKind::Pane { pane_id, .. } => matches!(view, View::Overview | View::Workspace) && focused_pane == Some(pane_id.as_str()),
    }
}

/// Strips the internal `"winfer/"` branch prefix for compact sidebar display.
pub(super) fn format_branch(branch: Option<&str>) -> Option<String> {
    let b = branch?.trim();
    if b.is_empty() {
        return None;
    }
    Some(b.strip_prefix("winfer/").unwrap_or(b).to_string())
}

/// Subtitle branch for a thread row: prefers the thread's own worktree branch, else the
/// workspace's cached git checkout branch. Never falls back to `"N sub-threads"`; returns `None`
/// when no branch applies (e.g. `~` / non-git directories).
pub(super) fn thread_subtitle_branch(thread_branch: Option<&str>, workspace_branch: Option<&str>) -> Option<String> {
    format_branch(thread_branch).or_else(|| format_branch(workspace_branch))
}

/// Keeps the first archived pane of each thread (by its task); panes of no thread stay.
pub(super) fn one_per_thread<T>(list: Vec<T>, task: impl Fn(&T) -> Option<String>) -> Vec<T> {
    let mut seen = HashSet::new();
    list.into_iter().filter(|e| task(e).is_none_or(|id| seen.insert(id))).collect()
}

/// Collects archived panes across local workspaces, filtered by optional search query and
/// workspace filter key.
pub(super) fn filter_archived_panes<'a>(
    state: &'a AppState,
    tasks: &'a [HomeTask],
    query: &str,
    workspace: Option<&str>,
) -> Vec<(&'a Workspace, ArchivedPane<'a>)> {
    let q = query.trim().to_lowercase();
    let mut out = Vec::new();
    for ws in &state.workspaces {
        if let Some(filter_ws) = workspace.filter(|w| !w.is_empty()) {
            let matches_ws = if filter_ws == NO_PROJECT_WORKSPACE_ID {
                ws.is_no_project()
            } else {
                ws.id == filter_ws || ws.name.eq_ignore_ascii_case(filter_ws)
            };
            if !matches_ws {
                continue;
            }
        }
        for entry in archived_panes(ws, tasks) {
            if !q.is_empty() {
                let label = state.pane_label(entry.pane).to_lowercase();
                let branch = entry.pane.worktree.as_ref().map(|w| w.branch.to_lowercase()).unwrap_or_default();
                let ws_name = ws.name.to_lowercase();
                if !label.contains(&q) && !branch.contains(&q) && !ws_name.contains(&q) {
                    continue;
                }
            }
            out.push((ws, entry));
        }
    }
    out
}

/// The workspace avatar of a thread row (mockup `.wsav`): the project's letter on a quiet 16 px tile,
/// sparkles for No project.
pub(super) fn project_badge(item: &ThreadItem, c: Colors) -> Div {
    let tile = div().size(ICON).flex_shrink_0().flex().items_center().justify_center().rounded(px(5.0)).bg(c.active).text_color(c.muted);
    if item.is_no_project() {
        return tile.child(Icon::new(IconName::Sparkles).size(px(10.0)));
    }
    tile.text_size(px(9.0)).font_weight(FontWeight::SEMIBOLD).child(monogram(&item.workspace))
}

/// What the remote icon of a row says.
fn remote_tip(machine: &str) -> String {
    let machine = machine.trim();
    format!("On {}", if machine.is_empty() { "a paired machine" } else { machine })
}

impl Root {
    /// Marks the row of a thread on a paired machine: its kind of computer with a dot for its
    /// link; the tooltip says how it's doing.
    fn remote_mark(&self, row: &str, machine: &str, c: Colors) -> Stateful<Div> {
        let view = self.machine_view_named(machine);
        let mark = div().id(SharedString::from(format!("remote-{row}"))).debug_selector(|| "thread-remote".into()).relative().flex_shrink_0();
        match view {
            Some(m) => mark
                .tooltip(self.machine_tip(&m))
                .child(m.icon().size(px(11.0)).text_color(c.muted))
                .child(div().absolute().right(px(-2.0)).bottom(px(-1.0)).size(px(5.0)).rounded_full().bg(super::machines::reach_color(m.reach, c))),
            None => {
                let tip = remote_tip(machine);
                mark.tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                    .child(super::machines::machine_icon(None, machine, false).size(px(11.0)).text_color(c.muted))
            }
        }
    }
}

/// What a pull request link says about itself: its icon, its colour (green merged, red blocked,
/// orange waiting on its author, else muted) and its tooltip.
pub(super) fn pr_look(pr: &super::pull_requests::Pr, c: Colors) -> (AnyElement, Hsla, String) {
    use super::pull_requests::{PrState, Tone};
    let size = px(11.0);
    let icon = match pr.state {
        PrState::Draft => Icon::new(crate::assets::AppIcon::PrDraft).size(size).into_any_element(),
        PrState::Open => Icon::new(crate::assets::AppIcon::Pr).size(size).into_any_element(),
        PrState::Merged => Icon::new(IconName::GitMerge).size(size).into_any_element(),
        PrState::Closed => Icon::new(IconName::GitPullRequestClosed).size(size).into_any_element(),
    };
    let color = match pr.tone() {
        Tone::Merged => c.success,
        Tone::Blocked => c.danger,
        Tone::Waiting => c.warning,
        Tone::Plain => c.muted,
    };
    let kind = if pr.state == PrState::Draft { "draft pull request".to_string() } else { format!("{} pull request", pr.state.word()) };
    let notes: String = pr.notes().iter().map(|n| format!(" · {n}")).collect();
    let tip = format!("Open {kind} #{}{notes}: {}", pr.number, pr.title);
    (icon, color, tip)
}

/// "#123" top right on a row (mockup `.r1 .prl`): no frame, its colour shows how it stands; opens it
/// in the browser panel.
fn pr_chip(row: &str, thread: ThreadKind, pr: super::pull_requests::Pr, c: Colors, mono: SharedString, cx: &mut Context<Root>) -> Stateful<Div> {
    let (icon, color, tip) = pr_look(&pr, c);
    let draft = pr.state == super::pull_requests::PrState::Draft;
    let url = pr.url;
    div()
        .id(SharedString::from(format!("pr-{row}")))
        .debug_selector(|| "thread-pr".into())
        .flex()
        .flex_shrink_0()
        .items_center()
        .gap(px(3.0))
        .px(SP_1)
        .font_family(mono)
        .text_size(px(10.5))
        .text_color(color)
        .when(draft, |d| d.opacity(0.75))
        .cursor_pointer()
        .hover(|d| d.underline())
        .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
        .on_click(cx.listener(move |this, _, window, cx| {
            // The link, not the row.
            cx.stop_propagation();
            this.browse_from_thread(&thread, url.clone(), crate::ui::browser::OpenMode::ReuseSite, window, cx);
        }))
        .child(icon)
        .child(format!("#{}", pr.number))
}

/// The agents' provider marks of a row (mockup `.pv`): up to 3, then "+N"; a terminal for a shell.
fn thread_model_discs(item: &ThreadItem, size: f32, c: Colors) -> Div {
    let row = div().flex().items_center().gap(SP_1).flex_shrink_0();
    if item.is_shell() {
        return row.child(crate::ui::code_pickers::mark(c, "shell", size, 1.0));
    }
    let models: &[ThreadModel] = &item.models;
    let mut seen: Vec<&str> = Vec::new();
    for m in models {
        if !seen.contains(&m.mark.as_str()) {
            seen.push(&m.mark);
        }
    }
    row.children(seen.iter().take(THREAD_DISCS_MAX).map(|p| crate::ui::code_pickers::mark(c, p, size, 1.0)))
        .when(seen.len() > THREAD_DISCS_MAX, |d| {
            d.child(div().text_size(px(10.0)).text_color(c.subtle).child(format!("+{}", seen.len() - THREAD_DISCS_MAX)))
        })
}

/// Status top right on a thread row (mockup `.st`): quiet text, a spinner while working. `sectioned`:
/// its section already names it (Lifecycle mode), so Needs you and Ready say nothing.
pub(super) fn thread_status_pill(item: &ThreadItem, sectioned: bool, c: Colors) -> Option<Div> {
    let base = div().flex().items_center().gap(SP_2).flex_shrink_0().text_size(T_XS).text_color(c.subtle);
    if item.bucket == LifecycleBucket::Settled {
        return Some(match item.status_label {
            "merged" => base.text_color(c.muted).child(Icon::new(IconName::GitMerge).size(ICON_XS)).child("Merged"),
            "cancelled" => base.child("Cancelled"),
            _ => base.child(item.summary.elapsed.clone()),
        });
    }
    if item.is_shell() {
        return Some(base.child("Shell"));
    }
    let elapsed = (item.summary.elapsed != "live").then(|| item.summary.elapsed.clone());
    match item.status {
        // Its section says it needs you, not that it's a question rather than a permission.
        ThreadStatus::NeedsYou if item.question => Some(base.text_color(c.warning).child(Icon::new(IconName::MessageCircleQuestionMark).size(ICON_XS)).child("Question")),
        ThreadStatus::NeedsYou if sectioned => None,
        ThreadStatus::NeedsYou => Some(base.text_color(c.warning).child(div().size(px(6.0)).rounded_full().bg(c.warning)).child("Needs you")),
        ThreadStatus::Failed => Some(base.text_color(c.danger).child(Icon::new(IconName::CircleAlert).size(ICON_XS)).child("Failed")),
        ThreadStatus::Working => {
            let spin_id = SharedString::from(format!("th-sp-{}", item.id.as_str()));
            Some(base.children(elapsed).child(super::updates_ui::spinning_icon(IconName::LoaderCircle, 13.0, Some(c.muted), spin_id)))
        }
        ThreadStatus::Ready if sectioned => None,
        ThreadStatus::Ready => Some(base.text_color(c.success).child(Icon::new(IconName::Check).size(ICON_XS)).child("Ready")),
        ThreadStatus::Idle => Some(base.child(elapsed.unwrap_or_else(|| "Idle".to_string()))),
    }
}

/// Sizes of the sidebar's thread list in each [`ThreadDensity`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct ListMetrics {
    /// A thread row's fixed height (`None`: as tall as its two lines).
    pub row_h: Option<Pixels>,
    /// Space between rows.
    pub row_gap: Pixels,
    /// A section header's height.
    pub section_h: Pixels,
    /// Space above a section header that isn't the first.
    pub section_gap: f32,
    /// A side-by-side group card's member line.
    pub member_h: Pixels,
}

pub(super) fn list_metrics(density: ThreadDensity) -> ListMetrics {
    match density {
        ThreadDensity::Comfortable => ListMetrics { row_h: None, row_gap: SP_1, section_h: H_BTN, section_gap: SIDEBAR_LIST_INSET, member_h: px(30.0) },
        ThreadDensity::Compact => ListMetrics { row_h: Some(H_BTN), row_gap: px(1.0), section_h: H_BTN_SM, section_gap: SIDEBAR_LIST_INSET / 2.0, member_h: H_BTN_SM },
    }
}

/// A thread row's element id: the same in both densities (click, hover, tests).
pub(super) fn thread_row_id(item: &ThreadItem) -> SharedString {
    SharedString::from(format!("thread-{}", item.id.as_str()))
}

/// The one status icon at the end of a compact row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum CompactStatus {
    None,
    Working,
    NeedsYou,
    Question,
    Failed,
    Ready,
    Merged,
}

/// What a compact (one-line) row shows besides its title: its provider's mark, its pull request
/// number, the elapsed time (only when the sidebar leaves the title room) and one status icon.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct CompactSlots {
    pub mark: Option<String>,
    pub pr: Option<u64>,
    pub time: Option<String>,
    pub status: CompactStatus,
}

/// Estimated widths of a compact row's parts, to tell whether the time still fits: the list's and
/// row's padding with the mark, a "#123" link, a character of the time, and the least title.
const COMPACT_CHROME_W: f32 = 64.0;
const COMPACT_PR_W: f32 = 50.0;
const COMPACT_TIME_CHAR_W: f32 = 6.0;
const COMPACT_TITLE_MIN_W: f32 = 90.0;

/// The status [`thread_status_pill`] shows, as one icon. `sectioned`: its section names it.
pub(super) fn compact_status(item: &ThreadItem, sectioned: bool) -> CompactStatus {
    if item.bucket == LifecycleBucket::Settled {
        return if item.status_label == "merged" { CompactStatus::Merged } else { CompactStatus::None };
    }
    if item.is_shell() {
        return CompactStatus::None;
    }
    match item.status {
        ThreadStatus::NeedsYou if item.question => CompactStatus::Question,
        ThreadStatus::NeedsYou if sectioned => CompactStatus::None,
        ThreadStatus::NeedsYou => CompactStatus::NeedsYou,
        ThreadStatus::Failed => CompactStatus::Failed,
        ThreadStatus::Working => CompactStatus::Working,
        ThreadStatus::Ready if sectioned => CompactStatus::None,
        ThreadStatus::Ready => CompactStatus::Ready,
        ThreadStatus::Idle => CompactStatus::None,
    }
}

/// The leading mark of a compact row: a shell's terminal, else its first agent's logo.
pub(super) fn compact_mark(item: &ThreadItem) -> Option<String> {
    if item.is_shell() {
        return Some("shell".into());
    }
    item.models.first().map(|m| m.mark.clone())
}

/// Whether a compact row of a `sidebar_width` sidebar has room for the time after the title.
pub(super) fn compact_time_fits(sidebar_width: f32, time: &str, has_pr: bool, has_status: bool) -> bool {
    let time_w = time.chars().count() as f32 * COMPACT_TIME_CHAR_W + f32::from(SP_3);
    let used = COMPACT_CHROME_W + time_w + if has_pr { COMPACT_PR_W } else { 0.0 } + if has_status { f32::from(ICON_SM) + f32::from(SP_3) } else { 0.0 };
    sidebar_width - used >= COMPACT_TITLE_MIN_W
}

pub(super) fn compact_row_slots(item: &ThreadItem, sectioned: bool, pr: Option<u64>, sidebar_width: f32) -> CompactSlots {
    let status = compact_status(item, sectioned);
    let elapsed = &item.summary.elapsed;
    let time = match item.status_label {
        "cancelled" if item.bucket == LifecycleBucket::Settled => Some("Cancelled".to_string()),
        _ if item.is_shell() || elapsed.is_empty() || elapsed == "live" => None,
        _ => Some(elapsed.clone()),
    }
    .filter(|t| compact_time_fits(sidebar_width, t, pr.is_some(), status != CompactStatus::None));
    CompactSlots { mark: compact_mark(item), pr, time, status }
}

/// A compact row's status icon: a spinner while working, a dot when it needs you or failed, a
/// question mark when it asks a question.
pub(super) fn compact_status_icon(item: &ThreadItem, status: CompactStatus, c: Colors) -> Option<AnyElement> {
    let dot = |color: Hsla| div().size(ICON_SM).flex_shrink_0().flex().items_center().justify_center().child(div().size(px(6.0)).rounded_full().bg(color));
    let icon = |name: IconName, color: Hsla| Icon::new(name).size(ICON_XS).flex_shrink_0().text_color(color).into_any_element();
    Some(match status {
        CompactStatus::None => return None,
        CompactStatus::Working => {
            let spin_id = SharedString::from(format!("th-sp-{}", item.id.as_str()));
            super::updates_ui::spinning_icon(IconName::LoaderCircle, f32::from(ICON_XS), Some(c.muted), spin_id).into_any_element()
        }
        CompactStatus::NeedsYou => dot(c.warning).into_any_element(),
        CompactStatus::Question => icon(IconName::MessageCircleQuestionMark, c.warning),
        CompactStatus::Failed => dot(c.danger).into_any_element(),
        CompactStatus::Ready => icon(IconName::Check, c.success),
        CompactStatus::Merged => icon(IconName::GitMerge, c.muted),
    })
}

impl Root {
    /// Once a second: reads the folders' branches off the UI thread, at once for a new folder.
    pub(super) fn tick_heads(&mut self, cx: &mut Context<Self>) {
        if self.sidebar.reading_heads {
            return;
        }
        self.sidebar.heads_age += 1;
        let dirs = head_dirs(self.state.read(cx));
        if self.sidebar.heads_age < HEADS_EVERY && dirs.iter().all(|d| self.sidebar.heads.contains_key(d)) {
            return;
        }
        self.sidebar.heads_age = 0;
        self.sidebar.reading_heads = true;
        cx.spawn(async move |this, cx| {
            let read = async move { dirs.into_iter().map(|d| { let b = winfer_core::folders::head_branch(&d); (d, b) }).collect::<HashMap<_, _>>() };
            let found = cx.background_executor().spawn(read).await;
            let _ = this.update(cx, |this, cx| {
                this.sidebar.reading_heads = false;
                if this.sidebar.heads != found {
                    this.sidebar.heads = found;
                    // Paired machines show it too.
                    this.sync_mobile(cx);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn refresh_listing(&mut self, dir: String, cx: &mut Context<Self>) {
        if !listing_stale(self.sidebar.listed_at.get(&dir).copied(), std::time::Instant::now()) || !self.sidebar.pending.insert(dir.clone()) {
            return;
        }
        cx.spawn(async move |this, cx| {
            let probe = dir.clone();
            let found = tauri::async_runtime::spawn(winfer_backend::worktree::worktree_list(probe)).await;
            let found = found.ok().and_then(Result::ok).and_then(|l| serde_json::to_value(l).ok()).and_then(|v| v.as_array().cloned());
            let _ = this.update(cx, |this, cx| {
                this.sidebar.pending.remove(&dir);
                this.sidebar.listed_at.insert(dir.clone(), std::time::Instant::now());
                // Unchanged (the usual re-read): no repaint of the whole window.
                if this.sidebar.listings.get(&dir) != Some(&found) {
                    this.sidebar.listings.insert(dir, found);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// The Lifecycle project filter's popover at `at`: `All projects`, each open workspace and
    /// `No project`, a checkmark on the one in force and a workspace's git checkout as tooltip.
    pub(super) fn open_thread_filter(&mut self, at: Point<Pixels>, cx: &mut Context<Self>) {
        let active = threads::active_filter(&self.sidebar.filters, self.sidebar.filter_workspace.as_deref());
        let items: Vec<MenuItem> = self
            .sidebar
            .filters
            .iter()
            .map(|f| {
                let key = f.key.clone();
                let tip = f.local_workspace_id.as_deref().and_then(|wid| self.state.read(cx).workspaces.iter().find(|w| w.id == wid)).map(|ws| {
                    let agents: Vec<AgentStatus> = ws.panes.iter().filter(|p| !p.archived && p.provider != "shell").map(|p| p.status).collect();
                    workspace_tooltip(ws, self.sidebar.listings.get(&ws.root_dir), false, &agents, "Click to filter the threads")
                });
                let badge = match (&f.key, f.is_no_project, f.machine_up) {
                    (None, _, _) => Badge::All,
                    (_, true, _) => Badge::NoProject,
                    (_, _, Some(up)) => Badge::Machine(up),
                    _ => Badge::Monogram(f.label.clone()),
                };
                // A machine says how it's reachable (or since when it isn't).
                let tip = tip.or_else(|| f.machine_up.and_then(|_| self.machine_named(&f.label)).map(|(_, up, link)| if up { format!("Online · {link}") } else { link }));
                MenuItem::run(f.label.clone(), move |this, _, cx| {
                    this.sidebar.filter_workspace = key.clone();
                    cx.notify();
                })
                .badge(badge)
                .checked(f.key == active)
                .tip(tip)
            })
            .collect();
        self.open_menu(at, None, items, cx);
    }

    /// The filter's label, for tooltips and the empty state.
    fn filter_label(&self, key: &str) -> String {
        self.sidebar.filters.iter().find(|f| f.key.as_deref() == Some(key)).map_or_else(|| key.to_string(), |f| f.label.clone())
    }

    fn ensure_sidebar_search(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Entity<InputState> {
        if let Some(input) = &self.sidebar.search_input {
            return input.clone();
        }
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("Search threads…"));
        cx.subscribe_in(&input, window, |_, _, event: &InputEvent, _, cx| {
            if matches!(event, InputEvent::Change) {
                cx.notify();
            }
        })
        .detach();
        self.sidebar.search_input = Some(input.clone());
        input
    }

    /// Esc while the sidebar search has text or focus: clears the query and restores focus.
    pub(super) fn clear_sidebar_search(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(input) = self.sidebar.search_input.clone() else { return false };
        let focused = input.read(cx).focus_handle(cx).is_focused(window);
        let non_empty = !input.read(cx).value().is_empty();
        if !focused && !non_empty {
            return false;
        }
        if non_empty {
            input.update(cx, |i, cx| i.set_value("", window, cx));
        }
        if focused {
            self.focus.focus(window, cx);
        }
        cx.notify();
        true
    }

    pub(super) fn start_rename(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let current = self.state.read(cx).pane(id).map(|p| p.custom_title.clone().unwrap_or_else(|| self.state.read(cx).pane_label(p))).unwrap_or_default();
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("Name this session").default_value(current));
        let pane = id.to_string();
        cx.subscribe_in(&input, window, move |this, input, event: &InputEvent, _, cx| match event {
            InputEvent::PressEnter { .. } | InputEvent::Blur => {
                if !this.sidebar.renaming_workspace && this.sidebar.renaming.as_ref().is_some_and(|(p, _)| *p == pane) {
                    let name = input.read(cx).value().to_string();
                    this.sidebar.renaming = None;
                    this.focused_view = None;
                    this.update_state(cx, |s| s.rename_pane(&pane, &name));
                }
            }
            _ => {}
        })
        .detach();
        input.update(cx, |i, cx| {
            i.focus(window, cx);
            i.select_all(window, cx);
        });
        self.sidebar.renaming = Some((id.to_string(), input));
        self.sidebar.renaming_workspace = false;
        self.sidebar.rename_in_header = false;
        cx.notify();
    }

    /// Starts inline header rename for a thread tile (`"thread:<task_id>"`), updating `task.name`
    /// (and optionally its local main pane's `custom_title`) on Enter or blur.
    pub(super) fn start_rename_task(
        &mut self,
        task_id: &str,
        main_pane_id: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let current = self.task(task_id).map(super::home::HomeTask::title).unwrap_or_default();
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("Name this thread").default_value(current));
        let key = super::thread_overview::thread_tile_id(task_id);
        let tid = task_id.to_string();
        let key_check = key.clone();
        cx.subscribe_in(&input, window, move |this, input, event: &InputEvent, _, cx| match event {
            InputEvent::PressEnter { .. } | InputEvent::Blur => {
                if !this.sidebar.renaming_workspace && this.sidebar.renaming.as_ref().is_some_and(|(k, _)| *k == key_check) {
                    let name = input.read(cx).value().trim().to_string();
                    this.sidebar.renaming = None;
                    this.focused_view = None;
                    let remote_target = this.task(&tid).and_then(|t| {
                        (t.mode == super::home::TaskMode::Remote)
                            .then(|| t.machine.clone().zip(t.remote_pane.clone()))
                            .flatten()
                    });
                    if let Some(t) = this.task_mut(&tid) {
                        t.name = name.clone();
                        t.custom_name = !name.is_empty();
                        this.save_home(cx);
                    }
                    if let Some((peer, rpane)) = remote_target {
                        if crate::connect::get().is_some_and(|c| c.is_up(&peer)) {
                            this.connect_request(&peer, serde_json::json!({"t": "pane.set", "paneId": rpane, "title": name}), None);
                        }
                        let stub = this
                            .state
                            .read(cx)
                            .all_panes()
                            .find(|p| p.remote.as_ref().is_some_and(|r| r.peer == peer && r.pane == rpane))
                            .map(|p| p.id.clone());
                        if let Some(pid) = stub {
                            this.update_state(cx, |s| s.rename_pane(&pid, &name));
                        } else {
                            cx.notify();
                        }
                    } else if let Some(pid) = main_pane_id.as_deref() {
                        let pid = pid.to_string();
                        this.update_state(cx, |s| s.rename_pane(&pid, &name));
                    } else {
                        cx.notify();
                    }
                }
            }
            _ => {}
        })
        .detach();
        input.update(cx, |i, cx| {
            i.focus(window, cx);
            i.select_all(window, cx);
        });
        self.sidebar.renaming = Some((key, input));
        self.sidebar.renaming_workspace = false;
        self.sidebar.rename_in_header = true;
        cx.notify();
    }

    pub(super) fn start_rename_workspace(&mut self, ws_id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let current = self.state.read(cx).workspaces.iter().find(|w| w.id == ws_id).map(|w| w.name.clone()).unwrap_or_default();
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("Workspace name").default_value(current));
        let target = ws_id.to_string();
        cx.subscribe_in(&input, window, move |this, input, event: &InputEvent, _, cx| match event {
            InputEvent::PressEnter { .. } | InputEvent::Blur => {
                if this.sidebar.renaming_workspace && this.sidebar.renaming.as_ref().is_some_and(|(w, _)| *w == target) {
                    let name = input.read(cx).value().to_string();
                    this.sidebar.renaming = None;
                    this.sidebar.renaming_workspace = false;
                    this.focused_view = None;
                    this.update_state(cx, |s| s.rename_workspace(&target, &name));
                }
            }
            _ => {}
        })
        .detach();
        input.update(cx, |i, cx| {
            i.focus(window, cx);
            i.select_all(window, cx);
        });
        self.sidebar.renaming = Some((ws_id.to_string(), input));
        self.sidebar.renaming_workspace = true;
        self.sidebar.rename_in_header = false;
        cx.notify();
    }

    /// Escape while renaming: keep the old name.
    pub(super) fn cancel_rename(&mut self, cx: &mut Context<Self>) -> bool {
        let open = self.sidebar.renaming.take().is_some();
        if open {
            self.sidebar.renaming_workspace = false;
            self.focused_view = None;
            cx.notify();
        }
        open
    }

    pub(super) fn workspace_menu(&self, ws: &Workspace, cx: &App) -> Vec<MenuItem> {
        let s = self.state.read(cx);
        let agent = s.provider_name(&s.default_provider_id());
        let id = ws.id.clone();
        let switch = Command::WorkspaceSwitch(id.clone());
        let spawn = |worktree: Option<bool>| Command::Spawn { provider: None, count: 1, prompt: None, worktree, model: None };
        let showing_wt = expanded_list(s, EXPANDED_WORKTREES).iter().any(|x| x == &id);
        let mut items = vec![
            MenuItem::command("New thread here…", Command::NewThread { workspace_id: Some(id.clone()) }),
            MenuItem::command("Open", switch.clone()),
            MenuItem::commands(format!("New {agent} here"), vec![switch.clone(), spawn(None)]),
        ];
        if ws.use_worktrees {
            items.push(MenuItem::commands(format!("New {agent} without worktree"), vec![switch.clone(), spawn(Some(false))]));
        }
        items.push(MenuItem::commands("New worktree from a branch…", vec![switch.clone(), Command::Overlay { overlay: Overlay::Branch, provider: None }]));
        let wt_ws = ws.clone();
        items.push(MenuItem::run(if showing_wt { "Hide branches / worktrees" } else { "Show branches / worktrees" }, move |this, _, cx| {
            let wid = wt_ws.id.clone();
            this.update_state(cx, |s| toggle_expanded(s, EXPANDED_WORKTREES, &wid));
            if !showing_wt {
                this.refresh_worktrees(&wt_ws, cx);
            }
        }));
        let toggle = id.clone();
        items.push(MenuItem::run(if ws.use_worktrees { "Stop giving new agents a worktree" } else { "Give every new agent a worktree" }, move |this, _, cx| {
            this.update_state(cx, |s| {
                if let Some(w) = s.workspaces.iter_mut().find(|w| w.id == toggle) {
                    w.use_worktrees = !w.use_worktrees;
                }
            });
        }));
        let rename_ws = id.clone();
        items.push(MenuItem::run("Rename workspace…", move |this, window, cx| this.start_rename_workspace(&rename_ws, window, cx)));
        items.push(MenuItem::Separator);
        items.push(MenuItem::commands("Open in code editor", vec![switch, Command::EditorOpen { target: None, editor: None }]));
        let (reveal, copy) = (ws.root_dir.clone(), ws.root_dir.clone());
        items.push(MenuItem::run(reveal_label(), move |_, _, _| reveal_path(&reveal)));
        items.push(MenuItem::run("Copy folder path", move |this, _, cx| this.copy_with_toast(copy.clone(), cx)));
        items.push(MenuItem::Separator);
        items.push(MenuItem::command("Remove workspace…", Command::WorkspaceRemove(id)).danger());
        items
    }

    pub(super) fn pane_menu(&self, pane: &Pane, cx: &App) -> Vec<MenuItem> {
        let s = self.state.read(cx);
        let provider = s.providers.iter().find(|p| p.id == pane.provider);
        let target = PaneRef::Id(pane.id.clone());
        let keys = |cmd: Command| commands::keys_for(&cmd, s);
        let agent = pane.provider != "shell";
        let mut items = vec![MenuItem::command("Focus", Command::Focus(target.clone()))];
        // A session on another machine: what it can do there (archive, approve, interrupt, close).
        if let Some(r) = &pane.remote {
            let rename = pane.id.clone();
            items.push(MenuItem::run("Rename…", move |this, window, cx| this.start_rename(&rename, window, cx)));
            items.push(MenuItem::Separator);
            let branch = self.remote_worktree(&r.peer, &r.pane).map(|(_, branch)| branch);
            items.extend(self.convert_step(pane, cx));
            items.extend(super::connect_ui::remote_pane_menu(&r.peer, &r.pane, pane.status, self.remote_pane_archived(r).unwrap_or(pane.archived), branch.as_deref()));
            return items;
        }
        if pane.archived {
            items.push(MenuItem::command("Restore from archive", Command::Archive { target: target.clone(), restore: true }));
        } else if pane.headless {
            let pop = pane.id.clone();
            items.push(MenuItem::run("Pop out into pane", move |this, window, cx| this.pop_out_pane(&pop, window, cx)));
            items.push(MenuItem::command("Archive", Command::Archive { target: target.clone(), restore: false }));
        } else {
            items.push(MenuItem::command("Zoom", Command::Zoom(target.clone())).hint(keys(Command::Zoom(PaneRef::Focused))));
            items.push(MenuItem::commands("Show in overview", vec![Command::Focus(target.clone()), Command::View(ViewTarget::Set(View::Overview))]));
            if self.can_fold_back(pane) {
                let fold = pane.id.clone();
                items.push(MenuItem::run("Fold back into thread", move |this, _, cx| this.fold_back_pane(&fold, cx)));
            }
            items.push(MenuItem::command("Archive", Command::Archive { target: target.clone(), restore: false }));
        }
        let rename = pane.id.clone();
        items.push(MenuItem::run("Rename…", move |this, window, cx| this.start_rename(&rename, window, cx)));
        if pane.custom_title.is_some() {
            let reset = pane.id.clone();
            items.push(MenuItem::run("Reset name", move |this, _, cx| this.update_state(cx, |s| s.rename_pane(&reset, ""))));
        }
        items.push(MenuItem::Separator);
        if pane.status == AgentStatus::NeedsInput {
            items.push(MenuItem::command("Approve request", Command::Approve(target.clone())));
        }
        items.push(MenuItem::command(if agent { "Interrupt" } else { "Interrupt (Ctrl-C)" }, Command::Interrupt(target.clone())).hint(keys(Command::Interrupt(PaneRef::Focused))));
        if agent {
            let restart = pane.id.clone();
            let resumable = (pane.session_id.is_some() && provider.is_some_and(|p| !p.resume_session_args.is_empty()))
                || provider.is_some_and(|p| !p.resume_args.is_empty());
            items.push(MenuItem::run("Restart agent", move |this, _, cx| {
                this.update_state(cx, |s| {
                    if let Some(p) = s.pane_mut(&restart) {
                        p.resume = resumable;
                        p.prompt = None;
                    }
                });
                this.restart_pane(&restart, cx);
            }).tip(resumable.then(|| "Starts the agent again and resumes its session".into())));
            if provider.is_some_and(|p| p.model_arg.is_some()) {
                items.push(MenuItem::commands("Change model…", vec![Command::Focus(target.clone()), Command::Overlay { overlay: Overlay::Model, provider: None }]));
            }
            items.extend(self.convert_step(pane, cx));
        }
        items.push(MenuItem::Separator);
        let editor = MenuItem::command("Open in code editor", Command::EditorOpen { target: Some(target.clone()), editor: None }).hint(keys(Command::EditorOpen { target: Some(PaneRef::Focused), editor: None }));
        match &pane.worktree {
            Some(wt) => {
                items.push(MenuItem::command("Show changes", Command::ShowChanges(target.clone())));
                if self.review.reviews.iter().any(|r| r.pane_id == pane.id && r.status == ReviewStatus::Open) {
                    items.push(MenuItem::command("Open its review", Command::Overlay { overlay: Overlay::Review, provider: None }));
                }
                items.push(MenuItem::command(format!("Merge into {}…", wt.base), Command::MergeWorktree(target.clone())));
                items.push(MenuItem::Separator);
                items.push(editor);
                let (reveal, path, branch) = (wt.path.clone(), wt.path.clone(), wt.branch.clone());
                items.push(MenuItem::run(reveal_label(), move |_, _, _| reveal_path(&reveal)));
                items.push(MenuItem::choice("Copy", vec![
                    MenuChoice::new("Worktree path", move |this, _, cx| this.copy_with_toast(path.clone(), cx)).tip(wt.path.clone()),
                    MenuChoice::new("Branch name", move |this, _, cx| this.copy_with_toast(branch.clone(), cx)).tip(wt.branch.clone()),
                ]));
            }
            None => {
                items.push(editor);
                let (reveal, path) = (pane.cwd.clone(), pane.cwd.clone());
                items.push(MenuItem::run(reveal_label(), move |_, _, _| reveal_path(&reveal)));
                items.push(MenuItem::run("Copy folder path", move |this, _, cx| this.copy_with_toast(path.clone(), cx)));
            }
        }
        items.push(MenuItem::Separator);
        items.push(match &pane.worktree {
            // One close; with a worktree it then asks what to do with it.
            Some(_) => {
                let (keep, remove) = (pane.clone(), pane.clone());
                MenuItem::choice("Close", vec![
                    MenuChoice::new("Remove worktree", move |this, _, cx| this.run_discard(remove.clone(), cx).detach()).danger().tip("Close it and delete its worktree and branch (unmerged work is lost)"),
                    MenuChoice::new("Keep worktree", move |this, window, cx| this.execute(Command::Close(PaneRef::Id(keep.id.clone())), window, cx)).tip("Close it; the worktree stays on disk"),
                ]).danger()
            }
            None => MenuItem::command("Close", Command::Close(target)).hint(keys(Command::Close(PaneRef::Focused))).danger(),
        });
        items
    }

    fn pane_tooltip(&self, pane: &Pane, cx: &App) -> String {
        let s = self.state.read(cx);
        let name = s.provider_name(&pane.provider);
        let label = s.pane_label(pane);
        let progress = s.progress.get(&pane.id);
        let mut lines = vec![
            if label == name { name.clone() } else { format!("{name}: {label}") },
            format!("Status: {}{}", status_label(pane.status), if pane.archived { " · archived" } else { "" }),
        ];
        match Self::pane_badge(pane) {
            Some(b) => lines.push(format!("Model: {}", b.name)),
            None => lines.extend(pane.model.as_ref().map(|m| format!("Model: {m}"))),
        }
        lines.extend(progress.and_then(|p| p.percent).map(|n| format!("Progress: {n}%")));
        lines.extend(progress.and_then(|p| p.step.clone()).map(|a| format!("Activity: {a}")));
        lines.push(format!("Directory: {}", pane.cwd));
        lines.extend(checkout_details(&pane.cwd, self.sidebar.listings.get(&pane.cwd)));
        if pane.wants_worktree {
            lines.push("Worktree: creation pending".into());
        }
        lines.join("\n")
    }

    /// The agent's logo (`model_badge::thread_mark`) on a rounded tile, with its status as a dot in
    /// the corner (a spinner while it works). `key`: the pane, naming the spinner.
    pub(super) fn agent_tile(key: &str, mark: &str, status: AgentStatus, c: Colors) -> Div {
        div().relative().size(px(26.0)).flex_shrink_0().flex().items_center().justify_center().rounded(px(7.0)).bg(c.hover)
            .child(crate::ui::code_pickers::mark(c, mark, 14.0, 1.0))
            .when(mark != "shell", |d| {
                let color = status_color(status, &c);
                let dot = div().absolute().right(px(-2.0)).bottom(px(-2.0)).size(px(8.0));
                d.child(match status {
                    AgentStatus::Working => dot.child(crate::ui::code_view::dot_spinner(color, 8.0, SharedString::from(format!("tile-sp-{key}")))),
                    _ => dot.rounded_full().bg(color),
                })
            })
    }

    fn pane_badge(pane: &Pane) -> Option<ModelBadge> {
        model_badge(&pane.provider, pane.current_model.as_deref(), pane.model.as_deref())
    }

    /// Middle click on a session row closes it, like a browser tab.
    fn close_on_middle_click(id: String, cx: &Context<Self>) -> impl Fn(&MouseUpEvent, &mut Window, &mut App) + 'static {
        cx.listener(move |this, _, window, cx| {
            cx.stop_propagation();
            this.execute(Command::Close(PaneRef::Id(id.clone())), window, cx);
        })
    }

    fn thread_tooltip(&self, item: &ThreadItem, cx: &App) -> String {
        let s = self.state.read(cx);
        match &item.kind {
            ThreadKind::Pane { pane_id, .. } => {
                if let Some(pane) = s.pane(pane_id) {
                    let mut tip = self.pane_tooltip(pane, cx);
                    tip.push_str("\nClick to open · double-click to rename · middle-click to close");
                    return tip;
                }
                item.title.clone()
            }
            ThreadKind::Task { task_id, number, summary, .. } => {
                let mut lines = Vec::new();
                if let Some(task) = self.task(task_id) {
                    let goal = task.goal.chars().take(280).collect::<String>().trim().to_string();
                    if task.name.trim().is_empty() {
                        lines.push(format!("Task {number} · {goal}"));
                    } else {
                        lines.push(format!("Task {number} · {}", task.name.trim()));
                        if !goal.is_empty() {
                            lines.push(goal);
                        }
                    }
                } else {
                    lines.push(format!("Task {number} · {}", item.title));
                }
                let where_line = match &item.remote_machine {
                    Some(rm) => format!("Workspace: {} ({rm})", item.workspace),
                    None => format!("Workspace: {}", item.workspace),
                };
                lines.push(where_line);
                lines.push(format!("Status: {}", if item.question { "question" } else { item.status_label }));
                if let Some(b) = format_branch(item.branch.as_deref()) {
                    lines.push(format!("Branch: {b}"));
                }
                if !summary.trim().is_empty() {
                    lines.push(super::home_nav::one_line(summary));
                }
                if item.summary.total > 0 {
                    lines.push(format!("Sub-agents: {} ({})", item.summary.total, item.summary.text));
                    for sub in &item.sub_threads {
                        let model = sub.model.badge.as_ref().map_or_else(|| s.provider_name(&sub.provider), |b| b.name.clone());
                        let place = if sub.headless { "" } else { " · popped out" };
                        lines.push(format!("• {} · {model} ({}){place}", sub.name, status_label(sub.status)));
                    }
                }
                lines.push("Click to open thread · right-click for actions".into());
                lines.join("\n")
            }
        }
    }

    pub(super) fn thread_menu(&self, item: &ThreadItem, cx: &App) -> (Option<String>, Vec<MenuItem>) {
        let (title, mut items) = self.thread_menu_base(item, cx);
        if let Some(settle) = self.settle_menu_item(item).filter(|_| !items.is_empty()) {
            items.push(settle);
        }
        (title, arrange(items))
    }

    fn thread_menu_base(&self, item: &ThreadItem, cx: &App) -> (Option<String>, Vec<MenuItem>) {
        let s = self.state.read(cx);
        match &item.kind {
            ThreadKind::Pane { pane_id, .. } => {
                let Some(pane) = s.pane(pane_id) else { return (None, Vec::new()) };
                let title = pane.worktree.as_ref().map_or(pane.cwd.clone(), |t| t.branch.clone());
                (Some(title), self.pane_menu(pane, cx))
            }
            ThreadKind::Task { task_id, mode, stage, .. } => {
                let Some(task) = self.task(task_id).cloned() else { return (None, Vec::new()) };
                let live_panes: Vec<Pane> = task.panes.iter().filter_map(|p| s.pane(p)).filter(|p| !p.archived).cloned().collect();
                let id = task.id.clone();
                let orchestrated = *mode != TaskMode::Light;
                let mut items = if live_panes.len() == 1 {
                    let pane = &live_panes[0];
                    let mut items = self.pane_menu(pane, cx);
                    // The row shows the thread's title: rename the thread (and its pane with it).
                    let (rename_tid, rename_pid) = (id.clone(), pane.remote.is_none().then(|| pane.id.clone()));
                    for i in &mut items {
                        if matches!(i, MenuItem::Item { label, .. } if label == "Rename…") {
                            let (tid, pid) = (rename_tid.clone(), rename_pid.clone());
                            *i = MenuItem::run("Rename…", move |this, window, cx| this.start_rename_task(&tid, pid.clone(), window, cx));
                        }
                    }
                    let (thread, agent, open_pane) = (id.clone(), pane.id.clone(), pane.id.clone());
                    let mut first = vec![MenuItem::run("Open thread", move |this, _, cx| this.open_thread(&thread, Some(&agent), cx))];
                    if !pane.headless || pane.archived {
                        first.push(MenuItem::run("Open pane", move |this, window, cx| this.home_focus_pane(&open_pane, window, cx)));
                    }
                    if orchestrated {
                        let orch_id = id.clone();
                        first.push(MenuItem::run("Open main chat", move |this, _, cx| this.home_drill(&orch_id, Some(None), cx)));
                    }
                    items.splice(0..1, first);
                    items.push(MenuItem::Separator);
                    items.extend(self.task_menu(&task, None, cx).into_iter().filter(|i| {
                        !matches!(i, MenuItem::Item { label, .. } if label.starts_with("Open worktree") || label.starts_with("Merge ") || label == "Show in its workspace" || label == "Rename…" || label == "Archive thread…")
                    }));
                    items
                } else {
                    let open_id = id.clone();
                    let mut items = vec![MenuItem::run("Open thread", move |this, _, cx| this.open_thread(&open_id, None, cx))];
                    let headless: Vec<Pane> = live_panes.iter().filter(|p| p.headless).cloned().collect();
                    let popped: Vec<Pane> = live_panes.iter().filter(|p| !p.headless && self.can_fold_back(p)).cloned().collect();
                    if !headless.is_empty() {
                        let choices: Vec<MenuChoice> = headless
                            .iter()
                            .map(|p| {
                                let pid = p.id.clone();
                                MenuChoice::new(s.pane_label(p), move |this, window, cx| this.pop_out_pane(&pid, window, cx))
                            })
                            .collect();
                        items.push(MenuItem::choice("Pop out sub-agent", choices));
                    }
                    if !popped.is_empty() {
                        let choices: Vec<MenuChoice> = popped
                            .iter()
                            .map(|p| {
                                let pid = p.id.clone();
                                MenuChoice::new(s.pane_label(p), move |this, _, cx| this.fold_back_pane(&pid, cx))
                            })
                            .collect();
                        items.push(MenuItem::choice("Fold back into thread", choices));
                    }
                    items.push(MenuItem::Separator);
                    let target = live_panes
                        .iter()
                        .find(|p| p.status == AgentStatus::NeedsInput)
                        .or_else(|| live_panes.iter().find(|p| p.status == AgentStatus::Working))
                        .or_else(|| live_panes.last())
                        .map(|p| p.id.clone())
                        .or_else(|| self.overview_main_pane_id_readonly(&task, cx));
                    items.extend(self.task_menu(&task, target.as_deref(), cx));
                    items
                };
                // One "Close" for every thread: its pane, its task, its agents and worktrees,
                // asked about together in one dialog.
                let live_total = live_panes.len();
                let is_close = |i: &MenuItem| match i {
                    MenuItem::Item { label, .. } => matches!(label.as_str(), "Close" | "Discard worktree…" | "Close thread…"),
                    MenuItem::Choice { label, .. } => matches!(label.as_str(), "Close" | "Close task"),
                    MenuItem::Separator => false,
                };
                let at = items.iter().position(is_close);
                items.retain(|i| !is_close(i));
                if stage.open() {
                    let (tid, ttitle) = (id.clone(), super::sidebar::task_row_title(&task));
                    let sub_count = live_total.saturating_sub(1);
                    let close = MenuItem::run("Close", move |this, window, cx| this.confirm_close_thread(&tid, &ttitle, sub_count, window, cx))
                        .hint(commands::keys_for(&Command::Close(PaneRef::Focused), self.state.read(cx)))
                        .danger();
                    items.insert(at.unwrap_or(items.len()).min(items.len()), close);
                }
                // No doubled or dangling separators where the entries were.
                let mut tidy: Vec<MenuItem> = Vec::new();
                for i in items {
                    if matches!(i, MenuItem::Separator) && tidy.last().is_none_or(|l| matches!(l, MenuItem::Separator)) {
                        continue;
                    }
                    tidy.push(i);
                }
                while matches!(tidy.last(), Some(MenuItem::Separator)) {
                    tidy.pop();
                }
                let mut items = tidy;
                // Rename in this row, not in a thread header that may not be on screen.
                for i in &mut items {
                    if let MenuItem::Item { label, run, .. } = i
                        && label == "Rename…"
                    {
                        let inner = run.clone();
                        *run = std::rc::Rc::new(move |this: &mut Root, window: &mut Window, cx: &mut Context<Root>| {
                            inner(this, window, cx);
                            this.sidebar.rename_in_header = false;
                        });
                    }
                }
                if !stage.open() {
                    let drop_id = id.clone();
                    items.push(MenuItem::Separator);
                    items.push(
                        MenuItem::run("Remove from settled", move |this, _, cx| {
                            this.forget_thread(&drop_id, cx);
                        })
                        .danger(),
                    );
                }
                (Some(task.title()), items)
            }
        }
    }

    /// One calm thread row (task or standalone pane). Never expands into pane trees.
    pub(super) fn render_thread_row(&self, item: &ThreadItem, show_workspace: bool, c: Colors, cx: &mut Context<Self>) -> AnyElement {
        self.render_thread_row_with(item, show_workspace, ThreadDensity::Comfortable, c, cx)
    }

    /// [`Self::render_thread_row`] in `density`: Compact is one line (mark, title, PR, time,
    /// status) with the same id, tooltip, click, middle-click and menu as the two-line row.
    pub(super) fn render_thread_row_with(&self, item: &ThreadItem, show_workspace: bool, density: ThreadDensity, c: Colors, cx: &mut Context<Self>) -> AnyElement {
        let s = self.state.read(cx);
        let compact = density == ThreadDensity::Compact;
        let sidebar_width = s.sidebar_width as f32;
        let active = thread_row_active(item, s.view(), self.home.thread.as_deref(), s.focused_pane_id.as_deref());
        let mono = crate::fonts::mono(cx);
        // Built when the tooltip shows, not on every render of every row.
        let tip_root = cx.entity();
        let tip_item = item.clone();
        let status_pill = thread_status_pill(item, show_workspace, c);

        // A pane row renames its pane; a thread row its thread (`start_rename_task`'s key).
        let rename_key = match &item.kind {
            ThreadKind::Pane { pane_id, .. } => pane_id.clone(),
            ThreadKind::Task { task_id, .. } => super::thread_overview::thread_tile_id(task_id),
        };
        let renaming = self
            .sidebar
            .renaming
            .as_ref()
            .filter(|(id, _)| !self.sidebar.renaming_workspace && !self.sidebar.rename_in_header && *id == rename_key)
            .map(|(_, input)| input.clone());
        let hover_dir = match &item.kind {
            ThreadKind::Pane { pane_id, .. } => s.pane(pane_id).filter(|p| p.remote.is_none()).map(|p| p.cwd.clone()),
            ThreadKind::Task { .. } => item
                .workspace_id
                .as_deref()
                .and_then(|wid| s.workspaces.iter().find(|w| w.id == wid && w.is_user_workspace()))
                .map(|w| w.root_dir.clone()),
        };
        let fallback_branch = if item.branch.is_some() || item.is_no_project() {
            None
        } else if let ThreadKind::Pane { pane_id, .. } = &item.kind
            && let Some(rem) = s.pane(pane_id).and_then(|p| p.remote.as_ref())
        {
            self.connect
                .mirrors
                .get(&rem.peer)
                .and_then(|m| m.panes.iter().find(|p| p.id == rem.pane))
                .and_then(|p| p.branch.clone().or_else(|| p.head.clone()))
        } else if item.remote_machine.is_some() {
            // Its folder is on that machine, not the one here.
            None
        } else {
            hover_dir.as_deref().and_then(|dir| self.sidebar.heads.get(dir).cloned().flatten())
        };
        let foot_left = thread_subtitle_branch(item.branch.as_deref(), fallback_branch.as_deref()).unwrap_or_default();
        // A thread another one split off (split_threads.rs): "from <that thread>".
        let foot_left = match self.split_parent_of(item, cx) {
            Some(from) if foot_left.is_empty() => format!("from {from}"),
            Some(from) => format!("from {from} · {foot_left}"),
            None => foot_left,
        };
        let branch_pending = item.branch.is_none()
            && !item.is_no_project()
            && item.remote_machine.is_none()
            && hover_dir.as_deref().is_some_and(|dir| !dir.is_empty() && !self.sidebar.heads.contains_key(dir));
        let pr = super::pull_requests::pr_targets(s, item, &self.sidebar.heads)
            .iter()
            .find_map(|(dir, branch)| self.sidebar.prs.get(dir, branch))
            .cloned()
            .or_else(|| super::pull_requests::demo_pr(item.id.as_str()));
        let foot = has_foot_line(&foot_left, branch_pending);
        // Its own worktree's branch, else the folder's checkout.
        let foot_icon = if item.branch.is_some() { Icon::new(crate::assets::AppIcon::Worktree) } else { Icon::new(IconName::GitBranch) };
        let discs = |size: Pixels| div().debug_selector(|| "thread-discs".into()).flex_shrink_0().child(thread_model_discs(item, f32::from(size), c));
        let (title_discs, foot_discs) = if foot { (None, Some(discs(px(13.0)))) } else { (Some(discs(ICON_SM)), None) };
        let remote = item.remote_machine.as_deref().map(|machine| self.remote_mark(item.id.as_str(), machine, c));
        // Next to the project's name, else (its section names the project) next to the title.
        let (project_remote, title_remote) = if show_workspace { (remote, None) } else { (None, remote) };

        let title_key = match &item.kind {
            ThreadKind::Task { task_id, .. } => task_swap_key(task_id),
            ThreadKind::Pane { pane_id, .. } => pane_id.clone(),
        };
        let title_el: AnyElement = match renaming {
            Some(input) => div().flex_1().min_w_0().child(Input::new(&input)).into_any_element(),
            None => div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_size(T_MD)
                .line_height(px(18.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(if item.bucket == LifecycleBucket::Settled && !active { c.muted } else { c.fg })
                .child(super::title_swap::title("side", &title_key, &item.title))
                .into_any_element(),
        };

        let click_kind = item.kind.clone();
        let middle_kind = item.kind.clone();
        let middle_title = item.title.clone();
        let row_middle = move |this: &mut Self, _: &MouseUpEvent, window: &mut Window, cx: &mut Context<Self>| match &middle_kind {
            ThreadKind::Pane { pane_id, .. } => {
                cx.stop_propagation();
                this.close_pane_interactive(pane_id, window, cx);
            }
            ThreadKind::Task { task_id, stage, .. } if stage.open() => {
                cx.stop_propagation();
                let tid = task_id.clone();
                let sub_count = this.task(&tid).map_or(0, |t| t.panes.len().saturating_sub(1));
                this.confirm_close_thread(&tid, &middle_title, sub_count, window, cx);
            }
            _ => {}
        };
        let menu_item = item.clone();
        let settled_dim = item.bucket == LifecycleBucket::Settled && !active;

        let mut row = div()
            .id(thread_row_id(item))
            .flex()
            .when(!compact, |d| d.flex_col().gap(px(3.0)).px(SP_5).pt(px(7.0)).pb(SP_4))
            .when_some(list_metrics(density).row_h.filter(|_| compact), |d, h| d.items_center().gap(SP_3).h(h).px(SP_4))
            .rounded(px(9.0))
            .border_1()
            .cursor_pointer()
            .when(active, |d| d.bg(c.raised).border_color(c.border))
            .when(!active, |d| d.border_color(gpui_kit::transparent_black()).hover(move |d| d.bg(c.hover)))
            .when(settled_dim, |d| d.opacity(0.75))
            .tooltip(move |window, cx| {
                let tip = tip_root.read(cx).thread_tooltip(&tip_item, cx);
                Tooltip::new(tip).build(window, cx)
            })
            .when_some(hover_dir, |d, dir| {
                d.on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                    if *hovered {
                        this.refresh_listing(dir.clone(), cx);
                    }
                }))
            })
            .on_click(cx.listener(move |this, e: &ClickEvent, window, cx| match &click_kind {
                ThreadKind::Task { task_id, .. } => {
                    this.open_thread(task_id, None, cx);
                }
                ThreadKind::Pane { pane_id, .. } => {
                    if e.click_count() >= 2 {
                        this.start_rename(pane_id, window, cx);
                    } else {
                        this.home_focus_pane(pane_id, window, cx);
                    }
                }
            }))
            .on_mouse_up(MouseButton::Middle, cx.listener(row_middle))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, e: &MouseDownEvent, _, cx| {
                    let (title, items) = this.thread_menu(&menu_item, cx);
                    if !items.is_empty() {
                        this.open_menu(e.position, title, items, cx);
                    }
                }),
            );

        if compact {
            let slots = compact_row_slots(item, show_workspace, pr.as_ref().map(|p| p.number), sidebar_width);
            let lead = div()
                .debug_selector(|| "thread-mark".into())
                .size(ICON_SM)
                .flex_shrink_0()
                .flex()
                .items_center()
                .justify_center()
                .children(slots.mark.as_deref().map(|m| crate::ui::code_pickers::mark(c, m, f32::from(ICON_SM), 1.0)));
            let pr_chip = pr.map(|pr| pr_chip(item.id.as_str(), item.kind.clone(), pr, c, mono.clone(), cx));
            let time = slots.time.map(|t| div().flex_shrink_0().text_size(T_XS).text_color(c.subtle).child(t));
            let status = compact_status_icon(item, slots.status, c);
            return row
                .child(lead)
                .child(title_el)
                .children(item.remote_machine.as_deref().map(|machine| self.remote_mark(item.id.as_str(), machine, c)))
                .children(pr_chip)
                .children(time)
                .children(status)
                .into_any_element();
        }

        let pr_chip = pr.map(|pr| pr_chip(item.id.as_str(), item.kind.clone(), pr, c, mono.clone(), cx));
        if show_workspace {
            row = row
                .child(
                    div().flex().items_center().gap(SP_3).min_w_0().text_size(T_XS).text_color(c.subtle)
                        .child(project_badge(item, c))
                        .child(div().min_w_0().truncate().child(item.workspace.clone()))
                        .children(project_remote)
                        .child(div().flex_1())
                        .children(pr_chip)
                        .children(status_pill.map(|p| p.ml(SP_1))),
                )
                .child(div().flex().items_center().gap(SP_3).min_w_0().child(title_el).children(title_discs));
        } else {
            row = row.child(
                div().flex().items_center().gap(SP_3).min_w_0()
                    .child(title_el)
                    .children(title_remote)
                    .children(pr_chip)
                    .children(title_discs)
                    .children(status_pill),
            );
        }

        if let Some(discs) = foot_discs {
            row = row.child(
                div().flex().items_center().gap(SP_3).min_w_0().min_h(px(14.0)).mt(px(1.0)).text_size(px(10.5)).text_color(c.subtle)
                    .child(
                        div().flex_1().min_w_0().flex().items_center().gap(px(3.0)).font_family(mono)
                            .when(!foot_left.is_empty(), |d| d.child(foot_icon.size(px(11.0)).flex_shrink_0()))
                            .child(div().min_w_0().truncate().child(foot_left)),
                    )
                    .child(discs),
            );
        }

        row.into_any_element()
    }

    /// Calm muted row for an archived pane under the collapsible Archived section.
    fn render_archived_row(&self, ws_name: &str, is_no_project: bool, entry: &ArchivedPane, show_workspace: bool, c: Colors, cx: &mut Context<Self>) -> AnyElement {
        let s = self.state.read(cx);
        let pane = entry.pane;
        let active = s.view() == View::Archive && self.thread_ui.archive_open.as_deref() == Some(pane.id.as_str());
        let label = s.pane_label(pane);
        let branch = format_branch(pane.worktree.as_ref().map(|w| w.branch.as_str()));
        let mono = crate::fonts::mono(cx);
        let tip = self.pane_tooltip(pane, cx);
        let focus_id = pane.id.clone();
        let close_id = pane.id.clone();
        let menu_pane = pane.clone();

        let mut meta = Vec::new();
        if show_workspace && !is_no_project {
            meta.push(ws_name.to_string());
        }
        if let Some(n) = entry.task_number {
            meta.push(format!("Task {n}"));
        }
        if let Some(b) = branch {
            meta.push(b);
        }
        let sub = meta.join(" · ");

        div()
            .id(SharedString::from(format!("arch-{}", pane.id)))
            .flex()
            .flex_col()
            .gap(px(1.5))
            .px_2p5()
            .py(px(5.5))
            .rounded(R_MD)
            .cursor_pointer()
            .when(active, |d| d.bg(c.active).text_color(c.fg))
            .when(!active, |d| d.opacity(0.7).text_color(c.muted).hover(move |d| d.bg(c.hover).opacity(1.0).text_color(c.fg)))
            .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
            .on_click(cx.listener(move |this, _, window, cx| {
                this.execute(Command::Focus(PaneRef::Id(focus_id.clone())), window, cx);
            }))
            .on_mouse_up(MouseButton::Middle, Self::close_on_middle_click(close_id, cx))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, e: &MouseDownEvent, _, cx| {
                    let items = arrange(this.pane_menu(&menu_pane, cx));
                    let title = menu_pane.worktree.as_ref().map_or(menu_pane.cwd.clone(), |t| t.branch.clone());
                    this.open_menu(e.position, Some(title), items, cx);
                }),
            )
            .child(
                div().flex().items_center().gap_1p5().min_w_0()
                    .child(Icon::new(IconName::Archive).size(px(11.0)).flex_shrink_0().text_color(c.subtle))
                    .child(div().flex_1().min_w_0().truncate().text_size(T_SM).child(label)),
            )
            .when(!sub.is_empty(), |d| {
                d.child(div().pl(px(17.0)).truncate().font_family(mono).text_size(px(10.0)).text_color(c.subtle).child(sub))
            })
            .into_any_element()
    }

    /// Collapsible section header (`Ready`, `Working`, `Settled`, `Archived`).
    #[allow(clippy::too_many_arguments)]
    fn render_section_header(
        &self,
        id: &'static str,
        label: &'static str,
        count: usize,
        open: bool,
        persist_key: &'static str,
        default_open: bool,
        first: bool,
        c: Colors,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let m = list_metrics(ThreadDensity::read(self.state.read(cx)));
        // A section below another starts with a hairline, midway in the gap between them.
        let half_pad = px(section_header_top_pad(first).min(m.section_gap) / 2.0);
        let header = div()
            .id(id)
            .flex()
            .items_center()
            .justify_between()
            .h(m.section_h)
            .pl(SP_5)
            .pr(SP_3)
            .mt(half_pad)
            .rounded(R_SM)
            .text_size(T_XS)
            .font_weight(FontWeight::MEDIUM)
            .text_color(c.subtle)
            .cursor_pointer()
            .hover(move |d| d.text_color(c.muted))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.update_state(cx, |s| toggle_section(s, persist_key, default_open));
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|this, e: &MouseDownEvent, _, cx| {
                    let items = this.sidebar_menu(cx);
                    this.open_menu(e.position, Some("Sidebar".into()), items, cx);
                }),
            )
            // Small caps: the group names read as labels, not as rows.
            .child(label.to_uppercase())
            .child(
                div().flex().items_center().gap(SP_2)
                    .child(super::settings_kit::count_pill(c, count, false))
                    .child(Icon::new(if open { IconName::ChevronDown } else { IconName::ChevronRight }).size(ICON_XS).opacity(0.7)),
            );
        div().flex().flex_col().mt(half_pad).when(!first, |d| d.child(section_separator(c))).child(header).into_any_element()
    }

    /// The sidebar's own menu (right-click on a section header): row density and grouping.
    fn sidebar_menu(&self, cx: &App) -> Vec<MenuItem> {
        let s = self.state.read(cx);
        let compact = ThreadDensity::read(s) == ThreadDensity::Compact;
        let grouping = ThreadGrouping::read(s);
        vec![
            MenuItem::run("Compact threads", move |this, window, cx| {
                let density = if compact { ThreadDensity::Comfortable } else { ThreadDensity::Compact };
                this.execute(Command::SetThreadDensity(density), window, cx);
            })
            .checked(compact),
            MenuItem::Separator,
            MenuItem::run("Group by lifecycle", |this, _, cx| this.update_state(cx, |s| ThreadGrouping::Lifecycle.write(s))).checked(grouping == ThreadGrouping::Lifecycle),
            MenuItem::run("Group by workspace", |this, _, cx| this.update_state(cx, |s| ThreadGrouping::Workspace.write(s))).checked(grouping == ThreadGrouping::Workspace),
        ]
    }

    fn count_badge(n: usize, c: Colors) -> Div {
        div().min_w(px(15.0)).h(px(15.0)).px(SP_1).flex().items_center().justify_center().rounded_full().bg(c.accent).border_2().border_color(c.app).text_size(px(9.0)).font_weight(FontWeight::SEMIBOLD).text_color(c.on_accent).child(n.to_string())
    }

    /// Agents waiting for you, in every workspace (used by collapsed rail).
    fn waiting_panes(&self, cx: &App) -> Vec<Pane> {
        self.state.read(cx).all_panes().filter(|p| !p.archived && p.provider != "shell" && p.status == AgentStatus::NeedsInput).cloned().collect()
    }

    fn open_reviews(&self, cx: &App) -> usize {
        let s = self.state.read(cx);
        let everywhere = matches!(s.view(), View::Overview | View::Home);
        self.review.reviews.iter().filter(|r| r.status == ReviewStatus::Open && (everywhere || r.remote.is_some() || r.workspace_id == s.active_workspace_id)).count()
    }

    pub(super) fn render_sidebar(&mut self, threads: &threads::ThreadList, c: &Colors, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let c = *c;
        let search_input = self.ensure_sidebar_search(window, cx);
        let query = search_input.read(cx).value().to_string();
        let searching = !query.trim().is_empty();
        let needs_you = threads.needs_you_count();
        let review_count = self.open_reviews(cx);
        let teams_row = self.render_teams_nav(false, c, cx);

        let s = self.state.read(cx);
        let keys = |cmd: Command| commands::keys_for(&cmd, s);
        let with_keys = |label: &str, k: Option<String>| k.map_or(label.to_string(), |k| format!("{label} ({k})"));
        let home_tip = with_keys("Home: cross-project orchestrator", keys(Command::View(ViewTarget::Set(View::Home))));
        let new_thread_tip = with_keys("New thread", keys(Command::NewThread { workspace_id: None }));
        let settings_tip = with_keys("Settings", keys(Command::Settings(None)));

        let view = s.view();
        let home_on = view == View::Home && self.home.thread.is_none();
        let grouping = ThreadGrouping::read(s);
        let active_ws = s.active_workspace_id.clone();

        // Top row 1: clean full-width Home row with compact "N needs you" badge when any thread awaits.
        let home_row = div()
            .id("nav-home")
            .flex()
            .items_center()
            .justify_between()
            .gap(SP_5)
            .px(SP_5)
            .h(H_NAV)
            .rounded(px(9.0))
            .border_1()
            .cursor_pointer()
            .text_size(T_MD)
            .when(home_on, |d| d.bg(c.raised).border_color(c.border).text_color(c.fg))
            .when(!home_on, |d| d.border_color(gpui_kit::transparent_black()).text_color(c.muted).hover(move |d| d.bg(c.hover).text_color(c.fg)))
            .tooltip(move |window, cx| Tooltip::new(home_tip.clone()).build(window, cx))
            .on_click(cx.listener(|this, _, window, cx| {
                this.open_home_chat(window, cx);
            }))
            .child(
                div().flex().items_center().gap(SP_5)
                    .child(Icon::new(IconName::House).size(ICON))
                    .child("Home"),
            )
            .when(needs_you > 0, |d| {
                d.child(
                    div()
                        .id("nav-home-needs-you")
                        .flex()
                        .items_center()
                        .gap(SP_2)
                        .px(SP_3)
                        .h(px(20.0))
                        .rounded(R_SM)
                        .text_size(T_XS)
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(c.warning)
                        .cursor_pointer()
                        .hover(move |d| d.bg(c.hover))
                        .tooltip(|window, cx| Tooltip::new("Jump to next thread needing your input").build(window, cx))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(|this, _, window, cx| {
                            cx.stop_propagation();
                            this.execute(Command::NextAttention, window, cx);
                        }))
                        .child(div().size(px(6.0)).rounded_full().bg(c.warning))
                        .child(format!("{needs_you} needs you")),
                )
            });

        // Lifecycle mode only: the project filter (button in the search row, popover on click).
        let machines = self.machine_statuses();
        let filters = (grouping == ThreadGrouping::Lifecycle).then(|| threads::workspace_filters_with(s, threads, &machines));
        let active_filter: Option<String> = filters.as_ref().and_then(|f| threads::active_filter(f, self.sidebar.filter_workspace.as_deref()));
        let filter_dirs: Vec<String> = filters
            .iter()
            .flatten()
            .filter_map(|f| f.local_workspace_id.as_deref())
            .filter_map(|wid| s.workspaces.iter().find(|w| w.id == wid).map(|w| w.root_dir.clone()))
            .collect();
        if let Some(f) = filters {
            self.sidebar.filters = f;
        }
        let filter_on = grouping == ThreadGrouping::Lifecycle;
        let filter_tip = match &active_filter {
            Some(key) => format!("Showing {} only · change the project filter", self.filter_label(key)),
            None => "Filter threads by project".to_string(),
        };
        // The tools inside the search box: 22px, so they sit in its 28px with a pixel to spare.
        const TOOL: Pixels = px(22.0);
        let filter_button = filter_on.then(|| {
            let on = active_filter.is_some();
            div()
                .id("sidebar-filter")
                .size(TOOL)
                .flex_shrink_0()
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(5.0))
                .cursor_pointer()
                .when(on, |d| d.bg(c.accent_soft).text_color(c.accent).hover(move |d| d.bg(c.active)))
                .when(!on, |d| d.text_color(c.muted).hover(move |d| d.bg(c.hover).text_color(c.fg)))
                .tooltip(move |window, cx| Tooltip::new(filter_tip.clone()).build(window, cx))
                .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                    if *hovered {
                        for dir in &filter_dirs {
                            this.refresh_listing(dir.clone(), cx);
                        }
                    }
                }))
                .on_click(cx.listener(|this, e: &ClickEvent, _, cx| {
                    // Just under the button, not over it.
                    let at = e.position();
                    this.open_thread_filter(point(at.x - px(6.0), at.y + px(16.0)), cx)
                }))
                .child(Icon::new(IconName::ListFilter).size(ICON_SM))
        });

        // Top row 2: one box: the search field, then the folder (add workspace), the project
        // filter (Lifecycle only) and new thread inside it, after a hairline.
        let clear_search_input = search_input.clone();
        let search_focused = search_input.read(cx).focus_handle(cx).is_focused(window);
        let search_row = crate::ui::kit::focused(
            div()
                .flex()
                .items_center()
                .gap(SP_3)
                .h(H_BTN)
                .mt(SP_3)
                .mb(SP_1)
                .pl(SP_4)
                .pr(px(2.0))
                .rounded(R_SM)
                .bg(c.raised)
                .border_1()
                .border_color(c.border_strong)
                .text_color(c.subtle)
                .child(Icon::new(IconName::Search).size(ICON_SM).flex_shrink_0().text_color(c.subtle))
                .child(div().flex_1().min_w_0().child(Input::new(&search_input).appearance(false).text_size(T_MD)))
                .when(!query.is_empty(), |d| {
                    d.child(
                        div()
                            .id("sidebar-search-clear")
                            .size(px(20.0))
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(px(5.0))
                            .text_color(c.subtle)
                            .cursor_pointer()
                            .hover(move |d| d.bg(c.hover).text_color(c.fg))
                            .tooltip(|window, cx| Tooltip::new("Clear search (Esc)").build(window, cx))
                            .on_click(cx.listener(move |_, _, window, cx| {
                                clear_search_input.update(cx, |i, cx| i.set_value("", window, cx));
                                cx.notify();
                            }))
                            .child(Icon::new(IconName::X).size(px(11.0))),
                    )
                })
                .child(div().w(px(1.0)).h(px(14.0)).flex_shrink_0().bg(c.border_strong))
                .child(
                    div()
                        .flex()
                        .flex_shrink_0()
                        .items_center()
                        .child(
                            crate::ui::kit::icon_button(c, "new-workspace", true)
                                .size(TOOL)
                                .tooltip(|window, cx| Tooltip::new("Add workspace…").build(window, cx))
                                .on_click(cx.listener(|this, _, window, cx| this.execute(Command::WorkspaceCreate, window, cx)))
                                .child(Icon::new(IconName::FolderPlus).size(ICON_SM)),
                        )
                        .children(filter_button)
                        .child(
                            crate::ui::kit::icon_button(c, "sidebar-new-thread", true)
                                .size(TOOL)
                                .tooltip(move |window, cx| Tooltip::new(new_thread_tip.clone()).build(window, cx))
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.execute(Command::NewThread { workspace_id: None }, window, cx);
                                }))
                                .child(Icon::new(IconName::Plus).size(ICON_SM)),
                        ),
                ),
            c,
            search_focused,
        );

        let top = div()
            .flex()
            .flex_col()
            .gap(SP_1)
            .pt(SP_2)
            .child(home_row)
            .children(teams_row)
            .child(search_row);

        // Main list: 100% threads in Lifecycle or Workspace mode.
        self.begin_group_list(threads, cx);
        let metrics = list_metrics(ThreadDensity::read(self.state.read(cx)));
        let mut body = div().flex().flex_col().gap(metrics.row_gap);
        let mut has_leading_content = false;
        let expanded_worktrees = expanded_list(s, EXPANDED_WORKTREES);
        let settled_open = searching || section_open(s, "settled", false);
        // "Settled" and "Archived" sit at the bottom, below the scrolling list.
        let mut dock: Vec<DockSection> = Vec::new();

        match grouping {
            ThreadGrouping::Lifecycle => {
                let sections = threads::lifecycle_sections(threads, &query, active_filter.as_deref());
                let ready_open = searching || section_open(s, "ready", true);
                let working_open = searching || section_open(s, "working", true);
                let needs_open = searching || section_open(s, "needs", true);
                if let Some(strip) = self.render_machine_strip(active_filter.as_deref(), c, cx) {
                    body = body.child(strip);
                }

                // Threads waiting for you get a section of their own, above the rest.
                let waits = |t: &&&ThreadItem| t.status == ThreadStatus::NeedsYou;
                let needs: Vec<&ThreadItem> = sections.ready.iter().chain(&sections.working).filter(waits).copied().collect();
                let ready: Vec<&ThreadItem> = sections.ready.iter().filter(|t| !waits(t)).copied().collect();
                let working: Vec<&ThreadItem> = sections.working.iter().filter(|t| !waits(t)).copied().collect();
                // A group counts once, where its card shows.
                let (needs_n, ready_n, working_n) = (self.entry_count(&needs, cx), self.entry_count(&ready, cx), self.entry_count(&working, cx));
                if !needs.is_empty() {
                    body = body.child(self.render_section_header("sec-needs", "Needs you", needs_n, needs_open, "needs", true, !has_leading_content, c, cx));
                    has_leading_content = true;
                    if needs_open {
                        for item in &needs {
                            body = body.children(self.render_thread_entry(item, true, threads, c, cx));
                        }
                    }
                }
                if !ready.is_empty() {
                    body = body.child(self.render_section_header("sec-ready", "Ready", ready_n, ready_open, "ready", true, !has_leading_content, c, cx));
                    has_leading_content = true;
                    if ready_open {
                        for item in &ready {
                            body = body.children(self.render_thread_entry(item, true, threads, c, cx));
                        }
                    }
                }
                if !working.is_empty() || (ready.is_empty() && needs.is_empty()) {
                    body = body.child(self.render_section_header("sec-working", "Working", working_n, working_open, "working", true, !has_leading_content, c, cx));
                    if working_open {
                        if working.is_empty() && ready.is_empty() && needs.is_empty() {
                            let empty = match (&active_filter, searching) {
                                (Some(key), true) => format!("No matching threads in {}", self.filter_label(key)),
                                (Some(key), false) => format!("No threads in {}", self.filter_label(key)),
                                (None, true) => "No matching threads".to_string(),
                                (None, false) => "No active threads".to_string(),
                            };
                            body = body.child(
                                div().px_2p5().py_3().flex().flex_col().items_start().gap_1p5().text_size(px(11.5)).text_color(c.subtle)
                                    .child(empty)
                                    .when(active_filter.is_some(), |d| {
                                        d.child(
                                            div().id("sidebar-filter-show-all").h(px(22.0)).px_2().flex().items_center().rounded(R_SM).border_1().border_color(c.edge)
                                                .text_size(T_XS).font_weight(FontWeight::MEDIUM).text_color(c.muted).cursor_pointer()
                                                .hover(move |d| d.bg(c.hover).text_color(c.fg))
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    this.sidebar.filter_workspace = None;
                                                    cx.notify();
                                                }))
                                                .child("Show all projects"),
                                        )
                                    }),
                            );
                        } else {
                            for item in &working {
                                body = body.children(self.render_thread_entry(item, true, threads, c, cx));
                            }
                        }
                    }
                }
                if !sections.settled.is_empty() {
                    let header = self.render_section_header("sec-settled", "Settled", sections.settled.len(), settled_open, "settled", false, true, c, cx);
                    let mut rows = Vec::new();
                    if settled_open {
                        for item in &sections.settled {
                            rows.extend(self.render_thread_entry(item, true, threads, c, cx));
                        }
                    }
                    dock.push(DockSection { id: "sidebar-settled-rows", header, rows });
                }
                // Worktrees disclosure when explicitly toggled (Toggle worktrees command).
                if !searching && !expanded_worktrees.is_empty() {
                    let wt_workspaces: Vec<Workspace> = self
                        .state
                        .read(cx)
                        .workspaces
                        .iter()
                        .filter(|w| w.is_user_workspace() && expanded_worktrees.contains(&w.id))
                        .cloned()
                        .collect();
                    for ws in &wt_workspaces {
                        if let Some(wt_list) = self.render_worktree_list(ws, c, cx) {
                            body = body.child(div().px_1().child(wt_list));
                        }
                    }
                }
            }
            ThreadGrouping::Workspace => {
                let (ws_sections, settled) = threads::workspace_sections(self.state.read(cx), threads, &query);
                let user_ws_positions: Vec<String> = self.state.read(cx).workspaces.iter().map(|w| w.id.clone()).collect();
                let card_fill = card_bg(c);
                let mut cards = div().flex().flex_col().gap_1p5();
                let mut any_live_section = false;
                for (idx, sec) in ws_sections.iter().enumerate() {
                    any_live_section = true;
                    let (open, local_ws) = {
                        let s = self.state.read(cx);
                        (
                            searching || section_open(s, &sec.key, true),
                            sec.workspace_id.as_deref().and_then(|wid| s.workspaces.iter().find(|w| w.id == wid).cloned()),
                        )
                    };
                    // A paired machine's workspace: its menu is the machine's.
                    let remote_ws = local_ws.as_ref().and_then(|w| w.remote.clone());
                    let local_ws = local_ws.filter(|w| w.remote.is_none());
                    let machine = sec.remote_machine.as_deref().and_then(|m| self.machine_named(m));
                    // The machine's chip: its card on hover, its menu on click.
                    let machine_chip = sec.remote_machine.as_deref().map(|rm| match self.machine_view_named(rm) {
                        Some(m) => self.machine_chip(&m, super::machines::ChipSize::Xs, false, SharedString::from(format!("ws-machine-{}", sec.key)), c, cx).into_any_element(),
                        None => super::machines::named_pill(SharedString::from(format!("ws-machine-{}", sec.key)), rm, c).into_any_element(),
                    });
                    let sec_count = self.entry_count(&sec.threads, cx);
                    let is_active_ws = sec.workspace_id.as_deref() == Some(active_ws.as_str());
                    let framed = workspace_card_framed(open, is_active_ws);
                    let renaming_ws = sec
                        .workspace_id
                        .as_deref()
                        .and_then(|wid| self.sidebar.renaming.as_ref().filter(|(id, _)| self.sidebar.renaming_workspace && id == wid))
                        .map(|(_, input)| input.clone());

                    let badge: AnyElement = if sec.is_no_project {
                        div().size(px(16.0)).flex_shrink_0().flex().items_center().justify_center().rounded(px(4.0)).bg(c.hover)
                            .child(Icon::new(IconName::Sparkles).size(px(10.0)).text_color(c.muted))
                            .into_any_element()
                    } else {
                        let color = hsla(name_hue(&sec.name) / 360.0, 0.65, 0.62, 1.0);
                        div().size(px(16.0)).flex_shrink_0().flex().items_center().justify_center().rounded(px(4.0))
                            .bg(Hsla { a: 0.18, ..color })
                            .text_size(px(9.0)).font_weight(FontWeight::BOLD).text_color(color)
                            .child(monogram(&sec.name))
                            .into_any_element()
                    };

                    let toggle_key = sec.key.clone();
                    let switch_ws = sec.workspace_id.clone();
                    let tip = local_ws.as_ref().map(|ws| {
                        let agents: Vec<AgentStatus> = ws.panes.iter().filter(|p| !p.archived && p.provider != "shell").map(|p| p.status).collect();
                        workspace_tooltip(ws, self.sidebar.listings.get(&ws.root_dir), open, &agents, "Click to collapse · double-click to open · right-click for actions")
                    });
                    let hover_dir = local_ws.as_ref().map(|w| w.root_dir.clone());
                    let drag_info = local_ws.as_ref().map(|w| (w.id.clone(), w.name.clone(), user_ws_positions.iter().position(|id| id == &w.id).unwrap_or(idx)));

                    let mut hdr = div()
                        .id(SharedString::from(format!("ws-hdr-{idx}")))
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap_1p5()
                        .px_2()
                        .py(px(6.0))
                        .when(open, |d| d.rounded_t(px(10.0)))
                        .when(!open, |d| d.rounded(px(10.0)))
                        .cursor_pointer()
                        .text_size(T_SM)
                        .when(framed, |d| d.text_color(c.fg).font_weight(FontWeight::SEMIBOLD))
                        .when(!framed, |d| d.text_color(c.muted).font_weight(FontWeight::MEDIUM))
                        .hover(move |d| d.bg(c.hover).text_color(c.fg))
                        .when_some(tip, |d, t| d.tooltip(move |window, cx| Tooltip::new(t.clone()).build(window, cx)))
                        .when_some(hover_dir, |d, dir| {
                            d.on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                                if *hovered {
                                    this.refresh_listing(dir.clone(), cx);
                                }
                            }))
                        })
                        .on_click(cx.listener(move |this, e: &ClickEvent, window, cx| {
                            if e.click_count() >= 2
                                && let Some(wid) = &switch_ws
                            {
                                this.execute(Command::WorkspaceSwitch(wid.clone()), window, cx);
                                return;
                            }
                            let k = toggle_key.clone();
                            this.update_state(cx, |s| toggle_section(s, &k, true));
                        }))
                        .when_some(local_ws.clone(), |d, ws| {
                            d.on_mouse_down(MouseButton::Right, cx.listener(move |this, e: &MouseDownEvent, _, cx| {
                                let items = with_icons(this.workspace_menu(&ws, cx));
                                this.open_menu(e.position, Some(ws.root_dir.clone()), items, cx);
                            }))
                        })
                        .when_some(remote_ws.filter(|_| machine.as_ref().is_some_and(|m| m.1)), |d, rw| {
                            let title = sec.name.clone();
                            d.on_mouse_down(MouseButton::Right, cx.listener(move |this, e: &MouseDownEvent, _, cx| {
                                let items = with_icons(this.machine_menu(&rw.peer, Some(&rw.workspace)));
                                this.open_menu(e.position, Some(title.clone()), items, cx);
                            }))
                        })
                        .child(
                            div().flex().items_center().gap_1p5().min_w_0()
                                .child(badge)
                                .child(match renaming_ws {
                                    Some(input) => div().flex_1().min_w_0().child(Input::new(&input).appearance(false).text_size(T_SM)).into_any_element(),
                                    None => div().truncate().child(sec.name.clone()).into_any_element(),
                                })
                                .when(is_active_ws, |d| {
                                    let dot_color = hsla(name_hue(&sec.name) / 360.0, 0.65, 0.62, 1.0);
                                    d.child(div().size(px(5.5)).flex_shrink_0().rounded_full().bg(dot_color))
                                })
                                .children(machine_chip),
                        )
                        .child(
                            div().flex().items_center().gap_1().flex_shrink_0().text_size(px(10.5)).font_weight(FontWeight::NORMAL).text_color(c.subtle)
                                .child(sec_count.to_string())
                                .child(Icon::new(if open { IconName::ChevronDown } else { IconName::ChevronRight }).size(px(11.5))),
                        );

                    if let Some((drag_id, drag_label, drop_idx)) = drag_info {
                        hdr = hdr
                            .on_drag(DraggedRow { id: drag_id, label: drag_label, workspace: true, c }, |row, _, _, cx| cx.new(|_| row.clone()))
                            .drag_over::<DraggedRow>(move |d, dragged, _, _| if dragged.workspace { d } else { d })
                            .on_drop(cx.listener(move |this, dragged: &DraggedRow, _, cx| {
                                if !dragged.workspace {
                                    return;
                                }
                                let id = dragged.id.clone();
                                this.update_state(cx, |s| {
                                    if let Some(from) = s.workspaces.iter().position(|w| w.id == id) {
                                        move_item(&mut s.workspaces, from, drop_idx);
                                    }
                                });
                            }));
                    }

                    let mut card = div()
                        .relative()
                        .rounded(px(10.0))
                        .border_1()
                        .border_color(if framed { c.edge } else { gpui_kit::transparent_black() })
                        .when(framed, |d| d.bg(card_fill))
                        .child(hdr);

                    if open {
                        let mut inner = div().flex().flex_col().gap(metrics.row_gap).p_1();
                        if sec.threads.is_empty() && !searching {
                            if let Some(wid) = sec.workspace_id.clone() {
                                inner = inner.child(
                                    div()
                                        .id(SharedString::from(format!("ws-empty-{wid}")))
                                        .flex()
                                        .items_center()
                                        .gap_1p5()
                                        .px_2p5()
                                        .py(px(5.0))
                                        .rounded(px(7.0))
                                        .text_size(px(11.5))
                                        .text_color(c.subtle)
                                        .cursor_pointer()
                                        .hover(move |d| d.bg(c.hover).text_color(c.fg))
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            this.execute(Command::NewThread { workspace_id: Some(wid.clone()) }, window, cx);
                                        }))
                                        .child(Icon::new(IconName::Plus).size(px(11.0)))
                                        .child("New thread"),
                                );
                            }
                        } else {
                            for item in &sec.threads {
                                inner = inner.children(self.render_thread_entry(item, false, threads, c, cx));
                            }
                        }
                        if !searching
                            && let Some(ws) = local_ws.as_ref()
                            && expanded_worktrees.contains(&ws.id)
                            && let Some(wt_list) = self.render_worktree_list(ws, c, cx)
                        {
                            inner = inner.child(wt_list);
                        }
                        card = card.child(inner);
                    }
                    cards = cards.child(card);
                }
                if any_live_section {
                    body = body.child(cards);
                }
                if !any_live_section && searching {
                    body = body.child(div().px_2p5().py_3().text_size(px(11.5)).text_color(c.subtle).child("No matching threads"));
                }
                if !settled.is_empty() {
                    let header = self.render_section_header("sec-settled", "Settled", settled.len(), settled_open, "settled", false, true, c, cx);
                    let mut rows = Vec::new();
                    if settled_open {
                        for item in &settled {
                            rows.extend(self.render_thread_entry(item, true, threads, c, cx));
                        }
                    }
                    dock.push(DockSection { id: "sidebar-settled-rows", header, rows });
                }
            }
        }

        // Archived panes (quiet collapsible section, reachable in both grouping modes).
        let archived_filter = (grouping == ThreadGrouping::Lifecycle).then_some(active_filter.as_deref()).flatten();
        let (archived, archived_open): (Vec<(String, bool, Pane, Option<u32>)>, bool) = {
            let s = self.state.read(cx);
            // One row (and one count) per thread, like the Archived view.
            let list = one_per_thread(filter_archived_panes(s, &self.home.tasks, &query, archived_filter), |(_, e)| e.task_id.clone())
                .into_iter()
                .map(|(ws, entry)| (ws.name.clone(), ws.is_no_project(), entry.pane.clone(), entry.task_number))
                .collect();
            (list, searching || section_open(s, "archived", false))
        };
        if !archived.is_empty() {
            // The dock draws the line between it and Settled.
            let header = self.render_section_header("sec-archived", "Archived", archived.len(), archived_open, "archived", false, true, c, cx);
            let mut rows = Vec::new();
            if archived_open {
                for (ws_name, is_no_project, pane, task_number) in &archived {
                    rows.push(self.render_archived_row(ws_name, *is_no_project, &ArchivedPane { pane, task_number: *task_number, task_id: None }, true, c, cx));
                }
            }
            dock.push(DockSection { id: "sidebar-archived-rows", header, rows });
        }

        let footer = self.render_sidebar_footer(false, review_count, &settings_tip, c, cx);
        let ungroup_zone = self.render_ungroup_zone(c, cx);
        let width = px(self.state.read(cx).sidebar_width as f32);
        div()
            .w(width)
            .h_full()
            .flex_shrink_0()
            .flex()
            .flex_col()
            .overflow_hidden()
            .child(top)
            .child(
                div()
                    .id("sidebar-list")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .pt(px(SIDEBAR_LIST_INSET))
                    .pb_3()
                    // A grouped thread dropped on empty space leaves its group.
                    .on_drop(cx.listener(|this, dragged: &super::thread_groups::DraggedThread, _, cx| this.drop_on_list(dragged, cx)))
                    .child(body)
                    .children(ungroup_zone),
            )
            .children(render_dock(dock, metrics.row_gap, c))
            .child(footer)
    }

    /// Quiet utility strip (Sessions · Review · History · Add workspace) above logo, version,
    /// update button, theme toggle, WinferConnect and settings.
    fn render_sidebar_footer(&self, rail: bool, review_count: usize, settings_tip: &str, c: Colors, cx: &mut Context<Self>) -> Div {
        let s = self.state.read(cx);
        let keys = |cmd: Command| commands::keys_for(&cmd, s);
        let overlay = |o: Overlay| Command::Overlay { overlay: o, provider: None };
        let with_keys = |label: &str, k: Option<String>| k.map_or(label.to_string(), |k| format!("{label} ({k})"));
        let progress_tip = with_keys("Session progress", keys(overlay(Overlay::Progress)));
        let review_tip = with_keys("Review finished work", keys(overlay(Overlay::Review)));
        let history_tip = with_keys("Merged features", keys(overlay(Overlay::History)));
        let theme_id = s.theme.clone();
        let def = theme::theme_by_id(&theme_id);
        let pair = theme::theme_by_id(&def.pair).name.clone();
        let dark = def.mode == "dark";
        // The updates dialog's button: an update for this machine or a paired one, or one under way.
        let update = self.updates.available.as_ref().map(|a| a.version.clone());
        let own_install = self.updates.is_installing();
        let install_pct = self.updates.install_percent();
        let updating_machines = self.updating_machines();
        let installing = own_install || updating_machines;
        let machines = self.machines_to_update();
        let news = update.is_some() || updating_machines || !machines.is_empty();
        let settings_tip = settings_tip.to_string();
        let icon_button = move |id: &'static str| crate::ui::kit::icon_button(c, id, true);
        let update_button = news.then(|| {
            let tip = match (update, install_pct, machines.as_slice()) {
                (Some(version), Some(pct), _) => format!("Installing winfer {version} ({pct}%)…"),
                (Some(version), None, _) if own_install => format!("Installing winfer {version}…"),
                _ if updating_machines => "Updating paired machines…".to_string(),
                (Some(version), ..) => format!("Update to winfer {version}"),
                (None, _, [(m, _)]) => format!("Updates for {}", m.name),
                (None, _, more) => format!("Updates for {} machines", more.len()),
            };
            let icon: AnyElement = if installing {
                super::updates_ui::spinning_icon(IconName::LoaderCircle, 12.0, None, "sidebar-update-spin").into_any_element()
            } else {
                Icon::new(IconName::Download).size(px(12.0)).into_any_element()
            };
            let dot = div().absolute().top(px(-2.0)).right(px(-2.0)).size(px(7.0)).rounded_full().bg(c.accent).border_2().border_color(c.panel);
            let dot: AnyElement = if installing {
                dot.with_animation("sidebar-update-dot", Animation::new(Duration::from_millis(1200)).repeat().with_max_fps(30.0), |d, t| {
                    d.opacity(0.4 + 0.6 * (0.5 + 0.5 * (t * std::f32::consts::TAU).sin()))
                }).into_any_element()
            } else {
                dot.into_any_element()
            };
            div().id("sidebar-update").relative().size(px(24.0)).flex_shrink_0().flex().items_center().justify_center().rounded(px(7.0)).bg(Hsla { a: 0.14, ..c.accent }).text_color(c.accent).cursor_pointer()
                .hover(move |d| d.bg(Hsla { a: 0.24, ..c.accent }))
                .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                .on_click(cx.listener(|this, _, window, cx| this.execute(Command::ShowUpdates, window, cx)))
                .child(icon)
                .child(dot)
        });
        let theme_button = icon_button("theme-toggle")
            .tooltip(move |window, cx| Tooltip::new(format!("Switch to {pair} (more themes in Settings)")).build(window, cx))
            .on_click(cx.listener(|this, _, window, cx| {
                let next = theme::theme_by_id(&this.state.read(cx).theme).pair.clone();
                this.execute(Command::Theme(next), window, cx);
            }))
            .child(Icon::new(if dark { IconName::Sun } else { IconName::Moon }).size(ICON_SM));
        let settings_button = icon_button("settings-button")
            .tooltip(move |window, cx| Tooltip::new(settings_tip.clone()).build(window, cx))
            .on_click(cx.listener(|this, _, window, cx| this.execute(Command::Settings(None), window, cx)))
            .child(Icon::new(crate::assets::AppIcon::Gear).size(crate::theme::ICON_SM));
        let has_connected_machines = crate::connect::get()
            .is_some_and(|connect| connect.status().peers.iter().any(|p| p.link.via.is_some()));
        let connect_button = has_connected_machines.then(|| {
            icon_button("connect-button")
                .tooltip(move |window, cx| Tooltip::new("WinferConnect").build(window, cx))
                .on_click(cx.listener(|this, _, window, cx| this.execute(Command::Settings(Some("connect".into())), window, cx)))
                .child(Icon::new(IconName::Network).size(ICON_SM))
        });
        let logo = img(LOGO.clone()).size(H_BTN).flex_shrink_0().rounded(R_MD).object_fit(ObjectFit::Cover);
        if rail {
            return div().flex().flex_col().items_center().gap_1().py_2()
                .child(logo).children(update_button).children(connect_button).child(settings_button);
        }
        // Three equal-width icon buttons (mockup `.foot .icons`).
        let strip_button = move |id: &'static str| icon_button(id).flex_1().w_auto();
        let quiet_strip = div()
            .flex()
            .items_center()
            .gap(SP_1)
            .px(SP_1)
            .child(
                strip_button("nav-sessions")
                    .tooltip(move |window, cx| Tooltip::new(progress_tip.clone()).build(window, cx))
                    .on_click(cx.listener(|this, _, window, cx| this.execute(Command::Overlay { overlay: Overlay::Progress, provider: None }, window, cx)))
                    .child(Icon::new(IconName::Activity).size(ICON_SM)),
            )
            .child(
                strip_button("nav-review")
                    .relative()
                    .tooltip(move |window, cx| Tooltip::new(review_tip.clone()).build(window, cx))
                    .on_click(cx.listener(|this, _, window, cx| this.execute(Command::Overlay { overlay: Overlay::Review, provider: None }, window, cx)))
                    .child(div().relative().child(Icon::new(IconName::Inbox).size(ICON_SM)).when(review_count > 0, |d| {
                        d.child(div().absolute().top(px(-6.0)).left(px(8.0)).child(Self::count_badge(review_count, c)))
                    })),
            )
            .child(
                strip_button("nav-history")
                    .tooltip(move |window, cx| Tooltip::new(history_tip.clone()).build(window, cx))
                    .on_click(cx.listener(|this, _, window, cx| this.execute(Command::Overlay { overlay: Overlay::History, provider: None }, window, cx)))
                    .child(Icon::new(IconName::Clock).size(ICON_SM)),
            );
        div()
            .flex()
            .flex_col()
            .gap(SP_3)
            .pt(SP_4)
            .border_t_1()
            .border_color(c.border)
            .child(quiet_strip)
            .child(
                div().flex().items_center().gap(SP_1).px(SP_2).pt(SP_3).pb(SP_1)
                    .child(div().mr(SP_4).child(logo))
                    .child(div().flex().flex_col().min_w_0()
                        .child(div().text_size(T_SM).font_weight(FontWeight::MEDIUM).text_color(c.fg).child("winfer"))
                        .child(div().truncate().text_size(T_XS).text_color(c.subtle).child(env!("CARGO_PKG_VERSION"))))
                    .children(update_button.map(|b| b.ml(SP_3)))
                    .child(div().flex_1())
                    .child(theme_button)
                    .children(connect_button)
                    .child(settings_button),
            )
    }

    /// The collapsed sidebar: a 60 px icon rail with Home, new thread, quiet views and workspaces.
    pub(super) fn render_sidebar_rail(&mut self, c: &Colors, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let c = *c;
        let s = self.state.read(cx);
        let settings_tip = commands::keys_for(&Command::Settings(None), s).map_or("Settings".to_string(), |k| format!("Settings ({k})"));
        let review_count = self.open_reviews(cx);
        let rail_button = move |id: SharedString, icon: IconName, tip: String| div().id(id).relative().size(px(36.0)).flex().items_center().justify_center().rounded_md().text_color(c.muted).cursor_pointer()
            .hover(move |d| d.bg(c.hover).text_color(c.fg))
            .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
            .child(Icon::new(icon).size(px(15.0)));
        let home_nav = self.render_home_nav(true, c, cx);
        let mut top = div().flex().flex_col().items_center().gap_1().pt_2p5().pb_2()
            .child(home_nav)
            .children(self.render_teams_nav(true, c, cx))
            .child(rail_button("rail-new-thread".into(), IconName::Plus, "New thread".into()).on_click(cx.listener(|this, _, window, cx| this.execute(Command::NewThread { workspace_id: None }, window, cx))))
            .child(rail_button("rail-search".into(), IconName::Search, "Search or jump to…".into()).on_click(cx.listener(|this, _, window, cx| this.execute(Command::Palette(None), window, cx))))
            .child(rail_button("rail-sessions".into(), IconName::Activity, "Sessions".into()).on_click(cx.listener(|this, _, window, cx| this.execute(Command::Overlay { overlay: Overlay::Progress, provider: None }, window, cx))));
        top = top.child(rail_button("rail-review".into(), IconName::Inbox, "Review".into())
            .when(review_count > 0, |d| d.child(div().absolute().top(px(2.0)).right(px(0.0)).child(Self::count_badge(review_count, c))))
            .on_click(cx.listener(|this, _, window, cx| this.execute(Command::Overlay { overlay: Overlay::Review, provider: None }, window, cx))));
        top = top.child(rail_button("rail-history".into(), IconName::Clock, "History".into()).on_click(cx.listener(|this, _, window, cx| this.execute(Command::Overlay { overlay: Overlay::History, provider: None }, window, cx))));

        let tile_button = |this: &Self, p: &Pane, needs_you: bool, cx: &mut Context<Self>| {
            let focus = p.id.clone();
            let tip = this.pane_tooltip(p, cx);
            let hover_dir = p.cwd.clone();
            let close = p.id.clone();
            div().id(SharedString::from(format!("rail-{}", p.id))).p(px(5.0)).rounded_md().cursor_pointer().hover(move |d| d.bg(c.hover))
                .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                    if *hovered {
                        this.refresh_listing(hover_dir.clone(), cx);
                    }
                }))
                .on_click(cx.listener(move |this, _, window, cx| if needs_you { this.open_waiting_pane(&focus, window, cx) } else { this.execute(Command::Focus(PaneRef::Id(focus.clone())), window, cx) }))
                .on_mouse_up(MouseButton::Middle, Self::close_on_middle_click(close, cx))
                .child(Self::agent_tile(&p.id, pane_mark(p), p.status, c))
        };
        let mut body = div().flex().flex_col().items_center().gap_1p5().py_2();
        let waiting = self.waiting_panes(cx);
        if !waiting.is_empty() {
            let mut sec = div().flex().flex_col().items_center().w(px(44.0)).py_1().rounded_lg().bg(Hsla { a: 0.06, ..c.warning }).border_1().border_color(Hsla { a: 0.16, ..c.warning });
            for p in &waiting {
                sec = sec.child(tile_button(self, p, true, cx));
            }
            body = body.child(sec);
        }
        let mono = crate::fonts::mono(cx);
        let s = self.state.read(cx);
        let workspaces: Vec<Workspace> = s.workspaces.iter().filter(|w| w.is_user_workspace()).cloned().collect();
        let expanded_ids = s.expanded_workspaces.clone();
        let active_ws = s.active_workspace_id.clone();
        let focused = s.focused_pane_id.clone();
        let card_bg = mix_color(c.panel, c.app, 0.68);
        for ws in &workspaces {
            let active = ws.id == active_ws;
            let expanded = expanded_ids.contains(&ws.id);
            let color = hsla(name_hue(&ws.name) / 360.0, 0.65, 0.62, 1.0);
            let (toggle, menu_ws, hover_dir) = (ws.id.clone(), ws.clone(), ws.root_dir.clone());
            let ws_agents: Vec<&Pane> = ws.panes.iter().filter(|p| !p.archived && p.provider != "shell").collect();
            let agent_statuses: Vec<AgentStatus> = ws_agents.iter().map(|p| p.status).collect();
            let urgent = (!expanded).then(|| most_urgent_status(agent_statuses.iter().copied())).flatten();
            let hint = if expanded { "Click to collapse · double-click to open" } else { "Click to expand · double-click to open" };
            let tip = workspace_tooltip(ws, self.sidebar.listings.get(&ws.root_dir), expanded, &agent_statuses, hint);
            let badge = div().id(SharedString::from(format!("rail-ws-{}", ws.id))).relative().w(px(34.0)).flex().flex_col().items_center().justify_center().rounded(px(7.0)).cursor_pointer().hover(move |d| d.bg(c.hover))
                .when(urgent.is_some(), |d| d.py(px(5.0)).gap_1())
                .when(urgent.is_none(), |d| d.h(px(34.0)))
                .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                    if *hovered {
                        this.refresh_listing(hover_dir.clone(), cx);
                    }
                }))
                .on_click(cx.listener(move |this, e: &ClickEvent, window, cx| {
                    if e.click_count() == 2 {
                        this.execute(Command::WorkspaceSwitch(toggle.clone()), window, cx);
                    } else {
                        let id = toggle.clone();
                        this.update_state(cx, |s| s.toggle_workspace_expanded(&id));
                    }
                }))
                .on_mouse_down(MouseButton::Right, cx.listener(move |this, e: &MouseDownEvent, _, cx| {
                    let items = with_icons(this.workspace_menu(&menu_ws, cx));
                    this.open_menu(e.position, Some(menu_ws.root_dir.clone()), items, cx);
                }))
                .child(monogram_tile(&ws.name))
                .when(active, |d| d.child(div().absolute().top(px(3.0)).right(px(3.0)).size(px(5.0)).rounded_full().bg(color)))
                .when_some(urgent, |d, status| {
                    d.child(
                        div().flex().items_center().justify_center().gap_1()
                            .child(div().size(px(6.0)).flex_shrink_0().rounded_full().bg(status_color(status, &c)))
                            .child(div().text_size(px(10.0)).line_height(px(10.0)).font_family(mono.clone()).text_color(c.muted).child(ws_agents.len().to_string())),
                    )
                });
            let mut pill = div().w(px(44.0)).flex().flex_col().items_center().gap_0p5().py_1().rounded(px(10.0)).border_1()
                .border_color(if expanded || active { c.edge } else { gpui_kit::transparent_black() })
                .when(expanded || active, |d| d.bg(card_bg))
                .child(badge);
            if expanded && !ws_agents.is_empty() {
                pill = pill.child(div().w(px(24.0)));
                for p in ws_agents {
                    let on = focused.as_deref() == Some(&p.id);
                    pill = pill.child(tile_button(self, p, false, cx).when(on, |d| d.bg(c.active)));
                }
            }
            body = body.child(pill);
        }
        let footer = self.render_sidebar_footer(true, review_count, &settings_tip, c, cx);
        div().w(px(60.0)).h_full().flex_shrink_0().flex().flex_col().overflow_hidden().rounded_2xl().border_1().border_color(c.edge).bg(c.panel)
            .child(top)
            .child(div().id("sidebar-rail-list").flex_1().min_h_0().overflow_y_scroll().child(body))
            .child(footer)
    }
}

pub(super) fn reveal_path(path: &str) {
    let path = winfer_backend::editors::expand_home(path);
    let _ = plugins::reveal(&path);
}

#[cfg(test)]
mod tests {
    use super::{
        archived_panes, checkout_details, collapsed_agents_summary, expanded_list, filter_archived_panes, format_branch, group_panes, monogram, most_urgent_status, move_item, name_hue, section_open,
        LISTING_TTL, listing_stale, short_goal, task_row_state, task_row_title, task_swap_key, tasks_elsewhere, thread_row_active, toggle_expanded, toggle_section, workspace_tooltip,
    };
    use super::super::home::{HomeTask, Stage, TaskMode};
    use super::super::threads::{LifecycleBucket, SubThread, ThreadId, ThreadItem, ThreadKind, ThreadModel, ThreadStatus, ThreadSummary};
    use serde_json::json;
    use winfer_core::model::{AgentStatus, AppState, NO_PROJECT_WORKSPACE_ID, Pane, SIDEBAR_GROUP, ThreadGrouping, View, Workspace};

    fn pane(id: &str, provider: &str, status: AgentStatus) -> Pane {
        Pane { id: id.into(), provider: provider.into(), status, workspace_id: "w1".into(), ..Default::default() }
    }

    fn task(id: &str, number: u32, stage: Stage, panes: &[&str]) -> HomeTask {
        HomeTask { id: id.into(), number, goal: format!("goal {number}"), stage, panes: panes.iter().map(|p| p.to_string()).collect(), ..Default::default() }
    }

    fn workspace(panes: Vec<Pane>) -> Workspace {
        Workspace { id: "w1".into(), name: "winfer".into(), root_dir: "/repo".into(), panes, ..Default::default() }
    }

    #[test]
    fn panes_group_by_open_task_in_number_order_and_the_rest_go_to_other() {
        let mut archived = pane("arch", "claude", AgentStatus::Idle);
        archived.archived = true;
        let ws = workspace(vec![
            pane("a", "claude", AgentStatus::Idle),
            pane("b", "codex", AgentStatus::Working),
            pane("sh", "shell", AgentStatus::Idle),
            pane("c", "claude", AgentStatus::Done),
            pane("d", "claude", AgentStatus::Idle),
            archived,
        ]);
        let mut planned = task("t-plan", 1, Stage::Planning, &[]);
        planned.workspace_id = Some("w1".into());
        let mut elsewhere = task("t-else", 9, Stage::Running, &["zz"]);
        elsewhere.workspace_id = Some("w2".into());
        let tasks = vec![
            task("t3", 3, Stage::Running, &["c", "b"]),
            task("t2", 2, Stage::Running, &["b", "arch"]),
            task("t-merged", 4, Stage::Merged, &["d"]),
            planned,
            elsewhere,
        ];
        let g = group_panes(&ws, &tasks);
        let order: Vec<(u32, Vec<&str>)> = g.tasks.iter().map(|t| (t.task.number, t.panes.iter().map(|p| p.id.as_str()).collect())).collect();
        // Task number order; a pane two tasks list goes to the lower number; archived panes never show.
        assert_eq!(order, vec![(1, vec![]), (2, vec!["b"]), (3, vec!["c"])]);
        // Merged tasks are closed, so their panes are "other" (shells too).
        let other: Vec<&str> = g.other.iter().map(|p| p.id.as_str()).collect();
        assert_eq!(other, vec!["a", "sh", "d"]);
    }

    #[test]
    fn archived_panes_collects_only_archived_panes_with_owning_task_number() {
        let mut arch_task = pane("arch-task", "claude", AgentStatus::Idle);
        arch_task.archived = true;
        let mut arch_two = pane("arch-two", "codex", AgentStatus::Done);
        arch_two.archived = true;
        let mut arch_other = pane("arch-other", "claude", AgentStatus::Idle);
        arch_other.archived = true;
        let ws = workspace(vec![
            pane("live-1", "claude", AgentStatus::Working),
            arch_task,
            pane("live-2", "shell", AgentStatus::Idle),
            arch_two,
            arch_other,
        ]);
        let tasks = vec![
            task("t5", 5, Stage::Running, &["arch-two", "live-1"]),
            task("t2", 2, Stage::Running, &["arch-task", "arch-two"]),
        ];
        let archived = archived_panes(&ws, &tasks);
        assert_eq!(archived.len(), 3);
        let summary: Vec<(&str, Option<u32>)> = archived.iter().map(|a| (a.pane.id.as_str(), a.task_number)).collect();
        assert_eq!(summary, vec![("arch-task", Some(2)), ("arch-two", Some(2)), ("arch-other", None)]);
    }

    #[test]
    fn archived_section_lists_and_counts_one_row_per_thread() {
        let list = vec![
            ("a", Some("t2")),
            ("b", Some("t2")),
            ("c", None),
            ("d", Some("t5")),
            ("e", None),
        ];
        let kept: Vec<&str> = super::one_per_thread(list, |r| r.1.map(str::to_string)).into_iter().map(|r| r.0).collect();
        assert_eq!(kept, vec!["a", "c", "d", "e"]);
    }

    #[test]
    fn expanded_archived_persists_per_workspace_and_defaults_collapsed() {
        let mut s = AppState::default();
        assert!(expanded_list(&s, "expandedArchived").is_empty());
        toggle_expanded(&mut s, "expandedArchived", "w1");
        assert_eq!(expanded_list(&s, "expandedArchived"), vec!["w1"]);
        toggle_expanded(&mut s, "expandedArchived", "w2");
        assert_eq!(expanded_list(&s, "expandedArchived"), vec!["w1", "w2"]);
        toggle_expanded(&mut s, "expandedArchived", "w1");
        assert_eq!(expanded_list(&s, "expandedArchived"), vec!["w2"]);
    }

    #[test]
    fn a_workspace_without_open_tasks_folds_every_pane_into_other() {
        let ws = workspace(vec![pane("a", "claude", AgentStatus::Idle), pane("b", "codex", AgentStatus::NeedsInput), pane("sh", "shell", AgentStatus::Idle)]);
        let tasks = vec![task("t1", 1, Stage::Merged, &["a"])];
        let g = group_panes(&ws, &tasks);
        assert!(g.tasks.is_empty());
        assert_eq!(g.other.iter().map(|p| p.id.as_str()).collect::<Vec<_>>(), vec!["a", "b", "sh"]);
    }

    #[test]
    fn tasks_no_local_workspace_lists_show_elsewhere() {
        let ws = workspace(vec![pane("a", "claude", AgentStatus::Idle)]);
        let mut remote = task("t-remote", 3, Stage::Ready, &[]);
        remote.machine = Some("peer".into());
        let mut gone = task("t-gone", 2, Stage::Running, &["closed-pane"]);
        gone.workspace_id = Some("removed".into());
        let tasks = vec![remote, task("t-here", 1, Stage::Running, &["a"]), gone, task("t-done", 4, Stage::Cancelled, &[])];
        let rest: Vec<u32> = tasks_elsewhere(&[ws], &tasks).iter().map(|t| t.number).collect();
        assert_eq!(rest, vec![2, 3]);
    }

    #[test]
    fn a_task_row_shows_its_most_urgent_agent_else_its_stage() {
        use AgentStatus::*;
        assert_eq!(task_row_state(Stage::Running, &[Idle, Working, NeedsInput], false, false), (NeedsInput, "needs you"));
        assert_eq!(task_row_state(Stage::Ready, &[Done, Error], false, false), (Error, "failed"));
        assert_eq!(task_row_state(Stage::Checking, &[Working], false, false), (Working, "checking"));
        assert_eq!(task_row_state(Stage::Running, &[Idle, Working], false, false), (Working, "running"));
        assert_eq!(task_row_state(Stage::NeedsYou, &[Idle], false, false), (NeedsInput, "needs you"));
        assert_eq!(task_row_state(Stage::Failed, &[], false, false), (Error, "failed"));
        assert_eq!(task_row_state(Stage::Ready, &[Done], false, false), (Done, "ready"));
        assert_eq!(task_row_state(Stage::Planning, &[], false, false), (Working, "planning"));
        assert_eq!(task_row_state(Stage::Running, &[Idle, Done], false, false), (Done, "done"));
        assert_eq!(task_row_state(Stage::Running, &[Idle], false, false), (Idle, "idle"));
        // Its orchestrator asking counts even when every agent is idle.
        assert_eq!(task_row_state(Stage::Running, &[Idle], true, false), (NeedsInput, "needs you"));
    }

    #[test]
    fn a_working_orchestrator_shows_running_unless_something_waits_or_failed() {
        use AgentStatus::*;
        // All agents done, whatever the stored stage says.
        for stage in [Stage::Running, Stage::Ready, Stage::NeedsYou, Stage::Failed] {
            assert_eq!(task_row_state(stage, &[Done, Done], false, true), (Working, "running"));
        }
        assert_eq!(task_row_state(Stage::Planning, &[], false, true), (Working, "planning"));
        assert_eq!(task_row_state(Stage::Checking, &[Done], false, true), (Working, "checking"));
        assert_eq!(task_row_state(Stage::Running, &[Done], true, true), (NeedsInput, "needs you"));
        assert_eq!(task_row_state(Stage::Running, &[NeedsInput], false, true), (NeedsInput, "needs you"));
        assert_eq!(task_row_state(Stage::Running, &[Error, Working], false, true), (Error, "failed"));
        // Back once it stops.
        assert_eq!(task_row_state(Stage::Ready, &[Done], false, false), (Done, "ready"));
    }

    #[test]
    fn a_task_row_is_titled_by_its_name_else_its_goal() {
        let mut t = task("t1", 1, Stage::Running, &[]);
        t.goal = "Demo: summarize the quizzy project".into();
        assert_eq!(task_row_title(&t), "Demo: summarize the quizzy project");
        t.name = "Summarize quizzy".into();
        assert_eq!(task_row_title(&t), "Summarize quizzy");
        (t.name, t.goal) = (String::new(), String::new());
        assert_eq!(task_row_title(&t), "Task 1");
        assert_eq!(task_swap_key("t1"), "task:t1", "its rename animation never clashes with a pane's");
    }

    #[test]
    fn goals_shorten_to_one_line() {
        assert_eq!(short_goal("\n  Fix the login bug\nmore detail"), "Fix the login bug");
        let long = "x".repeat(80);
        assert_eq!(short_goal(&long), format!("{}…", "x".repeat(60)));
    }

    #[test]
    fn thread_grouping_migrates_legacy_settings_and_persists_with_section_collapse() {
        let mut s = AppState::new();
        s.workspaces.push(workspace(vec![]));
        assert_eq!(ThreadGrouping::read(&s), ThreadGrouping::Lifecycle);

        // Legacy persisted "agents" / "tasks" values load cleanly as Lifecycle default.
        s.rest.insert(SIDEBAR_GROUP.into(), json!({ "grouping": "agents" }));
        assert_eq!(ThreadGrouping::read(&s), ThreadGrouping::Lifecycle);
        let reset = super::super::settings_resets::find("sidebar.grouping").unwrap();
        assert!(!(reset.changed)(&s));

        // Switching to Workspace persists across snapshot -> hydrate and marks reset changed.
        ThreadGrouping::Workspace.write(&mut s);
        assert_eq!(ThreadGrouping::read(&s), ThreadGrouping::Workspace);
        assert!((reset.changed)(&s));

        // Section collapse/expand state persists across snapshot -> hydrate.
        assert!(section_open(&s, "working", true));
        assert!(!section_open(&s, "settled", false));
        toggle_section(&mut s, "working", true);
        toggle_section(&mut s, "settled", false);
        assert!(!section_open(&s, "working", true));
        assert!(section_open(&s, "settled", false));

        let mut back = AppState::new();
        back.hydrate(s.snapshot());
        assert_eq!(ThreadGrouping::read(&back), ThreadGrouping::Workspace);
        assert!(!section_open(&back, "working", true));
        assert!(section_open(&back, "settled", false));

        (reset.reset)(&mut back);
        assert_eq!(ThreadGrouping::read(&back), ThreadGrouping::Lifecycle);
        assert!(!(reset.changed)(&back));
    }

    #[test]
    fn archived_pane_filter_respects_query_and_workspace_filter() {
        let mut s = AppState::new();
        s.seed_home_workspace();
        let ws1 = s.workspaces[0].id.clone();
        s.workspaces[0].name = "winfer".into();
        let ws2 = s.create_workspace("MARGO", "/tmp/margo");
        let chore_ws = s.ensure_no_project_workspace();

        let mut p1 = pane("p1", "claude", AgentStatus::Done);
        p1.archived = true;
        p1.custom_title = Some("Old auth work".into());
        p1.workspace_id = ws1.clone();
        s.workspaces.iter_mut().find(|w| w.id == ws1).unwrap().panes.push(p1);

        let mut p2 = pane("p2", "codex", AgentStatus::Done);
        p2.archived = true;
        p2.custom_title = Some("Shift roster".into());
        p2.workspace_id = ws2.clone();
        s.workspaces.iter_mut().find(|w| w.id == ws2).unwrap().panes.push(p2);

        let mut p3 = pane("p3", "winfer", AgentStatus::Done);
        p3.archived = true;
        p3.custom_title = Some("Clean downloads".into());
        p3.workspace_id = chore_ws;
        s.workspaces.iter_mut().find(|w| w.is_no_project()).unwrap().panes.push(p3);

        assert_eq!(filter_archived_panes(&s, &[], "", None).len(), 3);
        assert_eq!(filter_archived_panes(&s, &[], "roster", None).len(), 1);
        assert_eq!(filter_archived_panes(&s, &[], "", Some(&ws1)).len(), 1);
        assert_eq!(filter_archived_panes(&s, &[], "", Some(NO_PROJECT_WORKSPACE_ID)).len(), 1);
    }

    #[test]
    fn thread_row_active_and_branch_formatting() {
        let task_item = ThreadItem {
            id: ThreadId::Task("t1".into()),
            kind: ThreadKind::Task { task_id: "t1".into(), number: 1, mode: TaskMode::Fork, stage: Stage::Running, summary: String::new() },
            workspace_id: Some("w1".into()),
            workspace: "winfer".into(),
            title: "Task".into(),
            branch: Some("winfer/feat-x".into()),
            remote_machine: None,
            models: vec![ThreadModel::from_spec("winfer", None)],
            status: ThreadStatus::Working,
            status_label: "running",
            question: false,
            bucket: LifecycleBucket::Working,
            settled: None,
            sub_threads: vec![SubThread {
                pane_id: "p1".into(),
                name: "sub".into(),
                provider: "winfer".into(),
                model: ThreadModel::from_spec("winfer", None),
                status: AgentStatus::Working,
                detail: String::new(),
                asks: false,
                headless: true,
                branch: None,
                remote: None,
            }],
            subagents: Vec::new(),
            summary: ThreadSummary::default(),
            updated: 100,
        };
        assert!(thread_row_active(&task_item, View::Home, Some("t1"), None));
        assert!(!thread_row_active(&task_item, View::Home, None, None));
        // On the Overview: lit while its tile (or one of its agents) has the focus.
        assert!(thread_row_active(&task_item, View::Overview, None, Some("p1")));
        assert!(thread_row_active(&task_item, View::Overview, None, Some("thread:t1")));
        assert!(!thread_row_active(&task_item, View::Overview, None, Some("thread:t2")));
        assert!(!thread_row_active(&task_item, View::Start, Some("t1"), Some("p1")), "the start page lights no thread");
        assert_eq!(format_branch(Some("winfer/feat-x")).as_deref(), Some("feat-x"));
        assert_eq!(format_branch(Some("main")).as_deref(), Some("main"));
        assert_eq!(format_branch(Some("  ")), None);
    }

    #[test]
    fn monograms_use_the_last_word() {
        assert_eq!(monogram("orbit-web"), "W");
        assert_eq!(monogram("orbit-api"), "A");
        assert_eq!(monogram("---"), "·");
    }

    #[test]
    fn hues_are_stable() {
        assert_eq!(name_hue("winfer"), name_hue("winfer"));
        assert!(name_hue("a") < 360.0);
    }

    #[test]
    fn items_move_like_the_tauri_app() {
        let mut v = vec![1, 2, 3, 4];
        move_item(&mut v, 0, 2);
        assert_eq!(v, vec![2, 3, 1, 4]);
        move_item(&mut v, 3, 0);
        assert_eq!(v, vec![4, 2, 3, 1]);
    }

    #[test]
    fn checkouts_match_the_deepest_folder() {
        let list = Some(vec![
            json!({ "info": { "path": "/r", "branch": "main", "base": "main" }, "isMain": true, "dirty": false }),
            json!({ "info": { "path": "/r/.wt/a", "branch": "winfer/a", "base": "main" }, "isMain": false, "dirty": true }),
        ]);
        assert_eq!(checkout_details("/r/.wt/a/src", Some(&list)), vec!["Branch: winfer/a", "Worktree: /r/.wt/a", "Base branch: main", "Changes: uncommitted changes"]);
        assert_eq!(checkout_details("/x", Some(&None)), vec!["Branch / worktree: unavailable"]);
        assert_eq!(checkout_details("/x", None), vec!["Branch: checking…"]);
    }

    #[test]
    fn logo_covers_full_tile_without_outer_padding() {
        let tree = resvg::usvg::Tree::from_data(include_bytes!("../../assets/logo.svg"), &resvg::usvg::Options::default()).expect("valid logo.svg");
        let mut pixmap = resvg::tiny_skia::Pixmap::new(26, 26).expect("pixmap");
        let scale = resvg::tiny_skia::Transform::from_scale(26.0 / tree.size().width(), 26.0 / tree.size().height());
        resvg::render(&tree, scale, &mut pixmap.as_mut());
        assert!(pixmap.pixels().iter().all(|p| p.alpha() == 255), "logo.svg left transparent outer pixels when rendered at 26x26");
    }

    #[test]
    fn urgent_status_follows_priority_order() {
        assert_eq!(most_urgent_status([]), None);
        assert_eq!(most_urgent_status([AgentStatus::Idle]), Some(AgentStatus::Idle));
        assert_eq!(most_urgent_status([AgentStatus::Idle, AgentStatus::Done]), Some(AgentStatus::Done));
        assert_eq!(most_urgent_status([AgentStatus::Done, AgentStatus::Working, AgentStatus::Idle]), Some(AgentStatus::Working));
        assert_eq!(most_urgent_status([AgentStatus::Working, AgentStatus::Error, AgentStatus::Done]), Some(AgentStatus::Error));
        assert_eq!(most_urgent_status([AgentStatus::Error, AgentStatus::NeedsInput, AgentStatus::Working]), Some(AgentStatus::NeedsInput));
    }

    #[test]
    fn listing_is_read_once_per_ttl_not_per_hover() {
        use std::time::{Duration, Instant};
        let now = Instant::now();
        assert!(listing_stale(None, now), "never read: read it");
        assert!(!listing_stale(Some(now), now), "just read: hovering again must not re-run git");
        assert!(!listing_stale(Some(now), now + LISTING_TTL - Duration::from_secs(1)));
        assert!(listing_stale(Some(now), now + LISTING_TTL), "stale: read again");
    }

    #[test]
    fn collapsed_workspace_tooltip_includes_agent_summary() {
        let ws = Workspace { id: "w1".into(), name: "winfer".into(), root_dir: "/repo".into(), panes: vec![], layout: None, zoomed_pane_id: None, preset_index: 0, use_worktrees: true, remote: None };
        let statuses = [AgentStatus::Working, AgentStatus::NeedsInput, AgentStatus::Error, AgentStatus::Done];
        assert_eq!(collapsed_agents_summary(&[]), None);
        assert_eq!(collapsed_agents_summary(&[AgentStatus::Idle]), Some("Agents: 1 (idle)".into()));
        assert_eq!(collapsed_agents_summary(&statuses), Some("Agents: 4 (1 needs you · 1 error · 1 working · 1 done)".into()));

        let collapsed = workspace_tooltip(&ws, None, false, &statuses, "Click to expand · double-click to open");
        assert!(collapsed.contains("Agents: 4 (1 needs you · 1 error · 1 working · 1 done)"));
        assert!(collapsed.contains("Click to expand · double-click to open"));

        let expanded = workspace_tooltip(&ws, None, true, &statuses, "Click to collapse · double-click to open");
        assert!(!expanded.contains("Agents: 4"));
        assert!(expanded.contains("Click to collapse · double-click to open"));
    }

    #[test]
    fn workspace_card_is_framed_when_expanded_or_active() {
        use super::workspace_card_framed;
        assert!(workspace_card_framed(true, false));
        assert!(workspace_card_framed(false, true));
        assert!(workspace_card_framed(true, true));
        assert!(!workspace_card_framed(false, false));
    }

    #[test]
    fn a_row_with_nothing_for_a_third_line_has_none_unless_its_branch_is_still_being_read() {
        use super::has_foot_line;
        assert!(has_foot_line("main", false));
        assert!(!has_foot_line("", false), "a non-git folder: the discs sit on the title row");
        assert!(has_foot_line("", true), "kept until the folder was read, so the row doesn't jump");
    }

    #[::core::prelude::v1::test]
    fn a_remote_rows_icon_names_its_machine() {
        use super::remote_tip;
        assert_eq!(remote_tip("mac-studio"), "On mac-studio");
        assert_eq!(remote_tip(" "), "On a paired machine");
    }

    #[::core::prelude::v1::test]
    fn thread_subtitle_shows_worktree_branch_else_cached_workspace_branch_never_subthread_count() {
        use super::{head_dirs, thread_subtitle_branch};
        use crate::model::{AddPane, AppState};
        // Worktree branch wins over workspace checkout branch and strips `winfer/`.
        assert_eq!(thread_subtitle_branch(Some("winfer/feat-login"), Some("main")).as_deref(), Some("feat-login"));
        assert_eq!(thread_subtitle_branch(Some("feat/shifts"), Some("main")).as_deref(), Some("feat/shifts"));
        assert_eq!(thread_subtitle_branch(None, Some("main")).as_deref(), Some("main"));

        // Every folder an agent works in without a worktree is read, not only workspace roots,
        // and without visiting its workspace first.
        let mut state = AppState::new();
        let ws = state.workspace_for_folder("/r/app", "app");
        state.workspace_for_folder("/r/other", "other");
        state.add_pane("winfer", AddPane { workspace_id: Some(ws), cwd: Some("/r/app/web".into()), ..Default::default() });
        let dirs = head_dirs(&state);
        for dir in ["/r/app", "/r/app/web", "/r/other"] {
            assert!(dirs.contains(dir), "{dir} in {dirs:?}");
        }
        assert_eq!(thread_subtitle_branch(None, None), None);
        assert_eq!(thread_subtitle_branch(Some("  "), Some("")), None);
    }

    #[test]
    fn sidebar_list_top_inset_matches_horizontal_padding_without_doubling_first_section() {
        use super::{SIDEBAR_LIST_INSET, section_header_top_pad};
        assert_eq!(SIDEBAR_LIST_INSET, 8.0);
        assert_eq!(section_header_top_pad(true), 0.0);
        assert_eq!(section_header_top_pad(false), SIDEBAR_LIST_INSET);
    }

    /// The dock under a flexible list in a 600px tall sidebar, as `render_sidebar` lays it out:
    /// one section per entry of `rows`, each row 40px tall.
    struct DockHost {
        settled: usize,
        archived: usize,
    }

    impl gpui_kit::Render for DockHost {
        fn render(&mut self, _: &mut gpui_kit::Window, _: &mut gpui_kit::Context<Self>) -> impl gpui_kit::IntoElement {
            use gpui_kit::{IntoElement, ParentElement, Styled, div, px};
            let section = |id, n: usize| super::DockSection {
                id,
                header: div().h(px(28.0)).into_any_element(),
                rows: (0..n).map(|_| div().h(px(40.0)).flex_shrink_0().into_any_element()).collect(),
            };
            let sections = vec![section("sidebar-settled-rows", self.settled), section("sidebar-archived-rows", self.archived)];
            div().w(px(240.0)).h(px(600.0)).flex().flex_col().overflow_hidden()
                .child(div().flex_1().min_h_0())
                .children(super::render_dock(sections, px(0.0), crate::theme::colors("dark")))
        }
    }

    /// The dock's top, bottom and the heights of its two sections' rows (0 when collapsed).
    fn dock_layout(cx: &mut gpui_kit::TestAppContext, settled: usize, archived: usize) -> (f32, f32, f32, f32) {
        let (_, vcx) = cx.add_window_view(|_, _| DockHost { settled, archived });
        vcx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        let dock = vcx.debug_bounds("sidebar-dock").expect("dock drawn");
        let mut rows = |id| vcx.debug_bounds(id).map_or(0.0, |b| f32::from(b.size.height));
        let (s, a) = (rows("sidebar-settled-rows"), rows("sidebar-archived-rows"));
        (f32::from(dock.top()), f32::from(dock.bottom()), s, a)
    }

    #[gpui_kit::test]
    fn docked_sections_open_upwards_by_their_rows_and_stop_at_the_cap(cx: &mut gpui_kit::TestAppContext) {
        let (closed_top, bottom, s, a) = dock_layout(cx, 0, 0);
        assert_eq!((bottom, s, a), (600.0, 0.0, 0.0), "both headers sit at the bottom");

        // Two rows move the dock's top up by exactly their height.
        let (top, bottom, _, a) = dock_layout(cx, 0, 2);
        assert_eq!((top, bottom, a), (closed_top - 80.0, 600.0, 80.0));

        // Many rows stop at half the sidebar.
        let (top, bottom, _, a) = dock_layout(cx, 0, 50);
        assert_eq!((top, bottom), (300.0, 600.0));
        assert!(a < 300.0);

        // A long section leaves the short one its rows.
        let (top, bottom, s, a) = dock_layout(cx, 2, 100);
        assert_eq!((top, bottom), (300.0, 600.0));
        assert!(s >= 56.0 && a >= 84.0, "settled {s}, archived {a}");
    }

    fn pane_item(id: &str, provider: &str, status: ThreadStatus, elapsed: &str) -> ThreadItem {
        ThreadItem {
            id: ThreadId::Pane(id.into()),
            kind: ThreadKind::Pane { pane_id: id.into(), provider: provider.into(), is_shell: provider == "shell" },
            workspace_id: Some("w1".into()),
            workspace: "winfer".into(),
            title: "Fix the login flow".into(),
            branch: None,
            remote_machine: None,
            models: vec![ThreadModel::from_spec(provider, None)],
            status,
            status_label: "working",
            question: false,
            bucket: if status == ThreadStatus::Working { LifecycleBucket::Working } else { LifecycleBucket::Ready },
            settled: None,
            sub_threads: Vec::new(),
            subagents: Vec::new(),
            summary: ThreadSummary { elapsed: elapsed.into(), ..ThreadSummary::default() },
            updated: 0,
        }
    }

    #[test]
    fn thread_density_defaults_to_comfortable_and_round_trips() {
        use crate::model::ThreadDensity;
        let mut s = AppState::new();
        s.workspaces.push(workspace(vec![]));
        assert_eq!(ThreadDensity::read(&s), ThreadDensity::Comfortable);
        // Old settings files (a sidebar group without the key, or a bogus value) load unchanged.
        s.rest.insert(SIDEBAR_GROUP.into(), json!({ "threadGrouping": "workspace" }));
        assert_eq!(ThreadDensity::read(&s), ThreadDensity::Comfortable);
        s.rest.insert(SIDEBAR_GROUP.into(), json!({ "threadGrouping": "workspace", "threadDensity": "tiny" }));
        assert_eq!(ThreadDensity::read(&s), ThreadDensity::Comfortable);
        let reset = super::super::settings_resets::find("sidebar.threadDensity").unwrap();
        assert!(!(reset.changed)(&s));

        ThreadDensity::Compact.write(&mut s);
        assert_eq!(ThreadDensity::read(&s), ThreadDensity::Compact);
        assert_eq!(ThreadGrouping::read(&s), ThreadGrouping::Workspace, "the other sidebar settings stay");
        assert!((reset.changed)(&s));
        let mut back = AppState::new();
        back.hydrate(s.snapshot());
        assert_eq!(ThreadDensity::read(&back), ThreadDensity::Compact);
        (reset.reset)(&mut back);
        assert_eq!(ThreadDensity::read(&back), ThreadDensity::Comfortable);
        assert_eq!(super::super::overlays::sidebar_density_title(ThreadDensity::Comfortable), "Sidebar: Compact threads");
        assert_eq!(super::super::overlays::sidebar_density_title(ThreadDensity::Compact), "Sidebar: Comfortable threads");
    }

    #[test]
    fn compact_rows_are_one_fixed_line_and_lists_tighten() {
        use super::{list_metrics, section_header_top_pad};
        use crate::model::ThreadDensity;
        use crate::theme::{H_BTN, H_BTN_SM};
        use gpui_kit::px;
        let comfy = list_metrics(ThreadDensity::Comfortable);
        let compact = list_metrics(ThreadDensity::Compact);
        // Comfortable stays as it was: two lines as tall as they are, 28 px headers, 2 px gaps.
        assert_eq!(comfy.row_h, None);
        assert_eq!((comfy.section_h, comfy.row_gap, comfy.member_h), (px(28.0), px(2.0), px(30.0)));
        assert_eq!(section_header_top_pad(false).min(comfy.section_gap), 8.0);
        // Compact: one 28 px line (the two-line row is ~53 px), everything around it tighter.
        assert_eq!(compact.row_h, Some(H_BTN));
        assert_eq!(compact.section_h, H_BTN_SM);
        assert!(compact.row_gap < comfy.row_gap && compact.member_h < comfy.member_h && compact.section_gap < comfy.section_gap);
        assert_eq!(section_header_top_pad(true).min(compact.section_gap), 0.0, "the first header keeps no extra gap");
    }

    #[test]
    fn compact_row_shows_mark_title_pr_time_and_status() {
        use super::{CompactStatus, compact_row_slots, compact_time_fits};
        let working = pane_item("p1", "claude", ThreadStatus::Working, "7m");
        let slots = compact_row_slots(&working, true, Some(412), 256.0);
        assert_eq!(slots.mark.as_deref(), Some("claude"));
        assert_eq!(slots.pr, Some(412));
        assert_eq!(slots.status, CompactStatus::Working);
        assert_eq!(slots.time.as_deref(), Some("7m"));
        // A narrow sidebar drops the time before the title, never the PR or status.
        let narrow = compact_row_slots(&working, true, Some(412), 200.0);
        assert_eq!((narrow.time, narrow.pr, narrow.status), (None, Some(412), CompactStatus::Working));
        assert!(compact_time_fits(200.0, "7m", false, false));
        assert!(!compact_time_fits(256.0, "Yesterday", true, true), "a long time gives way first");
        assert!(!compact_time_fits(180.0, "7m", true, true));

        // Needs you / Ready: shown unless its section already says it, like the two-line row.
        let asks = pane_item("p2", "codex", ThreadStatus::NeedsYou, "live");
        assert_eq!(compact_row_slots(&asks, false, None, 256.0).status, CompactStatus::NeedsYou);
        assert_eq!(compact_row_slots(&asks, true, None, 256.0).status, CompactStatus::None);
        assert_eq!(compact_row_slots(&asks, false, None, 256.0).time, None, "live has no time");
        // A question says so even in the Needs you section: it isn't a permission.
        let question = ThreadItem { question: true, ..asks.clone() };
        assert_eq!(compact_row_slots(&question, true, None, 256.0).status, CompactStatus::Question);
        assert_eq!(compact_row_slots(&question, false, None, 256.0).status, CompactStatus::Question);
        let failed = pane_item("p3", "claude", ThreadStatus::Failed, "2h");
        assert_eq!(compact_row_slots(&failed, true, None, 256.0).status, CompactStatus::Failed);
        let shell = pane_item("p4", "shell", ThreadStatus::Idle, "3m");
        let shell_slots = compact_row_slots(&shell, true, None, 256.0);
        assert_eq!((shell_slots.mark.as_deref(), shell_slots.status, shell_slots.time), (Some("shell"), CompactStatus::None, None));
        let mut merged = pane_item("p5", "claude", ThreadStatus::Ready, "Yesterday");
        merged.bucket = LifecycleBucket::Settled;
        merged.status_label = "merged";
        assert_eq!(compact_row_slots(&merged, true, None, 256.0).status, CompactStatus::Merged);
    }

    #[test]
    fn row_and_drag_ids_are_the_same_in_both_densities() {
        use super::super::thread_groups::{thread_drag_id, tile_of};
        use super::thread_row_id;
        // One code path builds them, density only changes the layout: what a click, drag or drop
        // finds is the same.
        let pane = pane_item("p1", "claude", ThreadStatus::Working, "7m");
        assert_eq!(thread_row_id(&pane).as_ref(), "thread-p1");
        assert_eq!(thread_drag_id(&tile_of(&pane)).as_ref(), "thread-dnd-p1");
        let mut task = pane_item("t1", "claude", ThreadStatus::Working, "7m");
        task.id = ThreadId::Task("t1".into());
        assert_eq!(thread_row_id(&task).as_ref(), "thread-t1");
        assert_eq!(thread_drag_id(&tile_of(&task)).as_ref(), "thread-dnd-thread:t1");
    }
}
