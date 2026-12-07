//! The sidebar (port of `src/features/workspaces/Sidebar.tsx`, `ActivityFeed.tsx`,
//! `sidebarMenus.ts` and `sidebarTooltips.ts`), Graphite layout: search and the Sessions ·
//! Review · History control, agents that need you, the workspaces with their sessions and the
//! footer. Collapsed, it is a 60 px icon rail.

use super::commands::{Command, PaneRef, ViewTarget};
use super::menu::MenuItem;
use super::review::ReviewStatus;
use super::*;
use super::home::{HomeTask, Stage, TaskMode};
use super::home_nav;
use super::model_badge::{self, ModelBadge, model_badge};
use crate::model::{AppState, Overlay, SIDEBAR_GROUP, Workspace};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::tooltip::Tooltip;
use std::collections::HashSet;
use std::sync::Arc;

static LOGO: std::sync::LazyLock<Arc<Image>> = std::sync::LazyLock::new(|| Arc::new(Image::from_bytes(ImageFormat::Svg, include_bytes!("../../assets/logo.svg").to_vec())));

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

/// `git worktree list` per folder, read when a row is hovered (for its tooltip).
#[derive(Default)]
pub(super) struct SidebarUi {
    pub renaming: Option<(String, Entity<InputState>)>,
    /// The rename field is drawn in the pane header, not the sidebar row (never both: one input can't be focused twice in a frame).
    pub rename_in_header: bool,
    listings: HashMap<String, Option<Vec<Value>>>,
    pending: HashSet<String>,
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

/// Background of an opened (or active) card in the sidebar.
pub(super) fn card_bg(c: Colors) -> Hsla {
    mix_color(c.panel, c.app, 0.68)
}

/// A workspace's letter on a tile in its own color.
pub(super) fn monogram_tile(name: &str) -> Div {
    let color = hsla(name_hue(name) / 360.0, 0.65, 0.62, 1.0);
    div().size(px(22.0)).flex_shrink_0().flex().items_center().justify_center().rounded(px(6.0)).bg(Hsla { a: 0.16, ..color })
        .text_size(px(11.0)).font_weight(FontWeight::SEMIBOLD).text_color(color).child(monogram(name))
}

/// The line under a closed card: how its agents are doing.
pub(super) fn agent_summary(working: usize, waiting: usize, done: usize, c: Colors) -> Div {
    let mut parts: Vec<AnyElement> = vec![div().child(format!("{working} working")).into_any_element()];
    if waiting > 0 {
        parts.push(div().text_color(c.warning).font_weight(FontWeight::MEDIUM).child(format!("{waiting} need{} you", if waiting == 1 { "s" } else { "" })).into_any_element());
    }
    if done > 0 {
        parts.push(div().text_color(c.success).child(format!("{done} done")).into_any_element());
    }
    let mut line = div().flex().flex_wrap().gap_1().pl(px(30.0)).mt(px(2.0)).text_size(px(11.0)).font_weight(FontWeight::NORMAL).text_color(c.subtle);
    for (k, part) in parts.into_iter().enumerate() {
        if k > 0 {
            line = line.child("·");
        }
        line = line.child(part);
    }
    line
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

/// Branch and checkout lines for a tooltip. Matches the directory, never a saved branch.
pub fn checkout_details(dir: &str, listing: Option<&Option<Vec<Value>>>) -> Vec<String> {
    let Some(listing) = listing else { return vec!["Branch: checking…".into()] };
    let Some(list) = listing else { return vec!["Branch / worktree: unavailable".into()] };
    let path = normalize(dir);
    let checkout = list
        .iter()
        .filter(|wt| wt["prunable"] != true)
        .filter(|wt| {
            let p = normalize(wt["info"]["path"].as_str().unwrap_or_default());
            path == p || path.starts_with(&format!("{p}/"))
        })
        .max_by_key(|wt| wt["info"]["path"].as_str().map_or(0, str::len));
    let Some(wt) = checkout else {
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

fn reveal_label() -> &'static str {
    if cfg!(target_os = "macos") { "Reveal in Finder" } else { "Show in Explorer" }
}

// ---------------------------------------------------------------------------------------------
// Tasks-first grouping: an expanded workspace lists Home's open tasks, each with its agents
// folded away, and the panes of no task under "Other agents".


/// How an expanded workspace lists its panes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum SidebarGrouping {
    /// One row per open task; its agents show when the task is expanded.
    #[default]
    Tasks,
    /// Every pane on its own row.
    Agents,
}

impl SidebarGrouping {
    pub fn read(s: &AppState) -> Self {
        if s.groups_by_task() { Self::Tasks } else { Self::Agents }
    }

    pub fn write(self, s: &mut AppState) {
        sidebar_group(s).insert("grouping".into(), Value::String(self.name().into()));
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Tasks => "tasks",
            Self::Agents => "agents",
        }
    }

    pub fn other(self) -> Self {
        match self {
            Self::Tasks => Self::Agents,
            Self::Agents => Self::Tasks,
        }
    }
}

fn sidebar_group(s: &mut AppState) -> &mut serde_json::Map<String, Value> {
    let entry = s.rest.entry(SIDEBAR_GROUP.to_string()).or_insert_with(|| Value::Object(Default::default()));
    if !entry.is_object() {
        *entry = Value::Object(Default::default());
    }
    entry.as_object_mut().expect("object")
}

/// Expanded task rows ("expandedTasks", by task id), "Other agents" groups ("expandedOther",
/// by workspace id), and "Archived" groups ("expandedArchived", by workspace id), saved like the
/// expanded workspaces.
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
}

/// A workspace's archived panes, in workspace order, with their owning task number (if any).
pub(super) fn archived_panes<'a>(ws: &'a Workspace, tasks: &'a [HomeTask]) -> Vec<ArchivedPane<'a>> {
    ws.panes
        .iter()
        .filter(|p| p.archived)
        .map(|pane| {
            let task_number = tasks.iter().filter(|t| t.panes.contains(&pane.id)).map(|t| t.number).min();
            ArchivedPane { pane, task_number }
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

/// The one thread of a task that has only one: its row stands for it, with no disclosure and no
/// child row. None with no agents or several (which expand).
fn lone_thread<'a>(panes: &[&'a Pane]) -> Option<&'a Pane> {
    match panes {
        [one] => Some(one),
        _ => None,
    }
}

/// Whether a task row discloses its agents' rows.
fn task_expandable(panes: &[&Pane]) -> bool {
    panes.len() > 1
}

/// The pane a task row's click opens: one that needs you, else one working, else the last.
pub(super) fn task_focus_target<'a>(panes: &[&'a Pane]) -> Option<&'a Pane> {
    let agents = || panes.iter().copied().filter(|p| p.provider != "shell");
    agents()
        .find(|p| p.status == AgentStatus::NeedsInput)
        .or_else(|| agents().find(|p| p.status == AgentStatus::Working))
        .or_else(|| panes.last().copied())
}

/// Whether the chat of a task on screen is its main one (what a click on its row opens), so the
/// row is lit and not one of its other agents'. `shown`: the agent picked in its thread, or the
/// focused pane outside Home.
fn task_row_lit(mode: TaskMode, shown: Option<&str>, panes: &[String], open: impl Fn(&str) -> bool) -> bool {
    home_nav::who(mode, shown, panes, &open, None, None) == home_nav::who(mode, None, panes, &open, None, None)
}

/// A task row's title: its smart name, else its goal on one line ("Task N" sits below it).
pub(super) fn task_row_title(t: &HomeTask) -> String {
    let name = t.name.trim();
    let title = if name.is_empty() { short_goal(&t.goal) } else { name.to_string() };
    if title.is_empty() { t.title() } else { title }
}

/// A task's status icon.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum StageIcon {
    Working,
    Attention,
    Ready,
    Failed,
    Planning,
    Checking,
    Merged,
    Cancelled,
    Idle,
}

/// The colour of a task's status icon and stage text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum StageTone {
    Running,
    NeedsYou,
    Ready,
    Failed,
    Merged,
    Muted,
}

#[derive(Clone, Copy, Debug)]
struct TaskMark {
    icon: StageIcon,
    tone: StageTone,
    label: &'static str,
}

/// The mark of a task whose row state is `label` ([`task_row_state`]).
fn task_mark(stage: Stage, label: &'static str) -> TaskMark {
    let (icon, tone, label) = match label {
        "needs you" => (StageIcon::Attention, StageTone::NeedsYou, label),
        "failed" => (StageIcon::Failed, StageTone::Failed, label),
        "ready" if stage == Stage::Merged => (StageIcon::Merged, StageTone::Merged, "merged"),
        "ready" | "done" => (StageIcon::Ready, StageTone::Ready, label),
        "planning" => (StageIcon::Planning, StageTone::Running, label),
        "checking" => (StageIcon::Checking, StageTone::Running, label),
        "running" => (StageIcon::Working, StageTone::Running, label),
        "cancelled" => (StageIcon::Cancelled, StageTone::Muted, label),
        _ => (StageIcon::Idle, StageTone::Muted, label),
    };
    TaskMark { icon, tone, label }
}

