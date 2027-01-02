//! Pure threads-first view model for the sidebar (Phase 2) and focused thread / overview (Phase 3).
//!
//! A **thread** is either:
//! - a [`HomeTask`] (its main chat plus 0..N sub-threads, which run headless by default), or
//! - a standalone tiled [`Pane`] (direct agent or shell not owned by any open task).
//!
//! All grouping, status derivation, sub-thread summaries, and filtering are built on top of the
//! existing helpers (`sidebar::group_panes`, `sidebar::tasks_elsewhere`, `sidebar::task_row_state`,
//! `home_nav::thread_sub`, `home_view::Root::task_threads`, `home_view::Root::home_waiting`) so
//! nothing is duplicated.

use super::home::{HomeTask, Stage, TaskMode};
use super::home_nav;
use super::model_badge::{self, ModelBadge};
use super::sidebar::{group_panes, task_row_state, task_row_title, tasks_elsewhere};
use super::Root;
use crate::model::{AgentStatus, AppState, Pane};
use crate::voice::task_pane;
use gpui_kit::App;
use std::collections::{HashMap, HashSet};

/// Stable identity of a thread in the sidebar and overview.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum ThreadId {
    /// A Home task (light, fork, or remote).
    Task(String),
    /// A standalone tiled pane (direct agent or shell not owned by any open task).
    Pane(String),
}

impl ThreadId {
    pub fn as_str(&self) -> &str {
        match self {
            Self::Task(id) | Self::Pane(id) => id,
        }
    }

    pub fn pane_id(&self) -> Option<&str> {
        match self {
            Self::Pane(id) => Some(id),
            Self::Task(_) => None,
        }
    }
}

/// Unified thread status covering main chat AND all sub-threads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ThreadStatus {
    NeedsYou,
    Working,
    Ready,
    Failed,
    Idle,
}

impl ThreadStatus {
    pub fn needs_you(self) -> bool {
        self == Self::NeedsYou
    }
}

/// Sidebar lifecycle bucket (`Ready` / `Working` / `Settled`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LifecycleBucket {
    /// Open thread whose work is ready for review/merge.
    Ready,
    /// Active thread (working, waiting on the user, failed, or a live standalone pane/shell).
    Working,
    /// Closed task (`Stage::Merged` or `Stage::Cancelled`).
    Settled,
}

/// One model entry for rendering overlapping model discs on a thread row or sub-thread card.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ThreadModel {
    /// Provider id (e.g. `"winfer"`, `"claude"`, `"shell"`).
    pub provider: String,
    /// The logo it shows (`model_badge::thread_mark`).
    pub mark: String,
    /// The model's logo and full name when known.
    pub badge: Option<ModelBadge>,
}

impl ThreadModel {
    pub fn from_pane(pane: &Pane) -> Self {
        Self {
            provider: pane.provider.clone(),
            mark: model_badge::pane_mark(pane).to_string(),
            badge: model_badge::model_badge(&pane.provider, pane.current_model.as_deref(), pane.model.as_deref()),
        }
    }

    pub fn from_spec(provider: &str, model: Option<&str>) -> Self {
        Self {
            provider: provider.to_string(),
            mark: model_badge::thread_mark(provider, model).to_string(),
            badge: model_badge::model_badge(provider, None, model),
        }
    }
}

/// One sub-thread belonging to a task (its agent pane).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SubThread {
    pub pane_id: String,
    pub name: String,
    pub provider: String,
    pub model: ThreadModel,
    pub status: AgentStatus,
    /// What it asks, else its current step, else its status word (from `home_nav::thread_sub`).
    pub detail: String,
    pub asks: bool,
    /// True while running headless inside the thread; false when popped out into a workspace tile.
    pub headless: bool,
    pub branch: Option<String>,
    /// The paired machine it runs on (a sub-agent started there), by name.
    pub remote: Option<String>,
}

/// One subagent of a chat in a thread: the chat's pane and the row it shows as.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ThreadSubagent {
    pub pane_id: String,
    pub row: super::thread_view::SubThreadRow,
}

/// Roll-up summary of a thread's sub-threads and recency.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ThreadSummary {
    pub total: usize,
    pub working: usize,
    pub asks: usize,
    pub done: usize,
    pub failed: usize,
    /// Compact status text, e.g. `"2 working · 1 asks"`, `"1 working"`, `"All 3 done"`.
    pub text: String,
    /// Compact elapsed label, e.g. `"25s"`, `"7m"`, `"2h"`, `"Yesterday"`, `"live"`.
    pub elapsed: String,
}

/// Discriminator and task- or pane-specific metadata on a [`ThreadItem`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ThreadKind {
    Task {
        task_id: String,
        number: u32,
        mode: TaskMode,
        stage: Stage,
        summary: String,
    },
    Pane {
        pane_id: String,
        provider: String,
        is_shell: bool,
    },
}

/// A single row/tile in the threads-first sidebar and overview.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ThreadItem {
    pub id: ThreadId,
    pub kind: ThreadKind,
    pub workspace_id: Option<String>,
    pub workspace: String,
    pub title: String,
    pub branch: Option<String>,
    /// Paired machine display name for remote tasks/panes, if any.
    pub remote_machine: Option<String>,
    /// Models running in this thread (for overlapping model discs).
    pub models: Vec<ThreadModel>,
    /// Status covering main chat AND all sub-threads.
    pub status: ThreadStatus,
    /// Fine-grained status label from `task_row_state` (or `"shell"` / `"ready"` / `"working"`).
    pub status_label: &'static str,
    /// Something of it waits on the user's answer to a question (AskUserQuestion, `ask_user`,
    /// Claude Code's picker), not on a permission: the sidebar says "Question".
    pub question: bool,
    pub bucket: LifecycleBucket,
    /// Settled by the user or on its own (apart from a merged or cancelled task).
    pub settled: Option<winfer_core::settle::Settled>,
    /// Sub-threads of a task (empty for standalone panes).
    pub sub_threads: Vec<SubThread>,
    /// Current subagents of the thread's chats: counted with the sub-threads, but they have no
    /// pane, so they're never rows or tiles of their own.
    pub subagents: Vec<ThreadSubagent>,
    pub summary: ThreadSummary,
    /// Unix timestamp (seconds) of last update (`0` for standalone panes).
    pub updated: u64,
}

impl ThreadItem {
    /// Counts `subagents` with the sub-thread panes.
    pub fn add_subagents(&mut self, subagents: Vec<ThreadSubagent>) {
        if subagents.is_empty() {
            return;
        }
        self.subagents = subagents;
        let states: Vec<(AgentStatus, bool)> = self.sub_threads.iter().map(|s| (s.status, s.asks)).chain(self.subagents.iter().map(|s| (s.row.status, s.row.asks))).collect();
        self.summary = ThreadSummary { elapsed: std::mem::take(&mut self.summary.elapsed), ..summary_of(&states) };
    }

    /// Its agents still work, or it waits for another thread: its turn ending doesn't make it
    /// ready (or settled). A question or failure still shows, and a merged thread stays closed.
    pub fn keep_working(&mut self) {
        let closed = self.bucket == LifecycleBucket::Settled && self.settled.is_none();
        if closed || !matches!(self.status, ThreadStatus::Ready | ThreadStatus::Idle) {
            return;
        }
        (self.status, self.status_label, self.bucket, self.settled) = (ThreadStatus::Working, "running", LifecycleBucket::Working, None);
    }

    pub fn is_live(&self) -> bool {
        self.bucket != LifecycleBucket::Settled
    }

    pub fn is_shell(&self) -> bool {
        matches!(self.kind, ThreadKind::Pane { is_shell: true, .. })
    }

    pub fn is_no_project(&self) -> bool {
        self.workspace_id.as_deref() == Some(crate::model::NO_PROJECT_WORKSPACE_ID)
            || (self.workspace_id.is_none()
                && self.remote_machine.is_none()
                && self.workspace == crate::model::NO_PROJECT_LABEL)
    }
}

/// Live runtime info for a task (orchestrator + per-pane asks/steps), decoupled from GPUI so
/// [`build_threads`] is pure and unit-testable.
#[derive(Clone, Debug, Default)]
pub struct TaskRuntime {
    /// True when the task's orchestrator or any of its agents is actively working right now.
    pub working: bool,
    /// True when the task (orchestrator, agent pane, or stage) needs the user right now.
    pub asks: bool,
    /// Orchestrator's current model spec (for forked tasks), if known.
    pub orchestrator_model: Option<String>,
    /// Resolved remote machine display name, if remote.
    pub remote_machine: Option<String>,
    /// Cached branch reported by a remote task's pane on the paired machine, if any.
    pub remote_branch: Option<String>,
    /// Live status of a remote task's main pane on the paired machine, if known.
    pub remote_status: Option<AgentStatus>,
    /// Per-pane thread snapshot from `Root::task_threads`: `(pane_id, name, status, detail, asks)`.
    pub pane_threads: HashMap<String, PaneThreadInfo>,
}

/// Pure snapshot of one agent pane's live thread state (matches `home_view::Thread`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PaneThreadInfo {
    pub name: String,
    pub status: AgentStatus,
    pub detail: String,
    pub asks: bool,
}

/// Complete, ordered list of threads for the sidebar and Home overview.
#[derive(Clone, Debug, Default)]
pub struct ThreadList {
    pub items: Vec<ThreadItem>,
    /// The Archived view's rows: archived threads, then archived panes of no archived thread.
    /// Never in `items`, so no sidebar section, tile or group shows them.
    pub archived: Vec<ThreadItem>,
}

impl ThreadList {
    /// Number of live threads currently needing the user (main chat or any sub-thread).
    pub fn needs_you_count(&self) -> usize {
        self.items.iter().filter(|t| t.is_live() && t.status.needs_you()).count()
    }

    /// All live (non-settled) threads.
    pub fn live(&self) -> Vec<&ThreadItem> {
        self.items.iter().filter(|t| t.is_live()).collect()
    }

    /// Filters threads by a search query (title, workspace, branch, remote machine) and an
    /// optional workspace key (id or name).
    pub fn filter<'a>(&'a self, query: &str, workspace: Option<&str>) -> Vec<&'a ThreadItem> {
        let q = query.trim().to_lowercase();
        self.items
            .iter()
            .filter(|t| {
                if let Some(ws) = workspace.filter(|w| !w.is_empty()) {
                    let matches_ws = if ws == crate::model::NO_PROJECT_WORKSPACE_ID {
                        t.is_no_project()
                    } else if let Some(machine) = ws.strip_prefix("machine:") {
                        t.remote_machine.as_deref().is_some_and(|m| m.eq_ignore_ascii_case(machine))
                    } else if let Some(remote_spec) = ws.strip_prefix("remote:") {
                        t.remote_machine
                            .as_deref()
                            .is_some_and(|m| format!("{m}/{}", t.workspace).eq_ignore_ascii_case(remote_spec))
                    } else {
                        t.workspace_id.as_deref() == Some(ws)
                            || (t.remote_machine.is_none() && t.workspace.eq_ignore_ascii_case(ws))
                    };
                    if !matches_ws {
                        return false;
                    }
                }
                if q.is_empty() {
                    return true;
                }
                let branch = t.branch.as_deref().unwrap_or("");
                let remote = t.remote_machine.as_deref().unwrap_or("");
                t.title.to_lowercase().contains(&q)
                    || t.workspace.to_lowercase().contains(&q)
                    || branch.to_lowercase().contains(&q)
                    || remote.to_lowercase().contains(&q)
            })
            .collect()
    }

    pub fn find(&self, id: &ThreadId) -> Option<&ThreadItem> {
        self.items.iter().find(|t| &t.id == id)
    }

    /// Finds the thread (task or standalone pane) that owns `pane_id`, preferring a live (open)
    /// thread over a settled one and newest `updated` on ties.
    #[cfg(test)]
    pub fn find_for_pane(&self, pane_id: &str) -> Option<&ThreadItem> {
        let matches = |t: &&ThreadItem| {
            t.id.pane_id() == Some(pane_id) || t.sub_threads.iter().any(|s| s.pane_id == pane_id)
        };
        self.items.iter().filter(matches).max_by_key(|t| (t.is_live(), t.updated))
    }
}

/// Maps `sidebar::task_row_state`'s output to [`ThreadStatus`].
pub fn thread_status_from_row(stage: Stage, row_status: AgentStatus, row_label: &'static str) -> ThreadStatus {
    match row_status {
        AgentStatus::NeedsInput => ThreadStatus::NeedsYou,
        AgentStatus::Error => ThreadStatus::Failed,
        AgentStatus::Working => ThreadStatus::Working,
        AgentStatus::Done => ThreadStatus::Ready,
        AgentStatus::Idle => match row_label {
            "ready" | "done" => ThreadStatus::Ready,
            _ if stage == Stage::Ready => ThreadStatus::Ready,
            _ => ThreadStatus::Idle,
        },
    }
}

/// Lifecycle bucket for a thread: `Settled` for merged/cancelled tasks, `Ready` for ready open
/// threads, `Working` for everything else live.
pub fn lifecycle_bucket(stage: Option<Stage>, status: ThreadStatus) -> LifecycleBucket {
    if let Some(st) = stage
        && !st.open()
    {
        return LifecycleBucket::Settled;
    }
    match status {
        ThreadStatus::Ready => LifecycleBucket::Ready,
        ThreadStatus::NeedsYou | ThreadStatus::Working | ThreadStatus::Failed | ThreadStatus::Idle => LifecycleBucket::Working,
    }
}

/// Compact summary of a task's sub-threads: e.g. `"2 working · 1 asks"`, `"1 working"`, `"All 3 done"`.
#[cfg(test)]
pub fn sub_thread_summary(sub_threads: &[SubThread]) -> String {
    let states: Vec<(AgentStatus, bool)> = sub_threads.iter().map(|s| (s.status, s.asks)).collect();
    summary_of(&states).text
}

/// Counts and their text over `(status, asks)` of sub-threads and subagents alike.
fn summary_of(states: &[(AgentStatus, bool)]) -> ThreadSummary {
    let asks = states.iter().filter(|(s, a)| *a || *s == AgentStatus::NeedsInput).count();
    let failed = states.iter().filter(|(s, _)| *s == AgentStatus::Error).count();
    let working = states.iter().filter(|(s, a)| !a && *s == AgentStatus::Working).count();
    let done = states.iter().filter(|(s, a)| !a && *s == AgentStatus::Done).count();
    let text = summary_text(states.len(), working, asks, failed, done);
    ThreadSummary { total: states.len(), working, asks, done, failed, text, elapsed: String::new() }
}

fn summary_text(total: usize, working: usize, asks: usize, failed: usize, done: usize) -> String {
    if total == 0 {
        return String::new();
    }

    let mut parts = Vec::new();
    if working > 0 {
        parts.push(format!("{working} working"));
    }
    if asks > 0 {
        parts.push(format!("{asks} asks"));
    }
    if failed > 0 {
        parts.push(format!("{failed} failed"));
    }
    if !parts.is_empty() {
        return parts.join(" · ");
    }
    if done == total {
        return if done == 1 { "Done".to_string() } else { format!("All {done} done") };
    }
    if done > 0 {
        return format!("{done} of {total} done");
    }
    format!("{total} idle")
}

/// Compact relative time label for a thread (`"25s"`, `"7m"`, `"2h"`, `"Yesterday"`, `"3d"`).
pub fn format_elapsed(updated: u64, now_secs: u64) -> String {
    if updated == 0 {
        return "live".to_string();
    }
    let secs = now_secs.saturating_sub(updated);
    if secs < 5 {
        "now".to_string()
    } else if secs < 60 {
        format!("{secs}s")
    } else if secs < 3600 {
        format!("{}m", secs / 60)
    } else if secs < 86_400 {
        format!("{}h", secs / 3600)
    } else if secs < 172_800 {
        "Yesterday".to_string()
    } else {
        format!("{}d", secs / 86_400)
    }
}

fn build_task_item(
    state: &AppState,
    task: &HomeTask,
    panes: &[&Pane],
    ws_id: Option<String>,
    ws_name: String,
    rt: Option<&TaskRuntime>,
    now_secs: u64,
) -> ThreadItem {
    let mut sub_threads = Vec::with_capacity(panes.len());
    let mut statuses = Vec::with_capacity(panes.len());
    let mut any_sub_asks = false;

    for pane in panes {
        let info = rt.and_then(|r| r.pane_threads.get(&pane.id));
        let (name, status, detail, asks) = match info {
            Some(i) => (i.name.clone(), i.status, i.detail.clone(), i.asks),
            None => {
                let step = state.progress.get(&pane.id).and_then(|e| e.step.as_deref());
                let (detail, asks) = home_nav::thread_sub(None, step, pane.status);
                (state.pane_label(pane), pane.status, detail, asks)
            }
        };
        if pane.provider != "shell" {
            statuses.push(status);
        }
        any_sub_asks |= asks;
        sub_threads.push(SubThread {
            pane_id: pane.id.clone(),
            name,
            provider: pane.provider.clone(),
            model: ThreadModel::from_pane(pane),
            status,
            detail,
            asks,
            headless: pane.headless,
            branch: pane.worktree.as_ref().map(|w| w.branch.clone()),
            remote: pane.remote.as_ref().map(|r| r.machine.clone()),
        });
    }

    if task.mode == TaskMode::Remote
        && let Some(rs) = rt.and_then(|r| r.remote_status)
    {
        statuses.push(rs);
    }

    let asks = rt.is_some_and(|r| r.asks) || any_sub_asks;
    let working = rt.is_some_and(|r| r.working);
    let (row_status, row_label) = task_row_state(task.stage, &statuses, asks, working);
    let status = thread_status_from_row(task.stage, row_status, row_label);
    let status_label = if row_label == "ready" && task.stage == Stage::Merged { "merged" } else { row_label };
    let key = winfer_core::settle::task_key(&task.id);
    let (bucket, settled) = settle_bucket(lifecycle_bucket(Some(task.stage), status), status, state.thread_marks.settled(&key), false);
    // Another machine's thread is where that machine lists it.
    let (status, status_label, bucket, settled) = match &task.copied {
        Some(c) => {
            let (status, label) = c.status();
            let label = if task.stage == Stage::Merged { "merged" } else { label };
            (status, label, c.bucket(), c.settled)
        }
        None => (status, status_label, bucket, settled),
    };

    let mut models: Vec<ThreadModel> = sub_threads.iter().filter(|s| s.provider != "shell").map(|s| s.model.clone()).collect();
    // Its agents archived or stowed: what they ran last.
    if models.is_empty() {
        models = task.panes.iter().filter_map(|id| state.pane(id)).filter(|p| p.provider != "shell").map(ThreadModel::from_pane).collect();
    }
    if models.is_empty() {
        let provider = task.agent.as_deref().unwrap_or("winfer");
        let spec = rt.and_then(|r| r.orchestrator_model.as_deref()).or(task.model.as_deref());
        models.push(ThreadModel::from_spec(provider, spec));
    }

    let branch = sub_threads
        .iter()
        .find_map(|s| s.branch.clone())
        .or_else(|| rt.and_then(|r| r.remote_branch.clone()))
        .or_else(|| (task.stage == Stage::Merged).then(|| "merged · main".to_string()));

    let states: Vec<(AgentStatus, bool)> = sub_threads.iter().map(|s| (s.status, s.asks)).collect();
    let summary = ThreadSummary { elapsed: format_elapsed(task.updated, now_secs), ..summary_of(&states) };

    ThreadItem {
        id: ThreadId::Task(task.id.clone()),
        kind: ThreadKind::Task {
            task_id: task.id.clone(),
            number: task.number,
            mode: task.mode,
            stage: task.stage,
            summary: task.summary.clone(),
        },
        workspace_id: ws_id,
        workspace: ws_name,
        title: task_row_title(task),
        branch,
        remote_machine: rt
            .and_then(|r| r.remote_machine.clone())
            .or_else(|| (task.mode == TaskMode::Remote).then(|| task.workspace.split_once('/').map(|(m, _)| m.to_string())).flatten()),
        models,
        status,
        status_label,
        question: false,
        bucket,
        settled,
        sub_threads,
        subagents: Vec::new(),
        summary,
        updated: task.updated,
    }
}