fn tone_color(tone: StageTone, c: Colors) -> Hsla {
    match tone {
        StageTone::Running => crate::theme::hex(if c.light { "#2f6bd8" } else { "#8fb8ff" }),
        StageTone::NeedsYou => c.warning,
        StageTone::Ready => c.success,
        StageTone::Failed => c.danger,
        StageTone::Merged => crate::theme::hex(if c.light { "#6d56d6" } else { "#9a8cff" }),
        StageTone::Muted => c.subtle,
    }
}

/// A task's status icon, `STAGE_ICON` across, centred in a column `STAGE_COLUMN` wide so task rows
/// line up with the session rows. The column is `STAGE_HEIGHT` tall.
const STAGE_ICON: f32 = 12.0;
const STAGE_HEIGHT: f32 = 22.0;
const STAGE_COLUMN: f32 = 30.0;

/// The stage's icon; `spin`: a running task's loader turns.
fn task_mark_view(mark: TaskMark, spin: bool, id: SharedString, c: Colors) -> Div {
    let color = tone_color(mark.tone, c);
    let color = if mark.icon == StageIcon::Ready { color.opacity(0.7) } else { color };
    let name = match mark.icon {
        StageIcon::Working => IconName::LoaderCircle,
        StageIcon::Attention => IconName::TriangleAlert,
        StageIcon::Ready => IconName::Check,
        StageIcon::Failed => IconName::X,
        StageIcon::Planning => IconName::ListTodo,
        StageIcon::Checking => IconName::ListChecks,
        StageIcon::Merged => IconName::GitMerge,
        StageIcon::Cancelled => IconName::Minus,
        StageIcon::Idle => IconName::Ellipsis,
    };
    let icon = if spin && mark.icon == StageIcon::Working {
        super::updates_ui::spinning_icon(name, STAGE_ICON, Some(color), id).into_any_element()
    } else {
        Icon::new(name).size(px(STAGE_ICON)).text_color(color).into_any_element()
    };
    div().w(px(STAGE_COLUMN)).h(px(STAGE_HEIGHT)).flex_shrink_0().flex().items_center().justify_center().child(icon)
}

/// The most agent logos a task row shows before "+N".
const TASK_LOGOS: usize = 6;

/// A task's agents as small overlapping model logos (the agent's own mark when its model is
/// unknown).
fn agent_logos(panes: &[&Pane], c: Colors) -> Div {
    let ring = card_bg(c);
    let mut row = div().flex().items_center().flex_shrink_0();
    for (i, p) in panes.iter().take(TASK_LOGOS).enumerate() {
        let disc = match model_badge(&p.provider, p.current_model.as_deref(), p.model.as_deref()) {
            Some(b) => model_badge::sized_disc(c, b.family, ring, 12.0),
            None => div().size(px(16.0)).rounded_full().bg(ring).flex().items_center().justify_center()
                .child(div().size(px(12.0)).rounded_full().bg(c.hover).flex().items_center().justify_center().child(crate::ui::code_pickers::mark(c, &p.provider, 8.0, 1.0))),
        };
        row = row.child(disc.when(i > 0, |d| d.ml(px(-6.0))));
    }
    row.when(panes.len() > TASK_LOGOS, |d| d.child(div().ml_0p5().text_size(px(10.0)).child(format!("+{}", panes.len() - TASK_LOGOS))))
}

/// The key a task's name animates under (smart naming's dust swap), apart from pane ids.
pub(super) fn task_swap_key(id: &str) -> String {
    format!("task:{id}")
}