fn build_pane_item(state: &AppState, ws: &crate::model::Workspace, pane: &Pane) -> ThreadItem {
    let is_shell = pane.provider == "shell";
    let (status, status_label) = if is_shell {
        (ThreadStatus::Idle, "shell")
    } else {
        match pane.status {
            AgentStatus::NeedsInput => (ThreadStatus::NeedsYou, "needs you"),
            AgentStatus::Error => (ThreadStatus::Failed, "failed"),
            AgentStatus::Working => (ThreadStatus::Working, "running"),
            AgentStatus::Done => (ThreadStatus::Ready, "ready"),
            AgentStatus::Idle => (ThreadStatus::Idle, "idle"),
        }
    };
    let key = winfer_core::settle::pane_key(&pane.id);
    let (bucket, settled) = settle_bucket(lifecycle_bucket(None, status), status, state.thread_marks.settled(&key), is_shell);
    let branch = pane.worktree.as_ref().map(|w| w.branch.clone());
    let remote_machine = pane.remote.as_ref().map(|r| r.machine.clone());
    ThreadItem {
        id: ThreadId::Pane(pane.id.clone()),
        kind: ThreadKind::Pane {
            pane_id: pane.id.clone(),
            provider: pane.provider.clone(),
            is_shell,
        },
        workspace_id: Some(ws.id.clone()),
        // A machine's workspace is called "web · machine" here; the thread names the machine apart.
        workspace: match &pane.remote {
            Some(r) => ws.name.strip_suffix(&format!(" · {}", r.machine)).unwrap_or(&ws.name).to_string(),
            None => ws.name.clone(),
        },
        title: state.pane_label(pane),
        branch,
        remote_machine,
        models: vec![ThreadModel::from_pane(pane)],
        status,
        status_label,
        question: false,
        bucket,
        settled,
        sub_threads: Vec::new(),
        subagents: Vec::new(),
        summary: ThreadSummary { elapsed: "live".to_string(), ..Default::default() },
        updated: 0,
    }
}

/// A thread's bucket with settling applied: a settled thread that works or asks something is
/// live again (the next check forgets its mark); a shell has nothing to settle.
fn settle_bucket(bucket: LifecycleBucket, status: ThreadStatus, mark: Option<winfer_core::settle::Settled>, shell: bool) -> (LifecycleBucket, Option<winfer_core::settle::Settled>) {
    let Some(mark) = mark.filter(|_| !shell && bucket != LifecycleBucket::Settled) else { return (bucket, None) };
    if matches!(status, ThreadStatus::Working | ThreadStatus::NeedsYou) {
        return (bucket, None);
    }
    (LifecycleBucket::Settled, Some(mark))
}

/// A task's project name: its workspace's, else its folder's.
fn task_workspace_name(state: &AppState, task: &HomeTask) -> String {
    task.workspace_id
        .as_deref()
        .and_then(|wid| state.workspaces.iter().find(|w| w.id == wid))
        .map(|w| w.name.clone())
        .unwrap_or_else(|| task.workspace.rsplit('/').next().unwrap_or(&task.workspace).to_string())
}

/// Pure builder for the unified thread list.
///
/// Reuses `sidebar::group_panes`, `sidebar::tasks_elsewhere`, and `sidebar::task_row_state`.
pub fn build_threads(
    state: &AppState,
    tasks: &[HomeTask],
    runtime: &HashMap<String, TaskRuntime>,
    now_secs: u64,
) -> ThreadList {
    let mut items = Vec::new();
    let mut seen_tasks: HashSet<String> = HashSet::new();

    // Agents here of another machine's thread are listed in that one, as everywhere else.
    let lent = super::thread_sync::lent_panes(state, tasks);
    if !lent.is_empty() {
        let only_lent = |t: &&HomeTask| !t.is_copy() && t.mode != TaskMode::Remote && !t.panes.is_empty() && t.panes.iter().all(|p| lent.contains(p.as_str()));
        seen_tasks.extend(tasks.iter().filter(only_lent).map(|t| t.id.clone()));
    }

    // Archived threads first, so none of the live passes below lists them.
    let mut archived = Vec::new();
    let mut stowed: HashSet<&str> = HashSet::new();
    let mut by_age: Vec<&HomeTask> = tasks.iter().collect();
    by_age.sort_by_key(|t| std::cmp::Reverse(t.updated));
    for task in by_age {
        let panes = super::thread_overview::archived_thread_panes(state, task);
        if panes.is_empty() || !seen_tasks.insert(task.id.clone()) {
            continue;
        }
        stowed.extend(panes.iter().map(|p| p.id.as_str()));
        let ws_name = task_workspace_name(state, task);
        archived.push(build_task_item(state, task, &panes, task.workspace_id.clone(), ws_name, runtime.get(&task.id), now_secs));
    }
    for ws in &state.workspaces {
        archived.extend(ws.panes.iter().filter(|p| p.archived && !stowed.contains(p.id.as_str())).map(|p| build_pane_item(state, ws, p)));
    }

    // Every workspace: a paired machine's sessions are threads like the local ones.
    for ws in &state.workspaces {
        let grouped = group_panes(ws, tasks);
        for g in grouped.tasks {
            if !seen_tasks.insert(g.task.id.clone()) {
                continue;
            }
            // Collect all live panes of this task across workspaces if any spanned workspaces.
            let mut panes = g.panes;
            for pid in &g.task.panes {
                if !panes.iter().any(|p| &p.id == pid)
                    && let Some(extra) = state.pane(pid).filter(|p| !p.archived)
                {
                    panes.push(extra);
                }
            }
            let ws_name = if ws.remote.is_some() {
                ws.name.rsplit_once(" · ").map_or_else(|| ws.name.clone(), |(n, _)| n.to_string())
            } else {
                ws.name.clone()
            };
            items.push(build_task_item(
                state,
                g.task,
                &panes,
                Some(ws.id.clone()),
                ws_name,
                runtime.get(&g.task.id),
                now_secs,
            ));
        }
        for pane in grouped.other {
            // Standalone panes are tiled direct agents/shells (orphaned headless panes are popped out).
            if pane.headless {
                continue;
            }
            // A remote task's orchestrator on its machine is that task's chat, not a thread of its own.
            let remote = pane.remote.as_ref().map(|r| (r.peer.as_str(), r.pane.as_str()));
            if remote.is_some() && home_nav::owning_task(tasks, &pane.id, remote).and_then(|id| tasks.iter().find(|t| t.id == id)).is_some_and(|t| t.stage.open() || t.is_copy()) {
                continue;
            }
            items.push(build_pane_item(state, ws, pane));
        }
    }

    // Open tasks not anchored to any local workspace (remote tasks or removed workspaces).
    for task in tasks_elsewhere(&state.workspaces, tasks) {
        if !seen_tasks.insert(task.id.clone()) {
            continue;
        }
        let panes: Vec<&Pane> = task.panes.iter().filter_map(|id| state.pane(id)).filter(|p| !p.archived).collect();
        let ws_name = task.workspace.rsplit('/').next().unwrap_or(&task.workspace).to_string();
        items.push(build_task_item(
            state,
            task,
            &panes,
            task.workspace_id.clone(),
            ws_name,
            runtime.get(&task.id),
            now_secs,
        ));
    }

    // Settled tasks (merged or cancelled), newest first.
    let mut settled: Vec<&HomeTask> = tasks.iter().filter(|t| !t.stage.open() && !seen_tasks.contains(&t.id)).collect();
    settled.sort_by_key(|t| std::cmp::Reverse(t.updated));
    for task in settled {
        let panes: Vec<&Pane> = task.panes.iter().filter_map(|id| state.pane(id)).filter(|p| !p.archived).collect();
        let ws_name = task_workspace_name(state, task);
        items.push(build_task_item(
            state,
            task,
            &panes,
            task.workspace_id.clone(),
            ws_name,
            runtime.get(&task.id),
            now_secs,
        ));
    }

    // Stable ordering: live before settled; within Working, threads needing the user come first;
    // then newest updated first (standalone panes keep their workspace order after timestamped tasks).
    items.sort_by(|a, b| {
        let rank = |bkt: LifecycleBucket| match bkt {
            LifecycleBucket::Ready => 0,
            LifecycleBucket::Working => 1,
            LifecycleBucket::Settled => 2,
        };
        let urgent = |t: &ThreadItem| u8::from(!t.status.needs_you());
        rank(a.bucket)
            .cmp(&rank(b.bucket))
            .then_with(|| urgent(a).cmp(&urgent(b)))
            .then_with(|| b.updated.cmp(&a.updated))
    });

    ThreadList { items, archived }
}

/// One entry of the Lifecycle sidebar's project filter (`All projects`, each workspace,
/// `No project`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkspaceFilter {
    /// Filter key passed to [`ThreadList::filter`] (`None` for `All projects`).
    pub key: Option<String>,
    pub label: String,
    /// Local user workspace id when this entry is a real local workspace.
    pub local_workspace_id: Option<String>,
    pub is_no_project: bool,
    /// For a paired machine's entry: whether its link is up.
    pub machine_up: Option<bool>,
}

/// A paired machine for the filter: its name and whether its link is up.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MachineStatus {
    pub name: String,
    pub up: bool,
}

/// The filter key of a paired machine's threads.
pub fn machine_key(name: &str) -> String {
    format!("machine:{name}")
}

/// Label of the filter that shows everything.
pub const ALL_PROJECTS_LABEL: &str = "All projects";

/// The filter's entries in order: `All projects`, every local user workspace, any remote or
/// unanchored workspace present in threads (as `machine/workspace`), and `No project` (always).
#[cfg(test)]
pub fn workspace_filters(state: &AppState, threads: &ThreadList) -> Vec<WorkspaceFilter> {
    workspace_filters_with(state, threads, &[])
}

/// `workspace_filters`, with each paired machine (online or not) as an entry of its own after the
/// workspaces: its threads, and whether it's reachable.
pub fn workspace_filters_with(state: &AppState, threads: &ThreadList, machines: &[MachineStatus]) -> Vec<WorkspaceFilter> {
    let mut out = vec![WorkspaceFilter { key: None, label: ALL_PROJECTS_LABEL.to_string(), local_workspace_id: None, is_no_project: false, machine_up: None }];
    let mut seen: HashSet<String> = HashSet::new();
    for ws in state.workspaces.iter().filter(|w| w.is_user_workspace()) {
        if seen.insert(ws.id.clone()) {
            out.push(WorkspaceFilter { key: Some(ws.id.clone()), label: ws.name.clone(), local_workspace_id: Some(ws.id.clone()), is_no_project: false, machine_up: None });
        }
    }
    for item in threads.items.iter().filter(|i| !i.is_no_project()) {
        let (key, label) = if let Some(machine) = item.remote_machine.as_deref() {
            let full = format!("{machine}/{}", item.workspace);
            (format!("remote:{full}"), full)
        } else {
            (item.workspace_id.clone().unwrap_or_else(|| item.workspace.clone()), item.workspace.clone())
        };
        if !key.is_empty() && seen.insert(key.clone()) {
            out.push(WorkspaceFilter { key: Some(key), label, local_workspace_id: None, is_no_project: false, machine_up: None });
        }
    }
    for m in machines {
        out.push(WorkspaceFilter { key: Some(machine_key(&m.name)), label: m.name.clone(), local_workspace_id: None, is_no_project: false, machine_up: Some(m.up) });
    }
    out.push(WorkspaceFilter {
        key: Some(crate::model::NO_PROJECT_WORKSPACE_ID.to_string()),
        label: crate::model::NO_PROJECT_LABEL.to_string(),
        local_workspace_id: None,
        is_no_project: true,
        machine_up: None,
    });
    out
}

/// The filter key in force: `selected` while it still names an entry, else `None` (All).
pub fn active_filter(filters: &[WorkspaceFilter], selected: Option<&str>) -> Option<String> {
    selected.filter(|sel| filters.iter().any(|f| f.key.as_deref() == Some(*sel))).map(str::to_string)
}

/// Filtered threads partitioned into Lifecycle sections (`Ready`, `Working`, `Settled`).
#[derive(Clone, Debug, Default)]
pub struct LifecycleSections<'a> {
    pub ready: Vec<&'a ThreadItem>,
    pub working: Vec<&'a ThreadItem>,
    pub settled: Vec<&'a ThreadItem>,
}

/// Filters `threads` by `query` and `workspace` filter key and splits them into Lifecycle sections.
pub fn lifecycle_sections<'a>(threads: &'a ThreadList, query: &str, workspace: Option<&str>) -> LifecycleSections<'a> {
    let mut out = LifecycleSections::default();
    for item in threads.filter(query, workspace) {
        match item.bucket {
            LifecycleBucket::Ready => out.ready.push(item),
            LifecycleBucket::Working => out.working.push(item),
            LifecycleBucket::Settled => out.settled.push(item),
        }
    }
    out
}

/// One workspace group shown in By Workspace sidebar mode.
#[derive(Clone, Debug)]
pub struct WorkspaceSection<'a> {
    /// Stable collapse-persistence key (e.g. `"ws:<id>"`, `"ws:no-project"`).
    pub key: String,
    /// Local user workspace id when this section is a real local workspace.
    pub workspace_id: Option<String>,
    pub name: String,
    pub remote_machine: Option<String>,
    pub is_no_project: bool,
    pub threads: Vec<&'a ThreadItem>,
}

/// Filters `threads` by `query` and groups live threads by workspace, plus settled threads at the
/// bottom. When `query` is empty, all local user workspaces are included (even if empty) so their
/// menus and actions stay reachable; when searching, empty workspaces are hidden.
pub fn workspace_sections<'a>(state: &AppState, threads: &'a ThreadList, query: &str) -> (Vec<WorkspaceSection<'a>>, Vec<&'a ThreadItem>) {
    let filtered = threads.filter(query, None);
    let searching = !query.trim().is_empty();
    let mut settled = Vec::new();
    let mut live = Vec::new();
    for item in filtered {
        if item.is_live() {
            live.push(item);
        } else {
            settled.push(item);
        }
    }

    let mut sections: Vec<WorkspaceSection<'a>> = Vec::new();
    let mut claimed: HashSet<&ThreadId> = HashSet::new();

    for ws in state.workspaces.iter().filter(|w| w.is_user_workspace()) {
        let items: Vec<&ThreadItem> = live
            .iter()
            .copied()
            .filter(|t| t.workspace_id.as_deref() == Some(ws.id.as_str()))
            .collect();
        for t in &items {
            claimed.insert(&t.id);
        }
        if !searching || !items.is_empty() {
            sections.push(WorkspaceSection {
                key: format!("ws:{}", ws.id),
                workspace_id: Some(ws.id.clone()),
                name: ws.name.clone(),
                remote_machine: None,
                is_no_project: false,
                threads: items,
            });
        }
    }

    let mut no_project: Vec<&ThreadItem> = Vec::new();
    for item in live {
        if claimed.contains(&item.id) {
            continue;
        }
        if item.is_no_project() {
            no_project.push(item);
            continue;
        }
        let key = format!("ws:ext:{}", item.workspace_id.as_deref().unwrap_or(&item.workspace));
        if let Some(sec) = sections.iter_mut().find(|s| s.key == key) {
            sec.threads.push(item);
        } else {
            sections.push(WorkspaceSection {
                key,
                workspace_id: None,
                name: item.workspace.clone(),
                remote_machine: item.remote_machine.clone(),
                is_no_project: false,
                threads: vec![item],
            });
        }
    }

    if !no_project.is_empty() {
        sections.push(WorkspaceSection {
            key: format!("ws:{}", crate::model::NO_PROJECT_WORKSPACE_ID),
            workspace_id: None,
            name: crate::model::NO_PROJECT_LABEL.to_string(),
            remote_machine: None,
            is_no_project: true,
            threads: no_project,
        });
    }

    (sections, settled)
}