/// The count on a collapsed workspace: its open tasks, else its agents, else its panes.
pub(super) fn header_count(tasks: usize, agents: usize, live: usize) -> Option<String> {
    let plural = |n: usize, word: &str| format!("{n} {word}{}", if n == 1 { "" } else { "s" });
    if tasks > 0 {
        Some(plural(tasks, "task"))
    } else if agents > 0 {
        Some(plural(agents, "agent"))
    } else {
        (live > 0).then(|| live.to_string())
    }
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


/// Tree lines in the Tasks sidebar: a task's (or "Other agents"') children hang off a 1px line
/// (`border_strong`: `edge` vanishes on a selected row) that drops from under the parent's dot
/// and ends in └ at the last child.
const TREE_INDENT: f32 = 24.0;
/// The pane column's gap between rows (`gap_0p5`), which the line bridges.
const TREE_GAP: f32 = 2.0;
/// Where the line runs: under a task row's status icon (row padding 6 + half of it)…
const TREE_X_TASK: f32 = 6.0 + STAGE_COLUMN / 2.0;
/// …and under the "Other agents" icon (row padding 8 + half its 12px icon).
pub(super) const TREE_X_OTHER: f32 = 8.0 + 6.0;

/// What a click on an agent row does.
#[derive(Debug, PartialEq, Eq)]
enum RowClick {
    /// Open Home on its task's thread, switched to this agent.
    Thread,
    /// Focus its pane.
    Pane,
    Rename,
}

/// An agent under a task opens in its task's thread, and a double-click goes on to its pane
/// (renaming stays in its menu and the pane header). Any other row focuses its pane, and a
/// double-click renames it, as before.
fn row_click(in_task: bool, clicks: usize) -> RowClick {
    match (in_task, clicks >= 2) {
        (true, false) => RowClick::Thread,
        (true, true) | (false, false) => RowClick::Pane,
        (false, true) => RowClick::Rename,
    }
}

/// A line centered on `x` (so it sits on whole device pixels at 2x) and the elbow's width from it
/// to the agent tile, which starts after the indent and the row's own 6px padding.
fn tree_geometry(x: f32) -> (f32, f32) {
    let left = x - 0.5;
    (left, TREE_INDENT + 6.0 - left)
}

/// The trunk under an open parent row: from `below` its center (clear of a task's status icon) down
/// through the gap to its first child. The parent row must be `relative()`.
pub(super) fn tree_trunk(x: f32, below: f32, c: Colors) -> Div {
    div().absolute().left(px(tree_geometry(x).0)).w(px(1.0)).top(relative(0.5)).mt(px(below)).bottom(px(-TREE_GAP)).bg(c.border_strong)
}

/// A child row on the tree: the line comes down from above (bridging the gap), and turns into
/// the row's tile; at the `last` child it stops there in a └, so nothing runs below it.
pub(super) fn tree_child(row: AnyElement, x: f32, last: bool, c: Colors) -> Div {
    let (left, elbow) = tree_geometry(x);
    div().relative().pl(px(TREE_INDENT)).child(row)
        .child(div().absolute().left(px(left)).w(px(1.0)).top(px(-TREE_GAP)).bg(c.border_strong).map(|d| if last { d.bottom(relative(0.5)) } else { d.bottom_0() }))
        .child(div().absolute().left(px(left)).w(px(elbow)).h(px(1.0)).top(relative(0.5)).mt(px(-0.5)).bg(c.border_strong))
}

impl Root {
    fn refresh_listing(&mut self, dir: String, cx: &mut Context<Self>) {
        if !self.sidebar.pending.insert(dir.clone()) {
            return;
        }
        cx.spawn(async move |this, cx| {
            let probe = dir.clone();
            let found = tauri::async_runtime::spawn(winfer_backend::worktree::worktree_list(probe)).await;
            let found = found.ok().and_then(Result::ok).and_then(|l| serde_json::to_value(l).ok()).and_then(|v| v.as_array().cloned());
            let _ = this.update(cx, |this, cx| {
                this.sidebar.pending.remove(&dir);
                this.sidebar.listings.insert(dir, found);
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn start_rename(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let current = self.state.read(cx).pane(id).map(|p| p.custom_title.clone().unwrap_or_else(|| self.state.read(cx).pane_label(p))).unwrap_or_default();
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("Name this session").default_value(current));
        let pane = id.to_string();
        cx.subscribe_in(&input, window, move |this, input, event: &InputEvent, _, cx| match event {
            InputEvent::PressEnter { .. } | InputEvent::Blur => {
                if this.sidebar.renaming.as_ref().is_some_and(|(p, _)| *p == pane) {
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
        self.sidebar.rename_in_header = false;
        cx.notify();
    }

    /// Escape while renaming: keep the old name.
    pub(super) fn cancel_rename(&mut self, cx: &mut Context<Self>) -> bool {
        let open = self.sidebar.renaming.take().is_some();
        if open {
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
        let mut items = vec![
            MenuItem::command("Open", switch.clone()),
            MenuItem::commands(format!("New {agent} here"), vec![switch.clone(), spawn(None)]),
        ];
        if ws.use_worktrees {
            items.push(MenuItem::commands(format!("New {agent} without worktree"), vec![switch.clone(), spawn(Some(false))]));
        }
        items.push(MenuItem::commands("New worktree from a branch…", vec![switch.clone(), Command::Overlay { overlay: Overlay::Branch, provider: None }]));
        let toggle = id.clone();
        items.push(MenuItem::run(if ws.use_worktrees { "Stop giving new agents a worktree" } else { "Give every new agent a worktree" }, move |this, _, cx| {
            this.update_state(cx, |s| {
                if let Some(w) = s.workspaces.iter_mut().find(|w| w.id == toggle) {
                    w.use_worktrees = !w.use_worktrees;
                }
            });
        }));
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
            items.push(MenuItem::run("Restart agent (resume session)", move |this, _, cx| {
                this.update_state(cx, |s| {
                    if let Some(p) = s.pane_mut(&restart) {
                        p.resume = resumable;
                        p.prompt = None;
                    }
                });
                this.restart_pane(&restart, cx);
            }));
            if provider.is_some_and(|p| p.model_arg.is_some()) {
                items.push(MenuItem::commands("Change model…", vec![Command::Focus(target.clone()), Command::Overlay { overlay: Overlay::Model, provider: None }]));
            }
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
                items.push(MenuItem::run("Copy worktree path", move |this, _, cx| this.copy_with_toast(path.clone(), cx)));
                items.push(MenuItem::run("Copy branch name", move |this, _, cx| this.copy_with_toast(branch.clone(), cx)));
            }
            None => {
                items.push(editor);
                let (reveal, path) = (pane.cwd.clone(), pane.cwd.clone());
                items.push(MenuItem::run(reveal_label(), move |_, _, _| reveal_path(&reveal)));
                items.push(MenuItem::run("Copy folder path", move |this, _, cx| this.copy_with_toast(path.clone(), cx)));
            }
        }
        items.push(MenuItem::Separator);
        if pane.worktree.is_some() {
            items.push(MenuItem::command("Discard worktree…", Command::DiscardWorktree(target.clone())).danger());
        }
        items.push(MenuItem::command("Close", Command::Close(target)).hint(keys(Command::Close(PaneRef::Focused))).danger());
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

    /// The agent's brand mark on a rounded tile, with its status as a dot in the corner (a
    /// spinner while it works). `key`: the pane, naming the spinner.
    pub(super) fn agent_tile(key: &str, provider: &str, status: AgentStatus, c: Colors) -> Div {
        Self::tile(key, provider, status, false, c)
    }

    fn tile(key: &str, provider: &str, status: AgentStatus, dot_on_top: bool, c: Colors) -> Div {
        let shell = provider == "shell";
        div().relative().size(px(26.0)).flex_shrink_0().flex().items_center().justify_center().rounded(px(7.0)).bg(c.hover)
            .child(crate::ui::code_pickers::mark(c, provider, 14.0, 1.0))
            .when(!shell, |d| {
                let color = status_color(status, &c);
                let dot = div().absolute().right(px(-2.0)).size(px(8.0));
                let dot = if dot_on_top { dot.top(px(-2.0)) } else { dot.bottom(px(-2.0)) };
                d.child(match status {
                    AgentStatus::Working => dot.child(crate::ui::code_view::dot_spinner(color, 8.0, SharedString::from(format!("tile-sp-{key}")))),
                    _ => dot.rounded_full().bg(color),
                })
            })
    }

    fn pane_badge(pane: &Pane) -> Option<ModelBadge> {
        model_badge(&pane.provider, pane.current_model.as_deref(), pane.model.as_deref())
    }

    /// The agent tile with the pane's current model on its bottom-right corner; the status dot
    /// then moves to the top. `ring`: the background the tile sits on.
    fn session_tile(pane: &Pane, status: AgentStatus, ring: Hsla, c: Colors) -> Div {
        let Some(badge) = Self::pane_badge(pane) else { return Self::agent_tile(&pane.id, &pane.provider, status, c) };
        let name = badge.name;
        Self::tile(&pane.id, &pane.provider, status, true, c).child(
            div().id(SharedString::from(format!("model-{}", pane.id))).absolute().right(px(-6.0)).bottom(px(-6.0))
                .tooltip(move |window, cx| Tooltip::new(name.clone()).build(window, cx))
                .child(model_badge::disc(c, badge.family, ring)),
        )
    }

    /// Middle click on a session row closes it, like a browser tab.
    fn close_on_middle_click(id: String, cx: &Context<Self>) -> impl Fn(&MouseUpEvent, &mut Window, &mut App) + 'static {
        cx.listener(move |this, _, window, cx| {
            cx.stop_propagation();
            this.execute(Command::Close(PaneRef::Id(id.clone())), window, cx);
        })
    }

    /// `task`: the open task the row sits under (Tasks mode), whose thread a click opens.
    /// `task_number`: owning task number shown as muted text for archived panes.
    fn render_pane_row(&self, pane: &Pane, index: usize, sortable: bool, task: Option<&str>, task_number: Option<u32>, c: Colors, cx: &mut Context<Self>) -> AnyElement {
        let s = self.state.read(cx);
        // Under a task in Home: lit while its thread shows this agent.
        let focused = match task {
            Some(t) if s.view() == View::Home => self.home.thread.as_deref() == Some(t) && self.home.agent.get(t) == Some(&pane.id),
            _ => s.focused_pane_id.as_deref() == Some(&pane.id) && s.active_workspace_id == pane.workspace_id,
        };
        let label = s.pane_label(pane);
        let percent = s.progress.get(&pane.id).filter(|_| pane.provider != "shell" && pane.status != AgentStatus::Idle).and_then(|e| e.percent);
        let branch = pane.worktree.as_ref().map(|t| t.branch.trim_start_matches("winfer/").to_string());
        let doing = if pane.status == AgentStatus::NeedsInput { Some("Needs your input".to_string()) } else { s.progress.get(&pane.id).and_then(|e| e.step.clone()) };
        let mut tooltip = self.pane_tooltip(pane, cx);
        if task.is_some() {
            tooltip.push_str("\nClick to open its thread in Home · double-click opens its pane");
        }
        let (task, menu_task) = (task.map(str::to_string), task.map(str::to_string));
        let renaming = self.sidebar.renaming.as_ref().filter(|(id, _)| *id == pane.id && !self.sidebar.rename_in_header).map(|(_, input)| input.clone());
        let status = pane.status;
        let (focus, menu_pane, rename, hover_dir) = (pane.id.clone(), pane.clone(), pane.id.clone(), pane.cwd.clone());
        let close = pane.id.clone();
        let mono = crate::fonts::mono(cx);
        let drag = DraggedRow { id: pane.id.clone(), label: label.clone(), workspace: false, c };
        let drop_ws = pane.workspace_id.clone();
        let emphasized = pane.unseen || focused;
        let meta = match status {
            AgentStatus::NeedsInput => Some(("needs you".to_string(), c.warning)),
            AgentStatus::Done => Some(("done".to_string(), c.success)),
            AgentStatus::Error => Some(("error".to_string(), c.danger)),
            _ => percent.map(|n| (format!("{n}%"), c.subtle)),
        };
        let mut detail = div().flex().items_center().gap_1().line_height(px(13.0)).text_size(px(11.0)).text_color(c.subtle).min_w_0();
        let mut has_detail = false;
        if let Some(n) = task_number {
            detail = detail.child(div().flex_shrink_0().child(format!("Task {n}")));
            has_detail = true;
        }
        if let Some(b) = &branch {
            if has_detail {
                detail = detail.child(div().opacity(0.6).child("·"));
            }
            detail = detail.child(div().flex().items_center().gap_1().flex_shrink(1.0).min_w_0().font_family(mono.clone()).text_size(px(10.5))
                .child(Icon::new(IconName::GitBranch).size(px(10.0)))
                .child(div().truncate().child(b.clone())));
            has_detail = true;
        }
        if let Some(d) = &doing {
            if has_detail {
                detail = detail.child(div().opacity(0.6).child("·"));
            }
            detail = detail.child(div().flex_1().min_w_0().truncate().when(status == AgentStatus::NeedsInput, |x| x.text_color(c.warning)).child(d.clone()));
            has_detail = true;
        }
        let row = div().id(SharedString::from(format!("row-{}", pane.id))).flex().items_center().gap(px(9.0)).rounded(px(7.0)).px_1p5().py(px(5.5)).cursor_pointer()
            .text_size(px(12.5))
            .when(focused, |d| d.bg(c.active).text_color(c.fg))
            .when(!focused, |d| d.text_color(c.muted).hover(move |d| d.bg(c.hover).text_color(c.fg)))
            .when(pane.archived && !focused, |d| d.opacity(0.6))
            .tooltip(move |window, cx| Tooltip::new(tooltip.clone()).build(window, cx))
            .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                if *hovered {
                    this.refresh_listing(hover_dir.clone(), cx);
                }
            }))
            .on_click(cx.listener(move |this, e: &ClickEvent, window, cx| match row_click(task.is_some(), e.click_count()) {
                RowClick::Thread => this.home_drill(task.as_deref().unwrap_or_default(), Some(Some(focus.clone())), cx),
                // From a task's row, leave Home for the pane (Focus alone would stay in Home).
                RowClick::Pane if task.is_some() => this.home_focus_pane(&focus, window, cx),
                RowClick::Pane => this.execute(Command::Focus(PaneRef::Id(focus.clone())), window, cx),
                RowClick::Rename => this.start_rename(&rename, window, cx),
            }))
            .on_mouse_up(MouseButton::Middle, Self::close_on_middle_click(close, cx))
            .on_mouse_down(MouseButton::Right, cx.listener(move |this, e: &MouseDownEvent, _, cx| {
                let mut items = this.pane_menu(&menu_pane, cx);
                // Under a task: its thread first, and "Focus" says where it goes.
                if let Some(t) = menu_task.clone() {
                    let (id, pane) = (menu_pane.id.clone(), menu_pane.id.clone());
                    if menu_pane.headless && !menu_pane.archived {
                        items.splice(0..1, [
                            MenuItem::run("Open its thread in Home", move |this, _, cx| this.home_drill(&t, Some(Some(id.clone())), cx)),
                        ]);
                    } else {
                        items.splice(0..1, [
                            MenuItem::run("Open its thread in Home", move |this, _, cx| this.home_drill(&t, Some(Some(id.clone())), cx)),
                            MenuItem::run("Open pane", move |this, window, cx| this.home_focus_pane(&pane, window, cx)),
                        ]);
                    }
                }
                let title = menu_pane.worktree.as_ref().map_or(menu_pane.cwd.clone(), |t| t.branch.clone());
                this.open_menu(e.position, Some(title), items, cx);
            }))
            .child(Self::session_tile(pane, status, card_bg(c), c))
            .child(
                div().flex_1().min_w_0().flex().flex_col()
                    .child(div().flex().items_center().gap_1p5().line_height(px(15.0))
                        .child(match renaming {
                            Some(input) => div().flex_1().child(Input::new(&input)).into_any_element(),
                            None => div().flex_1().min_w_0().truncate().when(emphasized, |d| d.text_color(c.fg).font_weight(FontWeight::MEDIUM)).child(super::title_swap::title("side", &pane.id, &label)).into_any_element(),
                        })
                        .when_some(meta, |d, (text, color)| d.child(div().flex_shrink_0().text_size(px(10.5)).text_color(color).when(percent.is_some() && status == AgentStatus::Working, |d| d.font_family(mono.clone())).child(text))))
                    .when(has_detail, |d| d.child(detail)),
            );
        if !sortable {
            return row.into_any_element();
        }
        row.on_drag(drag, |row, _, _, cx| cx.new(|_| row.clone()))
            .drag_over::<DraggedRow>(move |d, dragged, _, _| if dragged.workspace { d } else { d })
            .on_drop(cx.listener(move |this, dragged: &DraggedRow, _, cx| {
                if dragged.workspace {
                    return;
                }
                let id = dragged.id.clone();
                this.update_state(cx, |s| {
                    let Some(w) = s.workspaces.iter_mut().find(|w| w.id == drop_ws) else { return };
                    let Some(pane) = w.panes.iter().find(|p| p.id == id).cloned() else { return };
                    let (mut group, rest): (Vec<Pane>, Vec<Pane>) = w.panes.drain(..).partition(|p| p.archived == pane.archived);
                    if let Some(from) = group.iter().position(|p| p.id == id) {
                        move_item(&mut group, from, index);
                    }
                    w.panes = if pane.archived { rest.into_iter().chain(group).collect() } else { group.into_iter().chain(rest).collect() };
                });
            }))
            .into_any_element()
    }

    /// A task in an expanded workspace: its stage icon, name and stage over its agents' logos and
    /// number. Calm on purpose: no live step or percent (the tooltip has the step), and it never
    /// moves when its status changes.
    fn render_task_row(&self, ws_id: &str, g: &TaskGroup, open: bool, asks: bool, c: Colors, cx: &mut Context<Self>) -> AnyElement {
        let s = self.state.read(cx);
        let t = g.task;
        let statuses: Vec<AgentStatus> = g.panes.iter().filter(|p| p.provider != "shell").map(|p| p.status).collect();
        let working = self.task_working(t, cx);
        let (dot, stage) = task_row_state(t.stage, &statuses, asks, working);
        let mut mark = task_mark(t.stage, stage);
        // Planning and checking turn the loader too while something really works.
        let spin = dot == AgentStatus::Working && (working || statuses.contains(&AgentStatus::Working));
        if spin {
            mark.icon = StageIcon::Working;
        }
        let stage = mark.label;
        let agents: Vec<&Pane> = g.panes.iter().copied().filter(|p| p.provider != "shell").collect();
        // Lit while its main chat shows: its thread in Home, or (elsewhere) its focused pane. An
        // other agent's chat lights only that agent's row.
        let open_pane = |id: &str| s.pane(id).is_some();
        let lone = lone_thread(&g.panes);
        let focused = if let Some(p) = lone {
            // The task's only row: lit for any of its chats in Home, else for its focused pane.
            if s.view() == View::Home { self.home.thread.as_deref() == Some(t.id.as_str()) } else { s.focused_pane_id.as_deref() == Some(p.id.as_str()) && s.active_workspace_id == p.workspace_id }
        } else if s.view() == View::Home {
            self.home.thread.as_deref() == Some(t.id.as_str()) && task_row_lit(t.mode, self.home.agent.get(&t.id).map(String::as_str), &t.panes, open_pane)
        } else {
            // A forked or remote task's main chat is no pane of it, only Home shows it.
            g.panes.iter().any(|p| s.focused_pane_id.as_deref() == Some(p.id.as_str()) && s.active_workspace_id == p.workspace_id && t.mode == TaskMode::Light && task_row_lit(t.mode, Some(&p.id), &t.panes, open_pane))
        };
        let target = task_focus_target(&g.panes).map(|p| p.id.clone());
        let step = target.as_ref().and_then(|id| s.progress.get(id)).and_then(|e| e.step.clone());
        let label = task_row_title(t);
        // A task no local workspace shows (another machine's): where it runs goes first.
        let number = if t.machine.is_some() { format!("{} · {}", t.workspace, t.title()) } else { t.title() };
        let full_goal = t.goal.chars().take(300).collect::<String>().trim().to_string();
        let mut tip = if t.name.trim().is_empty() { vec![format!("{} · {full_goal}", t.title())] } else { vec![format!("{} · {}", t.title(), t.name.trim()), full_goal] };
        tip.push(format!("Stage: {stage}"));
        tip.push(match g.panes.len() {
            0 => "No agents here yet".into(),
            n => format!("Agents: {n}"),
        });
        tip.extend(agents.iter().map(|p| {
            let model = Self::pane_badge(p).map_or_else(|| s.provider_name(&p.provider), |b| b.name);
            format!("• {} · {model} ({})", s.pane_label(p), status_label(p.status))
        }));
        tip.extend(step.map(|a| format!("Now: {}", super::home_nav::one_line(&a))));
        tip.push(if task_expandable(&g.panes) {
            "Click to open its thread in Home · ▸ shows its agents · right-click for more".into()
        } else if lone.is_some() {
            "Click to open its thread in Home · double-click opens its pane · right-click for more".into()
        } else {
            "Click to open its thread in Home · right-click for more".into()
        });
        let tip = tip.join("\n");
        let tone = tone_color(mark.tone, c);
        let stage = if agents.len() > 1 { format!("{stage} · {}", agents.len()) } else { stage.to_string() };
        let task_id = t.id.clone();
        let (lone_click, lone_menu, orchestrated) = (lone.map(|p| p.id.clone()), lone.cloned(), t.mode != TaskMode::Light);
        let (drill, menu_task, menu_pane) = (t.id.clone(), t.clone(), target.clone());
        let chevron = task_expandable(&g.panes).then(|| {
            div().id(SharedString::from(format!("task-chevron-{ws_id}-{}", t.id))).flex().items_center().flex_shrink_0().rounded_sm().px_0p5().text_color(c.subtle)
                .hover(move |d| d.bg(c.hover).text_color(c.fg))
                .tooltip(move |window, cx| Tooltip::new(if open { "Hide its agents" } else { "Show its agents" }).build(window, cx))
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.update_state(cx, |s| toggle_expanded(s, "expandedTasks", &task_id));
                }))
                .child(Icon::new(if open { IconName::ChevronDown } else { IconName::ChevronRight }).size(px(12.0)))
        });
        div().id(SharedString::from(format!("task-{ws_id}-{}", t.id))).relative().flex().items_center().gap(px(9.0)).rounded(px(7.0)).px_1p5().py(px(5.5)).cursor_pointer()
            .text_size(px(12.5))
            .when(focused, |d| d.bg(c.active).text_color(c.fg))
            .when(!focused, |d| d.text_color(c.muted).hover(move |d| d.bg(c.hover).text_color(c.fg)))
            .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
            .on_click(cx.listener(move |this, e: &ClickEvent, window, cx| match &lone_click {
                // As a click on its agent's row would.
                Some(pane) => match row_click(true, e.click_count()) {
                    RowClick::Thread => this.home_drill(&drill, Some(Some(pane.clone())), cx),
                    _ => this.home_focus_pane(pane, window, cx),
                },
                None => this.home_drill(&drill, Some(None), cx),
            }))
            .on_mouse_down(MouseButton::Right, cx.listener(move |this, e: &MouseDownEvent, _, cx| {
                let id = menu_task.id.clone();
                let items = match &lone_menu {
                    // Its agent's actions, then the task's.
                    Some(pane) => {
                        let mut items = this.pane_menu(pane, cx);
                        let (thread, agent, open_pane) = (id.clone(), pane.id.clone(), pane.id.clone());
                        let mut first = vec![
                            MenuItem::run("Open its thread in Home", move |this, _, cx| this.home_drill(&thread, Some(Some(agent.clone())), cx)),
                        ];
                        if !pane.headless || pane.archived {
                            first.push(MenuItem::run("Open pane", move |this, window, cx| this.home_focus_pane(&open_pane, window, cx)));
                        }
                        // A fork's or remote task's main chat is not its agent's.
                        if orchestrated {
                            first.push(MenuItem::run("Open orchestrator chat", move |this, _, cx| this.home_drill(&id, Some(None), cx)));
                        }
                        items.splice(0..1, first);
                        items.push(MenuItem::Separator);
                        // The agent's menu already reveals the worktree, and "Open pane" shows it in its workspace.
                        items.extend(this.task_menu(&menu_task, None, cx).into_iter().filter(|i| !matches!(i, MenuItem::Item { label, .. } if label.starts_with("Open worktree") || label == "Show in its workspace")));
                        items
                    }
                    None => {
                        let mut items = vec![MenuItem::run("Open its thread in Home", move |this, _, cx| this.home_drill(&id, Some(None), cx)), MenuItem::Separator];
                        items.extend(this.task_menu(&menu_task, menu_pane.as_deref(), cx));
                        items
                    }
                };
                this.open_menu(e.position, Some(menu_task.title()), items, cx);
            }))
            .when(open, |d| d.child(tree_trunk(TREE_X_TASK, STAGE_HEIGHT / 2.0, c)))
            .child(task_mark_view(mark, spin, SharedString::from(format!("task-sp-{ws_id}-{}", t.id)), c))
            .child(div().flex_1().min_w_0().flex().flex_col().gap_0p5()
                .child(div().flex().items_center().gap_1p5().line_height(px(15.0))
                    .child(div().flex_1().min_w_0().truncate().font_weight(FontWeight::SEMIBOLD).child(super::title_swap::title("side", &task_swap_key(&t.id), &label)))
                    .child(div().flex_shrink_0().text_size(px(10.5)).text_color(tone).child(stage))
                    .children(chevron))
                .child(div().flex().items_center().gap_1p5().min_w_0().h(px(16.0)).text_size(px(11.0)).text_color(c.subtle)
                    .when(!agents.is_empty(), |d| d.child(agent_logos(&agents, c)))
                    .child(div().min_w_0().truncate().line_height(px(13.0)).child(number))))
            .into_any_element()
    }

    /// A collapsible group row in an expanded workspace ("Other agents · N", "Archived · N").
    fn render_collapsible_group_row(
        &self,
        id: String,
        icon: IconName,
        label: String,
        tip: &'static str,
        persist_key: &'static str,
        ws_id: &str,
        showing: bool,
        c: Colors,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let flip = ws_id.to_string();
        div().id(SharedString::from(id)).relative().flex().items_center().gap_2().rounded(px(7.0)).px_2().h(px(26.0)).text_size(px(12.0)).text_color(c.subtle).cursor_pointer()
            .hover(move |d| d.bg(c.hover).text_color(c.fg))
            .tooltip(move |window, cx| Tooltip::new(tip).build(window, cx))
            .on_click(cx.listener(move |this, _, _, cx| this.update_state(cx, |s| toggle_expanded(s, persist_key, &flip))))
            .when(showing, |d| d.child(tree_trunk(TREE_X_OTHER, 0.0, c)))
            .child(Icon::new(icon).size(px(12.0)))
            .child(div().flex_1().child(label))
            .child(Icon::new(if showing { IconName::ChevronDown } else { IconName::ChevronRight }).size(px(12.0)))
            .into_any_element()
    }

    /// One segment of the Sessions · Review · History control.
    /// One segment of the Sessions · Review · History control; a count takes the icon's place.
    /// Labels show when the sidebar is wide enough for all three tabs, else the icons alone.
    fn nav_tab(&self, id: &'static str, icon: IconName, label: &'static str, tip: String, count: usize, labels: bool, c: Colors) -> Stateful<Div> {
        div().id(id).flex_1().min_w_0().h(px(28.0)).flex().items_center().justify_center().gap_1p5().rounded(px(6.0)).text_size(px(12.0)).text_color(c.muted).cursor_pointer()
            .hover(move |d| d.bg(c.hover).text_color(c.fg))
            .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
            .child(if count > 0 { Self::count_badge(count, c).into_any_element() } else { Icon::new(icon).size(px(14.0)).flex_shrink_0().into_any_element() })
            .when(labels, |d| d.child(div().truncate().child(label)))
    }

    fn count_badge(n: usize, c: Colors) -> Div {
        div().min_w(px(16.0)).h(px(16.0)).px_1().flex().items_center().justify_center().rounded_full().bg(c.accent).text_size(px(10.0)).font_weight(FontWeight::SEMIBOLD).text_color(c.on_accent).child(n.to_string())
    }

    /// Agents waiting for you, in every workspace.
    fn waiting_panes(&self, cx: &App) -> Vec<Pane> {
        self.state.read(cx).all_panes().filter(|p| !p.archived && p.provider != "shell" && p.status == AgentStatus::NeedsInput).cloned().collect()
    }

    fn open_reviews(&self, cx: &App) -> usize {
        let s = self.state.read(cx);
        let everywhere = s.view() == View::Overview;
        self.review.reviews.iter().filter(|r| r.status == ReviewStatus::Open && (everywhere || r.remote.is_some() || r.workspace_id == s.active_workspace_id)).count()
    }

    pub(super) fn render_sidebar(&mut self, c: &Colors, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let c = *c;
        let s = self.state.read(cx);
        let keys = |cmd: Command| commands::keys_for(&cmd, s);
        let overlay = |o: Overlay| Command::Overlay { overlay: o, provider: None };
        let with_keys = |label: &str, k: Option<String>| k.map_or(label.to_string(), |k| format!("{label} ({k})"));
        let (progress_tip, review_tip, history_tip) = (
            with_keys("Session progress", keys(overlay(Overlay::Progress))),
            with_keys("Review finished work", keys(overlay(Overlay::Review))),
            with_keys("Merged features", keys(overlay(Overlay::History))),
        );
        let settings_tip = with_keys("Settings", keys(Command::Settings(None)));
        let new_keys = keys(overlay(Overlay::NewPane)).unwrap_or_default();
        let active_ws = s.active_workspace_id.clone();
        let review_count = self.open_reviews(cx);
        let mono = crate::fonts::mono(cx);

        // The three views: icon-only tabs (labels live in the tooltips).
        let labels = false;
        let sessions = self.nav_tab("nav-sessions", IconName::Activity, "Sessions", progress_tip, 0,labels, c)
            .on_click(cx.listener(|this, _, window, cx| this.execute(Command::Overlay { overlay: Overlay::Progress, provider: None }, window, cx)));
        let review = self.nav_tab("nav-review", IconName::Inbox, "Review", review_tip, review_count,labels, c)
            .on_click(cx.listener(|this, _, window, cx| this.execute(Command::Overlay { overlay: Overlay::Review, provider: None }, window, cx)));
        let history = self.nav_tab("nav-history", IconName::Clock, "History", history_tip, 0,labels, c)
            .on_click(cx.listener(|this, _, window, cx| this.execute(Command::Overlay { overlay: Overlay::History, provider: None }, window, cx)));
        let home_nav = self.render_home_nav(false, c, cx);
        let top = div().flex().flex_col().gap_2().px_2p5().pt_2p5().pb_2()
            .child(home_nav)
            .child(div().flex().gap_px().p(px(2.0)).rounded(px(8.0)).bg(c.app).border_1().border_color(c.edge).child(sessions).child(review).child(history));

        // Needs you: approve or open waiting agents without finding their pane.
        let waiting = self.waiting_panes(cx);
        let needs = (!waiting.is_empty()).then(|| {
            let tint = Hsla { a: 0.06, ..c.warning };
            let mut sec = div().mt_2p5().p_1().rounded_lg().bg(tint).border_1().border_color(Hsla { a: 0.16, ..c.warning })
                .child(div().flex().items_center().gap(px(7.0)).h(px(26.0)).px_1p5().text_size(px(11.0)).font_weight(FontWeight::SEMIBOLD).text_color(c.warning)
                    .child(div().size(px(7.0)).rounded_full().bg(c.warning))
                    .child("Needs you")
                    .child(div().font_weight(FontWeight::NORMAL).text_color(c.subtle).font_family(mono.clone()).child(waiting.len().to_string())));
            let s = self.state.read(cx);
            for p in &waiting {
                let ask = s.progress.get(&p.id).and_then(|e| e.step.as_deref()).map_or_else(|| "Waiting for your input".to_string(), super::home_nav::one_line);
                let (focus, approve, close) = (p.id.clone(), p.id.clone(), p.id.clone());
                sec = sec.child(
                    div().id(SharedString::from(format!("need-{}", p.id))).flex().items_center().gap(px(9.0)).rounded_md().px_1p5().py(px(7.0)).cursor_pointer()
                        .hover(move |d| d.bg(Hsla { a: 0.08, ..c.warning }))
                        .on_click(cx.listener(move |this, _, window, cx| this.open_waiting_pane(&focus, window, cx)))
                        .on_mouse_up(MouseButton::Middle, Self::close_on_middle_click(close, cx))
                        .child(Self::session_tile(p, p.status, c.panel, c))
                        .child(div().flex_1().min_w_0().flex().flex_col()
                            .child(div().truncate().text_size(px(12.5)).text_color(c.fg).child(s.pane_label(p)))
                            .child(div().truncate().text_size(px(11.5)).text_color(c.muted).child(ask)))
                        .child(div().id(SharedString::from(format!("approve-{}", p.id))).flex_shrink_0().h(px(24.0)).px_2p5().flex().items_center().rounded_md().bg(c.accent)
                            .text_size(px(11.5)).font_weight(FontWeight::MEDIUM).text_color(c.on_accent).cursor_pointer().hover(|d| d.opacity(0.9))
                            .tooltip(|window, cx| Tooltip::new("Approve what it's asking (sends its approve key)").build(window, cx))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                cx.stop_propagation();
                                this.execute(Command::Approve(PaneRef::Id(approve.clone())), window, cx);
                            }))
                            .child("Approve")),
                );
            }
            sec
        });

        let s = self.state.read(cx);
        let workspaces = s.workspaces.clone();
        let expanded_ids = s.expanded_workspaces.clone();
        let grouping = SidebarGrouping::read(s);
        let (expanded_tasks, expanded_other, expanded_archived) = (expanded_list(s, "expandedTasks"), expanded_list(s, "expandedOther"), expanded_list(s, "expandedArchived"));
        let tasks = self.home.tasks.clone();
        let asking = if grouping == SidebarGrouping::Tasks { self.waiting_task_ids(cx) } else { HashSet::new() };
        let card_bg = card_bg(c);
        let mut list = div().mt_1().flex().flex_col().gap_1p5();
        for (i, ws) in workspaces.iter().enumerate() {
            // Other machines' workspaces are listed under them (Connected).
            if ws.remote.is_some() {
                continue;
            }
            let active = ws.id == active_ws;
            let expanded = expanded_ids.contains(&ws.id);
            let hue = name_hue(&ws.name) / 360.0;
            let color = hsla(hue, 0.65, 0.62, 1.0);
            let live: Vec<&Pane> = ws.panes.iter().filter(|p| !p.archived).collect();
            let agents: Vec<&Pane> = live.iter().copied().filter(|p| p.provider != "shell").collect();
            let listing = self.sidebar.listings.get(&ws.root_dir);
            let agent_statuses: Vec<AgentStatus> = agents.iter().map(|p| p.status).collect();
            let tip = workspace_tooltip(ws, listing, expanded, &agent_statuses, "Double-click to open · drag to reorder");
            let (toggle, menu_ws, hover_dir) = (ws.id.clone(), ws.clone(), ws.root_dir.clone());
            let count = |st: AgentStatus| agents.iter().filter(|p| p.status == st).count();
            let (working, waiting_here, done) = (count(AgentStatus::Working), count(AgentStatus::NeedsInput), count(AgentStatus::Done));
            let summary = (!expanded && !agents.is_empty()).then(|| agent_summary(working, waiting_here, done, c));
            let task_count = if grouping == SidebarGrouping::Tasks { group_panes(ws, &tasks).tasks.len() } else { 0 };
            let count_text = header_count(task_count, agents.len(), live.len());
            let top_row = div().flex().items_center().gap_2()
                .child(monogram_tile(&ws.name))
                .child(div().flex_1().min_w_0().truncate().child(ws.name.clone()))
                .when(active, |d| d.child(div().size(px(6.0)).flex_shrink_0().rounded_full().bg(color)))
                .when_some(count_text.filter(|_| !expanded), |d, n| d.child(div().text_size(px(10.5)).font_weight(FontWeight::NORMAL).text_color(c.subtle).font_family(mono.clone()).child(n)))
                .child(Icon::new(if expanded { IconName::ChevronDown } else { IconName::ChevronRight }).size(px(13.0)).text_color(c.subtle));
            let header = div().id(SharedString::from(format!("ws-{}", ws.id))).flex().flex_col().justify_center().px_2().py(px(6.0)).cursor_pointer().text_size(px(13.0))
                .when(expanded, |d| d.rounded_t(px(10.0)))
                .when(!expanded, |d| d.rounded(px(10.0)))
                .when(!expanded && active, |d| d.bg(card_bg))
                .when(active || expanded, |d| d.text_color(c.fg).font_weight(FontWeight::MEDIUM))
                .when(!(active || expanded), |d| d.text_color(c.muted))
                .hover(move |d| d.bg(c.hover).text_color(c.fg))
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
                    let items = this.workspace_menu(&menu_ws, cx);
                    this.open_menu(e.position, Some(menu_ws.root_dir.clone()), items, cx);
                }))
                .on_drag(DraggedRow { id: ws.id.clone(), label: ws.name.clone(), workspace: true, c }, |row, _, _, cx| cx.new(|_| row.clone()))
                .drag_over::<DraggedRow>(move |d, dragged, _, _| if dragged.workspace { d } else { d })
                .on_drop(cx.listener(move |this, dragged: &DraggedRow, _, cx| {
                    if !dragged.workspace {
                        return;
                    }
                    let id = dragged.id.clone();
                    this.update_state(cx, |s| {
                        if let Some(from) = s.workspaces.iter().position(|w| w.id == id) {
                            move_item(&mut s.workspaces, from, i);
                        }
                    });
                }))
                .child(top_row)
                .children(summary);
            let mut group = div().relative().rounded(px(10.0)).border_1()
                .border_color(if expanded || active { c.edge } else { gpui_kit::transparent_black() })
                .when(expanded, |d| d.bg(card_bg))
                .child(header);
            if expanded {
                let mut panes = div().flex().flex_col().gap_0p5().p_1();
                let live: Vec<Pane> = ws.panes.iter().filter(|p| !p.archived).cloned().collect();
                let archived = archived_panes(ws, &tasks);
                // Tasks: even a workspace without one folds its panes under "Other agents" (those
                // that need you are in the "Needs you" section anyway).
                let groups = (grouping == SidebarGrouping::Tasks).then(|| group_panes(ws, &tasks));
                match groups {
                    None => {
                        for (j, p) in live.iter().enumerate() {
                            panes = panes.child(self.render_pane_row(p, j, true, None, None, c, cx));
                        }
                    }
                    Some(groups) => {
                        // Rows keep their place among all live panes, so dragging still reorders them.
                        let at = |p: &Pane| live.iter().position(|x| x.id == p.id).unwrap_or(0);
                        for g in &groups.tasks {
                            let open = expanded_tasks.contains(&g.task.id) && task_expandable(&g.panes);
                            panes = panes.child(self.render_task_row(&ws.id, g, open, asking.contains(&g.task.id), c, cx));
                            if open {
                                for (k, p) in g.panes.iter().enumerate() {
                                    panes = panes.child(tree_child(self.render_pane_row(p, at(p), true, Some(&g.task.id), None, c, cx), TREE_X_TASK, k + 1 == g.panes.len(), c));
                                }
                            }
                        }
                        if !groups.other.is_empty() {
                            let showing = expanded_other.contains(&ws.id);
                            let tip = if showing { "Hide agents that belong to no task" } else { "Show agents that belong to no task" };
                            panes = panes.child(self.render_collapsible_group_row(format!("other-{}", ws.id), IconName::Users, format!("Other agents · {}", groups.other.len()), tip, "expandedOther", &ws.id, showing, c, cx));
                            if showing {
                                for (k, p) in groups.other.iter().enumerate() {
                                    panes = panes.child(tree_child(self.render_pane_row(p, at(p), true, None, None, c, cx), TREE_X_OTHER, k + 1 == groups.other.len(), c));
                                }
                            }
                        }
                    }
                }
                if !archived.is_empty() {
                    let showing = expanded_archived.contains(&ws.id);
                    let tip = if showing { "Hide archived sessions" } else { "Show archived sessions" };
                    panes = panes.child(self.render_collapsible_group_row(format!("archived-{}", ws.id), IconName::Archive, format!("Archived · {}", archived.len()), tip, "expandedArchived", &ws.id, showing, c, cx));
                    if showing {
                        for (j, entry) in archived.iter().enumerate() {
                            panes = panes.child(tree_child(self.render_pane_row(entry.pane, j, false, None, entry.task_number, c, cx), TREE_X_OTHER, j + 1 == archived.len(), c));
                        }
                    }
                }
                if let Some(list) = self.render_worktree_list(ws, c, cx) {
                    panes = panes.child(list);
                }
                let target = ws.id.clone();
                let new_keys = new_keys.clone();
                panes = panes.child(
                    div().id(SharedString::from(format!("new-agent-{}", ws.id))).group("new-agent").flex().items_center().gap_2().rounded(px(7.0)).px_2().h(px(28.0)).text_size(px(12.0)).text_color(c.subtle).cursor_pointer()
                        .hover(move |d| d.bg(c.hover).text_color(c.fg))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            if this.state.read(cx).active_workspace_id != target {
                                this.execute(Command::WorkspaceSwitch(target.clone()), window, cx);
                            }
                            this.execute(Command::Overlay { overlay: Overlay::NewPane, provider: None }, window, cx);
                        }))
                        .child(Icon::new(IconName::Plus).size(px(12.0)))
                        .child(div().flex_1().child(if ws.panes.is_empty() { "No agents yet · start one" } else { "New agent" }))
                        .when(!new_keys.is_empty(), |d| d.child(div().invisible().group_hover("new-agent", |d| d.visible()).font_family(mono.clone()).text_size(px(10.0)).child(new_keys))),
                );
                group = group.child(panes);
            }
            list = list.child(group);
        }
        let any_expanded = !expanded_ids.is_empty();
        let label = div().flex().h(px(26.0)).mt_1().items_center().justify_between().pl_1p5()
            .child(div().text_size(px(11.0)).font_weight(FontWeight::SEMIBOLD).text_color(c.subtle).child("Workspaces"))
            .child(div().flex().items_center()
                .child(div().id("sidebar-grouping").rounded_sm().p_1().text_color(c.subtle).cursor_pointer().hover(move |d| d.bg(c.hover).text_color(c.fg))
                    .tooltip(move |window, cx| Tooltip::new(match grouping {
                        SidebarGrouping::Tasks => "Grouped by task · click to list every agent",
                        SidebarGrouping::Agents => "Listing every agent · click to group by task",
                    }).build(window, cx))
                    .on_click(cx.listener(move |this, _, _, cx| this.update_state(cx, |s| grouping.other().write(s))))
                    .child(Icon::new(if grouping == SidebarGrouping::Tasks { IconName::ListTodo } else { IconName::Users }).size(px(13.0))))
                .child(div().id("collapse-all").rounded_sm().p_1().text_color(c.subtle).when(!any_expanded, |d| d.opacity(0.4))
                    .when(any_expanded, |d| d.cursor_pointer().hover(move |d| d.bg(c.hover).text_color(c.fg)))
                    .tooltip(|window, cx| Tooltip::new("Collapse all workspaces").build(window, cx))
                    .on_click(cx.listener(|this, _, _, cx| this.update_state(cx, |s| s.expanded_workspaces.clear())))
                    .child(Icon::new(IconName::ChevronsDownUp).size(px(13.0))))
                .child(div().id("new-workspace").rounded_sm().p_1().text_color(c.subtle).cursor_pointer().hover(move |d| d.bg(c.hover).text_color(c.fg))
                    .tooltip(|window, cx| Tooltip::new("New workspace").build(window, cx))
                    .on_click(cx.listener(|this, _, window, cx| this.execute(Command::WorkspaceCreate, window, cx)))
                    .child(Icon::new(IconName::Plus).size(px(13.0)))));

        // Tasks: the ones no workspace above lists (Home's task panel is hidden then).
        let elsewhere = (grouping == SidebarGrouping::Tasks).then(|| tasks_elsewhere(&workspaces, &tasks)).filter(|t| !t.is_empty()).map(|rest| {
            let mut sec = div().flex().flex_col().gap_0p5().px_1()
                .child(div().flex().h(px(26.0)).mt_2().items_center().pl_1p5().mx(px(-4.0)).text_size(px(11.0)).font_weight(FontWeight::SEMIBOLD).text_color(c.subtle).child("Tasks elsewhere"));
            for t in rest {
                sec = sec.child(self.render_task_row("elsewhere", &TaskGroup { task: t, panes: Vec::new() }, false, asking.contains(&t.id), c, cx));
            }
            sec
        });
        let connected = self.render_connected(c, cx);
        let footer = self.render_sidebar_footer(false, &settings_tip, c, cx);
        let width = px(self.state.read(cx).sidebar_width as f32);
        div().w(width).h_full().flex_shrink_0().flex().flex_col().overflow_hidden().rounded_2xl().border_1().border_color(c.edge).bg(c.panel)
            .child(top)
            .child(div().id("sidebar-list").flex_1().min_h_0().overflow_y_scroll().px_2().pb_3().children(needs).child(label).child(list).children(elsewhere).children(connected))
            .child(footer)
    }

    /// Logo, version, the update button (only when one is out), light/dark and settings.
    fn render_sidebar_footer(&self, rail: bool, settings_tip: &str, c: Colors, cx: &mut Context<Self>) -> Div {
        let mono = crate::fonts::mono(cx);
        let theme_id = self.state.read(cx).theme.clone();
        let def = theme::theme_by_id(&theme_id);
        let pair = theme::theme_by_id(&def.pair).name.clone();
        let dark = def.mode == "dark";
        let update = self.updates.available.as_ref().map(|a| a.version.clone());
        let installing = self.updates.is_installing();
        let install_pct = self.updates.install_percent();
        let settings_tip = settings_tip.to_string();
        let icon_button = move |id: &'static str| div().id(id).size(px(26.0)).flex().items_center().justify_center().rounded_md().text_color(c.subtle).cursor_pointer().hover(move |d| d.bg(c.hover).text_color(c.fg));
        let update_button = update.map(|version| {
            let tip = if installing {
                match install_pct {
                    Some(pct) => format!("Installing winfer {version} ({pct}%)…"),
                    None => format!("Installing winfer {version}…"),
                }
            } else {
                format!("Update to winfer {version}")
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
                .on_click(cx.listener(move |this, _, window, cx| {
                    if this.updates.is_installing() {
                        this.execute(Command::Settings(Some("updates".into())), window, cx);
                    } else {
                        this.execute(Command::ShowReleaseNotes(true), window, cx);
                    }
                }))
                .child(icon)
                .child(dot)
        });
        let theme_button = icon_button("theme-toggle")
            .tooltip(move |window, cx| Tooltip::new(format!("Switch to {pair} (more themes in Settings)")).build(window, cx))
            .on_click(cx.listener(|this, _, window, cx| {
                let next = theme::theme_by_id(&this.state.read(cx).theme).pair.clone();
                this.execute(Command::Theme(next), window, cx);
            }))
            .child(Icon::new(if dark { IconName::Sun } else { IconName::Moon }).size(px(14.0)));
        let settings_button = icon_button("settings-button")
            .tooltip(move |window, cx| Tooltip::new(settings_tip.clone()).build(window, cx))
            .on_click(cx.listener(|this, _, window, cx| this.execute(Command::Settings(None), window, cx)))
            .child(Icon::new(IconName::Settings).size(px(14.0)));
        let logo = img(LOGO.clone()).size(px(26.0)).flex_shrink_0().rounded(px(7.0)).object_fit(ObjectFit::Cover);
        if rail {
            return div().flex().flex_col().items_center().gap_1().py_2()
                .child(logo).children(update_button).child(settings_button);
        }
        div().flex().items_center().gap_2().pl_3().pr_2().py_2()
            .child(logo)
            .child(div().flex().flex_col().min_w_0()
                .child(div().text_size(px(12.0)).font_weight(FontWeight::SEMIBOLD).text_color(c.fg).child("winfer"))
                .child(div().truncate().font_family(mono).text_size(px(10.0)).text_color(c.subtle).child(env!("CARGO_PKG_VERSION"))))
            .children(update_button)
            .child(div().flex_1())
            .child(theme_button)
            .child(settings_button)
    }

    /// The collapsed sidebar: a 60 px icon rail with the same sections.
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
                .child(Self::session_tile(p, p.status, c.panel, c))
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
        let workspaces = s.workspaces.clone();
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
                    let items = this.workspace_menu(&menu_ws, cx);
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
        let footer = self.render_sidebar_footer(true, &settings_tip, c, cx);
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
        SidebarGrouping, archived_panes, checkout_details, tasks_elsewhere, collapsed_agents_summary, expanded_list, group_panes, header_count, monogram, most_urgent_status, move_item, name_hue, short_goal,
        task_focus_target, lone_thread, task_expandable, task_row_title, task_mark, StageIcon, StageTone, task_row_lit, TaskMode, task_row_state, task_swap_key, toggle_expanded, tree_geometry, row_click, RowClick, workspace_tooltip, TREE_INDENT, TREE_X_OTHER, TREE_X_TASK,
    };
    use super::super::home::{HomeTask, Stage};
    use serde_json::json;
    use winfer_core::model::{AgentStatus, AppState, Pane, Workspace};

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
    fn agent_rows_under_a_task_open_its_thread() {
        assert_eq!(row_click(true, 1), RowClick::Thread);
        assert_eq!(row_click(true, 2), RowClick::Pane, "double-click goes on to the pane");
        assert_eq!(row_click(false, 1), RowClick::Pane, "Other agents and Agents mode focus the pane");
        assert_eq!(row_click(false, 2), RowClick::Rename);
    }

    #[test]
    fn tree_lines_center_on_the_parent_and_end_at_the_agent_tile() {
        for x in [TREE_X_TASK, TREE_X_OTHER] {
            let (left, elbow) = tree_geometry(x);
            assert_eq!(left + 0.5, x, "1px line centered under the parent's dot/icon");
            assert_eq!(left + elbow, TREE_INDENT + 6.0, "elbow reaches the tile, past the row's 6px padding");
            assert!(elbow >= 8.0, "elbow stays visible: {elbow}");
            assert_eq!((left * 2.0).fract(), 0.0, "whole device pixels at 2x");
        }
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
    fn a_task_row_opens_the_agent_that_needs_you_then_one_working_then_the_last() {
        let (a, b, c, sh) = (pane("a", "claude", AgentStatus::Idle), pane("b", "codex", AgentStatus::Working), pane("c", "claude", AgentStatus::NeedsInput), pane("sh", "shell", AgentStatus::Idle));
        assert_eq!(task_focus_target(&[&a, &b, &c]).map(|p| p.id.as_str()), Some("c"));
        assert_eq!(task_focus_target(&[&a, &b, &sh]).map(|p| p.id.as_str()), Some("b"));
        assert_eq!(task_focus_target(&[&b.clone(), &a, &sh]).map(|p| p.id.as_str()), Some("b"));
        assert_eq!(task_focus_target(&[&a, &sh]).map(|p| p.id.as_str()), Some("sh"));
        assert!(task_focus_target(&[]).is_none());
    }

    #[test]
    fn only_a_task_with_several_threads_expands() {
        let (a, b) = (pane("a", "claude", AgentStatus::Idle), pane("b", "codex", AgentStatus::Idle));
        for (panes, lone, expands) in [(vec![], None, false), (vec![&a], Some("a"), false), (vec![&a, &b], None, true)] {
            assert_eq!(lone_thread(&panes).map(|p| p.id.as_str()), lone);
            assert_eq!(task_expandable(&panes), expands);
        }
    }

    #[test]
    fn a_task_row_is_lit_only_while_its_main_chat_shows() {
        let panes = vec!["a".to_string(), "b".to_string()];
        let all = |_: &str| true;
        // A fork's main chat is its orchestrator's.
        assert!(task_row_lit(TaskMode::Fork, None, &panes, all));
        assert!(!task_row_lit(TaskMode::Fork, Some("a"), &panes, all));
        // A light task's is its agent's, whether opened from the task row or the agent's.
        assert!(task_row_lit(TaskMode::Light, None, &panes, all));
        assert!(task_row_lit(TaskMode::Light, Some("a"), &panes, all));
        assert!(!task_row_lit(TaskMode::Light, Some("b"), &panes, all));
        // A picked agent that closed falls back to the main chat.
        assert!(task_row_lit(TaskMode::Fork, Some("b"), &panes, |p| p != "b"));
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
    fn each_stage_has_its_icon_and_colour() {
        use {StageIcon as I, StageTone as T};
        for (stage, label, icon, tone) in [
            (Stage::Planning, "planning", I::Planning, T::Running),
            (Stage::Running, "running", I::Working, T::Running),
            (Stage::Checking, "checking", I::Checking, T::Running),
            (Stage::NeedsYou, "needs you", I::Attention, T::NeedsYou),
            (Stage::Ready, "ready", I::Ready, T::Ready),
            (Stage::Merged, "ready", I::Merged, T::Merged),
            (Stage::Failed, "failed", I::Failed, T::Failed),
            (Stage::Cancelled, "cancelled", I::Cancelled, T::Muted),
            (Stage::Running, "done", I::Ready, T::Ready),
            (Stage::Running, "idle", I::Idle, T::Muted),
        ] {
            let mark = task_mark(stage, label);
            assert_eq!((mark.icon, mark.tone), (icon, tone), "{label}");
        }
        assert_eq!(task_mark(Stage::Merged, "ready").label, "merged");
    }

    #[test]
    fn collapsed_header_counts_tasks_then_agents_then_panes() {
        assert_eq!(header_count(3, 43, 44).as_deref(), Some("3 tasks"));
        assert_eq!(header_count(1, 2, 2).as_deref(), Some("1 task"));
        assert_eq!(header_count(0, 43, 44).as_deref(), Some("43 agents"));
        assert_eq!(header_count(0, 1, 1).as_deref(), Some("1 agent"));
        assert_eq!(header_count(0, 0, 2).as_deref(), Some("2"));
        assert_eq!(header_count(0, 0, 0), None);
    }

    #[test]
    fn goals_shorten_to_one_line() {
        assert_eq!(short_goal("\n  Fix the login bug\nmore detail"), "Fix the login bug");
        let long = "x".repeat(80);
        assert_eq!(short_goal(&long), format!("{}…", "x".repeat(60)));
    }

    #[test]
    fn grouping_defaults_to_tasks_and_survives_a_save() {
        let mut s = AppState::new();
        s.workspaces.push(workspace(vec![]));
        assert_eq!(SidebarGrouping::read(&s), SidebarGrouping::Tasks);
        SidebarGrouping::Agents.write(&mut s);
        assert_eq!(SidebarGrouping::read(&s), SidebarGrouping::Agents);
        toggle_expanded(&mut s, "expandedTasks", "t1");
        toggle_expanded(&mut s, "expandedTasks", "t2");
        toggle_expanded(&mut s, "expandedTasks", "t1");
        let mut back = AppState::new();
        back.hydrate(s.snapshot());
        assert_eq!(SidebarGrouping::read(&back), SidebarGrouping::Agents);
        assert_eq!(expanded_list(&back, "expandedTasks"), vec!["t2".to_string()]);
        assert_eq!(SidebarGrouping::Agents.other(), SidebarGrouping::Tasks);
        let reset = super::super::settings_resets::find("sidebar.grouping").unwrap();
        assert!((reset.changed)(&back));
        (reset.reset)(&mut back);
        assert_eq!(SidebarGrouping::read(&back), SidebarGrouping::Tasks);
        assert!(!(reset.changed)(&back));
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
}