impl Root {
    /// Builds the live [`ThreadList`] from current app state, reusing `waiting_task_ids`,
    /// `task_threads`, and `task_working`.
    pub fn threads(&self, cx: &App) -> ThreadList {
        let waiting = self.waiting_task_ids(cx);
        let mut runtime = HashMap::with_capacity(self.home.tasks.len());
        for t in &self.home.tasks {
            let pane_threads: HashMap<String, PaneThreadInfo> = self
                .task_threads(t, None, cx)
                .into_iter()
                .filter_map(|th| {
                    let id = th.pick?;
                    Some((id, PaneThreadInfo { name: th.name, status: th.status, detail: th.sub, asks: th.asks }))
                })
                .collect();
            let orchestrator_model = match t.mode {
                TaskMode::Fork => self.home_model(&task_pane(&t.id)).and_then(|m| {
                    m.read(cx).state.running_model()
                }),
                TaskMode::Remote => self
                    .overview_main_pane_id_readonly(t, cx)
                    .and_then(|pid| self.code_models.get(&pid))
                    .and_then(|m| m.read(cx).state.running_model()),
                TaskMode::Light => None,
            };
            let remote_machine = t.machine.as_deref().and_then(super::home_view::machine_name);
            let remote_mirror_pane = t.machine.as_deref().and_then(|peer| {
                self.connect
                    .mirrors
                    .get(peer)?
                    .panes
                    .iter()
                    .find(|p| t.orchestrated_by(p))
            });
            let remote_branch = remote_mirror_pane.and_then(|p| p.branch.clone().or_else(|| p.head.clone()));
            let remote_status = remote_mirror_pane.map(|p| p.status);
            runtime.insert(
                t.id.clone(),
                TaskRuntime {
                    working: self.task_working(t, cx),
                    asks: waiting.contains(&t.id),
                    orchestrator_model,
                    remote_machine,
                    remote_branch,
                    remote_status,
                    pane_threads,
                },
            );
        }
        let mut list = build_threads(self.state.read(cx), &self.home.tasks, &runtime, super::home::now_secs());
        let now = crate::code::state::now_ms();
        for item in &mut list.items {
            // The chats of the thread: its panes', and a fork orchestrator's.
            let mut chats: Vec<(String, gpui_kit::Entity<crate::code::session::CodeModel>)> = Vec::new();
            let panes = item.id.pane_id().map(str::to_string).into_iter().chain(item.sub_threads.iter().map(|s| s.pane_id.clone()));
            chats.extend(panes.filter_map(|p| self.code_models.get(&p).cloned().map(|m| (p, m))));
            if let ThreadKind::Task { task_id, mode: TaskMode::Fork, .. } = &item.kind {
                let pane = task_pane(task_id);
                chats.extend(self.home_model(&pane).map(|m| (pane, m)));
            }
            if let ThreadKind::Task { task_id, mode: TaskMode::Remote, .. } = &item.kind
                && let Some(task) = self.task(task_id)
                && let Some(main_pid) = self.overview_main_pane_id_readonly(task, cx)
                && !chats.iter().any(|(p, _)| p == &main_pid)
                && let Some(m) = self.code_models.get(&main_pid).cloned()
            {
                chats.push((main_pid, m));
            }
            let subagents = chats
                .iter()
                .flat_map(|(pane, model)| {
                    let st = &model.read(cx).state;
                    st.current_subagents().into_iter().map(|(t, depth)| ThreadSubagent { pane_id: pane.clone(), row: super::thread_view::subagent_row(st, t, depth, now) })
                })
                .collect();
            item.add_subagents(subagents);
            let busy = chats.iter().any(|(_, m)| m.read(cx).state.has_active_agents());
            let mut owners = chats.iter().map(|(p, _)| p.as_str()).chain(item.id.pane_id()).chain(item.sub_threads.iter().map(|s| s.pane_id.as_str()));
            if busy || owners.any(|p| self.awaits_thread(p)) {
                item.keep_working();
            }
            let mut asking = chats.iter().map(|(p, _)| p.as_str()).chain(item.id.pane_id()).chain(item.sub_threads.iter().map(|s| s.pane_id.as_str()));
            if asking.any(|p| self.pane_has_question(p, cx)) {
                item.question = true;
                // A question waits on the user even where the pane's status lags behind.
                if item.is_live() {
                    item.status = ThreadStatus::NeedsYou;
                }
            }
        }
        list
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{AddPane, Workspace, WorktreeInfo};

    fn make_state() -> (AppState, String, String) {
        let mut s = AppState::new();
        s.seed_home_workspace();
        let ws1 = s.workspaces[0].id.clone();
        s.workspaces[0].name = "winfer".into();
        let ws2 = s.create_workspace("MARGO", "/tmp/margo");
        s.set_active_workspace(&ws1);
        (s, ws1, ws2)
    }

    fn task(id: &str, number: u32, ws_id: Option<&str>, ws: &str, mode: TaskMode, stage: Stage, panes: Vec<String>, updated: u64) -> HomeTask {
        HomeTask {
            id: id.into(),
            number,
            goal: format!("Goal for task {number}"),
            name: format!("Task {number} Title"),
            workspace: ws.into(),
            workspace_id: ws_id.map(str::to_string),
            mode,
            stage,
            panes,
            updated,
            created: updated.saturating_sub(100),
            ..Default::default()
        }
    }

    #[test]
    fn a_settled_mark_moves_a_thread_to_settled_unless_it_works_or_asks() {
        use winfer_core::settle::{Settled, pane_key, task_key};
        let (mut s, ws1, _) = make_state();
        let p = s.add_pane("winfer", AddPane { workspace_id: Some(ws1.clone()), ..Default::default() });
        let sh = s.add_pane("shell", AddPane { workspace_id: Some(ws1.clone()), ..Default::default() });
        let tasks = vec![task("t1", 1, Some(&ws1), "winfer", TaskMode::Light, Stage::Ready, vec![], 100)];
        let bucket_of = |s: &AppState, id: ThreadId| {
            let list = build_threads(s, &tasks, &HashMap::new(), 2000);
            let item = list.find(&id).map(|i| (i.bucket, i.settled));
            item.unwrap()
        };
        let auto = Some(Settled { auto: true });
        assert_eq!(bucket_of(&s, ThreadId::Pane(p.clone())).0, LifecycleBucket::Working);
        s.thread_marks.settle(&pane_key(&p), 0, true);
        s.thread_marks.settle(&pane_key(&sh), 0, true);
        s.thread_marks.settle(&task_key("t1"), 0, false);
        assert_eq!(bucket_of(&s, ThreadId::Pane(p.clone())), (LifecycleBucket::Settled, auto));
        assert_eq!(bucket_of(&s, ThreadId::Task("t1".into())), (LifecycleBucket::Settled, Some(Settled { auto: false })));
        assert_eq!(bucket_of(&s, ThreadId::Pane(sh)).1, None, "a shell has nothing to settle");
        // Working again: back among the live ones at once, before the next check forgets the mark.
        s.pane_mut(&p).unwrap().status = AgentStatus::Working;
        assert_eq!(bucket_of(&s, ThreadId::Pane(p.clone())), (LifecycleBucket::Working, None));
        s.pane_mut(&p).unwrap().status = AgentStatus::NeedsInput;
        assert_eq!(bucket_of(&s, ThreadId::Pane(p)).0, LifecycleBucket::Working);
    }

    #[::core::prelude::v1::test]
    fn a_threads_logo_follows_its_model_live_in_rows_and_tiles() {
        let (mut s, ws1, _) = make_state();
        let chat = s.add_pane("winfer", AddPane { workspace_id: Some(ws1.clone()), ..Default::default() });
        let cli = s.add_pane("codex", AddPane { workspace_id: Some(ws1.clone()), ..Default::default() });
        let sub = s.add_pane("winfer", AddPane { workspace_id: Some(ws1.clone()), headless: true, ..Default::default() });
        let tasks = vec![task("t1", 1, Some(&ws1), "winfer", TaskMode::Light, Stage::Running, vec![sub.clone()], 100)];
        let marks = |s: &AppState, id: ThreadId| {
            let list = build_threads(s, &tasks, &HashMap::new(), 2000);
            list.items.iter().chain(&list.archived).find(|t| t.id == id).unwrap().models.iter().map(|m| m.mark.clone()).collect::<Vec<_>>()
        };
        let (own, thread) = (ThreadId::Pane(chat.clone()), ThreadId::Task("t1".into()));
        assert_eq!(marks(&s, own.clone()), ["winfer"], "no model known yet");
        for (model, mark) in [("claude/claude-haiku-5-5", "claude"), ("codex/gpt-6.1-sol", "openai"), ("agy/gemini-4-pro", "agy"), ("local/qwen3", "local")] {
            s.pane_mut(&chat).unwrap().current_model = Some(model.into());
            s.pane_mut(&sub).unwrap().current_model = Some(model.into());
            assert_eq!(marks(&s, own.clone()), [mark]);
            assert_eq!(marks(&s, thread.clone()), [mark], "a task shows its agents' model");
        }
        s.pane_mut(&cli).unwrap().current_model = Some("claude/opus".into());
        assert_eq!(marks(&s, ThreadId::Pane(cli)), ["codex"], "a CLI keeps its own logo");
        // Archived with its agent: still what that ran.
        s.archive_pane(&sub);
        assert_eq!(marks(&s, thread), ["local"]);
    }

    #[::core::prelude::v1::test]
    fn subagents_count_with_the_sub_threads_without_becoming_panes() {
        let row = |status, asks| super::super::thread_view::SubThreadRow { pane_id: String::new(), name: "a".into(), model_name: String::new(), mark: String::new(), status, detail: String::new(), asks, diff: None, action: None, sub: None, machine: None };
        let mut item = ThreadItem {
            id: ThreadId::Pane("p1".into()),
            kind: ThreadKind::Pane { pane_id: "p1".into(), provider: "winfer".into(), is_shell: false },
            workspace_id: None,
            workspace: "w".into(),
            title: "t".into(),
            branch: None,
            remote_machine: None,
            models: Vec::new(),
            status: ThreadStatus::Working,
            status_label: "running",
            question: false,
            bucket: LifecycleBucket::Working,
            settled: None,
            sub_threads: Vec::new(),
            subagents: Vec::new(),
            summary: ThreadSummary { elapsed: "live".into(), ..Default::default() },
            updated: 0,
        };
        item.add_subagents(Vec::new());
        assert_eq!(item.summary.total, 0);
        item.add_subagents(vec![
            ThreadSubagent { pane_id: "p1".into(), row: row(AgentStatus::Working, false) },
            ThreadSubagent { pane_id: "p1".into(), row: row(AgentStatus::NeedsInput, true) },
        ]);
        assert_eq!((item.summary.total, item.summary.working, item.summary.asks), (2, 1, 1));
        assert_eq!((item.summary.text.as_str(), item.summary.elapsed.as_str()), ("1 working · 1 asks", "live"));
        assert!(item.sub_threads.is_empty(), "no pane, so no row or tile of its own");

        // The chat's turn ended while a subagent still works.
        (item.status, item.bucket) = (ThreadStatus::Ready, LifecycleBucket::Ready);
        item.keep_working();
        assert_eq!((item.status, item.bucket), (ThreadStatus::Working, LifecycleBucket::Working));
        item.status = ThreadStatus::NeedsYou;
        item.keep_working();
        assert_eq!(item.status, ThreadStatus::NeedsYou);
        // Merged or cancelled: closed for good.
        (item.status, item.bucket) = (ThreadStatus::Ready, LifecycleBucket::Settled);
        item.keep_working();
        assert_eq!(item.bucket, LifecycleBucket::Settled);
        // Settled by a mark: live again.
        item.settled = Some(winfer_core::settle::Settled { auto: true });
        item.keep_working();
        assert_eq!((item.bucket, item.settled), (LifecycleBucket::Working, None));
    }

    #[test]
    fn thread_list_covers_tasks_sub_threads_standalone_panes_and_settled() {
        let (mut s, ws1, ws2) = make_state();
        let sub1 = s.add_pane("winfer", AddPane {
            workspace_id: Some(ws1.clone()),
            headless: true,
            model: Some("claude/opus".into()),
            orchestrator_title: Some("Core parser".into()),
            existing_worktree: Some(WorktreeInfo { repo: "/r".into(), path: "/r/wt1".into(), branch: "feat/model-mentions".into(), base: "main".into() }),
            ..Default::default()
        });
        let sub2 = s.add_pane("winfer", AddPane {
            workspace_id: Some(ws1.clone()),
            headless: true,
            model: Some("agy/gemini-4-neon".into()),
            orchestrator_title: Some("Integration tests".into()),
            ..Default::default()
        });
        s.pane_mut(&sub1).unwrap().status = AgentStatus::Working;
        s.pane_mut(&sub2).unwrap().status = AgentStatus::NeedsInput;

        let ready_pane = s.add_pane("winfer", AddPane {
            workspace_id: Some(ws2.clone()),
            headless: true,
            model: Some("codex/gpt-6.1-sol".into()),
            existing_worktree: Some(WorktreeInfo { repo: "/m".into(), path: "/m/wt".into(), branch: "feat/shifts".into(), base: "main".into() }),
            ..Default::default()
        });
        s.pane_mut(&ready_pane).unwrap().status = AgentStatus::Done;

        let shell = s.add_pane("shell", AddPane { workspace_id: Some(ws1.clone()), custom_title: Some("Dev shell".into()), ..Default::default() });
        let direct = s.add_pane("claude", AddPane { workspace_id: Some(ws1.clone()), model: Some("sonnet".into()), custom_title: Some("Direct Claude".into()), ..Default::default() });
        s.pane_mut(&direct).unwrap().status = AgentStatus::Working;

        let tasks = vec![
            task("t1", 1, Some(&ws1), "winfer", TaskMode::Fork, Stage::Running, vec![sub1.clone(), sub2.clone()], 1975),
            task("t2", 2, Some(&ws2), "MARGO", TaskMode::Light, Stage::Ready, vec![ready_pane.clone()], 1600),
            task("t3", 3, Some(&ws1), "winfer", TaskMode::Light, Stage::Merged, vec![], 100),
            task("t4", 4, Some(&ws1), "winfer", TaskMode::Light, Stage::Cancelled, vec![], 50),
        ];

        let mut rt = HashMap::new();
        rt.insert("t1".into(), TaskRuntime { working: true, asks: true, ..Default::default() });

        let list = build_threads(&s, &tasks, &rt, 2000);
        // 2 open tasks + 2 standalone panes + 2 settled tasks = 6
        assert_eq!(list.items.len(), 6);
        assert_eq!(list.live().len(), 4);
        assert_eq!(list.needs_you_count(), 1);

        // t1: sub2 asks -> NeedsYou status, Working bucket, both models present, sub-thread summary.
        let t1 = list.find(&ThreadId::Task("t1".into())).unwrap();
        assert_eq!(t1.status, ThreadStatus::NeedsYou);
        assert_eq!(t1.bucket, LifecycleBucket::Working);
        assert_eq!(t1.branch.as_deref(), Some("feat/model-mentions"));
        assert_eq!(t1.sub_threads.len(), 2);
        assert_eq!(t1.summary.text, "1 working · 1 asks");
        assert_eq!(t1.summary.elapsed, "25s");
        assert_eq!(t1.models.len(), 2);
        assert_eq!(t1.models[0].mark, "claude");
        assert_eq!(t1.models[1].mark, "agy");

        // t2: Ready bucket
        let t2 = list.find(&ThreadId::Task("t2".into())).unwrap();
        assert_eq!(t2.status, ThreadStatus::Ready);
        assert_eq!(t2.bucket, LifecycleBucket::Ready);
        assert_eq!(t2.summary.text, "Done");
        assert_eq!(t2.summary.elapsed, "6m");

        // Standalone shell & direct agent
        let sh = list.find(&ThreadId::Pane(shell.clone())).unwrap();
        assert!(sh.is_shell());
        assert_eq!(sh.status, ThreadStatus::Idle);
        assert_eq!(sh.bucket, LifecycleBucket::Working);
        assert_eq!(sh.summary.elapsed, "live");

        let dr = list.find(&ThreadId::Pane(direct.clone())).unwrap();
        assert!(!dr.is_shell());
        assert_eq!(dr.status, ThreadStatus::Working);
        assert_eq!(dr.bucket, LifecycleBucket::Working);
        assert_eq!(dr.models[0].mark, "claude");

        // Settled bucket has merged + cancelled
        let settled = lifecycle_sections(&list, "", None).settled;
        assert_eq!(settled.len(), 2);
        assert_eq!(settled[0].id, ThreadId::Task("t3".into()));
        assert_eq!(settled[0].status_label, "merged");
        assert_eq!(settled[1].id, ThreadId::Task("t4".into()));
        assert_eq!(settled[1].status_label, "cancelled");

        // Lookup by sub-thread pane id finds owning task thread
        assert_eq!(list.find_for_pane(&sub2).map(|t| &t.id), Some(&ThreadId::Task("t1".into())));
        assert_eq!(list.find_for_pane(&shell).map(|t| &t.id), Some(&ThreadId::Pane(shell)));

        // Workspace grouping and filtering
        assert_eq!(workspace_sections(&s, &list, "").0.len(), 2);
        assert_eq!(list.filter("shifts", None).len(), 1);
        assert_eq!(list.filter("", Some(&ws2)).len(), 1);
    }

    #[test]
    fn remote_task_and_orchestrator_ask_are_represented() {
        let (s, _, _) = make_state();
        let mut remote = task("tr", 5, None, "windows-pc/MARGO", TaskMode::Remote, Stage::NeedsYou, vec![], 1900);
        remote.machine = Some("peer-1".into());
        remote.model = Some("claude/sonnet".into());
        let mut rt = HashMap::new();
        rt.insert(
            "tr".into(),
            TaskRuntime {
                asks: true,
                remote_machine: Some("windows-pc".into()),
                remote_branch: Some("winfer/remote-branch".into()),
                ..Default::default()
            },
        );

        let list = build_threads(&s, &[remote], &rt, 2000);
        assert_eq!(list.needs_you_count(), 1);
        let item = list.find(&ThreadId::Task("tr".into())).unwrap();
        assert_eq!(item.workspace, "MARGO");
        assert_eq!(item.remote_machine.as_deref(), Some("windows-pc"));
        assert_eq!(item.branch.as_deref(), Some("winfer/remote-branch"));
        assert_eq!(item.status, ThreadStatus::NeedsYou);
        assert_eq!(item.bucket, LifecycleBucket::Working);
        assert_eq!(item.models[0].mark, "claude");
    }

    #[test]
    fn sub_thread_summary_and_elapsed_formatting() {
        let sub = |status: AgentStatus, asks: bool| SubThread {
            pane_id: "p".into(),
            name: "s".into(),
            provider: "winfer".into(),
            model: ThreadModel::from_spec("winfer", None),
            status,
            detail: String::new(),
            asks,
            headless: true,
            branch: None,
            remote: None,
        };
        assert_eq!(sub_thread_summary(&[]), "");
        assert_eq!(sub_thread_summary(&[sub(AgentStatus::Working, false), sub(AgentStatus::Working, false), sub(AgentStatus::NeedsInput, true)]), "2 working · 1 asks");
        assert_eq!(sub_thread_summary(&[sub(AgentStatus::Done, false), sub(AgentStatus::Done, false), sub(AgentStatus::Done, false)]), "All 3 done");
        assert_eq!(sub_thread_summary(&[sub(AgentStatus::Done, false)]), "Done");
        assert_eq!(sub_thread_summary(&[sub(AgentStatus::Error, false)]), "1 failed");
        assert_eq!(sub_thread_summary(&[sub(AgentStatus::Done, false), sub(AgentStatus::Idle, false)]), "1 of 2 done");

        assert_eq!(format_elapsed(0, 1000), "live");
        assert_eq!(format_elapsed(998, 1000), "now");
        assert_eq!(format_elapsed(975, 1000), "25s");
        assert_eq!(format_elapsed(580, 1000), "7m");
        assert_eq!(format_elapsed(1000, 1000 + 7200), "2h");
        assert_eq!(format_elapsed(1000, 1000 + 100_000), "Yesterday");
        assert_eq!(format_elapsed(1000, 1000 + 300_000), "3d");
    }

    #[test]
    fn spawn_headless_defaults_and_orphan_detection() {
        use super::super::agent_api::should_spawn_headless;
        use super::super::home::orphan_headless_panes;

        let task_orch = Pane { id: task_pane("t1"), provider: "winfer".into(), ..Default::default() };
        let remote_orch = Pane { id: "p-r".into(), provider: "winfer".into(), custom_title: Some("Task 3 · Fix CI".into()), ..Default::default() };
        let remote_orch_title = Pane { id: "p-r2".into(), provider: "winfer".into(), orchestrator_title: Some("Task 4 · API".into()), ..Default::default() };
        let ordinary = Pane { id: "p-1".into(), provider: "claude".into(), ..Default::default() };

        // Task orchestrators spawn non-shell agents headless by default.
        assert!(should_spawn_headless(&task_orch, "winfer", false));
        assert!(should_spawn_headless(&remote_orch, "claude", false));
        assert!(should_spawn_headless(&remote_orch_title, "codex", false));
        // Shells stay tiled even when spawned by a task orchestrator.
        assert!(!should_spawn_headless(&task_orch, "shell", false));
        // Setting "Open sub-agents as panes" restores tiled behavior.
        assert!(!should_spawn_headless(&task_orch, "winfer", true));
        assert!(!should_spawn_headless(&remote_orch, "winfer", true));
        // Ordinary panes stay tiled.
        assert!(!should_spawn_headless(&ordinary, "winfer", false));

        // Orphan headless detection: panes listed by ANY task still on Home (open, merged, or
        // cancelled) stay headless; only panes no remaining task lists (dropped/detached) are orphaned.
        let ws = Workspace {
            id: "w1".into(),
            name: "app".into(),
            panes: vec![
                Pane { id: "p-open".into(), provider: "winfer".into(), headless: true, ..Default::default() },
                Pane { id: "p-merged".into(), provider: "winfer".into(), headless: true, ..Default::default() },
                Pane { id: "p-cancelled".into(), provider: "winfer".into(), headless: true, ..Default::default() },
                Pane { id: "p-dropped".into(), provider: "winfer".into(), headless: true, ..Default::default() },
                Pane { id: "p-tiled".into(), provider: "claude".into(), headless: false, ..Default::default() },
            ],
            ..Default::default()
        };
        let tasks = vec![
            task("t-open", 1, Some("w1"), "app", TaskMode::Fork, Stage::Running, vec!["p-open".into()], 100),
            task("t-merged", 2, Some("w1"), "app", TaskMode::Fork, Stage::Merged, vec!["p-merged".into()], 90),
            task("t-cancelled", 3, Some("w1"), "app", TaskMode::Light, Stage::Cancelled, vec!["p-cancelled".into()], 80),
        ];
        assert_eq!(orphan_headless_panes(&[ws.clone()], &tasks), vec!["p-dropped"]);

        // Once the merged task card is dropped, its headless pane becomes orphaned and is popped out.
        let without_merged: Vec<HomeTask> = tasks.iter().filter(|t| t.id != "t-merged").cloned().collect();
        assert_eq!(orphan_headless_panes(&[ws], &without_merged), vec!["p-merged", "p-dropped"]);

        // Settings reset entry for "Open sub-agents as panes".
        let mut st = AppState::new();
        let reset = super::super::settings_resets::find("sidebar.subThreadsAsPanes").unwrap();
        assert!(!(reset.changed)(&st));
        st.set_open_sub_threads_as_panes(true);
        assert!(st.open_sub_threads_as_panes());
        assert!((reset.changed)(&st));
        (reset.reset)(&mut st);
        assert!(!st.open_sub_threads_as_panes());
        assert!(!(reset.changed)(&st));
    }

    #[test]
    fn settled_task_headless_panes_remain_reachable_and_open_task_wins_on_overlap() {
        let (mut s, ws1, _) = make_state();
        let p_settled = s.add_pane("winfer", AddPane { workspace_id: Some(ws1.clone()), headless: true, ..Default::default() });
        let p_shared = s.add_pane("winfer", AddPane { workspace_id: Some(ws1.clone()), headless: true, ..Default::default() });
        let p_old_settled = s.add_pane("winfer", AddPane { workspace_id: Some(ws1.clone()), headless: true, ..Default::default() });

        let mut tasks = vec![
            task("t-settled", 1, Some(&ws1), "winfer", TaskMode::Fork, Stage::Merged, vec![p_settled.clone(), p_shared.clone()], 500),
            task("t-open", 2, Some(&ws1), "winfer", TaskMode::Fork, Stage::Running, vec![p_shared.clone()], 400),
        ];

        // owning_task resolves settled tasks and prefers an open task over a newer settled one.
        assert_eq!(home_nav::owning_task(&tasks, &p_settled, None), Some("t-settled"));
        assert_eq!(home_nav::owning_task(&tasks, &p_shared, None), Some("t-open"));

        // ThreadList::find_for_pane resolves settled tasks and prefers open over settled on overlap.
        let list = build_threads(&s, &tasks, &HashMap::new(), 600);
        assert_eq!(list.find_for_pane(&p_settled).map(|t| &t.id), Some(&ThreadId::Task("t-settled".into())));
        assert_eq!(list.find_for_pane(&p_shared).map(|t| &t.id), Some(&ThreadId::Task("t-open".into())));

        // Even past the 12-card Home rail cap, a settled task that still has a live headless pane
        // stays listed in listed_tasks and reachable in build_threads.
        for n in 3..=16 {
            tasks.push(task(&format!("t-{n}"), n, Some(&ws1), "winfer", TaskMode::Light, Stage::Running, vec![], 600 + u64::from(n)));
        }
        tasks.push(task("t-old-settled", 17, Some(&ws1), "winfer", TaskMode::Light, Stage::Cancelled, vec![p_old_settled.clone()], 10));

        let listed = super::super::home::listed_tasks(&tasks);
        assert!(listed.iter().any(|t| t.id == "t-old-settled"), "settled task with live pane must survive 12-card cap");
        let full = build_threads(&s, &tasks, &HashMap::new(), 700);
        assert_eq!(full.find_for_pane(&p_old_settled).map(|t| &t.id), Some(&ThreadId::Task("t-old-settled".into())));
        assert!(super::super::home::orphan_headless_panes(&s.workspaces, &tasks).is_empty());
    }

    #[test]
    fn a_remote_sub_agent_lists_in_its_threads_row_with_its_machine_and_stays_hidden() {
        let (mut s, ws1, _) = make_state();
        let rws = s.remote_workspace("peer-1", "w", "web · mac");
        let stub = s.add_pane("winfer", AddPane { workspace_id: Some(rws), headless: true, worktree: Some(false), ..Default::default() });
        s.pane_mut(&stub).unwrap().remote = Some(crate::model::RemoteRef { peer: "peer-1".into(), pane: "rp".into(), machine: "mac".into(), parent: Some("chat".into()), told: None });
        let local = s.add_pane("winfer", AddPane { workspace_id: Some(ws1.clone()), headless: true, ..Default::default() });
        let tasks = vec![task("t1", 1, Some(&ws1), "winfer", TaskMode::Fork, Stage::Running, vec![local.clone(), stub.clone()], 100)];
        let list = build_threads(&s, &tasks, &HashMap::new(), 200);
        // One thread (the task); no thread of the stub's own.
        assert_eq!(list.items.len(), 1);
        let subs = &list.items[0].sub_threads;
        assert_eq!(subs.iter().map(|t| (t.pane_id.as_str(), t.remote.as_deref())).collect::<Vec<_>>(), [(local.as_str(), None), (stub.as_str(), Some("mac"))]);
        assert!(subs.iter().all(|t| t.headless));
    }

    #[test]
    fn a_machines_sessions_are_threads_filtered_by_machine_with_its_status() {
        let (mut s, _ws1, _) = make_state();
        let rws = s.remote_workspace("peer-1", "w", "web · mac");
        let a = s.add_pane("winfer", AddPane { workspace_id: Some(rws.clone()), ..Default::default() });
        s.pane_mut(&a).unwrap().remote = Some(crate::model::RemoteRef { peer: "peer-1".into(), pane: "ra".into(), machine: "mac".into(), parent: None, told: None });
        s.pane_mut(&a).unwrap().status = AgentStatus::Working;
        let list = build_threads(&s, &[], &HashMap::new(), 100);
        let item = list.items.iter().find(|i| i.id == ThreadId::Pane(a.clone())).expect("a thread for the remote session");
        // The machine is named apart; its workspace is just "web".
        assert_eq!((item.remote_machine.as_deref(), item.workspace.as_str()), (Some("mac"), "web"));
        let machines = [MachineStatus { name: "mac".into(), up: true }, MachineStatus { name: "pi".into(), up: false }];
        let filters = workspace_filters_with(&s, &list, &machines);
        let found: Vec<(&str, Option<bool>)> = filters.iter().filter(|f| f.machine_up.is_some()).map(|f| (f.label.as_str(), f.machine_up)).collect();
        assert_eq!(found, [("mac", Some(true)), ("pi", Some(false))]);
        assert!(filters.last().unwrap().is_no_project);
        assert_eq!(list.filter("", Some(&machine_key("mac"))).len(), 1);
        assert!(list.filter("", Some(&machine_key("pi"))).is_empty());
    }

    #[test]
    fn workspace_filters_lifecycle_sections_and_workspace_sections_handle_chores_and_search() {
        let (mut s, ws1, _ws2_id) = make_state();
        let chore_ws = s.ensure_no_project_workspace();

        let p_ready = s.add_pane("winfer", AddPane { workspace_id: Some(ws1.clone()), headless: true, ..Default::default() });
        s.pane_mut(&p_ready).unwrap().status = AgentStatus::Done;
        let p_chore = s.add_pane("winfer", AddPane { workspace_id: Some(chore_ws.clone()), headless: true, worktree: Some(false), ..Default::default() });
        s.pane_mut(&p_chore).unwrap().status = AgentStatus::NeedsInput;

        let mut t_chore = task("t-chore", 3, Some(&chore_ws), crate::model::NO_PROJECT_LABEL, TaskMode::Light, Stage::Running, vec![p_chore], 2500);
        t_chore.name = "Organize desktop screenshots".into();
        let mut t_ready = task("t-ready", 1, Some(&ws1), "winfer", TaskMode::Light, Stage::Ready, vec![p_ready], 2000);
        t_ready.name = "Refactor sidebar".into();
        let mut t_settled = task("t-done", 2, Some(&ws1), "winfer", TaskMode::Light, Stage::Merged, vec![], 1000);
        t_settled.name = "Old merged chore".into();
        let mut t_remote = task("t-rem", 4, None, "win-pc/atlas", TaskMode::Remote, Stage::Running, vec![], 2200);
        t_remote.machine = Some("peer-1".into());
        t_remote.name = "Remote build".into();

        let mut rt = HashMap::new();
        rt.insert("t-rem".into(), TaskRuntime { working: true, remote_machine: Some("win-pc".into()), ..Default::default() });

        let tasks = vec![t_ready, t_settled, t_chore, t_remote];
        let list = build_threads(&s, &tasks, &rt, 2600);

        // Badge count: only t-chore needs you (t-done is settled).
        assert_eq!(list.needs_you_count(), 1);

        // Filter order: All projects, local user workspaces (winfer, MARGO), remote workspace (win-pc/atlas), No project last.
        let filters = workspace_filters(&s, &list);
        let labels: Vec<&str> = filters.iter().map(|c| c.label.as_str()).collect();
        assert_eq!(labels, vec!["All projects", "winfer", "MARGO", "win-pc/atlas", "No project"]);
        assert!(filters.last().unwrap().is_no_project);

        // The selection holds while its entry exists and falls back to All when it is gone.
        assert_eq!(active_filter(&filters, Some(&ws1)), Some(ws1.clone()));
        assert_eq!(active_filter(&filters, Some(crate::model::NO_PROJECT_WORKSPACE_ID)).as_deref(), Some(crate::model::NO_PROJECT_WORKSPACE_ID));
        assert_eq!(active_filter(&filters, Some("closed-workspace")), None);
        assert_eq!(active_filter(&filters, None), None);

        // No project is offered even when no chore exists.
        let empty = build_threads(&s, &[], &HashMap::new(), 2600);
        assert!(workspace_filters(&s, &empty).last().unwrap().is_no_project);

        // Lifecycle sections: All vs No project chip vs search.
        let all_sec = lifecycle_sections(&list, "", None);
        assert_eq!(all_sec.ready.len(), 1);
        assert_eq!(all_sec.working.len(), 2);
        assert_eq!(all_sec.settled.len(), 1);

        let chore_sec = lifecycle_sections(&list, "", Some(crate::model::NO_PROJECT_WORKSPACE_ID));
        assert!(chore_sec.ready.is_empty());
        assert_eq!(chore_sec.working.len(), 1);
        assert_eq!(chore_sec.working[0].id, ThreadId::Task("t-chore".into()));

        // Search and filter combine; a filter that matches nothing leaves every section empty.
        let both = lifecycle_sections(&list, "refactor", Some(&ws1));
        assert_eq!(both.ready.len(), 1);
        let miss = lifecycle_sections(&list, "refactor", Some(crate::model::NO_PROJECT_WORKSPACE_ID));
        assert!(miss.ready.is_empty() && miss.working.is_empty() && miss.settled.is_empty());
        let none = lifecycle_sections(&list, "", Some(&_ws2_id));
        assert!(none.ready.is_empty() && none.working.is_empty() && none.settled.is_empty());

        let search_sec = lifecycle_sections(&list, "win-pc", None);
        assert_eq!(search_sec.working.len(), 1);
        assert_eq!(search_sec.working[0].id, ThreadId::Task("t-rem".into()));

        // Workspace sections: when not searching, includes empty MARGO + remote atlas + No project; settled separated.
        let (ws_secs, settled) = workspace_sections(&s, &list, "");
        let sec_names: Vec<&str> = ws_secs.iter().map(|g| g.name.as_str()).collect();
        assert_eq!(sec_names, vec!["winfer", "MARGO", "atlas", "No project"]);
        assert_eq!(settled.len(), 1);

        // When searching, empty workspaces are hidden.
        let (search_ws, search_settled) = workspace_sections(&s, &list, "screenshots");
        assert_eq!(search_ws.len(), 1);
        assert!(search_ws[0].is_no_project);
        assert!(search_settled.is_empty());
    }

    #[test]
    fn needs_you_sorts_first_in_working_and_remote_filter_never_collides_with_local_workspace() {
        let (mut s, ws1, _ws2) = make_state();
        let waiting_pane = s.add_pane("claude", AddPane { workspace_id: Some(ws1.clone()), ..Default::default() });
        s.pane_mut(&waiting_pane).unwrap().status = AgentStatus::NeedsInput;

        let working_task = task("t-work", 1, Some(&ws1), "winfer", TaskMode::Fork, Stage::Running, vec![], 9999);
        let mut remote_same_name = task("t-rem-winfer", 2, None, "mac-studio/winfer", TaskMode::Remote, Stage::Running, vec![], 5000);
        remote_same_name.machine = Some("peer-1".into());
        let mut rt = HashMap::new();
        rt.insert("t-work".into(), TaskRuntime { working: true, ..Default::default() });
        rt.insert("t-rem-winfer".into(), TaskRuntime { working: true, remote_machine: Some("mac-studio".into()), ..Default::default() });

        let list = build_threads(&s, &[working_task, remote_same_name], &rt, 10000);
        let working = lifecycle_sections(&list, "", None).working;
        // Standalone pane needing input (updated=0) still sorts ahead of newer working tasks!
        assert_eq!(working[0].id, ThreadId::Pane(waiting_pane));
        assert!(working[0].status.needs_you());

        // The `mac-studio/winfer` entry stays distinct from the local `winfer` one.
        let filters = workspace_filters(&s, &list);
        let rem_filter = filters.iter().find(|c| c.label == "mac-studio/winfer").expect("distinct remote entry");
        let rem_only = lifecycle_sections(&list, "", rem_filter.key.as_deref()).working;
        assert_eq!(rem_only.len(), 1);
        assert_eq!(rem_only[0].id, ThreadId::Task("t-rem-winfer".into()));

        let local_only = lifecycle_sections(&list, "", Some(&ws1)).working;
        assert!(local_only.iter().all(|t| t.remote_machine.is_none()));
    }
}
