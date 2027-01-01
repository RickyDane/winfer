//! Home: one orchestrator (the conductor) above every workspace and paired machine, and a
//! sub-orchestrator per forked task. See docs/plans/home-orchestrator.md.
//!
//! Both run like winfer code chat panes under made-up pane ids no workspace lists
//! (`crate::voice::{CONDUCTOR, task_pane}`). Their MCP calls come in with those ids
//! (`agent_api.rs` → `home_tool`), where they also get Home's task tools and winfer's UI actions.
//!
//! Every coding job is a task (`HomeTask`), shown as a card on Home:
//! - light: the conductor started one agent and follows it itself;
//! - fork: a task orchestrator here plans, runs and checks it in its workspace;
//! - remote: a task orchestrator on the paired machine the workspace is on.

use super::accounts::{ACCOUNT_PROVIDERS, is_limit_message};
use super::connect_ui::{Mirror, RemotePane};
use super::commands::Checked;
use super::voice_tools;
use super::*;
use crate::code::protocol::{Cmd, Decision};
use crate::code::session::{CodeEvent, CodeModel};
use crate::code::mentions::{Mention, MentionKind, TaskRunner, model_mentions, slug};
use crate::code::state::{CodeState, Item};
use crate::model::{Pane, Workspace};
use crate::listen::Authority;
use crate::voice::stream::{Origin, VOICE_PREFIX};
use crate::voice::{CONDUCTOR, HomePane, home_pane, task_pane};
use winfer_core::change_summary::{self, ChangeCard};
use winfer_core::proactive::Level;
use winfer_core::quota::is_quota_stop;
use serde::{Deserialize, Serialize};
use crate::local_tier::{saved_session, set_session};
#[path = "home_direct.rs"]
mod direct;
use serde_json::{Value, json};
use std::collections::HashSet;
use std::time::{Duration, Instant};

pub(super) const CONDUCTOR_ROLE: &str = include_str!("../../assets/conductor-role.txt");
pub(super) const TASK_ROLE: &str = include_str!("../../assets/task-role.txt");
/// How Home's orchestrators choose models for tasks (in their system prompt, not shown to the user).
pub(super) const ROUTING: &str = include_str!("../../assets/model-routing.md");

/// The model routing guide: `<data>/home/model-routing.md` when the user wrote their own, else
/// the built-in one.
pub(super) fn routing_guide() -> String {
    let own = std::path::Path::new(&home_dir()).join("model-routing.md");
    std::fs::read_to_string(own).ok().filter(|t| !t.trim().is_empty()).unwrap_or_else(|| ROUTING.to_string())
}
/// What an orchestrator replies when there's nothing to tell.
use crate::code::home_event::{HomeEvent, SILENT};
/// Seconds (ticks) a pane's new status must hold before an orchestrator hears of it: hooks fire
/// per turn and idle detection can flap.
const SETTLE_TICKS: u8 = 2;
const MAX_SPOKEN: usize = 1500;
const MAX_TOAST: usize = 280;
const NO_PICKER: &str = "Nobody sees questions asked here. Put the question in your reply instead.";
/// The opening brief at most this often.
const BRIEF_EVERY: Duration = Duration::from_secs(2 * 60 * 60);
/// How long a task just started or messaged keeps its stage before its agent shows as working.
const STARTUP_GRACE: Duration = Duration::from_secs(10);
/// A terminal showing a limit message and quiet this long has stopped, whatever its status says.
const LIMIT_QUIET_MS: u64 = 5000;
/// A reply longer than this that mentions a usage limit is about one, not stopped by it.
const MAX_LIMIT_REPLY: usize = 300;
/// What an agent stopped at a limit is told once it runs on another model.
const SWITCHED_PROMPT: &str = "[winfer] The previous request stopped because the model ran out of usage. This session now runs on another model: continue where you left off.";
/// Ticks (seconds) a quota stop holds before it's reported: long enough for a failover.
const STOP_TICKS: u8 = 5;

// ---------------------------------------------------------------------------------------------
// Tasks

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum TaskMode {
    #[default]
    Light,
    Fork,
    Remote,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Stage {
    #[default]
    Planning,
    Running,
    Checking,
    NeedsYou,
    Ready,
    Merged,
    Failed,
    Cancelled,
}

impl Stage {
    pub fn parse(s: &str) -> Option<Self> {
        Some(match s.trim().to_lowercase().replace([' ', '_'], "-").as_str() {
            "planning" => Self::Planning,
            "running" | "working" => Self::Running,
            "checking" | "reviewing" => Self::Checking,
            "needs-you" | "needs-input" | "waiting" => Self::NeedsYou,
            "ready" | "done" => Self::Ready,
            "merged" => Self::Merged,
            "failed" | "error" => Self::Failed,
            "cancelled" | "canceled" => Self::Cancelled,
            _ => return None,
        })
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Planning => "Planning",
            Self::Running => "Running",
            Self::Checking => "Checking",
            Self::NeedsYou => "Needs you",
            Self::Ready => "Ready",
            Self::Merged => "Merged",
            Self::Failed => "Failed",
            Self::Cancelled => "Cancelled",
        }
    }

    /// Still being worked on or waiting for the user.
    pub fn open(self) -> bool {
        !matches!(self, Self::Merged | Self::Cancelled)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct HomeTask {
    pub id: String,
    pub number: u32,
    pub goal: String,
    /// A short name smart naming gave it (grouped by task, its sidebar row shows it); "" until then.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub name: String,
    /// The workspace as the user knows it: "api", or "mac-mini/web" on another machine.
    pub workspace: String,
    /// This machine's workspace id (light and fork tasks).
    pub workspace_id: Option<String>,
    /// The paired machine (peer id) a remote task runs on.
    pub machine: Option<String>,
    pub mode: TaskMode,
    pub stage: Stage,
    /// Agent panes working on it here.
    pub panes: Vec<String>,
    /// The worktree folders its agents here had (kept after their panes close).
    pub worktrees: Vec<String>,
    /// Those of them merged back.
    pub merged: Vec<String>,
    /// A remote task's orchestrator: its pane id on that machine.
    pub remote_pane: Option<String>,
    /// Panes there already titled like it when it was asked for: an earlier task of its number.
    pub earlier_panes: Vec<String>,
    pub summary: String,
    /// A fork's winfer code session, to resume it after a restart.
    pub session: Option<String>,
    /// The agent (provider id) its agents run as; None: its orchestrator picks.
    pub agent: Option<String>,
    /// The model its agents run on (a WinferCode spec, e.g. "codex/gpt-6.1-sol"); None: default.
    pub model: Option<String>,
    pub effort: Option<String>,
    /// Why its model was last chosen or switched (shown on the card).
    pub model_note: String,
    pub created: u64,
    pub updated: u64,
    /// Whether Home's conductor follows it: false for threads the user started themselves; None
    /// only in tasks saved before this (classified once they load).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub managed_by_home: Option<bool>,
    /// True once the user explicitly renamed this thread locally (prevents remote title sync
    /// from overwriting their custom name).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub custom_name: bool,
    /// The thread (task id, or the pane id of a thread with no task) whose agent split this one
    /// off with `start_thread` (split_threads.rs).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub split_from: Option<String>,
    /// Another machine's thread: what that machine says about it (thread_sync.rs).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub copied: Option<super::thread_sync::Copied>,
}

impl HomeTask {
    pub fn title(&self) -> String {
        format!("Task {}", self.number)
    }

    /// Whether a pane on a remote task's machine is its orchestrator.
    pub fn orchestrated_by(&self, pane: &RemotePane) -> bool {
        match &self.remote_pane {
            Some(id) => pane.id == *id,
            // Its machine says it has no chat to open anymore.
            None if self.copied.is_some() => false,
            // Not seen yet: found by its title.
            None => pane.title.starts_with(&format!("{} ·", self.title())) && !self.earlier_panes.contains(&pane.id),
        }
    }
}

/// Change cards kept (with their patch files).
const MAX_CHANGE_CARDS: usize = 40;

/// A worktree that closing a thread can remove. `machine`: the paired machine it's on.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct ThreadWorktree {
    pub path: String,
    pub branch: String,
    pub machine: Option<String>,
}

/// Each worktree once: agents can share one, and a thread lists some panes twice.
fn unique_worktrees(mut all: Vec<ThreadWorktree>) -> Vec<ThreadWorktree> {
    let mut seen = HashSet::new();
    all.retain(|w| seen.insert((w.machine.clone(), w.path.clone())));
    all
}

/// Where a thread's worktrees are, for the close dialog: " on a, b", or nothing when all are here.
pub(super) fn worktree_machines(all: &[ThreadWorktree]) -> String {
    let mut names: Vec<&str> = all.iter().map(|w| w.machine.as_deref().unwrap_or("this machine")).collect();
    names.sort_unstable();
    names.dedup();
    if names == ["this machine"] { String::new() } else { format!(" on {}", names.join(" and ")) }
}

pub(super) fn now_secs() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

// ---------------------------------------------------------------------------------------------
// What a card shows: its stage, checked against what its agents are really doing.

/// What a task's orchestrator or one of its agents is doing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Activity {
    Working,
    NeedsInput,
    Failed,
    /// Stopped by a usage limit (or waiting for it to reset).
    Limited,
    Quiet,
}

/// A task's status as shown. `Paused` and `Idle` are never saved: the stored stage stays, so the
/// card goes back to it as soon as something works again.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shown {
    Stage(Stage),
    Paused,
    Idle,
}

impl Shown {
    pub fn label(self) -> &'static str {
        match self {
            Self::Stage(s) => s.label(),
            Self::Paused => "Paused",
            Self::Idle => "Idle",
        }
    }

    pub fn spins(self) -> bool {
        matches!(self, Self::Stage(Stage::Planning | Stage::Running | Stage::Checking))
    }
}

/// `units`: the task's orchestrator and agents. `fresh`: it was only just started or messaged.
/// A stage that says work is going on holds only while something works.
pub fn shown_stage(stage: Stage, units: &[Activity], fresh: bool) -> Shown {
    if !Shown::Stage(stage).spins() || units.contains(&Activity::Working) {
        Shown::Stage(stage)
    } else if units.contains(&Activity::NeedsInput) {
        Shown::Stage(Stage::NeedsYou)
    } else if units.contains(&Activity::Failed) {
        Shown::Stage(Stage::Failed)
    } else if units.contains(&Activity::Limited) {
        Shown::Paused
    } else if fresh {
        Shown::Stage(stage)
    } else {
        Shown::Idle
    }
}

/// An agent pane's activity, from its status, its chat (WinferCode) and whether a usage limit
/// holds it (its screen says so, or it waits for a wake-up).
pub fn pane_activity(status: AgentStatus, chat: Option<Activity>, limited: bool) -> Activity {
    let own = match status {
        AgentStatus::Working => Activity::Working,
        AgentStatus::NeedsInput => Activity::NeedsInput,
        AgentStatus::Error => Activity::Failed,
        AgentStatus::Idle | AgentStatus::Done => Activity::Quiet,
    };
    let any = |a| own == a || chat == Some(a);
    // A chat held by a limit isn't working, even if its status hasn't caught up.
    if chat == Some(Activity::Limited) {
        Activity::Limited
    } else if any(Activity::Working) {
        Activity::Working
    } else if any(Activity::NeedsInput) {
        Activity::NeedsInput
    } else if limited {
        Activity::Limited
    } else if any(Activity::Failed) {
        Activity::Failed
    } else {
        Activity::Quiet
    }
}

pub(crate) fn limit_reply(text: &str) -> bool {
    text.chars().count() <= MAX_LIMIT_REPLY && (is_limit_message("", text) || is_quota_stop(text))
}

/// What a session stopped at a usage limit or quota says about it; None when none holds it.
pub(super) fn chat_stop_text(st: &CodeState) -> Option<String> {
    if st.busy && st.paused_until.is_none() {
        return None;
    }
    let last = st.items.iter().rev().take_while(|i| !matches!(i, Item::User { .. })).find_map(|i| match i {
        Item::Text { text, .. } if limit_reply(text) => Some(Some(text.clone())),
        Item::Notice { text, error: true, .. } => Some(is_quota_stop(text).then(|| text.clone())),
        Item::Text { .. } | Item::Tool { .. } => Some(None),
        _ => None,
    });
    last.flatten()
        .or_else(|| st.exited.clone().filter(|e| is_quota_stop(e)))
        .or_else(|| st.paused_until.map(|_| "You've hit your usage limit.".to_string()))
}

/// How a chat's last turn ended: on a usage limit, on an error, or normally.
pub fn ended_activity(items: &[Item]) -> Activity {
    let last = items
        .iter()
        .rev()
        .take_while(|i| !matches!(i, Item::User { .. }))
        .find(|i| matches!(i, Item::Text { .. } | Item::Tool { .. } | Item::Notice { error: true, .. }));
    match last {
        Some(Item::Notice { text, .. }) if is_limit_message("", text) || is_quota_stop(text) => Activity::Limited,
        Some(Item::Notice { .. }) => Activity::Failed,
        Some(Item::Text { text, .. }) if limit_reply(text) => Activity::Limited,
        _ => Activity::Quiet,
    }
}

/// A winfer code session's activity. `orchestrator`: only its questions wait for the user (its
/// approvals are answered for it).
fn chat_activity(st: &CodeState, orchestrator: bool) -> Activity {
    if st.paused_until.is_some() {
        Activity::Limited
    } else if st.approvals.iter().any(|a| !orchestrator || !a.questions.is_empty()) {
        Activity::NeedsInput
    } else if st.busy {
        Activity::Working
    } else {
        match ended_activity(&st.items) {
            // A process that ended on its quota (Antigravity's does) is stopped by it.
            _ if st.exited.as_deref().is_some_and(is_quota_stop) => Activity::Limited,
            Activity::Quiet if st.exited.is_some() => Activity::Failed,
            ended => ended,
        }
    }
}

/// Remembers the worktrees of the task's agent panes; true when one is new. A tile of another
/// machine's pane is left out: its folder isn't here to check.
fn note_worktrees(t: &mut HomeTask, s: &AppState) -> bool {
    let mut new = false;
    for pane in t.panes.iter().filter_map(|p| s.pane(p)).filter(|p| p.remote.is_none()) {
        if let Some(w) = &pane.worktree
            && !t.worktrees.contains(&w.path)
        {
            t.worktrees.push(w.path.clone());
            new = true;
        }
    }
    new
}

/// What to keep as an orchestrator's chat to resume after a restart. `seen`: the session its
/// process had before, `now`: the one it has; `said`: the chat has a message of the user's.
/// `None`: leave what's saved; `Some(None)`: forget it.
fn session_to_keep(seen: Option<&str>, now: &str, said: bool) -> Option<Option<String>> {
    if said {
        // winfer code's own session id, which `--resume` takes (not the backend's).
        Some(Some(now.to_string()))
    } else if seen.is_some_and(|s| s != now) {
        // The user started a new chat. Empty ones aren't saved to disk.
        Some(None)
    } else {
        // Just started: a failed resume mustn't replace the chat it was meant to open.
        None
    }
}

pub fn all_merged(t: &HomeTask, exists: impl Fn(&str) -> bool) -> bool {
    !t.merged.is_empty() && t.worktrees.iter().all(|w| t.merged.contains(w) || !exists(w))
}

/// A done task with nothing left to clean up: no agent pane and no worktree. `remote_open`: its
/// orchestrator on another machine may still be there.
pub fn finished(t: &HomeTask, pane_open: impl Fn(&str) -> bool, exists: impl Fn(&str) -> bool, remote_open: bool) -> bool {
    !t.stage.open() && !remote_open && !t.panes.iter().any(|p| pane_open(p)) && !t.worktrees.iter().any(|w| exists(w))
}

/// Whether a remote task's orchestrator may still be open there. `mirror`: what its machine says
/// now (None: offline or not heard from, so unknown); `starting`: it was only just asked for.
pub fn remote_pane_open(t: &HomeTask, mirror: Option<&Mirror>, starting: bool) -> bool {
    if t.mode != TaskMode::Remote {
        return false;
    }
    let Some(mirror) = mirror else { return true };
    (starting && t.remote_pane.is_none()) || mirror.panes.iter().any(|p| t.orchestrated_by(p))
}

/// The tasks Home's panel lists (and the phones): open ones first (newest first), then the done
/// ones that still have something to clean up. Capped at 12 cards, except any task that still
/// lists a live pane is kept past the cap so headless sub-threads stay reachable.
pub fn listed_tasks(tasks: &[HomeTask]) -> Vec<&HomeTask> {
    let mut list: Vec<&HomeTask> = tasks.iter().collect();
    list.sort_by_key(|t| (!t.stage.open(), std::cmp::Reverse(t.updated)));
    if list.len() > 12 {
        let tail = list.split_off(12);
        list.extend(tail.into_iter().filter(|t| !t.panes.is_empty()));
    }
    list
}

/// The lowest number no open task has.
pub fn free_number(tasks: &[HomeTask]) -> u32 {
    let used: HashSet<u32> = tasks.iter().filter(|t| t.stage.open()).map(|t| t.number).collect();
    let mut n = 1;
    while used.contains(&n) {
        n += 1;
    }
    n
}

/// What a task's first agent gets besides the prompt (the welcome screen's attachments and mode,
/// the New thread dialog's branch name).
#[derive(Default)]
pub(super) struct FirstMessage {
    pub attachments: Vec<crate::code::state::Attachment>,
    /// A winfer code mode id.
    pub mode: Option<String>,
    /// The branch for the agent's new worktree, as the user named it (None: winfer names it).
    pub worktree_branch: Option<String>,
    /// A worktree that's already there (an existing branch the user picked): the agent works in
    /// it instead of a new one.
    pub existing_worktree: Option<crate::model::WorktreeInfo>,
}

/// A short one-line goal from a prompt: its first non-empty line, cut at a word boundary.
pub(super) fn goal_from_prompt(prompt: &str) -> String {
    const MAX: usize = 80;
    let line = prompt.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or_default();
    if line.chars().count() <= MAX {
        return line.to_string();
    }
    let cut: String = line.chars().take(MAX).collect();
    let cut = cut.rsplit_once(' ').map_or(cut.as_str(), |(head, _)| head);
    format!("{}…", cut.trim_end_matches([',', '.', ';', ':']))
}

/// Numbers are reused, so a task's id carries more than its number.
pub(super) fn new_task_id(number: u32) -> String {
    crate::model::new_id(&format!("t{number}"))
}

/// A done task about to be taken up again: what was merged before doesn't finish it, and it gets
/// a free number if an open task has taken its own.
fn reopen(tasks: &mut [HomeTask], id: &str) {
    let free = free_number(tasks);
    let Some(i) = tasks.iter().position(|t| t.id == id && !t.stage.open()) else { return };
    let number = tasks[i].number;
    if tasks.iter().any(|t| t.stage.open() && t.number == number) {
        tasks[i].number = free;
    }
    tasks[i].merged.clear();
}

/// Finds a task by "3", "Task 3", "t3" or its id. By number, the open one wins over done ones
/// that had it before (else the latest of those).
pub fn find_task<'a>(tasks: &'a [HomeTask], key: &Value) -> Option<&'a HomeTask> {
    let text = key.as_u64().map(|n| n.to_string()).or_else(|| key.as_str().map(str::to_string))?;
    let t = text.trim().to_lowercase();
    let digits = t.trim_start_matches("task").trim_start_matches('t').trim();
    match digits.parse::<u32>() {
        Ok(n) => tasks.iter().filter(|x| x.number == n).max_by_key(|x| (x.stage.open(), x.updated)),
        Err(_) => tasks.iter().find(|x| x.id == t),
    }
}

// ---------------------------------------------------------------------------------------------
// Orchestrator sessions

#[derive(Default)]
pub(super) struct Home {
    /// list_models calls waiting for WinferCode's first model list: (call, since).
    waiting_models: Vec<(String, String, Instant)>,
    /// The models WinferCode last reported (kept across restarts in `home.models`).
    models: Vec<crate::code::protocol::ModelInfo>,
    conductor: Option<Orch>,
    /// Forked tasks' orchestrators on this machine, by task id.
    forks: HashMap<String, Orch>,
    pub tasks: Vec<HomeTask>,
    /// Threads and panes closed here while their machine was offline (kept as `home.closing`).
    pub(super) closing: Vec<super::closing::Closing>,
    /// The "what changed" cards in the conductor's chat, oldest first (kept as `home.changes`).
    pub(super) changes: Vec<ChangeCard>,
    pub(super) loaded: bool,
    /// The thread the Home chat shows: None for the conductor, else the task drilled into (a
    /// thread's full page, see [`super::thread_first::show_thread_page`]).
    pub thread: Option<String>,
    /// The view a thread's full page was opened from (⌘[ returns there); None from Home.
    pub back_to: Option<crate::model::View>,
    /// The focused thread as last seen: (task, still open then, its workspace), to tell it
    /// closing from the user leaving it.
    pub(super) watch: Option<(String, bool, Option<String>)>,
    /// The task card whose × turned into "Remove agents | Keep agents".
    pub closing_card: Option<String>,
    /// The open picker of a task's threads.
    pub thread_combo: Option<super::home_view::ThreadCombo>,
    /// A click outside just closed it: that click on its button must not reopen it.
    pub thread_combo_dismissed: Option<std::time::Instant>,
    /// The agent picked in a task's chat, by task id: one of its panes (else its main chat).
    pub agent: HashMap<String, String>,
    /// How many of the conductor's items were there when the user left its chat ("n new").
    pub seen: usize,
    pub views: HashMap<String, Entity<CodeView>>,
    /// The conductor's latest request came by voice: its answer is spoken.
    pub(super) voice_turn: bool,
    /// Remote tasks' orchestrators, by task id.
    pub(super) remote_watch: HashMap<String, Watch>,
    last_brief: Option<Instant>,
    /// When the user last looked at Home (for the opening brief).
    pub left_at: Option<Instant>,
    /// Home is on screen.
    pub shown: bool,
    /// When the conductor last changed (ms), for the phones' list.
    pub touched_ms: u64,
    /// A task whose orchestrator was asked to start on a paired machine, waiting to see it there.
    pub(super) pending_remote: HashMap<String, Instant>,
    /// Of those, the ones asked to start in a worktree of their own (their setup steps show while waiting).
    pub(super) pending_remote_worktree: HashSet<String>,
    /// Tool calls sent to paired machines for remote tasks: request id → task id.
    remote_calls: HashMap<String, String>,
    /// Panes on paired machines the conductor started or messaged.
    pub follows: super::home_follow::Follows,
    /// The threads agents here wait for (kept as `home.waits`).
    pub(super) waits: Vec<super::thread_waits::Wait>,
    /// Agents started to be told of one, and when.
    pub(super) wait_boots: HashMap<String, Instant>,
    /// When tasks were last started or messaged (for [`STARTUP_GRACE`]).
    poked: HashMap<String, Instant>,
    /// Forked tasks whose orchestrator stopped with an error, until it starts again.
    failed_forks: HashSet<String>,
    /// Panes of threads the user started themselves, also closed ones (kept in `home.direct`).
    direct: Vec<String>,
    /// Agents stopped at a quota: for how many ticks (told to their orchestrator once).
    stops: HashMap<String, u8>,
    /// What the cards showed at the last tick, to repaint when it changes.
    statuses: HashMap<String, Shown>,
}

struct Orch {
    model: Entity<CodeModel>,
    /// Events waiting for the session to be free.
    queue: Vec<String>,
    /// Agent panes it follows, and what it last heard of their status.
    owned: HashMap<String, Watch>,
    /// Approvals and questions already answered.
    handled: HashSet<String>,
    /// The tool it's running, for the voice HUD and the task card.
    /// Whether its turn ran when last seen.
    busy: bool,
    step: Option<String>,
    /// The session its process had last, to notice the user starting a new chat.
    session: Option<String>,
    /// The "Local only" conductor: its chat is kept apart.
    local: bool,
    /// The failure of the local model already told.
    told: Option<String>,
    _subscriptions: Vec<Subscription>,
}

/// Follows one pane's status for its orchestrator.
#[derive(Clone, Copy, Debug)]
pub(super) struct Watch {
    seen: AgentStatus,
    /// A different status, and for how many ticks it has held.
    next: Option<(AgentStatus, u8)>,
    /// It worked since the orchestrator last heard of it.
    worked: bool,
}

impl Watch {
    pub fn new(status: AgentStatus) -> Self {
        Self { seen: status, next: None, worked: status == AgentStatus::Working }
    }

    /// For a pane just started, first seen at `status`: whatever it did since then counts.
    pub fn started(status: AgentStatus) -> Self {
        Self { seen: AgentStatus::Idle, next: None, worked: matches!(status, AgentStatus::Working | AgentStatus::Done) }
    }

    /// For a pane at `status` that was just given something to do: its next end counts, even when
    /// it's never seen working.
    pub fn armed(status: AgentStatus) -> Self {
        Self { seen: status, next: None, worked: true }
    }

    /// One tick with the pane at `now`: what to tell the orchestrator, once a change has settled.
    pub fn tick(&mut self, now: AgentStatus) -> Option<&'static str> {
        if now == AgentStatus::Working {
            (self.seen, self.next, self.worked) = (now, None, true);
            return None;
        }
        if now == self.seen {
            self.next = None;
            return None;
        }
        let held = match self.next {
            Some((s, n)) if s == now => n + 1,
            _ => 1,
        };
        if held < SETTLE_TICKS {
            self.next = Some((now, held));
            return None;
        }
        (self.seen, self.next) = (now, None);
        let event = match now {
            AgentStatus::NeedsInput => Some("needs input"),
            AgentStatus::Error => Some("hit an error"),
            AgentStatus::Done | AgentStatus::Idle if self.worked => Some("finished"),
            _ => None,
        };
        if event.is_some() {
            self.worked = false;
        }
        event
    }
}

/// What an orchestrator said at the end of its turn (its text after its last tool call), or
/// `None` when it stays silent.
pub fn answer_of(items: &[Item]) -> Option<String> {
    let start = items.iter().rposition(|i| matches!(i, Item::User { .. })).map_or(0, |n| n + 1);
    let turn = &items[start.min(items.len())..];
    let texts = |from: usize| -> Vec<&str> {
        turn[from..].iter().filter_map(|i| if let Item::Text { text, .. } = i { Some(text.trim()) } else { None }).filter(|t| !t.is_empty()).collect()
    };
    let after_tools = turn.iter().rposition(|i| matches!(i, Item::Tool { .. })).map_or(0, |n| n + 1);
    let mut said = texts(after_tools);
    if said.is_empty() {
        said = texts(0).into_iter().last().into_iter().collect();
    }
    let text = said.join(" ");
    let bare = text.trim().trim_end_matches('.').trim();
    (!bare.is_empty() && !bare.eq_ignore_ascii_case(SILENT)).then(|| text.chars().take(MAX_SPOKEN).collect())
}

/// The turn that just ended: who the message it answered is from, and its answer.
pub fn ended_answer(items: &[Item]) -> (Option<Origin>, Option<String>) {
    match crate::voice::stream::ended_turn(items) {
        Some((user, end)) => (crate::voice::stream::origin_at(items, user), answer_of(&items[..end])),
        None => (None, answer_of(items)),
    }
}

/// Whether Home's reply to a turn is read aloud as an event's: only for app events, never for a
/// message typed in its chat (nor a voice request, spoken as it streamed).
pub fn speaks_reply(origin: Option<Origin>) -> bool {
    origin == Some(Origin::Event)
}

/// The tool an orchestrator is running.
pub fn current_step(items: &[Item]) -> Option<String> {
    items.iter().rev().find_map(|i| match i {
        Item::Tool { name, title, input, ended: None, .. } => {
            let title = crate::code::tool_summary::display_title(name, input, title);
            Some(if title.is_empty() { name.clone() } else { title.chars().take(60).collect() })
        }
        _ => None,
    })
}

/// An event about an agent an orchestrator follows: `place` is "api/2" (or "pane 2" in a fork's
/// own workspace), `task` the task it works on, if the event goes to the conductor.
pub fn pane_event(task: Option<&HomeTask>, place: &str, agent: &str, branch: Option<&str>, what: &str, message: Option<&str>) -> String {
    HomeEvent::pane(task.map(HomeTask::title).as_deref(), place, agent, branch, what, message).raw
}

/// winfer's UI actions as MCP tools, for orchestrators.
pub fn ui_tools(providers: &[(String, String)]) -> Vec<Value> {
    voice_tools::registry_tools(providers).into_iter().map(|t| json!({ "name": t["name"], "description": t["description"], "inputSchema": t["parameters"] })).collect()
}

/// The conductor's tool to close voice mode.
const END_VOICE_MODE: &str = "end_voice_mode";

/// Home's own tools: the conductor's and a task orchestrator's.
/// `agent`: the agent the user set for tasks (Settings → Home), if any.
pub fn home_tools(conductor: bool, agent: Option<&str>) -> Vec<Value> {
    let provider = match agent {
        Some(a) => format!("The agent to start. Leave it out: tasks run as {a} (the user's setting). Only give one when the user asked for a specific agent in this request."),
        None => "Light: the agent to start (installed ids, e.g. claude, codex, winfer). Fork: the agent its orchestrator starts (optional)".to_string(),
    };
    let task = json!({ "type": "string", "description": "Task number (3, \"Task 3\") or id, from list_tasks" });
    let stage = json!({ "type": "string", "enum": ["planning", "running", "checking", "needs-you", "ready", "failed", "merged", "cancelled"] });
    let model = json!({ "type": "string", "description": "A model spec from list_models (e.g. claude/opus, codex/gpt-…, agy/gemini-…), chosen with your model guide" });
    let effort = json!({ "type": "string", "description": "Reasoning effort the model offers (list_models): low, medium, high, …; default: the model's" });
    let mut tools = vec![json!({ "name": "list_models", "description": "List the models task agents can run on (WinferCode runs Claude, Codex/GPT and Gemini models): spec, name, effort levels, and each provider's usage left.", "inputSchema": { "type": "object", "properties": {} } })];
    tools.push(json!({ "name": "list_tasks", "description": "List Home's tasks: number, stage, workspace, how it runs (light, fork, remote), its model, its agents and summary. Done ones (merged, cancelled) only with all: true.", "inputSchema": { "type": "object", "properties": { "all": { "type": "boolean" } } } }));
    if conductor {
        tools.extend([
            json!({ "name": END_VOICE_MODE, "description": "Close voice mode (Jarvis stops listening for follow-ups) after your reply has been spoken. Only when the user asks to end the voice conversation itself or says goodbye (\"end voice mode\", \"that's all\", \"goodbye\", \"we're done\", \"beende den Sprachmodus\", \"das war's\", \"tschüss Jarvis\"). Never for ending something else (\"end task 2\", \"beende Aufgabe 2\", \"stop the build\").", "inputSchema": { "type": "object", "properties": {} } }),
            json!({ "name": "start_task", "description": "Start a coding task in a workspace and get a card for it on Home (not for chores that change no project code, like running commands or updating an app). Light (default): one agent with your prompt, which you follow yourself; give a complete standalone prompt. fork: true: a task orchestrator plans, runs and checks it there and reports to you; give the goal and what you know. Workspaces on other machines always fork, on that machine.", "inputSchema": { "type": "object", "properties": {
                "workspace": { "type": "string", "description": "Workspace name from list_workspaces; \"machine/name\" for another machine's" },
                "goal": { "type": "string", "description": "One line: what the task achieves (the card's title)" },
                "prompt": { "type": "string", "description": "Light: the agent's complete prompt. Fork: context for the task orchestrator (what you found, constraints)" },
                "provider": { "type": "string", "description": provider },
                "fork": { "type": "boolean" },
                "new": { "type": "boolean", "description": "Force a new task even when an open task in this workspace looks related (otherwise start_task answers with it so you can reuse it)" },
                "worktree": { "type": "boolean", "description": "Light: its own git worktree (default true)" },
                "agent_name": { "type": "string", "description": "Light: a short name for its agent's pane (2–4 words, what it works on, e.g. \"CSV export API\")" },
                "model": model.clone(),
                "effort": effort.clone(),
                "reason": { "type": "string", "description": "One line: why this model (shown on the task)" }
            }, "required": ["workspace", "goal"] } }),
            json!({ "name": "set_task_model", "description": "Switch a task's agents to another model (any provider's, for WinferCode agents) mid-run: from their next turn, WinferCode hands their conversation over, so nothing is lost. For a remote task, its orchestrator there switches them.", "inputSchema": { "type": "object", "properties": {
                "task": task.clone(), "model": model.clone(), "effort": effort.clone(),
                "pane": { "type": "string", "description": "Only this agent of the task (\"workspace/N\"); default: all of them" },
                "continue": { "type": "boolean", "description": "Also tell each switched agent that was stopped at a usage limit or quota to continue where it left off" }, "reason": { "type": "string", "description": "One line: why (shown on the task)" }
            }, "required": ["task", "reason"] } }),
            json!({ "name": "fork_task", "description": "Promote a light task to a forked one: a task orchestrator takes over its agent(s) and history. Use when it grows: the agent failed twice, asks design questions, or the user added scope.", "inputSchema": { "type": "object", "properties": { "task": task, "context": { "type": "string", "description": "What happened so far and what's next" } }, "required": ["task", "context"] } }),
            json!({ "name": "task_say", "description": "Send a message to a forked or remote task's orchestrator (instructions, answers, the user's wishes).", "inputSchema": { "type": "object", "properties": { "task": task, "text": { "type": "string" } }, "required": ["task", "text"] } }),
            json!({ "name": "update_task", "description": "Set a task's stage and/or one-line summary on its card.", "inputSchema": { "type": "object", "properties": { "task": task, "stage": stage, "summary": { "type": "string" } }, "required": ["task"] } }),
            json!({ "name": "close_task", "description": "Close a task's card: merged when its work landed, cancelled when dropped. Its orchestrator (if any) stops; its agent panes stay.", "inputSchema": { "type": "object", "properties": { "task": task, "stage": { "type": "string", "enum": ["merged", "cancelled"] } }, "required": ["task"] } }),
        ]);
    } else {
        tools.push(json!({ "name": "update_task", "description": "Set your task's stage and/or one-line summary on its card on Home.", "inputSchema": { "type": "object", "properties": { "stage": stage, "summary": { "type": "string" } } } }));
        tools.push(json!({ "name": "set_task_model", "description": "Switch your task's agents to another model mid-run (any provider's, for WinferCode agents): from their next turn, WinferCode hands their conversation over. New agents: pass model to spawn_agent.", "inputSchema": { "type": "object", "properties": {
            "model": model, "effort": effort,
            "pane": { "type": "string", "description": "Only this agent (its number in list_panes); default: all of the task's" },
            "continue": { "type": "boolean", "description": "Also tell each switched agent that was stopped at a usage limit or quota to continue where it left off" }, "reason": { "type": "string", "description": "One line: why (shown on the task)" }
        }, "required": ["reason"] } }));
    }
    tools.push(json!({ "name": "failover_agent", "description": "Move an agent stopped at a usage limit to another signed-in account of the same provider that has usage left, now: cancels its wait for the reset and tells it to continue. For a task: its orchestrator and its agents that are stopped at a limit. Answers with the account it moved to, or why it couldn't. Claude Code, Codex and Antigravity only (also as WinferCode's model).", "inputSchema": { "type": "object", "properties": { "target": { "type": "string", "description": if conductor { "A pane (\"workspace/N\") or a task (\"task 3\")" } else { "A pane (its number in list_panes) or your task (\"task 3\")" } } }, "required": ["target"] } }));
    tools
}

/// Pane ids in the order agents number them: tiled, then headless, then archived.
pub(super) fn numbered(ws: &Workspace) -> Vec<String> {
    ws.ordered_pane_ids()
}

/// Lowercase words (3+ letters/digits) of a text, minus filler words, sorted and unique.
fn topic_words(text: &str) -> Vec<String> {
    const FILLER: &[&str] = &["the", "and", "for", "with", "that", "this", "from", "into", "add", "make", "task", "fix", "new", "use", "der", "die", "das", "und", "mit", "für"];
    let mut words: Vec<String> = text.to_lowercase().split(|c: char| !c.is_alphanumeric()).filter(|w| w.chars().count() >= 3 && !FILLER.contains(w)).map(str::to_string).collect();
    words.sort();
    words.dedup();
    words
}

/// Whether two task descriptions are about the same thing: two shared words, or one that is
/// half of the shorter one's words.
pub(super) fn topics_overlap(a: &str, b: &str) -> bool {
    let (a, b) = (topic_words(a), topic_words(b));
    let shared = a.iter().filter(|w| b.contains(w)).count();
    let shortest = a.len().min(b.len());
    shared >= 2 || (shared >= 1 && shared * 2 >= shortest)
}

/// start_task's hint when an open task in the same workspace already covers the goal:
/// (task title, its idle agents). None when there is nothing to reuse.
pub(super) fn reuse_hint(matches: &[(String, Vec<String>)]) -> Option<String> {
    if matches.is_empty() {
        return None;
    }
    let list: Vec<String> = matches
        .iter()
        .map(|(title, idle)| if idle.is_empty() { format!("{title} (no idle agent)") } else { format!("{title} (idle: {})", idle.join(", ")) })
        .collect();
    Some(format!(
        "Not started: an open task in this workspace looks related: {}. Continue it with task_say (a fork or remote task's orchestrator) or send_to_pane to its idle agent. If this is really separate work, call start_task again with new: true.",
        list.join("; ")
    ))
}

/// list_tasks' reuse flag for a task's agents' statuses.
pub(super) fn reuse_note(statuses: &[&str]) -> Option<&'static str> {
    if statuses.is_empty() {
        None
    } else if statuses.iter().all(|s| matches!(*s, "idle" | "done")) {
        Some("idle: can take follow-ups")
    } else if statuses.iter().any(|s| matches!(*s, "idle" | "done")) {
        Some("some agents idle: can take follow-ups")
    } else {
        None
    }
}

/// "api/2": a pane's global address on this machine.
pub(super) fn address(ws: &Workspace, pane_id: &str) -> String {
    let n = numbered(ws).iter().position(|p| p == pane_id).map_or(0, |n| n + 1);
    format!("{}/{n}", ws.name)
}

/// Settings → Home.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct HomeSettings {
    pub conductor_model: Option<String>,
    pub task_model: Option<String>,
    /// The agent tasks start (provider id); None: the orchestrators pick.
    pub task_agent: Option<String>,
    pub brief: bool,
}

pub(super) fn home_settings(s: &AppState) -> HomeSettings {
    let home = s.rest.get("home");
    let text = |v: Option<&Value>| v.and_then(Value::as_str).map(str::trim).filter(|m| !m.is_empty() && *m != "default").map(str::to_string);
    HomeSettings {
        // Before Home, voice's orchestrator had its own model setting.
        conductor_model: text(home.map(|h| &h["conductorModel"])).or_else(|| text(s.rest.get("voice").map(|v| &v["orchestratorModel"]))),
        task_model: text(home.map(|h| &h["taskModel"])),
        // Default: WinferCode (when it's installed); "auto": the orchestrators pick.
        task_agent: match text(home.map(|h| &h["taskAgent"])) {
            Some(a) if a == "auto" => None,
            Some(a) => Some(a),
            None => s.providers.iter().any(|p| p.id == "winfer" && p.installed).then(|| "winfer".to_string()),
        },
        // Opt-in: Home does nothing on its own unless the user wants it to.
        brief: home.and_then(|h| h["brief"].as_bool()).unwrap_or(false),
    }
}

/// Headless panes that are not listed by any task still on Home (open or settled) and are not
/// under a live remote task orchestrator pane in their workspace: must be popped back out so they
/// never become unreachable when a task card is dropped or detached.
pub(super) fn orphan_headless_panes(workspaces: &[Workspace], tasks: &[HomeTask]) -> Vec<String> {
    let mut out = Vec::new();
    for ws in workspaces {
        let has_remote_task_orch = ws.panes.iter().any(|o| {
            !o.archived
                && !o.headless
                && o.provider != "shell"
                && (o.custom_title.as_deref().is_some_and(crate::model::is_task_title)
                    || o.orchestrator_title.as_deref().is_some_and(crate::model::is_task_title))
        });
        for p in &ws.panes {
            if !p.headless || p.archived || p.remote.is_some() {
                continue;
            }
            if super::home_nav::owning_task(tasks, &p.id, None).is_some() {
                continue;
            }
            if has_remote_task_orch {
                continue;
            }
            out.push(p.id.clone());
        }
    }
    out
}

impl Root {
    /// Pops out any headless pane whose owning task is gone or closed so it never becomes unreachable.
    pub(super) fn reconcile_orphan_headless(&mut self, cx: &mut Context<Self>) {
        if !self.home.loaded {
            return;
        }
        let orphans = orphan_headless_panes(&self.state.read(cx).workspaces, &self.home.tasks);
        if orphans.is_empty() {
            return;
        }
        self.update_state(cx, |s| {
            for id in &orphans {
                s.pop_out(id);
            }
        });
    }
    // ---- tasks: load, save ----

    /// Reads the tasks from the saved state, once it's loaded.
    pub(super) fn load_home(&mut self, cx: &mut Context<Self>) {
        if self.home.loaded || !self.state.read(cx).hydrated {
            return;
        }
        self.home.loaded = true;
        let s = self.state.read(cx);
        self.home.tasks = s.rest.get("home").and_then(|h| serde_json::from_value(h["tasks"].clone()).ok()).unwrap_or_default();
        self.home.models = s.rest.get("home").and_then(|h| serde_json::from_value(h["models"].clone()).ok()).unwrap_or_default();
        self.home.changes = s.rest.get("home").and_then(|h| serde_json::from_value(h["changes"].clone()).ok()).unwrap_or_default();
        self.home.direct = s.rest.get("home").and_then(|h| serde_json::from_value(h["direct"].clone()).ok()).unwrap_or_default();
        self.home.closing = s.rest.get("home").and_then(|h| serde_json::from_value(h["closing"].clone()).ok()).unwrap_or_default();
        self.home.waits = s.rest.get("home").and_then(|h| serde_json::from_value(h["waits"].clone()).ok()).unwrap_or_default();
        let mut classified = Vec::new();
        for t in self.home.tasks.iter_mut().filter(|t| t.managed_by_home.is_none()) {
            let briefed: Vec<bool> = t.panes.iter().filter_map(|p| s.pane(p)).map(|p| p.task_goal.is_some() || p.orchestrator_title.is_some()).collect();
            let managed = direct::legacy_managed(t, &briefed);
            t.managed_by_home = Some(managed);
            if !managed {
                classified.extend(t.panes.clone());
            }
        }
        // Panes that closed while winfer was off.
        let live: HashSet<String> = s.workspaces.iter().flat_map(|w| w.panes.iter().map(|p| p.id.clone())).collect();
        for t in &mut self.home.tasks {
            t.panes.retain(|p| live.contains(p));
        }
        // The light tasks' agents: the conductor hears of them again (once it runs).
        if s.view() == View::Home {
            self.home.left_at = None;
        }
        for p in classified {
            self.note_direct_pane(&p);
        }
        self.settle_home_tasks(cx);
        self.reconcile_orphan_headless(cx);
    }

    // ---- tasks: finishing ----

    /// Remembers the tasks' worktrees, marks tasks Merged once all their work is in, and removes
    /// done tasks that have no agent pane and no worktree left.
    pub(super) fn settle_home_tasks(&mut self, cx: &mut Context<Self>) {
        if !self.home.loaded {
            return;
        }
        let s = self.state.read(cx);
        let exists = |w: &str| std::path::Path::new(w).exists();
        let mut changed = false;
        let mut gone = Vec::new();
        // Other machines' threads are theirs to finish.
        for t in self.home.tasks.iter_mut().filter(|t| !t.is_copy()) {
            changed |= note_worktrees(t, s);
            // An agent still waiting for its worktree has work that isn't merged.
            let unborn = t.panes.iter().filter_map(|p| s.pane(p)).any(|p| p.wants_worktree && p.worktree.is_none());
            if t.stage != Stage::Merged && !unborn && all_merged(t, exists) {
                t.stage = Stage::Merged;
                t.updated = now_secs();
                changed = true;
            }
            // Its orchestrator here finishes its turn (and reports) first.
            if self.home.forks.get(&t.id).is_some_and(|o| o.model.read(cx).state.busy) {
                continue;
            }
            let mirror = t.machine.as_ref().filter(|p| crate::connect::get().is_some_and(|c| c.is_up(p))).and_then(|p| self.connect.mirrors.get(p)).filter(|m| m.loaded);
            let starting = self.home.pending_remote.get(&t.id).is_some_and(|at| at.elapsed() <= Duration::from_secs(120));
            // Closed while its machine is offline: nothing here waits for it.
            let closing = t.machine.as_deref().zip(t.remote_pane.as_deref()).is_some_and(|(peer, pane)| super::closing::hides_pane(&self.home.closing, peer, pane));
            if finished(t, |p| s.pane(p).is_some(), exists, !closing && remote_pane_open(t, mirror, starting)) {
                gone.push(t.id.clone());
            }
        }
        for id in &gone {
            self.home.tasks.retain(|t| t.id != *id);
            self.home.remote_watch.remove(id);
            self.home.pending_remote.remove(id);
            self.home.remote_calls.retain(|_, task| task != id);
            self.home.poked.remove(id);
            self.home.failed_forks.remove(id);
            self.stop_fork(id, cx);
        }
        if changed || !gone.is_empty() {
            self.save_home(cx);
            self.reconcile_orphan_headless(cx);
            cx.notify();
        }
    }

    /// A pane's worktree was merged back: its task counts it (and is Merged once all are in).
    pub(super) fn home_worktree_merged(&mut self, pane: &Pane, cx: &mut Context<Self>) {
        let Some((path, base)) = pane.worktree.as_ref().map(|w| (w.path.clone(), w.base.clone())) else { return };
        self.load_home(cx);
        let mut changed = false;
        for t in &mut self.home.tasks {
            if !t.panes.contains(&pane.id) && !t.worktrees.contains(&path) {
                continue;
            }
            for list in [&mut t.worktrees, &mut t.merged] {
                if !list.contains(&path) {
                    list.push(path.clone());
                }
            }
            t.updated = now_secs();
            changed = true;
        }
        if changed {
            self.save_home(cx);
            self.settle_home_tasks(cx);
            cx.notify();
        }
        self.cleanup_after_merge(&path, &base, cx);
    }

    pub(super) fn save_home(&mut self, cx: &mut Context<Self>) {
        // Never overwrite persisted tasks on disk before `load_home` has hydrated `self.home.tasks`.
        if !self.home.loaded {
            return;
        }
        let tasks = serde_json::to_value(&self.home.tasks).unwrap_or_default();
        let direct = serde_json::to_value(&self.home.direct).unwrap_or_default();
        let closing = serde_json::to_value(&self.home.closing).unwrap_or_default();
        let waits = serde_json::to_value(&self.home.waits).unwrap_or_default();
        self.update_state(cx, |s| {
            let entry = s.rest.entry("home".to_string()).or_insert_with(|| json!({}));
            if !entry.is_object() {
                *entry = json!({});
            }
            entry["tasks"] = tasks;
            entry["direct"] = direct;
            entry["closing"] = closing;
            entry["waits"] = waits;
        });
        self.mobile_home_status(cx);
    }

    /// Smart naming named a task: its sidebar row's name turns into it.
    pub(super) fn name_home_task(&mut self, id: &str, name: String, cx: &mut Context<Self>) {
        let Some(t) = self.task_mut(id).filter(|t| t.name.is_empty()) else { return };
        t.name = name.clone();
        super::title_swap::arm(&super::sidebar::task_swap_key(id), &name);
        self.save_home(cx);
        cx.notify();
    }

    pub(super) fn task(&self, id: &str) -> Option<&HomeTask> {
        self.home.tasks.iter().find(|t| t.id == id)
    }

    pub(super) fn task_mut(&mut self, id: &str) -> Option<&mut HomeTask> {
        self.home.tasks.iter_mut().find(|t| t.id == id)
    }

    /// Changes a task's stage and summary; true when something changed.
    pub(super) fn set_task(&mut self, id: &str, stage: Option<Stage>, summary: Option<&str>, cx: &mut Context<Self>) -> bool {
        if stage.is_some_and(Stage::open) {
            reopen(&mut self.home.tasks, id);
        }
        let Some(t) = self.task_mut(id) else { return false };
        let mut changed = false;
        if let Some(stage) = stage.filter(|s| *s != t.stage) {
            t.stage = stage;
            changed = true;
        }
        if let Some(summary) = summary.map(str::trim).filter(|s| *s != t.summary) {
            t.summary = summary.chars().take(240).collect();
            changed = true;
        }
        if changed {
            t.updated = now_secs();
            self.save_home(cx);
            if stage == Some(Stage::Ready) {
                // Before settling: a task with nothing left to merge is removed there.
                self.post_change_card(id, None, cx);
            }
            self.settle_home_tasks(cx);
            cx.notify();
        }
        changed
    }

    /// Adds a "what changed" card for the task's worktrees to the conductor's chat, once git (off
    /// the UI thread) found changes. `anchor`: the event it follows; None: the latest message.
    fn post_change_card(&mut self, task_id: &str, anchor: Option<String>, cx: &mut Context<Self>) {
        let anchor = anchor.or_else(|| {
            let items = &self.home.conductor.as_ref()?.model.read(cx).state.items;
            items.iter().rev().find_map(|i| match i {
                Item::User { text, .. } => Some(text.clone()),
                _ => None,
            })
        });
        let (Some(anchor), Some(t)) = (anchor, self.task(task_id).filter(|t| t.managed())) else { return };
        let s = self.state.read(cx);
        let live: Vec<_> = t.panes.iter().filter_map(|p| s.pane(p)).filter(|p| p.remote.is_none()).filter_map(|p| p.worktree.as_ref()).collect();
        let mut worktrees: Vec<(String, Option<String>)> = Vec::new();
        for path in live.iter().map(|w| &w.path).chain(&t.worktrees) {
            if !worktrees.iter().any(|(p, _)| p == path) {
                let base = s.workspaces.iter().flat_map(|w| &w.panes).filter_map(|p| p.worktree.as_ref()).find(|w| w.path == *path).map(|w| w.base.clone());
                worktrees.push((path.clone(), base));
            }
        }
        if worktrees.is_empty() {
            return;
        }
        let title = if t.name.is_empty() {
            let g = super::home_nav::one_line(&t.goal);
            if g.is_empty() { t.title() } else { g }
        } else {
            t.name.clone()
        };
        let ms = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis());
        let mut card = ChangeCard { id: format!("{}-{ms}", t.id), anchor, task_id: t.id.clone(), task: t.number, title: title.chars().take(120).collect(), ..Default::default() };
        let dir = crate::backend::app().path().app_data_dir().ok().map(|d| d.join("change-diffs"));
        cx.spawn(async move |this, cx| {
            let found = cx.background_executor().spawn(async move {
                let (summary, patch) = change_summary::summarize(&worktrees)?;
                card.summary = summary;
                card.patch = dir.and_then(|dir| {
                    let file = dir.join(format!("task-{}-{ms}.diff", card.task));
                    std::fs::create_dir_all(&dir).and_then(|()| std::fs::write(&file, patch)).ok()?;
                    Some(file.to_string_lossy().into_owned())
                });
                Some(card)
            });
            if let Some(card) = found.await {
                let _ = this.update(cx, |this, cx| this.add_change_card(card, cx));
            }
        })
        .detach();
    }

    /// The same changes reported again (finished, then ready) move the card down instead; a task
    /// reporting again right after its own card (no other card, no typed message between) updates it.
    fn add_change_card(&mut self, card: ChangeCard, cx: &mut Context<Self>) {
        let items: Vec<Item> = self.home.conductor.as_ref().map(|o| o.model.read(cx).state.items.clone()).unwrap_or_default();
        let mut dropped = merge_change_card(&mut self.home.changes, card, &|old| typed_after_anchor(&items, &old.anchor));
        let over = self.home.changes.len().saturating_sub(MAX_CHANGE_CARDS);
        dropped.extend(self.home.changes.drain(..over));
        for patch in dropped.into_iter().filter_map(|c| c.patch) {
            let _ = std::fs::remove_file(patch);
        }
        let changes = serde_json::to_value(&self.home.changes).unwrap_or_default();
        self.update_state(cx, |s| {
            let entry = s.rest.entry("home".to_string()).or_insert_with(|| json!({}));
            if entry.is_object() {
                entry["changes"] = changes;
            }
        });
        if let Some(view) = self.home.views.get(CONDUCTOR) {
            view.update(cx, |v, cx| v.set_changes(&self.home.changes, cx));
        }
        cx.notify();
    }

    // ---- orchestrator sessions ----

    fn orch(&self, pane_id: &str) -> Option<&Orch> {
        match home_pane(pane_id)? {
            HomePane::Conductor => self.home.conductor.as_ref(),
            HomePane::Task(t) => self.home.forks.get(t),
        }
    }

    /// Agent panes Home's orchestrators follow (they tell the user themselves, through the task).
    pub(super) fn orchestrated_panes(&self) -> HashSet<String> {
        let orchs = self.home.conductor.iter().chain(self.home.forks.values());
        orchs.flat_map(|o| o.owned.keys().cloned()).chain(direct::reported_panes(&self.home.tasks)).collect()
    }

    fn orch_mut(&mut self, pane_id: &str) -> Option<&mut Orch> {
        match home_pane(pane_id)? {
            HomePane::Conductor => self.home.conductor.as_mut(),
            HomePane::Task(t) => self.home.forks.get_mut(t),
        }
    }

    /// The chat model of a Home orchestrator that runs, for the Home view.
    pub(super) fn home_model(&self, pane_id: &str) -> Option<Entity<CodeModel>> {
        self.orch(pane_id).map(|o| o.model.clone())
    }

    /// Whether `pane_id` is Home's "Local only" conductor: it never runs on a cloud model.
    pub(super) fn orch_is_local(&self, pane_id: &str) -> bool {
        self.orch(pane_id).is_some_and(|o| o.local)
    }

    /// Starts a hidden winfer code session for an orchestrator.
    #[allow(clippy::too_many_arguments)]
    fn start_orch(&mut self, pane_id: &str, cwd: String, workspace_id: String, model: Option<String>, role: &str, resume: Option<String>, cx: &mut Context<Self>) -> Result<Entity<CodeModel>, String> {
        let excerpt = (pane_id == CONDUCTOR).then(|| self.memory_excerpt(cx));
        let local = crate::local_tier::on();
        let (pane, settings) = {
            let s = self.state.read(cx);
            if !s.providers.iter().any(|p| p.id == "winfer" && p.installed) {
                return Err("winfer code isn't available, so Home's orchestrator can't start.".into());
            }
            let title = if pane_id == CONDUCTOR { "Home".to_string() } else { "Task".to_string() };
            let pane = Pane { id: pane_id.to_string(), provider: "winfer".into(), title, cwd, workspace_id, model, resume: resume.is_some(), session_id: resume, ..Default::default() };
            let mut settings = terminal::SpawnSettings::of(s, &pane);
            // Autonomous: merges, discards and closing still need the user's yes (see `orchestrator_action`).
            settings.auto_approve = true;
            let guide = routing_guide();
            let memory = excerpt.as_deref().map(super::memory_ui::system_part).unwrap_or_default();
            let note = if local { crate::local_tier::CONDUCTOR_NOTE } else { "" };
            settings.system_prompt = [role.trim(), note, guide.trim(), settings.system_prompt.trim(), memory.as_str()].into_iter().filter(|p| !p.is_empty()).collect::<Vec<_>>().join("\n\n");
            (pane, settings)
        };
        let session = SESSIONS.get_or_create(&pane.id, &self.events);
        session.resize(200, 50);
        self.keep_settled_down(pane_id, &session, cx);
        let (events, app) = (self.events.clone(), self.state.clone());
        let model = cx.new(|cx| CodeModel::new(pane, settings, session, events, app, cx));
        if let Some(excerpt) = excerpt {
            self.memory_given(model.entity_id(), excerpt);
        }
        let (changed, turn) = (pane_id.to_string(), pane_id.to_string());
        let subscriptions = vec![
            cx.observe(&model, move |this, _, cx| this.on_orch_changed(&changed, cx)),
            cx.subscribe(&model, move |this, chat, event: &CodeEvent, cx| match event {
                CodeEvent::InstallOs(machine) => this.install_os_from_chat(machine.clone(), &chat, cx),
                CodeEvent::TurnDone => this.on_orch_turn(&turn, cx),
                CodeEvent::Switched { from, to } => this.on_code_switched(&turn, from, to, cx),
                CodeEvent::Sent => this.bring_back_on_message(&turn, cx),
            }),
        ];
        let orch = Orch { model: model.clone(), queue: Vec::new(), owned: HashMap::new(), handled: HashSet::new(), step: None, busy: false, session: None, local, told: None, _subscriptions: subscriptions };
        match home_pane(pane_id) {
            Some(HomePane::Task(t)) => {
                self.home.failed_forks.remove(t);
                self.home.forks.insert(t.to_string(), orch);
            }
            _ => self.home.conductor = Some(orch),
        }
        Ok(model)
    }

    /// Whether Home has a conversation to resume.
    pub(super) fn has_saved_conductor(&self, cx: &App) -> bool {
        saved_session(&self.state.read(cx).rest, crate::local_tier::on()).is_some()
    }

    /// The conductor, started on first use (resuming its last conversation).
    pub(super) fn conductor(&mut self, cx: &mut Context<Self>) -> Result<Entity<CodeModel>, String> {
        if let Some(o) = &self.home.conductor {
            return Ok(o.model.clone());
        }
        self.load_home(cx);
        let s = self.state.read(cx);
        // The tools and paired machines the lock knows about, also right after a launch.
        self.apply_voice_engine(cx);
        let local = crate::local_tier::on();
        // Local: only ever a model on the user's own server, else it doesn't start.
        let chosen = if local { Some(crate::local_tier::conductor_model_now(&self.voice_setting("localModel", cx))?) } else { home_settings(s).conductor_model };
        let s = self.state.read(cx);
        let resume = saved_session(&s.rest, local);
        let cwd = home_dir();
        let model = self.start_orch(CONDUCTOR, cwd, String::new(), chosen, CONDUCTOR_ROLE, resume, cx)?;
        self.sync_home_mentions(cx);
        // Its light tasks' agents: it hears of them again.
        for p in direct::conductor_panes(&self.home.tasks) {
            self.home_owns(CONDUCTOR, &p, cx);
        }
        Ok(model)
    }

    /// A forked task's orchestrator here, started (or resumed) on first use.
    fn fork(&mut self, task_id: &str, cx: &mut Context<Self>) -> Result<Entity<CodeModel>, String> {
        if let Some(o) = self.home.forks.get(task_id) {
            return Ok(o.model.clone());
        }
        if crate::local_tier::on() {
            return Err("Task orchestrators run on cloud models, so they're paused while “Local only” is on.".into());
        }
        let task = self.task(task_id).cloned().ok_or("That task is gone.")?;
        let s = self.state.read(cx);
        let ws = task.workspace_id.as_ref().and_then(|w| s.workspaces.iter().find(|x| x.id == *w)).ok_or_else(|| format!("Workspace {} isn't open anymore.", task.workspace))?;
        let (cwd, ws_id) = (ws.root_dir.clone(), ws.id.clone());
        let model = home_settings(s).task_model;
        let model = self.start_orch(&task_pane(task_id), cwd, ws_id, model, TASK_ROLE, task.session.clone(), cx)?;
        for p in &task.panes {
            self.home_owns(&task_pane(task_id), p, cx);
        }
        Ok(model)
    }

    pub(super) fn home_loaded(&self) -> bool {
        self.home.loaded
    }

    /// Tasks whose orchestrator is open here.
    pub(super) fn open_forks(&self) -> Vec<String> {
        self.home.forks.keys().cloned().collect()
    }

    /// Whether events wait for the task's orchestrator.
    pub(super) fn fork_queued(&self, task_id: &str) -> bool {
        self.home.forks.get(task_id).is_some_and(|o| o.busy || !o.queue.is_empty())
    }

    /// The session a task's orchestrator continues.
    pub(super) fn fork_session(&self, task_id: &str) -> Option<String> {
        self.home.forks.get(task_id).and_then(|o| o.session.clone()).or_else(|| self.task(task_id)?.session.clone()).filter(|s| !s.is_empty())
    }

    /// Starts (or resumes) a forked task's orchestrator, e.g. when the user opens its thread.
    pub(super) fn open_fork(&mut self, task_id: &str, cx: &mut Context<Self>) -> Result<(), String> {
        self.fork(task_id, cx).map(|_| ())
    }

    /// Ends the conductor; the next request starts a new conversation.
    pub(super) fn stop_conductor(&mut self, cx: &mut Context<Self>) {
        let local = self.home.conductor.as_ref().map_or_else(crate::local_tier::on, |o| o.local);
        self.close_conductor(cx);
        self.update_state(cx, |s| {
            if saved_session(&s.rest, local).is_some() {
                set_session(&mut s.rest, local, None);
            }
        });
    }

    /// The tier changes: the conductor and the task orchestrators stop, their chats stay saved.
    pub(super) fn park_orchestrators(&mut self, cx: &mut Context<Self>) {
        self.close_conductor(cx);
        let forks: Vec<String> = self.home.forks.keys().cloned().collect();
        for task in forks {
            self.stop_fork(&task, cx);
        }
        self.thread_ui.lazy_fork_errors.clear();
    }

    fn close_conductor(&mut self, cx: &mut Context<Self>) {
        self.listen_forget();
        self.teams_home_forget(cx);
        if self.home.conductor.take().is_some() {
            terminal::close(CONDUCTOR);
            SESSIONS.remove(CONDUCTOR);
        }
        self.home.views.remove(CONDUCTOR);
        self.home.follows = Default::default();
        cx.notify();
    }

    pub(super) fn stop_fork(&mut self, task_id: &str, cx: &mut Context<Self>) {
        let pane = task_pane(task_id);
        if self.home.forks.remove(task_id).is_some() {
            terminal::close(&pane);
            SESSIONS.remove(&pane);
        }
        self.home.views.remove(&pane);
        if self.home.thread.as_deref() == Some(task_id) {
            self.home.thread = None;
        }
        self.mobile_home_status(cx);
        cx.notify();
    }

    /// Hands a request the user made by voice to the conductor. `authority`: what its turn may
    /// do (one overheard in continuous listening only answers and reads).
    pub(super) fn orchestrate(&mut self, request: &str, fresh: bool, authority: Authority, cx: &mut Context<Self>) -> Result<String, String> {
        if fresh {
            self.stop_conductor(cx);
        }
        let request = request.trim();
        if request.is_empty() {
            return if fresh { Ok("Home's orchestrator starts fresh with the next request.".into()) } else { Err("What should the orchestrator do?".into()) };
        }
        let model = self.conductor(cx)?;
        self.memory_context(cx);
        let busy = {
            let st = &model.read(cx).state;
            st.busy || crate::voice::stream::voice_waiting(&st.items)
        };
        match authority {
            // Asked in the user's own right: a narrowed turn it joins may act again.
            Authority::Full => self.listen_unrestrict(cx),
            Authority::AnswerOnly if busy => return Err("Home is busy.".into()),
            Authority::AnswerOnly => {
                self.listen_restrict(&model, cx);
                model.update(cx, |m, _| {
                    m.context_note = Some(match m.context_note.take() {
                        Some(note) => format!("{note}\n\n{}", crate::listen::gate::NOTE),
                        None => crate::listen::gate::NOTE.to_string(),
                    });
                });
            }
        }
        self.home.voice_turn = true;
        model.update(cx, |m, cx| m.submit(&format!("{VOICE_PREFIX} {request}"), None, cx));
        if authority == Authority::AnswerOnly {
            self.listen_restricted_sent(cx);
        }
        cx.notify();
        Ok(if busy {
            "Passed on to Home's orchestrator while it works; it answers in an [winfer] Orchestrator message.".into()
        } else {
            "Handed to Home's orchestrator; it answers in an [winfer] Orchestrator message.".into()
        })
    }

    pub(super) fn has_orchestrator(&self, _cx: &App) -> bool {
        self.home.conductor.is_some()
    }

    /// What the conductor is doing, while it works.
    pub(super) fn orchestrator_step(&self, cx: &App) -> Option<String> {
        let o = self.home.conductor.as_ref()?;
        o.model.read(cx).state.busy.then(|| o.step.clone().unwrap_or_else(|| "thinking".into()))
    }

    /// When Home's running turn started (ms since the epoch).
    pub(super) fn orchestrator_since(&self, cx: &App) -> Option<u64> {
        self.home.conductor.as_ref()?.model.read(cx).state.turn_started
    }

    /// The step a forked task's orchestrator is on, while it works.
    pub(super) fn fork_step(&self, task_id: &str, cx: &App) -> Option<String> {
        let o = self.home.forks.get(task_id)?;
        if o.model.read(cx).state.approvals.iter().any(|a| !a.questions.is_empty()) {
            return Some("waiting for your answer".into());
        }
        o.model.read(cx).state.busy.then(|| o.step.clone().unwrap_or_else(|| "thinking".into()))
    }

    /// Whether the user sees `pane_id`'s chat right now (in Home or in an Overview thread tile).
    pub(super) fn home_thread_on_screen(&self, pane_id: &str, cx: &App) -> bool {
        if self.main_window_hidden() || !status::window_focused() {
            return false;
        }
        match self.state.read(cx).view() {
            View::Home => self.home_thread_pane() == pane_id,
            View::Overview => match home_pane(pane_id) {
                Some(HomePane::Task(tid)) => {
                    self.task(tid).is_some_and(|t| t.stage.open()) && !self.thread_ui.tile_drill.contains_key(tid)
                }
                _ => false,
            },
            _ => false,
        }
    }

    /// The Home session on screen: the conductor or a fork's orchestrator (a task's agent pane
    /// isn't one: its id matches no Home session).
    pub(super) fn home_thread_pane(&self) -> String {
        match self.home.thread.as_deref() {
            None => CONDUCTOR.to_string(),
            Some(t) if self.home.agent.contains_key(t) => format!("{}-agent", task_pane(t)),
            Some(t) => task_pane(t),
        }
    }

    /// Answers what the session asks when nobody can, and follows its step.
    fn on_orch_changed(&mut self, pane_id: &str, cx: &mut Context<Self>) {
        if pane_id == CONDUCTOR {
            // Jarvis speaks a voice turn's reply while it's written.
            self.voice_reply_changed(cx);
            self.cards_from_chat(cx);
            self.listen_tidy(cx);
        }
        let failed = self.home.conductor.as_ref().filter(|o| pane_id == CONDUCTOR && o.local).and_then(|o| {
            let st = &o.model.read(cx).state;
            let error = st.exited.clone().or_else(|| match st.items.last() {
                Some(Item::Notice { text, error: true, .. }) => Some(text.clone()),
                _ => None,
            })?;
            (o.told.as_ref() != Some(&error)).then_some(error)
        });
        if let Some(error) = failed {
            if let Some(o) = self.home.conductor.as_mut() {
                o.told = Some(error.clone());
            }
            self.local_conductor_failed(&error, cx);
        }
        // Orchestrators' questions wait for the user (on Home and their phone), unless the
        // conductor works for voice.
        let user_answers = pane_id != CONDUCTOR || !self.home.voice_turn;
        let on_screen = self.home_thread_on_screen(pane_id, cx);
        // A turn that only answers: what it asks to run is decided here.
        let denied: HashSet<String> = self.home_model(pane_id).map(|m| m.read(cx).state.approvals.iter().filter(|a| a.questions.is_empty() && (self.listen_decides(pane_id, &a.tool) == Some(false) || self.teams_home_decides(pane_id, a) == Some(false))).map(|a| a.id.clone()).collect()).unwrap_or_default();
        let Some(o) = self.orch_mut(pane_id) else { return };
        let (asks, step, session) = {
            let st = &o.model.read(cx).state;
            let asks: Vec<(String, usize)> = st.approvals.iter().filter(|a| !o.handled.contains(&a.id)).map(|a| (a.id.clone(), a.questions.len())).collect();
            let said = st.items.iter().any(|i| matches!(i, Item::User { .. }));
            (asks, if st.busy { current_step(&st.items) } else { None }, st.session.clone().map(|s| (s, said)))
        };
        let mut asked = false;
        for (id, questions) in asks {
            if questions > 0 && user_answers {
                asked = true;
                o.handled.insert(id);
                continue;
            }
            o.handled.insert(id.clone());
            let decision = if denied.contains(&id) { Decision::Deny } else { Decision::Allow };
            let cmd = if questions == 0 { Cmd::Approve { id, decision } } else { Cmd::Answer { id, answers: vec![NO_PICKER.to_string(); questions] } };
            o.model.update(cx, |m, cx| m.send(cmd, cx));
        }
        let step_changed = o.step != step;
        if step_changed {
            o.step = step;
        }
        // A turn starting or ending shows on its task's row, with or without a step.
        let busy = o.model.read(cx).state.busy;
        if std::mem::replace(&mut o.busy, busy) != busy {
            cx.notify();
        }
        if asked && !on_screen {
            let text = if pane_id == CONDUCTOR { "Home's orchestrator has a question for you." } else { "I have a question for you." };
            self.orchestrator_says(pane_id, text, cx);
        }
        if let Some((session, said)) = session {
            self.remember_session(pane_id, session, said, cx);
        }
        if pane_id == CONDUCTOR {
            if step_changed {
                self.home.touched_ms = now_secs() * 1000;
            }
            self.mobile_home_changed(cx);
        } else {
            self.mobile_orch_changed(pane_id, cx);
        }
        if step_changed {
            cx.notify();
        }
    }

    /// Keeps an orchestrator's session id, to resume it after a restart.
    fn remember_session(&mut self, pane_id: &str, session: String, said: bool, cx: &mut Context<Self>) {
        let Some(o) = self.orch_mut(pane_id) else { return };
        let (local, seen) = (o.local, o.session.replace(session.clone()));
        let Some(keep) = session_to_keep(seen.as_deref(), &session, said) else { return };
        match home_pane(pane_id) {
            Some(HomePane::Conductor) => {
                if saved_session(&self.state.read(cx).rest, local) != keep {
                    self.update_state(cx, |s| set_session(&mut s.rest, local, keep.as_deref()));
                }
            }
            Some(HomePane::Task(t)) => {
                let t = t.to_string();
                if let Some(task) = self.task_mut(&t).filter(|x| x.session != keep) {
                    task.session = keep;
                    self.save_home(cx);
                }
            }
            None => {}
        }
    }

    /// An orchestrator ended a turn: pass its answer on, then hand it what happened meanwhile.
    fn on_orch_turn(&mut self, pane_id: &str, cx: &mut Context<Self>) {
        if pane_id == CONDUCTOR {
            self.teams_home_turn_ended(cx);
        }
        self.orch_turn_ended(pane_id, cx);
        if pane_id == CONDUCTOR {
            self.teams_home_next(cx);
        }
    }

    fn orch_turn_ended(&mut self, pane_id: &str, cx: &mut Context<Self>) {
        // Taken back ("not you"): nothing of it is said or shown.
        if pane_id == CONDUCTOR && self.listen_turn_ended(cx) {
            if let Some(o) = self.orch_mut(pane_id) {
                o.step = None;
            }
            self.deliver_home_events(pane_id, cx);
            return cx.notify();
        }
        let Some(o) = self.orch_mut(pane_id) else { return };
        o.step = None;
        let answer = answer_of(&o.model.read(cx).state.items);
        match home_pane(pane_id) {
            Some(HomePane::Conductor) => {
                // The turn answered the latest message with something after it (one sent while
                // Home worked waits for the next turn).
                let (origin, answer) = self.home.conductor.as_ref().map_or((None, answer), |o| ended_answer(&o.model.read(cx).state.items));
                // A voice request's answer was spoken as it was written; an event's is spoken as
                // Home said it (no second rewrite); a typed message's is only shown.
                let origin = self.voice_turn_ended(answer.as_deref(), cx).or(origin);
                if origin != Some(Origin::Voice)
                    && let Some(text) = answer
                {
                    // What Home says on its own goes by what it's about: heard, shown or only
                    // kept in the history.
                    if !speaks_reply(origin) || self.proactive_reply(&text, cx) > Level::Still {
                        self.orchestrator_says(CONDUCTOR, &text, cx);
                    }
                }
            }
            Some(HomePane::Task(t)) => {
                let t = t.to_string();
                // A limit message isn't a report: `report_stops` tells Home, unless it moves on.
                if let Some(text) = answer.filter(|a| !limit_reply(a)) {
                    self.task_reports(&t, &text, cx);
                }
            }
            None => {}
        }
        self.deliver_home_events(pane_id, cx);
        cx.notify();
    }

    /// A task's orchestrator reported: the conductor hears it (and the card shows it).
    fn task_reports(&mut self, task_id: &str, text: &str, cx: &mut Context<Self>) {
        let Some(task) = self.task(task_id).cloned() else { return };
        // A remote orchestrator has no update_task: it starts its report with the stage.
        let stage = text.trim().strip_prefix("Stage:").and_then(|r| Stage::parse(r.split(['.', '\n', ',']).next().unwrap_or_default()));
        let first: String = text.lines().map(str::trim).find(|l| !l.is_empty() && !l.starts_with("Stage:")).unwrap_or_default().chars().take(200).collect();
        self.set_task(task_id, stage, (!first.is_empty()).then_some(first.as_str()), cx);
        // The user's own thread: they hear of it, Home doesn't.
        if !task.managed() {
            self.spoken_task_report(&task, text, cx);
            return;
        }
        let note = HomeEvent::report(&task.title(), &task.workspace, &text.chars().take(MAX_SPOKEN).collect::<String>()).raw;
        // Home's conductor answers it (and that is spoken); the rewrite only when it can't.
        let home_answers = self.home.conductor.is_some() || self.conductor(cx).is_ok();
        if crate::voice::ears::narration(home_answers, false, true) == crate::voice::ears::Narration::Rewrite {
            self.spoken_task_report(&task, text, cx);
            return;
        }
        self.queue_for(CONDUCTOR, note, cx);
    }

    /// Puts an event in an orchestrator's queue (starting the conductor if needed) and delivers it
    /// once it's free.
    pub(super) fn queue_for(&mut self, pane_id: &str, text: String, cx: &mut Context<Self>) {
        if pane_id == CONDUCTOR && self.home.conductor.is_none() && self.conductor(cx).is_err() {
            // Nobody answers it: said as an update (reminders), the one time.
            self.spoken_home_event(&text, cx);
            return;
        }
        if let Some(o) = self.orch_mut(pane_id) {
            o.queue.push(text);
        }
        self.deliver_home_events(pane_id, cx);
    }

    /// Tells the user what the conductor said: spoken while it works for live voice; else in its
    /// chat on Home, plus a toast (and a notification when winfer isn't in front) when the user
    /// isn't looking at it.
    pub(super) fn orchestrator_says(&mut self, pane_id: &str, text: &str, cx: &mut Context<Self>) {
        let text = text.trim();
        if text.is_empty() {
            return;
        }
        #[cfg(debug_assertions)]
        if std::env::var_os("WINFER_NATIVE_ORCHESTRATE").is_some() {
            eprintln!("[orchestrator] {text}");
        }
        let task = match home_pane(pane_id) {
            Some(HomePane::Task(t)) => self.task(t).map(|t| (t.title(), t.workspace.clone(), t.machine.clone())),
            _ => None,
        };
        let who = task.as_ref().map_or_else(|| "Home".to_string(), |(title, ws, _)| format!("{title} · {ws}"));
        if self.main_window_hidden() {
            self.desktop_notice(&format!("{who}: {text}"), cx);
        }
        // A voice conversation hears it; no toast on top.
        if self.voice_on() && pane_id == CONDUCTOR {
            return;
        }
        if self.home_thread_on_screen(pane_id, cx) {
            return;
        }
        let short: String = text.chars().take(MAX_TOAST).collect();
        let mut toast = super::commands::Toast::new(super::commands::ToastKind::Agent, task.as_ref().map_or_else(|| "Home".to_string(), |(title, _, _)| title.to_string())).detail(short.clone());
        let thread = match home_pane(pane_id) {
            Some(HomePane::Task(t)) => Some(t.to_string()),
            _ => None,
        };
        toast = toast.opens(super::commands::Command::OpenThread(thread));
        if let Some((_, ws, machine)) = &task {
            toast = toast.chip(super::commands::ToastChip::Workspace(ws.clone().into()));
            if let Some(m) = machine {
                toast = toast.chip(super::commands::ToastChip::Machine(m.clone().into()));
            }
        }
        self.push_toast(toast, cx);
        if !status::window_focused() {
            let notification = json!({ "paneId": pane_id, "title": who, "body": short, "kind": "info" });
            backend::background(move || {
                if let Ok(n) = serde_json::from_value(notification) {
                    let _ = winfer_backend::notify::notify_action(backend::app().clone(), n);
                }
            });
        }
    }

    /// Writes the waiting events into an orchestrator once it's free.
    fn deliver_home_events(&mut self, pane_id: &str, cx: &mut Context<Self>) {
        let Some(o) = self.orch_mut(pane_id) else { return };
        if o.queue.is_empty() || o.model.read(cx).state.busy {
            return;
        }
        let text = std::mem::take(&mut o.queue).join("\n");
        let model = o.model.clone();
        model.update(cx, |m, cx| m.submit(&text, None, cx));
    }

    /// An orchestrator follows `pane_id`: it hears when that agent finishes or needs something.
    pub(super) fn home_owns(&mut self, orch_pane: &str, pane_id: &str, cx: &App) {
        let (status, hidden) = self.state.read(cx).pane(pane_id).map_or((AgentStatus::Idle, false), |p| (p.status, p.local_only));
        // Its answers would go into a cloud orchestrator's chat.
        if hidden && !self.orch(orch_pane).is_some_and(|o| o.local) {
            return;
        }
        if orch_pane == CONDUCTOR && self.is_users_pane(pane_id) {
            return;
        }
        if let Some(o) = self.orch_mut(orch_pane) {
            o.owned.entry(pane_id.to_string()).or_insert_with(|| Watch::new(status));
        }
    }

    /// A note for a Home orchestrator (a background task of its own exited); false when
    /// `pane_id` isn't one.
    pub(super) fn orchestrator_note(&mut self, pane_id: &str, text: String, cx: &mut Context<Self>) -> bool {
        if home_pane(pane_id).is_none() {
            return false;
        }
        if let Some(o) = self.orch_mut(pane_id) {
            o.queue.push(text);
        }
        self.deliver_home_events(pane_id, cx);
        true
    }

    /// Wakes an orchestrator whose wait is over, starting it first if it isn't running.
    pub(super) fn wake_orchestrator(&mut self, pane_id: &str, text: String, cx: &mut Context<Self>) {
        self.load_home(cx);
        let started = match home_pane(pane_id) {
            Some(HomePane::Conductor) => self.conductor(cx).is_ok(),
            Some(HomePane::Task(t)) => {
                self.task(t).is_some_and(|x| x.stage.open()) && self.open_fork(t, cx).is_ok()
            }
            None => false,
        };
        if started {
            self.orchestrator_note(pane_id, text, cx);
        }
    }

    /// A Home orchestrator's process exited; false when `pane_id` isn't one.
    pub(super) fn orchestrator_exited(&mut self, pane_id: &str, code: u32, cx: &mut Context<Self>) -> bool {
        let Some(which) = home_pane(pane_id) else { return false };
        if which == HomePane::Conductor {
            self.listen_forget();
            self.teams_home_forget(cx);
        }
        let gone = match which {
            HomePane::Conductor => self.home.conductor.take(),
            HomePane::Task(t) => {
                let busy = self.home.forks.get(t).is_some_and(|o| o.model.read(cx).state.busy);
                if code != 0 || busy {
                    self.home.failed_forks.insert(t.to_string());
                }
                self.home.forks.remove(t)
            }
        };
        if let Some(o) = gone {
            SESSIONS.remove(pane_id);
            self.home.views.remove(pane_id);
            // Its questions leave the phones with it.
            self.mobile_home_status(cx);
            let busy = o.model.read(cx).state.busy;
            if code != 0 || busy {
                let text = format!("The orchestrator stopped (exit code {code}). The next message starts it again.");
                self.orchestrator_says(pane_id, &text, cx);
            }
            cx.notify();
        }
        true
    }

    /// Every second: tells orchestrators what their agents did, follows remote tasks, keeps the
    /// cards' stages current, and hands over what waited for the orchestrators to be free.
    pub(super) fn tick_home(&mut self, cx: &mut Context<Self>) {
        #[cfg(debug_assertions)]
        self.voice_tools_check(cx);
        self.load_home(cx);
        self.sync_home_mentions(cx);
        self.tick_models(cx);
        self.tick_follows(cx);
        self.tick_waits(cx);
        // Catches what closed or was removed by other ways (another machine, git, the folder).
        self.settle_home_tasks(cx);
        if self.home.conductor.is_none() && self.home.forks.is_empty() && !self.home.tasks.iter().any(|t| t.stage.open()) {
            return;
        }
        // Forks of tasks that are gone or done (once idle), and of workspaces that closed.
        let open: HashSet<String> = self.state.read(cx).workspaces.iter().map(|w| w.id.clone()).collect();
        let stale: Vec<String> = self
            .home
            .forks
            .keys()
            .filter(|t| {
                let busy = self.home.forks.get(*t).is_some_and(|o| o.model.read(cx).state.busy);
                self.task(t).is_none_or(|x| (!x.stage.open() && !busy) || x.workspace_id.as_ref().is_none_or(|w| !open.contains(w)))
            })
            .cloned()
            .collect();
        for t in stale {
            self.stop_fork(&t, cx);
        }
        let mut orchs: Vec<String> = self.home.forks.keys().map(|t| task_pane(t)).collect();
        if self.home.conductor.is_some() {
            orchs.push(CONDUCTOR.to_string());
        }
        for pane in orchs {
            let events = self.watch_home_panes(&pane, cx);
            if let Some(o) = self.orch_mut(&pane) {
                o.queue.extend(events);
            }
            self.deliver_home_events(&pane, cx);
        }
        self.report_stops(cx);
        self.tick_light_stages(cx);
        self.tick_remote_tasks(cx);
        let statuses: HashMap<String, Shown> = self.home.tasks.iter().filter(|t| t.stage.open()).map(|t| (t.id.clone(), self.task_status(t, cx))).collect();
        if self.home.statuses != statuses {
            self.home.statuses = statuses;
            cx.notify();
        }
    }

    /// What a task's card shows now.
    pub(super) fn task_status(&self, t: &HomeTask, cx: &App) -> Shown {
        if !Shown::Stage(t.stage).spins() {
            return Shown::Stage(t.stage);
        }
        let units = self.task_units(t, cx);
        let starting = self.home.pending_remote.get(&t.id).is_some_and(|at| at.elapsed() <= Duration::from_secs(120));
        let poked = self.home.poked.get(&t.id).is_some_and(|at| at.elapsed() < STARTUP_GRACE);
        shown_stage(t.stage, &units, starting || poked)
    }

    /// Whether anything of a task works right now (its orchestrator too), whatever its stage says.
    pub(super) fn task_working(&self, t: &HomeTask, cx: &App) -> bool {
        self.task_units(t, cx).contains(&Activity::Working)
    }

    /// What each of a task's agents and its orchestrator are doing now.
    fn task_units(&self, t: &HomeTask, cx: &App) -> Vec<Activity> {
        let s = self.state.read(cx);
        let mut units: Vec<Activity> = t.panes.iter().filter_map(|p| s.pane(p)).map(|p| self.agent_activity(p, cx)).collect();
        match t.mode {
            // The conductor checks a light task's work.
            TaskMode::Light => {
                let checking = t.stage == Stage::Checking && self.home.conductor.as_ref().is_some_and(|o| o.model.read(cx).state.busy);
                units.extend(checking.then_some(Activity::Working));
            }
            TaskMode::Fork => match self.home.forks.get(&t.id) {
                Some(o) => units.push(chat_activity(&o.model.read(cx).state, true)),
                None => units.extend(self.home.failed_forks.contains(&t.id).then_some(Activity::Failed)),
            },
            // Only while its machine is reachable: what it last said may be long over.
            TaskMode::Remote => {
                let pane = t.machine.as_ref().filter(|p| crate::connect::get().is_some_and(|c| c.is_up(p))).and_then(|p| self.connect.mirrors.get(p)).and_then(|m| m.panes.iter().find(|p| t.orchestrated_by(p)));
                units.extend(pane.map(|p| {
                    let limited = [&p.message, &p.reply].into_iter().flatten().any(|m| limit_reply(m));
                    pane_activity(p.status, None, limited)
                }));
            }
        }
        units
    }

    /// What the agent in `pane_id` (a pane here, or a Home orchestrator) is doing; None when
    /// there's no such agent, or its orchestrator isn't running.
    pub(super) fn unit_activity(&self, pane_id: &str, cx: &App) -> Option<Activity> {
        if home_pane(pane_id).is_none() {
            return self.state.read(cx).pane(pane_id).filter(|p| p.remote.is_none()).map(|p| self.agent_activity(p, cx));
        }
        let activity = chat_activity(&self.home_model(pane_id)?.read(cx).state, true);
        let waits = self.usage.wakes.iter().any(|w| w.pane_id == pane_id);
        Some(if waits && activity != Activity::Working { Activity::Limited } else { activity })
    }

    fn agent_activity(&self, pane: &Pane, cx: &App) -> Activity {
        if self.state.read(cx).starting.contains_key(&pane.id) {
            return Activity::Working;
        }
        let chat = self.code_models.get(&pane.id).map(|m| chat_activity(&m.read(cx).state, false));
        let mut status = pane.status;
        let mut limited = self.usage.wakes.iter().any(|w| w.pane_id == pane.id);
        if chat.is_none()
            && ACCOUNT_PROVIDERS.contains(&pane.provider.as_str())
            && let Some(session) = SESSIONS.get(&pane.id)
            && let tail = session.read_text(6)
            && is_limit_message(&pane.provider, &tail)
        {
            if status != AgentStatus::Working {
                limited = true;
            } else if session.output_age_ms() >= LIMIT_QUIET_MS {
                // No hook said it stopped, but nothing moves under the limit message.
                (status, limited) = (AgentStatus::Idle, true);
            }
        }
        pane_activity(status, chat, limited)
    }

    fn watch_home_panes(&mut self, orch_pane: &str, cx: &mut Context<Self>) -> Vec<String> {
        let conductor = orch_pane == CONDUCTOR;
        let tasks = self.home.tasks.clone();
        // What its agents ask, for their "needs input" events (read before `o` borrows Home).
        let owned: Vec<String> = self.orch(orch_pane).map(|o| o.owned.keys().cloned().collect()).unwrap_or_default();
        let stopped: HashSet<String> = owned.iter().filter(|id| self.moving_off(id) || self.quota_stop_of(id, cx).is_some()).cloned().collect();
        let questions: HashMap<String, String> = owned
            .into_iter()
            .filter(|id| self.state.read(cx).pane(id).is_some_and(|p| p.status == AgentStatus::NeedsInput))
            .filter_map(|id| self.pane_asks(&id, cx).filter(|q| !q.asked.is_empty()).map(|q| (id, winfer_core::question::summary(&q.asked))))
            .collect();
        let s = self.state.read(cx);
        let Some(o) = (match home_pane(orch_pane) {
            Some(HomePane::Conductor) => self.home.conductor.as_mut(),
            Some(HomePane::Task(t)) => self.home.forks.get_mut(t),
            None => None,
        }) else {
            return Vec::new();
        };
        o.owned.retain(|id, _| s.pane(id).is_some());
        let mut events = Vec::new();
        // Light tasks whose agent just finished, with the event that says so.
        let mut finished_light: Vec<(String, String)> = Vec::new();
        for (id, watch) in o.owned.iter_mut() {
            let Some(pane) = s.pane(id) else { continue };
            let Some(what) = watch.tick(pane.status) else { continue };
            // A quota stop has its own event (`report_stops`), as does a move off it.
            if what != "needs input" && stopped.contains(id) {
                continue;
            }
            let Some(ws) = s.workspaces.iter().find(|w| w.id == pane.workspace_id) else { continue };
            let place = if conductor { address(ws, id) } else { format!("pane {}", numbered(ws).iter().position(|p| p == id).map_or(0, |n| n + 1)) };
            let task = conductor.then(|| tasks.iter().find(|t| t.panes.contains(id))).flatten();
            let message = questions.get(id).or_else(|| s.status_messages.get(id)).map(String::as_str);
            let event = pane_event(task, &place, &s.provider_name(&pane.provider), pane.worktree.as_ref().map(|t| t.branch.as_str()), what, message);
            if what == "finished"
                && let Some(t) = task.filter(|t| t.mode == TaskMode::Light)
            {
                finished_light.push((t.id.clone(), event.clone()));
            }
            events.push(event);
        }
        for (task, event) in finished_light {
            self.post_change_card(&task, Some(event), cx);
        }
        events
    }

    /// Agents stopped at a usage limit or quota, once the stop has held (a failover would have
    /// moved them by then): their orchestrators hear it as its own event. Home also hears of a
    /// forked task's agents and of the task's own orchestrator.
    fn report_stops(&mut self, cx: &mut Context<Self>) {
        // (the stopped agent, the orchestrator following it)
        let mut units: Vec<(String, String)> = Vec::new();
        if let Some(o) = &self.home.conductor {
            units.extend(o.owned.keys().map(|id| (id.clone(), CONDUCTOR.to_string())));
        }
        for (task, o) in &self.home.forks {
            if self.task(task).is_some_and(HomeTask::managed) {
                units.push((task_pane(task), CONDUCTOR.to_string()));
            }
            units.extend(o.owned.keys().map(|id| (id.clone(), task_pane(task))));
        }
        self.home.stops.retain(|id, _| units.iter().any(|(u, _)| u == id));
        for (id, owner) in units {
            let Some(what) = self.quota_stop_of(&id, cx) else {
                self.home.stops.remove(&id);
                continue;
            };
            let held = self.home.stops.entry(id.clone()).or_default();
            *held = held.saturating_add(1);
            if *held != STOP_TICKS {
                continue;
            }
            if let Some(HomePane::Task(t)) = home_pane(&id) {
                let title = self.task(t).map(HomeTask::title);
                let event = HomeEvent::quota(title.as_deref(), "its orchestrator", &what).raw;
                self.queue_for(CONDUCTOR, event, cx);
                continue;
            }
            let s = self.state.read(cx);
            let Some(ws) = s.pane(&id).and_then(|p| s.workspaces.iter().find(|w| w.id == p.workspace_id)) else { continue };
            let (global, local) = (address(ws, &id), format!("pane {}", numbered(ws).iter().position(|p| *p == id).map_or(0, |n| n + 1)));
            let fork = match home_pane(&owner) {
                Some(HomePane::Task(t)) => Some(t.to_string()),
                _ => None,
            };
            let task = match &fork {
                Some(t) => self.task(t),
                None => self.home.tasks.iter().find(|t| t.panes.contains(&id)),
            }
            .map(HomeTask::title);
            let Some(fork) = fork else {
                let event = HomeEvent::quota(task.as_deref(), &global, &what).raw;
                self.queue_for(CONDUCTOR, event, cx);
                continue;
            };
            let note = if self.quota_stop_of(&owner, cx).is_some() { "Its task orchestrator is stopped too." } else { "Its task orchestrator was told too and handles it." };
            let mine = HomeEvent::quota(None, &local, &what).raw;
            let home = HomeEvent::quota(task.as_deref(), &global, &format!("{what} {note}")).raw;
            self.queue_for(&task_pane(&fork), mine, cx);
            if self.task(&fork).is_some_and(HomeTask::managed) {
                self.queue_for(CONDUCTOR, home, cx);
            }
        }
    }

    /// Light tasks' cards follow their agent: running while it works, needs-you when it asks.
    /// (Checking and ready are the conductor's call, through update_task, except in the user's
    /// own threads.)
    fn tick_light_stages(&mut self, cx: &mut Context<Self>) {
        let s = self.state.read(cx);
        let updates: Vec<(String, Stage)> = self
            .home
            .tasks
            .iter()
            .filter(|t| t.mode == TaskMode::Light && t.stage.open() && (t.stage != Stage::Ready || !t.managed()))
            .filter_map(|t| {
                let statuses: Vec<AgentStatus> = t.panes.iter().filter_map(|p| s.pane(p)).map(|p| p.status).collect();
                let next = if t.managed() { light_stage(t.stage, &statuses) } else { direct::direct_stage(t.stage, &statuses) };
                next.map(|next| (t.id.clone(), next))
            })
            .collect();
        for (id, stage) in updates {
            self.set_task(&id, Some(stage), None, cx);
        }
    }

    /// Remote tasks: finds their orchestrator on the other machine once it shows up there, and
    /// passes on what it reports.
    fn tick_remote_tasks(&mut self, cx: &mut Context<Self>) {
        let remote: Vec<HomeTask> = self.home.tasks.iter().filter(|t| t.mode == TaskMode::Remote && t.stage.open()).cloned().collect();
        for task in remote {
            let Some(peer) = task.machine.clone() else { continue };
            let Some(mirror) = self.connect.mirrors.get(&peer) else { continue };
            let found = mirror.panes.iter().find(|p| task.orchestrated_by(p)).cloned();
            let Some(pane) = found else {
                // Asked to start a while ago and never showed up.
                if let Some(at) = self.home.pending_remote.get(&task.id)
                    && at.elapsed() > Duration::from_secs(120)
                {
                    self.home.pending_remote.remove(&task.id);
                    self.set_task(&task.id, Some(Stage::Failed), Some("Its orchestrator didn't start on the other machine."), cx);
                }
                continue;
            };
            self.home.pending_remote_worktree.remove(&task.id);
            if self.home.pending_remote.remove(&task.id).is_some() {
                self.home.poked.insert(task.id.clone(), Instant::now());
            }
            if task.remote_pane.is_none() {
                if let Some(t) = self.task_mut(&task.id) {
                    t.remote_pane = Some(pane.id.clone());
                }
                self.save_home(cx);
            }
            let watch = self.home.remote_watch.entry(task.id.clone()).or_insert_with(|| Watch::new(pane.status));
            let resumed = pane.status == AgentStatus::Working && watch.seen != AgentStatus::Working;
            let what = watch.tick(pane.status);
            if pane.status == AgentStatus::Working && (task.stage == Stage::Planning || (resumed && matches!(task.stage, Stage::NeedsYou | Stage::Failed))) {
                self.set_task(&task.id, Some(Stage::Running), None, cx);
            }
            let Some(what) = what else { continue };
            match what {
                "finished" => {
                    // Nobody checks the user's own thread: done is ready.
                    if !task.managed() {
                        self.set_task(&task.id, Some(Stage::Ready), None, cx);
                    }
                    let report = pane.reply.clone().or(pane.message.clone()).unwrap_or_default();
                    if report.trim().is_empty() || report.trim().trim_end_matches('.').eq_ignore_ascii_case(SILENT) {
                        continue;
                    }
                    self.task_reports(&task.id, &report, cx);
                }
                other => {
                    let stage = if other == "needs input" { Stage::NeedsYou } else { Stage::Failed };
                    self.set_task(&task.id, Some(stage), None, cx);
                    let name = crate::connect::peer_name(&peer).unwrap_or_else(|| "the other machine".into());
                    let detail = pane.request_text.clone().or(pane.message.clone());
                    let event = pane_event(Some(&task), &format!("its orchestrator on {name}"), "winfer", None, other, detail.as_deref());
                    if task.managed() {
                        self.queue_for(CONDUCTOR, event, cx);
                    }
                }
            }
        }
    }

    /// A paired machine answered a remote task's tool call; false when `id` isn't one of Home's.
    pub(super) fn home_tool_result(&mut self, id: &str, ok: bool, text: &str, cx: &mut Context<Self>) -> bool {
        let Some(task) = self.home.remote_calls.remove(id) else { return false };
        if !ok {
            self.home.pending_remote.remove(&task);
            let home_follows = self.task(&task).is_none_or(HomeTask::managed);
            let title = self.task(&task).map(HomeTask::title).unwrap_or_default();
            self.set_task(&task, Some(Stage::Failed), Some(text), cx);
            // The user's own thread shows the failure itself.
            if home_follows {
                self.queue_for(CONDUCTOR, HomeEvent::remote_said(&title, text).raw, cx);
            }
        }
        true
    }

    /// Every workspace here and on the paired machines, as `@` mentions for Home's chat.
    pub(super) fn workspace_mentions(&self, cx: &App) -> Vec<Mention> {
        let s = self.state.read(cx);
        let agents = |statuses: &mut dyn Iterator<Item = AgentStatus>| -> String {
            let (mut n, mut working, mut waiting) = (0, 0, 0);
            for st in statuses {
                n += 1;
                working += usize::from(st == AgentStatus::Working);
                waiting += usize::from(st == AgentStatus::NeedsInput);
            }
            let mut text = match n {
                0 => "no agents".to_string(),
                1 => "1 agent".to_string(),
                n => format!("{n} agents"),
            };
            if working > 0 {
                text.push_str(&format!(", {working} working"));
            }
            if waiting > 0 {
                text.push_str(&format!(", {waiting} need input"));
            }
            text
        };
        let mut out: Vec<Mention> = Vec::new();
        for w in s.workspaces.iter().filter(|w| w.is_user_workspace()) {
            let count = agents(&mut w.panes.iter().filter(|p| !p.archived && p.provider != "shell").map(|p| p.status));
            let open = self.home.tasks.iter().filter(|t| t.stage.open() && t.workspace_id.as_deref() == Some(w.id.as_str())).map(HomeTask::title).collect::<Vec<_>>();
            let tasks = if open.is_empty() { String::new() } else { format!("; open: {}", open.join(", ")) };
            out.push(Mention {
                kind: MentionKind::Workspace,
                alt: Vec::new(),
                token: slug(&w.name),
                detail: format!("this machine · {count}"),
                machine: None,
                note: format!("workspace \"{}\" on this machine, folder {} ({count}{tasks}). Pass workspace: \"{}\"; its panes are \"{}/N\".", w.name, w.root_dir, w.name, w.name),
            });
        }
        if let Some(connect) = crate::connect::get() {
            for p in connect.peers() {
                let Some(m) = self.connect.mirrors.get(&p.peer_id) else { continue };
                let up = if connect.is_up(&p.peer_id) { "online" } else { "offline" };
                for (id, name) in &m.workspaces {
                    let count = agents(&mut m.panes.iter().filter(|x| x.workspace_id == *id && !x.archived && x.provider != "shell").map(|x| x.status));
                    let root = m.workspace_roots.get(id).map(|r| format!(", folder {r}")).unwrap_or_default();
                    out.push(Mention {
                        kind: MentionKind::Workspace,
                        alt: Vec::new(),
                        token: format!("{}/{}", slug(&p.name), slug(name)),
                        machine: None,
                        detail: format!("{} ({up}) · {count}", p.name),
                        note: format!("workspace \"{name}\" on the paired machine \"{}\" ({up}{root}; {count}). Pass workspace: \"{}/{name}\"; coding work there is a remote task (start_task forks it there).", p.name, p.name),
                    });
                }
            }
        }
        // Two local workspaces with the same name: keep the first (the other by its full name).
        let mut seen = HashSet::new();
        out.retain(|m| !m.token.is_empty() && seen.insert(m.token.clone()));
        out
    }

    /// Keeps the conductor's chat offering the current workspaces and models after `@`.
    fn sync_home_mentions(&mut self, cx: &mut Context<Self>) {
        let Some(model) = self.home.conductor.as_ref().map(|o| o.model.clone()) else { return };
        let mut mentions = self.workspace_mentions(cx);
        let models = self.known_models(CONDUCTOR, cx);
        let s = self.state.read(cx);
        let setting = home_settings(s).task_agent;
        let agent = setting.as_deref().map(|id| (id, s.provider_name(id), s.providers.iter().any(|p| p.id == id && (id == "winfer" || p.model_arg.is_some()))));
        let runner = TaskRunner { agent: agent.as_ref().map(|(id, name, takes)| (*id, name.as_str(), *takes)), winfer: s.providers.iter().any(|p| p.id == "winfer" && p.installed) };
        let offered = model_mentions(&models, &mentions, runner);
        mentions.extend(offered);
        if model.read(cx).mentions != mentions {
            model.update(cx, |m, cx| {
                m.mentions = mentions;
                cx.notify();
            });
        }
    }

    /// Whether the conductor may ask with a picker: the user reads its chat (not voice).
    pub(super) fn home_can_ask(&self) -> bool {
        !self.home.voice_turn
    }

    // ---- models ----

    /// The models WinferCode offers (every session lists the same ones); else the last known.
    pub(super) fn known_models(&self, pane_id: &str, cx: &App) -> Vec<crate::code::protocol::ModelInfo> {
        self.live_models(pane_id, cx).unwrap_or_else(|| self.home.models.clone())
    }

    fn live_models(&self, pane_id: &str, cx: &App) -> Option<Vec<crate::code::protocol::ModelInfo>> {
        [pane_id, CONDUCTOR].iter().filter_map(|p| self.home_model(p)).chain(self.code_models.values().cloned()).map(|m| m.read(cx).state.models.clone()).find(|m| !m.is_empty())
    }

    /// A list_models call before WinferCode reported any models: answered once they arrive.
    pub(super) fn wait_for_models(&mut self, call: &str, pane_id: &str) {
        self.home.waiting_models.push((call.to_string(), pane_id.to_string(), Instant::now()));
    }

    /// Keeps the last model list (for the next start) and answers list_models calls waiting for it.
    fn tick_models(&mut self, cx: &mut Context<Self>) {
        if let Some(live) = self.live_models(CONDUCTOR, cx)
            && live.iter().map(|m| &m.spec).ne(self.home.models.iter().map(|m| &m.spec))
        {
            let saved: Vec<Value> = live.iter().map(|m| json!({ "spec": m.spec, "label": m.label, "detail": m.detail, "efforts": m.efforts })).collect();
            self.home.models = live;
            self.update_state(cx, |s| {
                let entry = s.rest.entry("home".to_string()).or_insert_with(|| json!({}));
                if entry.is_object() {
                    entry["models"] = Value::Array(saved);
                }
            });
        }
        if self.home.waiting_models.is_empty() {
            return;
        }
        let ready = !self.home.models.is_empty();
        let waiting = std::mem::take(&mut self.home.waiting_models);
        for (call, pane, since) in waiting {
            if ready {
                super::agent_api::respond(&call, true, self.models_text(&pane, cx));
            } else if since.elapsed() > Duration::from_secs(45) {
                super::agent_api::respond(&call, false, "WinferCode hasn't reported its models. Start the task without model (the agent's default).".into());
            } else {
                self.home.waiting_models.push((call, pane, since));
            }
        }
    }

    /// A model (and effort) a WinferCode agent can run; the matching spec.
    fn check_model(&self, model: &str, effort: Option<&str>, cx: &App) -> Result<String, String> {
        let models = self.known_models(CONDUCTOR, cx);
        if models.is_empty() {
            return Ok(model.to_string());
        }
        let info = crate::code::names::match_model(&models, model).ok_or_else(|| format!("No model “{model}”. list_models lists them."))?;
        if let Some(e) = effort
            && !crate::code::names::effort_levels(info.efforts.clone()).iter().any(|l| l == e)
        {
            return Err(format!("{} doesn't take effort “{e}”. It offers: {}.", info.spec, crate::code::names::effort_levels(info.efforts.clone()).join(", ")));
        }
        Ok(info.spec.clone())
    }

    /// list_models: what task agents can run on, by provider, with each provider's usage left.
    pub(super) fn models_text(&self, pane_id: &str, cx: &App) -> String {
        let models = self.known_models(pane_id, cx);
        let s = self.state.read(cx);
        let agent = home_settings(s).task_agent;
        let mut out = Vec::new();
        match agent.as_deref() {
            Some("winfer") => out.push("Task agents: WinferCode (runs any model below, and switches between them keeping context).".to_string()),
            Some(a) => out.push(format!("Task agents: {} (the user's setting): it can only use its own provider's models; the WinferCode list below is for WinferCode agents.", s.provider_name(a))),
            None => out.push("Task agents: your pick; WinferCode runs any model below.".to_string()),
        }
        if models.is_empty() {
            out.push("WinferCode hasn't reported its models yet: try again in a moment.".into());
            return out.join("\n");
        }
        let left = self.usage_by_provider(cx);
        let mut groups: Vec<(String, Vec<&crate::code::protocol::ModelInfo>)> = Vec::new();
        for m in &models {
            let provider = m.spec.split('/').next().unwrap_or_default().to_string();
            match groups.iter_mut().find(|(p, _)| *p == provider) {
                Some((_, list)) => list.push(m),
                None => groups.push((provider, vec![m])),
            }
        }
        for (provider, list) in groups {
            let only = if winfer_core::usage::grok_limits_key(&provider, None).is_some() { " of the plan, which is for Grok and Composer models only" } else { "" };
            let usage = left.get(&provider).map(|l| format!(" · {:.0}% usage left{only}", l.round())).unwrap_or_default();
            out.push(format!("\n{}{usage}:", s.provider_name(&provider)));
            for m in list {
                let name = if m.label.is_empty() { crate::code::names::model_name(&m.spec, None) } else { m.label.clone() };
                let detail = if m.detail.is_empty() { String::new() } else { format!(" · {}", m.detail) };
                let efforts = m.efforts.as_ref().filter(|e| !e.is_empty()).map(|e| format!(" · effort: {}", e.join("/"))).unwrap_or_default();
                out.push(format!("- {} · {name}{detail}{efforts}", m.spec));
            }
        }
        out.join("\n")
    }

    /// set_task_model: switches a task's agents (all, or `pane`) to another model mid-run.
    fn set_task_model(&mut self, task: &HomeTask, a: &Value, conductor: bool, cx: &mut Context<Self>) -> Result<String, String> {
        let text = |k: &str| a[k].as_str().map(str::trim).filter(|v| !v.is_empty()).map(str::to_string);
        let (model, effort, reason) = (text("model"), text("effort"), text("reason").unwrap_or_default());
        if model.is_none() && effort.is_none() {
            return Err("Give model and/or effort.".into());
        }
        let label = |m: &str| crate::code::names::model_name(m, None);
        let target = match (&model, &effort) {
            (Some(m), Some(e)) => format!("{} ({e})", label(m)),
            (Some(m), None) => label(m),
            (None, Some(e)) => format!("effort {e}"),
            (None, None) => unreachable!(),
        };
        if task.mode == TaskMode::Remote {
            // Its orchestrator runs on the other machine: it switches them there (set_model).
            let spec = model.clone().unwrap_or_default();
            let ask = format!("[Home] Switch this task's agents to {}{}: {reason}. Use set_model for each (their context carries over).{}", if spec.is_empty() { String::new() } else { format!("model {spec}") }, effort.as_ref().map(|e| format!(" effort {e}")).unwrap_or_default(), if a["continue"] == true { " Tell those stopped at a usage limit to continue where they left off." } else { "" });
            self.task_say(task, &ask, cx)?;
            self.note_model(&task.id, model.as_deref(), effort.as_deref(), &reason, cx);
            return Ok(format!("Asked {}'s orchestrator to switch its agents to {target}.", task.title()));
        }
        let spec = match &model {
            Some(m) => Some(self.check_model(m, effort.as_deref(), cx)?),
            None => None,
        };
        let ws = task.workspace_id.as_ref().and_then(|w| self.state.read(cx).workspaces.iter().find(|x| x.id == *w).cloned());
        let panes: Vec<String> = match a["pane"].as_str().or_else(|| a["pane"].as_u64().map(|_| "")).map(str::trim) {
            Some(_) => {
                let ws = ws.as_ref().ok_or("The task's workspace isn't open anymore.")?;
                let reference = if a["pane"].is_u64() { a["pane"].clone() } else { json!(a["pane"].as_str().unwrap_or_default().rsplit('/').next().unwrap_or_default()) };
                let n = reference.as_u64().or_else(|| reference.as_str().and_then(|r| r.parse().ok())).ok_or("pane: an agent's number, e.g. \"api/2\".")?;
                vec![numbered(ws).get((n as usize).wrapping_sub(1)).cloned().ok_or("No such pane. list_panes shows them.")?]
            }
            None => task.panes.clone(),
        };
        if panes.is_empty() {
            return Err(format!("{} has no agents yet: give spawn_agent (or start_task) the model instead.", task.title()));
        }
        let mut done = Vec::new();
        let mut errors = Vec::new();
        let mut told = Vec::new();
        for id in &panes {
            let at = ws.as_ref().map_or_else(|| id.clone(), |w| address(w, id));
            match self.code_models.get(id).cloned() {
                Some(chat) => {
                    let stopped = a["continue"] == true && self.unit_activity(id, cx) == Some(Activity::Limited);
                    // A session waiting for the reset would only queue the message.
                    let waiting = stopped && chat.read(cx).state.paused_until.is_some();
                    chat.update(cx, |c, cx| {
                        if waiting {
                            c.send(Cmd::Interrupt, cx);
                        }
                        if let Some(m) = &spec {
                            c.send(Cmd::SetModel(m.clone()), cx);
                        }
                        if let Some(e) = &effort {
                            c.send(Cmd::SetEffort((e != "default").then(|| e.clone())), cx);
                        }
                    });
                    if let Some(m) = &spec {
                        self.update_state(cx, |s| {
                            if let Some(p) = s.pane_mut(id) {
                                p.model = Some(m.clone());
                            }
                        });
                    }
                    if stopped {
                        self.cancel_wake(id, false, cx);
                        chat.update(cx, |c, cx| c.submit(SWITCHED_PROMPT, None, cx));
                        told.push(at.clone());
                    }
                    done.push(at);
                }
                None => {
                    let provider = self.state.read(cx).pane(id).map(|p| self.state.read(cx).provider_name(&p.provider)).unwrap_or_default();
                    errors.push(format!("{at} is {provider}, not WinferCode: change_model restarts it on another of {provider}'s own models"));
                }
            }
        }
        if done.is_empty() {
            return Err(errors.join("; "));
        }
        self.note_model(&task.id, spec.as_deref(), effort.as_deref(), &reason, cx);
        let ws_id = task.workspace_id.clone().unwrap_or_default();
        let who = if conductor { "Home".to_string() } else { format!("{}'s orchestrator", task.title()) };
        self.update_state(cx, |s| s.log_activity(&ws_id, format!("{who} switched {} to {target}: {reason}", done.join(", ")), None));
        // A forked task's orchestrator should know its agents changed under it.
        if conductor && task.mode == TaskMode::Fork {
            self.queue_for(&task_pane(&task.id), format!("[winfer] Home switched your agents ({}) to {target}: {reason}", done.join(", ")), cx);
        }
        let mut reply = format!("{} switches to {target} from its next turn; WinferCode hands its conversation over.", done.join(", "));
        if !told.is_empty() {
            reply.push_str(&format!(" Told {} to continue.", told.join(", ")));
        } else if a["continue"] == true {
            reply.push_str(" None of them is stopped at a limit, so no message was sent.");
        }
        if !errors.is_empty() {
            reply.push_str(&format!(" Not switched: {}.", errors.join("; ")));
        }
        Ok(reply)
    }

    /// Remembers a task's model on its card.
    fn note_model(&mut self, task_id: &str, model: Option<&str>, effort: Option<&str>, reason: &str, cx: &mut Context<Self>) {
        let Some(t) = self.task_mut(task_id) else { return };
        if let Some(m) = model {
            t.model = Some(m.to_string());
        }
        if let Some(e) = effort {
            t.effort = (e != "default").then(|| e.to_string());
        }
        t.model_note = reason.to_string();
        t.updated = now_secs();
        self.save_home(cx);
        cx.notify();
    }

    /// The model a task's new agents start on, when it has one.
    pub(super) fn task_model(&self, pane_id: &str) -> Option<(String, Option<String>)> {
        match crate::voice::home_pane(pane_id) {
            Some(crate::voice::HomePane::Task(t)) => self.task(t).and_then(|t| t.model.clone().map(|m| (m, t.effort.clone()))),
            _ => None,
        }
    }

    /// The agent a task's orchestrator must start, when the task has one set.
    pub(super) fn task_agent(&self, pane_id: &str) -> Option<String> {
        match crate::voice::home_pane(pane_id) {
            Some(crate::voice::HomePane::Task(t)) => self.task(t).and_then(|t| t.agent.clone()),
            _ => None,
        }
    }

    /// The chat `parent` started the agent in `pane_id`: its row goes at this point of that chat.
    pub(super) fn mark_sub_start(&self, parent: &str, pane_id: &str, cx: &mut Context<Self>) {
        if let Some(model) = self.code_models.get(parent).cloned().or_else(|| self.home_model(parent)) {
            model.update(cx, |m, _| m.state.pane_started(pane_id));
        }
    }

    /// A task's orchestrator started an agent for it.
    pub(super) fn task_gets_pane(&mut self, task_id: &str, pane_id: &str, cx: &mut Context<Self>) {
        if self.task(task_id).is_none_or(|t| t.panes.iter().any(|p| p == pane_id)) {
            return;
        }
        // A new agent for a done task: it's being worked on again.
        reopen(&mut self.home.tasks, task_id);
        self.home.poked.insert(task_id.to_string(), Instant::now());
        let Some(t) = self.task_mut(task_id) else { return };
        t.panes.push(pane_id.to_string());
        t.updated = now_secs();
        if t.stage == Stage::Planning || !t.stage.open() {
            t.stage = Stage::Running;
        }
        self.save_home(cx);
    }

    /// list_workspaces: every workspace here and on the paired machines, with their agents.
    pub(super) fn workspaces_text(&self, cx: &App) -> String {
        let s = self.state.read(cx);
        let count = |statuses: &mut dyn Iterator<Item = AgentStatus>| -> String {
            let (mut n, mut working, mut waiting, mut failed) = (0, 0, 0, 0);
            for st in statuses {
                n += 1;
                match st {
                    AgentStatus::Working => working += 1,
                    AgentStatus::NeedsInput => waiting += 1,
                    AgentStatus::Error => failed += 1,
                    _ => {}
                }
            }
            let mut parts = vec![format!("{n} pane{}", if n == 1 { "" } else { "s" })];
            for (k, label) in [(working, "working"), (waiting, "needs input"), (failed, "error")] {
                if k > 0 {
                    parts.push(format!("{k} {label}"));
                }
            }
            parts.join(", ")
        };
        let me = crate::connect::get().map(|c| c.status().name).filter(|n| !n.is_empty()).unwrap_or_else(|| "this machine".into());
        let mut out = vec![format!("{me} (this machine):")];
        for w in s.workspaces.iter().filter(|w| w.is_user_workspace()) {
            let active = if w.id == s.active_workspace_id { " · the user is in it" } else { "" };
            out.push(format!("- {} · {} · {}{active}", w.name, w.root_dir, count(&mut w.panes.iter().filter(|p| !p.archived).map(|p| p.status))));
        }
        if let Some(connect) = crate::connect::get() {
            for p in connect.peers() {
                let up = connect.is_up(&p.peer_id);
                out.push(format!("{} ({}):", p.name, if up { "online" } else { "offline, last known" }));
                let Some(m) = self.connect.mirrors.get(&p.peer_id) else {
                    out.push("- (nothing known yet)".into());
                    continue;
                };
                if m.workspaces.is_empty() {
                    out.push("- (no workspaces)".into());
                }
                for (id, name) in &m.workspaces {
                    let root = m.workspace_roots.get(id).map(String::as_str).unwrap_or("");
                    out.push(format!("- {}/{name} · {root} · {}", p.name, count(&mut m.panes.iter().filter(|x| x.workspace_id == *id && !x.archived).map(|x| x.status))));
                }
            }
        }
        out.push("Address panes as \"workspace/N\" here and \"machine/workspace/N\" on other machines.".into());
        out.join("\n")
    }

    // ---- the opening brief ----

    /// The user opened Home: after a while away, the conductor sums up what happened.
    pub(super) fn home_opened(&mut self, cx: &mut Context<Self>) {
        let away = self.home.left_at.take();
        // With the desktop companion on, Home speaks as Jarvis in the bubble: an unasked status
        // brief there reads as a summary before every first question. Jarvis only answers.
        if self.desktop_prefs(cx).on {
            return;
        }
        let s = self.state.read(cx);
        if !home_settings(s).brief || self.home.last_brief.is_some_and(|b| b.elapsed() < BRIEF_EVERY) {
            return;
        }
        // Only after being away a while (or the first visit), and only with something to tell.
        if away.is_some_and(|a| a.elapsed() < Duration::from_secs(20 * 60)) {
            return;
        }
        let waiting = s.workspaces.iter().flat_map(|w| &w.panes).filter(|p| p.status == AgentStatus::NeedsInput && !self.is_users_pane(&p.id)).count();
        let open_tasks = self.home.tasks.iter().filter(|t| t.stage.open() && t.managed()).count();
        let reviews = self.review.reviews.len();
        if waiting + open_tasks + reviews == 0 {
            return;
        }
        self.home.last_brief = Some(Instant::now());
        let text = HomeEvent::prompt(&format!(
            "The user opened Home. In 1-3 short lines, say what needs them and what failed. Check agents waiting ({waiting}), reviews ready ({reviews}), open tasks ({open_tasks}), usage left and failures, and mention only what matters. Look before you write (list_tasks, list_workspaces, usage_status; list_reviews if you have it). No preamble."
        ))
        .raw;
        self.home.voice_turn = false;
        self.queue_for(CONDUCTOR, text, cx);
    }

    /// The user left Home.
    pub(super) fn home_closed(&mut self) {
        self.home.left_at = Some(Instant::now());
    }

    // ---- UI actions ----

    /// One of winfer's UI actions an orchestrator called; `None` when `tool` isn't one. Says what
    /// really happened (or why nothing did), now or once its work in flight ends.
    pub(super) fn orchestrator_action(&mut self, orch_pane: &str, ws_id: &str, tool: &str, args: &Value, window: &mut Window, cx: &mut Context<Self>) -> Option<Checked> {
        if !voice_tools::is_registry_tool(tool) {
            return None;
        }
        if voice_tools::needs_confirmation(tool, args) {
            return Some(Checked::Done(Ok("Not done: ask the user in your reply, and call again with confirmed: true once they said yes.".into())));
        }
        // Orchestrators act in the background: the user's view, workspace and focus stay put.
        // Only the conductor may navigate, and only through the explicit navigation tools.
        let conductor = orch_pane == CONDUCTOR;
        if NAVIGATION_TOOLS.contains(&tool) && !conductor {
            return Some(Checked::Done(Ok("Not done: task orchestrators don't change the user's view. Tell the user in your reply instead.".into())));
        }
        // In desktop mode, showing the user something takes the main window.
        if navigates(tool, conductor) && !["usage_status", "set_theme", "create_workspace"].contains(&tool) {
            self.reveal_main(window, cx);
        }
        let mut note = String::new();
        // The conductor shows a pane because the user asked: go to its workspace like before.
        if conductor && tool == "focus_pane" && !ws_id.is_empty() {
            let s = self.state.read(cx);
            if s.active_workspace_id != ws_id || s.view() != View::Workspace {
                let name = s.workspaces.iter().find(|w| w.id == ws_id).map(|w| w.name.clone()).unwrap_or_default();
                self.execute(Command::WorkspaceSwitch(ws_id.to_string()), window, cx);
                note = format!(" (showed the user workspace {name})");
            }
        }
        let scoped = !navigates(tool, conductor) && !ws_id.is_empty();
        let saved = scoped.then(|| {
            let s = self.state.read(cx);
            if s.active_workspace_id != ws_id || s.view() != View::Workspace {
                let name = s.workspaces.iter().find(|w| w.id == ws_id).map(|w| w.name.clone()).unwrap_or_default();
                note = format!(" (applied to workspace {name} in the background; the user's view didn't change)");
            }
            let focused_view = self.focused_view.clone();
            let mut saved = None;
            self.state.update(cx, |s, _| saved = Some(scope_to_workspace(s, ws_id)));
            (saved.unwrap(), focused_view)
        });
        let panes = |s: &AppState| -> HashSet<String> { s.workspaces.iter().find(|w| w.id == ws_id).map(|w| w.panes.iter().map(|p| p.id.clone()).collect()).unwrap_or_default() };
        let before = panes(self.state.read(cx));
        let commands = voice_tools::registry_commands(tool, args, &self.voice_context(cx));
        let outcome = match commands {
            Ok(commands) => self.run_all(commands, window, cx),
            Err(e) => Checked::Done(Err(e)),
        };
        if let Some((saved, focused_view)) = saved {
            self.update_state(cx, |s| saved.restore(s));
            self.focused_view = focused_view;
        }
        let started: Vec<String> = panes(self.state.read(cx)).difference(&before).cloned().collect();
        for id in &started {
            self.home_owns(orch_pane, id, cx);
            if let Some(HomePane::Task(t)) = home_pane(orch_pane) {
                self.task_gets_pane(t, id, cx);
            }
        }
        let with_note = move |r: Result<String, String>| r.map(|text| if note.is_empty() { text } else { format!("{}{note}.", text.trim_end_matches('.')) });
        Some(match outcome {
            Checked::Done(r) => Checked::Done(with_note(r)),
            Checked::Later(task) => Checked::Later(cx.spawn(async move |_, _| with_note(task.await))),
        })
    }

    /// The MCP tools a Home orchestrator gets on top of the agent tools.
    pub(super) fn orchestrator_mcp_tools(&self, pane_id: &str, cx: &App) -> Vec<Value> {
        let agent = home_settings(self.state.read(cx)).task_agent;
        let mut tools = home_tools(pane_id == CONDUCTOR, agent.as_deref());
        tools.extend(ui_tools(&self.voice_context(cx).providers));
        tools.push(super::updates_ui::update_app_tool());
        tools
    }

    // ---- Home's task tools ----

    /// Home's own tools; `None` when `tool` isn't one.
    pub(super) fn home_task_tool(&mut self, pane_id: &str, tool: &str, a: &Value, cx: &mut Context<Self>) -> Option<Result<String, String>> {
        let conductor = pane_id == CONDUCTOR;
        let mine = match home_pane(pane_id) {
            Some(HomePane::Task(t)) => Some(t.to_string()),
            _ => None,
        };
        let pick = |this: &Self| -> Result<HomeTask, String> {
            match &mine {
                Some(t) => this.task(t).cloned().ok_or_else(|| "Your task is gone.".to_string()),
                None => find_task(&this.home.tasks, &a["task"]).cloned().ok_or_else(|| format!("No task {}. list_tasks shows them.", a["task"])),
            }
        };
        Some(match tool {
            END_VOICE_MODE if conductor => Ok(self.end_voice_mode(cx)),
            "list_tasks" => Ok(self.tasks_text(a["all"] == true, cx)),
            "update_task" => pick(self).and_then(|t| {
                let stage = match a["stage"].as_str().filter(|s| !s.is_empty()) {
                    Some(s) => Some(Stage::parse(s).ok_or_else(|| format!("Unknown stage {s}."))?),
                    None => None,
                };
                self.set_task(&t.id, stage, a["summary"].as_str(), cx);
                Ok(format!("{} updated.", t.title()))
            }),
            "start_task" if conductor => self.start_task(a, cx),
            "list_models" => Ok(self.models_text(pane_id, cx)),
            "failover_agent" => self.tool_failover(pane_id, a, cx),
            "set_task_model" => pick(self).and_then(|t| {
                if conductor {
                    self.conductor_takes(&t.id, cx)?;
                }
                self.set_task_model(&t, a, conductor, cx)
            }),
            "fork_task" if conductor => pick(self).and_then(|t| {
                self.conductor_takes(&t.id, cx)?;
                self.fork_task(&t.id, a["context"].as_str().unwrap_or_default(), cx)
            }),
            "task_say" if conductor => pick(self).and_then(|t| {
                self.conductor_takes(&t.id, cx)?;
                self.task_say(&t, a["text"].as_str().unwrap_or_default(), cx)
            }),
            "close_task" if conductor => pick(self).map(|t| {
                let stage = if a["stage"] == "cancelled" { Stage::Cancelled } else { Stage::Merged };
                self.close_task(&t.id, stage, cx);
                format!("{} closed ({}).", t.title(), stage.label().to_lowercase())
            }),
            _ => return None,
        })
    }

    pub(super) fn close_task(&mut self, id: &str, stage: Stage, cx: &mut Context<Self>) {
        // Read first: a task with nothing left is removed as soon as its stage is set.
        let panes = self.task(id).map(|t| t.panes.clone()).unwrap_or_default();
        self.settle_remote_task(id, cx);
        self.set_task(id, Some(stage), None, cx);
        self.stop_fork(id, cx);
        if let Some(o) = self.home.conductor.as_mut() {
            for p in &panes {
                o.owned.remove(p);
            }
        }
        self.home.remote_watch.remove(id);
        self.settle_home_tasks(cx);
        // Merged or cancelled: its idle agents close and their landed worktrees go.
        self.cleanup_worktrees(cx);
        self.reconcile_orphan_headless(cx);
    }

    /// The thread's local agents that run in their own worktree.
    pub(super) fn thread_worktree_panes(&self, id: &str, cx: &App) -> Vec<Pane> {
        let s = self.state.read(cx);
        self.task(id)
            .map(|t| t.panes.iter().filter_map(|p| s.pane(p)).filter(|p| p.remote.is_none() && p.worktree.is_some()).cloned().collect())
            .unwrap_or_default()
    }

    /// The worktrees that closing the thread can remove: its local agents' and those of its agents
    /// on paired machines, where they can be removed from here.
    pub(super) fn thread_worktrees(&self, id: &str, cx: &App) -> Vec<ThreadWorktree> {
        let Some(task) = self.task(id) else { return Vec::new() };
        // A copied thread closes on its machine, which takes care of all its agents: not if that's too old.
        let owner = task.machine.as_deref().and_then(|p| self.connect.mirrors.get(p));
        if task.is_copy() && !owner.is_some_and(|m| m.closes_worktrees) {
            return Vec::new();
        }
        let mut found: Vec<ThreadWorktree> = self
            .thread_worktree_panes(id, cx)
            .into_iter()
            .filter_map(|p| p.worktree)
            .map(|w| ThreadWorktree { path: w.path, branch: w.branch, machine: None })
            .collect();
        let s = self.state.read(cx);
        let mut there: Vec<(String, String)> = task.panes.iter().filter_map(|p| s.pane(p)?.remote.as_ref()).map(|r| (r.peer.clone(), r.pane.clone())).collect();
        if task.mode == TaskMode::Remote && let Some(peer) = &task.machine {
            there.extend(task.remote_pane.iter().map(|p| (peer.clone(), p.clone())));
            // Its sub-threads there too, those closed here by hand included.
            if let Some(c) = task.copied.as_ref().filter(|_| task.is_copy()) {
                let shared = owner.and_then(|m| m.threads.as_ref()?.iter().find(|t| t.key == c.key));
                there.extend(shared.into_iter().flat_map(|t| &t.panes).map(|p| (peer.clone(), p.clone())));
            }
        }
        for (peer, pane) in there {
            if let Some((path, branch)) = self.remote_worktree(&peer, &pane) {
                found.push(ThreadWorktree { path, branch, machine: Some(crate::connect::peer_name(&peer).unwrap_or_else(|| "the other machine".into())) });
            }
        }
        unique_worktrees(found)
    }

    /// Removes the worktrees of closed panes; done once all are gone, with what went wrong.
    pub(super) fn discard_all(&mut self, panes: Vec<Pane>, cx: &mut Context<Self>) -> Task<Result<(), String>> {
        let mut seen = HashSet::new();
        let panes = panes.into_iter().filter(|p| p.worktree.as_ref().is_some_and(|w| seen.insert(w.path.clone()))).collect::<Vec<_>>();
        let removals: Vec<_> = panes.into_iter().map(|p| self.run_discard(p, cx)).collect();
        cx.spawn(async move |_, _| {
            let mut failed = Vec::new();
            for removal in removals {
                failed.extend(removal.await.err());
            }
            if failed.is_empty() { Ok(()) } else { Err(failed.join("\n")) }
        })
    }

    /// Closes a task from its menu (cancelled), keeping its agents' worktrees, uncommitted work included.
    pub(super) fn close_task_with(&mut self, id: &str, keep_agents: bool, cx: &mut Context<Self>) {
        self.close_thread_with(id, keep_agents, false, cx).detach();
    }

    /// Closes a thread (cancelled). `keep_agents`: its agents stay as agents of no task, with their
    /// worktrees (the sidebar lists them under "Other agents", and closing it doesn't tidy them
    /// away); else their panes close too, here and on paired machines. `remove_worktrees` then also
    /// deletes their worktrees and branches; the task is done once those on this machine are gone.
    pub(super) fn close_thread_with(&mut self, id: &str, keep_agents: bool, remove_worktrees: bool, cx: &mut Context<Self>) -> Task<Result<(), String>> {
        let remove = remove_worktrees && !keep_agents;
        if self.close_copy(id, keep_agents, remove, cx) {
            return Task::ready(Ok(()));
        }
        let worktrees = if remove { self.thread_worktree_panes(id, cx) } else { Vec::new() };
        let task_snapshot = self.task(id).cloned();
        let panes = task_snapshot.as_ref().map(|t| t.panes.clone()).unwrap_or_default();
        if keep_agents {
            // Out of the task first: cleanup only closes a finished task's own agents.
            if let Some(t) = self.task_mut(id) {
                t.panes.clear();
            }
        }
        self.close_task(id, Stage::Cancelled, cx);
        if keep_agents {
            if let Some(o) = self.home.conductor.as_mut() {
                for p in &panes {
                    o.owned.remove(p);
                }
            }
            self.save_home(cx);
            self.reconcile_orphan_headless(cx);
        } else {
            let (local, remote_stubs): (Vec<String>, Vec<(String, String, String)>) = {
                let s = self.state.read(cx);
                let mut local = Vec::new();
                let mut remote_stubs = Vec::new();
                for p in &panes {
                    if let Some(pane) = s.pane(p) {
                        if let Some(r) = &pane.remote {
                            remote_stubs.push((pane.id.clone(), r.peer.clone(), r.pane.clone()));
                        } else {
                            local.push(pane.id.clone());
                        }
                    }
                }
                if let Some(t) = &task_snapshot
                    && t.mode == TaskMode::Remote
                    && let (Some(peer), Some(rpane)) = (t.machine.as_deref(), t.remote_pane.as_deref())
                    && !remote_stubs.iter().any(|(_, pr, rp)| pr == peer && rp == rpane)
                {
                    let stub_id = s
                        .all_panes()
                        .find(|p| p.remote.as_ref().is_some_and(|r| r.peer == peer && r.pane == rpane))
                        .map(|p| p.id.clone())
                        .unwrap_or_default();
                    remote_stubs.push((stub_id, peer.to_string(), rpane.to_string()));
                }
                (local, remote_stubs)
            };
            for p in local {
                self.close_pane(&p, cx);
            }
            for (stub_id, peer, rpane) in remote_stubs {
                self.connect.dismissed.insert((peer.clone(), rpane.clone()), Instant::now());
                if crate::connect::get().is_some_and(|c| c.is_up(&peer)) {
                    self.remote_close(&peer, &rpane, remove, cx);
                } else {
                    self.close_pane_later(&peer, &rpane);
                }
                if !stub_id.is_empty() {
                    self.close_pane(&stub_id, cx);
                }
            }
            self.settle_home_tasks(cx);
            self.save_home(cx);
        }
        cx.notify();
        self.discard_all(worktrees, cx)
    }

    pub(super) fn tasks_text(&self, all: bool, cx: &App) -> String {
        let s = self.state.read(cx);
        let rows: Vec<String> = self
            .home
            .tasks
            .iter()
            .filter(|t| all || t.stage.open())
            .map(|t| {
                let how = match t.mode {
                    TaskMode::Light => "light",
                    TaskMode::Fork => "fork",
                    TaskMode::Remote => "remote fork",
                };
                let agents: Vec<String> = t
                    .panes
                    .iter()
                    .filter_map(|p| {
                        let pane = s.pane(p)?;
                        let ws = s.workspaces.iter().find(|w| w.id == pane.workspace_id)?;
                        let account = self.account_note(p, cx).map(|a| format!(", {a}")).unwrap_or_default();
                        Some(format!("{} {} ({}{account})", address(ws, p), s.provider_name(&pane.provider), super::agent_api::status_name(pane.status)))
                    })
                    .collect();
                let mut line = format!("{} · {} · {} · {how} · {}", t.title(), self.task_status(t, cx).label(), t.workspace, t.goal);
                if let Some(m) = &t.model {
                    line.push_str(&format!(" · model {m}{}", t.effort.as_ref().map(|e| format!(" ({e})")).unwrap_or_default()));
                }
                if !agents.is_empty() {
                    line.push_str(&format!(" · agents: {}", agents.join(", ")));
                }
                if !t.managed() {
                    line.push_str(" · the user's own thread: you don't follow it; act on it only if they ask");
                } else if t.stage.open() {
                    let statuses: Vec<&str> = t.panes.iter().filter_map(|p| s.pane(p)).map(|p| super::agent_api::status_name(p.status)).collect();
                    if let Some(note) = reuse_note(&statuses) {
                        line.push_str(&format!(" · {note}"));
                    }
                }
                if let Some(account) = self.account_note(&task_pane(&t.id), cx) {
                    line.push_str(&format!(" · orchestrator on {account}"));
                }
                if let Some(step) = self.fork_step(&t.id, cx) {
                    line.push_str(&format!(" · now: {step}"));
                }
                if !t.summary.is_empty() {
                    line.push_str(&format!("\n    {}", t.summary));
                }
                line
            })
            .collect();
        if rows.is_empty() { "No open tasks.".into() } else { rows.join("\n") }
    }

    /// The conductor's start_task.
    fn start_task(&mut self, a: &Value, cx: &mut Context<Self>) -> Result<String, String> {
        let goal = a["goal"].as_str().map(str::trim).filter(|g| !g.is_empty()).ok_or("goal is empty.")?.to_string();
        let target = a["workspace"].as_str().map(str::trim).filter(|w| !w.is_empty()).ok_or("Which workspace? list_workspaces lists them.")?;
        let prompt = a["prompt"].as_str().map(str::trim).unwrap_or_default().to_string();
        let number = free_number(&self.home.tasks);
        // The agent: one the user asked for in this request, else Settings → Home's.
        let agent = a["provider"].as_str().map(str::trim).filter(|p| !p.is_empty()).map(str::to_string).or_else(|| home_settings(self.state.read(cx)).task_agent);
        let text = |k: &str| a[k].as_str().map(str::trim).filter(|v| !v.is_empty() && *v != "default").map(str::to_string);
        let (model, effort) = (text("model"), text("effort"));
        if let Some(m) = &model
            && agent.as_deref() == Some("winfer")
        {
            self.check_model(m, effort.as_deref(), cx)?;
        }
        let mut task = HomeTask { id: new_task_id(number), number, goal: goal.clone(), agent: agent.clone(), model: model.clone(), effort: effort.clone(), model_note: text("reason").unwrap_or_default(), created: now_secs(), updated: now_secs(), managed_by_home: Some(true), ..Default::default() };
        let place = self.find_workspace(target, cx)?;
        if a["new"] != true {
            let ws_name = match &place {
                Place::Local(_, name) => name.clone(),
                Place::Remote { machine, workspace, .. } => format!("{machine}/{workspace}"),
            };
            let s = self.state.read(cx);
            let matches: Vec<(String, Vec<String>)> = self
                .home
                .tasks
                .iter()
                .filter(|t| t.managed() && t.stage.open() && t.workspace == ws_name && topics_overlap(&goal, &format!("{} {}", t.goal, t.summary)))
                .map(|t| {
                    let idle = t
                        .panes
                        .iter()
                        .filter_map(|p| {
                            let pane = s.pane(p)?;
                            if !matches!(pane.status, AgentStatus::Idle | AgentStatus::Done) {
                                return None;
                            }
                            let ws = s.workspaces.iter().find(|w| w.id == pane.workspace_id)?;
                            Some(address(ws, p))
                        })
                        .collect();
                    (t.title(), idle)
                })
                .collect();
            if let Some(hint) = reuse_hint(&matches) {
                return Ok(hint);
            }
        }
        let reply = match place {
            Place::Local(ws_id, name) => {
                task.workspace = name.clone();
                task.workspace_id = Some(ws_id.clone());
                if a["fork"] == true {
                    task.mode = TaskMode::Fork;
                    self.add_task(task.clone(), cx);
                    let model = self.fork(&task.id, cx).inspect_err(|_| self.drop_task(&task.id, cx))?;
                    let text = fork_brief(&task, &prompt);
                    model.update(cx, |m, cx| m.submit(&text, None, cx));
                    format!("{} started in {name}: a task orchestrator plans and runs it, and reports to you.", task.title())
                } else {
                    let provider = agent.as_deref().ok_or("A light task needs provider (the agent to start).")?;
                    if prompt.is_empty() {
                        return Err("A light task needs the agent's prompt.".into());
                    }
                    let pane = self.begin_light_task(&ws_id, &name, &mut task, provider, &prompt, a["worktree"].as_bool().or(Some(true)), text("agent_name"), FirstMessage::default(), cx)?;
                    let s = self.state.read(cx);
                    let at = s.workspaces.iter().find(|w| w.id == ws_id).map_or_else(String::new, |w| address(w, &pane));
                    format!("{} started: {} as {at}. You follow it; keep its stage current with update_task.", task.title(), s.provider_name(provider))
                }
            }
            Place::Remote { peer, machine, workspace } => {
                task.workspace = format!("{machine}/{workspace}");
                task.machine = Some(peer.clone());
                task.mode = TaskMode::Remote;
                let prefix = format!("{} ·", task.title());
                task.earlier_panes = self.connect.mirrors.get(&peer).map(|m| m.panes.iter().filter(|p| p.title.starts_with(&prefix)).map(|p| p.id.clone()).collect()).unwrap_or_default();
                // The orchestrator there runs on the task orchestrators' model; the agents' model is in its brief.
                let model = home_settings(self.state.read(cx)).task_model;
                let args = json!({ "provider": "winfer", "prompt": fork_brief(&task, &prompt), "worktree": false, "workspace": workspace, "role": "task", "title": format!("{} · {goal}", task.title()), "model": model });
                let me = crate::connect::get().map(|c| c.status().name).unwrap_or_default();
                if !crate::connect::get().is_some_and(|c| c.is_up(&peer)) {
                    return Err(format!("{machine} is offline."));
                }
                let call = self.connect_request(&peer, json!({"t": "tool.call", "name": "spawn_agent", "args": args, "caller": format!("Home on {me}")}), None);
                self.home.remote_calls.insert(call, task.id.clone());
                self.home.pending_remote.insert(task.id.clone(), Instant::now());
                self.add_task(task.clone(), cx);
                format!("{} started on {machine}: a task orchestrator there plans and runs it in {workspace}, and reports to you.", task.title())
            }
        };
        let mode = match task.mode {
            TaskMode::Light => "light",
            TaskMode::Fork => "fork",
            TaskMode::Remote => "remote",
        };
        // A fork's own agent is its orchestrator (winfer code on the task orchestrators' model);
        // the agents it starts report `pane_opened` themselves.
        match task.mode {
            TaskMode::Light => crate::telemetry::home_task_started(mode, agent.as_deref(), model.as_deref()),
            TaskMode::Fork | TaskMode::Remote => crate::telemetry::home_task_started(mode, Some("winfer"), home_settings(self.state.read(cx)).task_model.as_deref()),
        }
        Ok(reply)
    }

    /// Registers a light task (one agent, in its own worktree unless `worktree` says otherwise) on
    /// Home and starts that agent in `ws_id`; the pane's id. Home's start_task and the user's own
    /// threads both start here; the conductor follows only the former.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn begin_light_task(&mut self, ws_id: &str, ws_name: &str, task: &mut HomeTask, provider: &str, prompt: &str, worktree: Option<bool>, name: Option<String>, first: FirstMessage, cx: &mut Context<Self>) -> Result<String, String> {
        task.workspace = ws_name.to_string();
        task.workspace_id = Some(ws_id.to_string());
        task.mode = TaskMode::Light;
        task.stage = Stage::Running;
        let (model, effort) = (task.model.clone(), task.effort.clone());
        let pane = self.spawn_for_task(ws_id, provider, prompt, worktree, model.as_deref(), effort.as_deref(), name, first, task, cx)?;
        task.panes.push(pane.clone());
        if !task.managed() {
            self.note_direct_pane(&pane);
        }
        self.add_task(task.clone(), cx);
        self.home_owns(CONDUCTOR, &pane, cx);
        Ok(pane)
    }

    /// A new light Home task for a prompt typed on the welcome screen or the New Thread dialog:
    /// never matches or reuses an open task. Returns the task and its pane.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn start_direct_light_task(&mut self, ws_id: &str, ws_name: &str, provider: &str, prompt: &str, worktree: Option<bool>, model: Option<String>, effort: Option<String>, first: FirstMessage, cx: &mut Context<Self>) -> Result<(HomeTask, String), String> {
        self.load_home(cx);
        let number = free_number(&self.home.tasks);
        let mut task = HomeTask { id: new_task_id(number), number, goal: goal_from_prompt(prompt), agent: Some(provider.to_string()), model, effort, created: now_secs(), updated: now_secs(), managed_by_home: Some(false), ..Default::default() };
        let pane = self.begin_light_task(ws_id, ws_name, &mut task, provider, prompt, worktree, None, first, cx)?;
        crate::telemetry::home_task_started("light", Some(provider), task.model.as_deref());
        Ok((task, pane))
    }

    /// [`Self::start_direct_light_task`] for a session asked for with its own pane options (⌘T,
    /// a split, the New pane dialog's branch or worktree, voice, plugins): the pane starts as
    /// given, a pane among its project's, as a new thread of the user's own. Returns the task and
    /// its pane. Called through [`Self::start_thread`].
    pub(super) fn start_direct_thread_with(&mut self, provider: &str, mut opts: AddPane, cx: &mut Context<Self>) -> Result<(HomeTask, String), String> {
        self.load_home(cx);
        let (ws_id, ws_name, headless) = {
            let s = self.state.read(cx);
            if !s.providers.iter().any(|p| p.id == provider && p.installed) {
                let available: Vec<&str> = s.providers.iter().filter(|p| p.installed).map(|p| p.id.as_str()).collect();
                return Err(format!("Unknown or uninstalled provider “{provider}”. Available: {}.", available.join(", ")));
            }
            let wanted = opts.workspace_id.clone().unwrap_or_else(|| s.active_workspace_id.clone());
            let ws = s.workspaces.iter().find(|w| w.id == wanted).map(|w| (w.id.clone(), w.name.clone()));
            let (id, name) = ws.unwrap_or_default();
            // A thread's own agent is a pane among its project's, never headless.
            (id, name, false)
        };
        // Nothing open yet: the thread runs in No project, like one from the welcome screen.
        let (ws_id, ws_name) = if ws_id.is_empty() {
            let mut resolved = None;
            self.update_state(cx, |s| resolved = Some(super::new_thread::resolve_target(s, &super::new_thread::TargetChoice::NoProject, Some(false))));
            let r = resolved.expect("resolved above");
            opts.worktree = r.worktree;
            (r.ws_id, r.ws_name)
        } else {
            (ws_id, ws_name)
        };
        let prompt = opts.prompt.clone().unwrap_or_default();
        let number = free_number(&self.home.tasks);
        let mut task = HomeTask {
            id: new_task_id(number),
            number,
            goal: goal_from_prompt(&prompt),
            agent: Some(provider.to_string()),
            model: opts.model.clone(),
            effort: opts.effort.clone(),
            workspace: ws_name,
            workspace_id: Some(ws_id.clone()),
            mode: TaskMode::Light,
            stage: Stage::Running,
            created: now_secs(),
            updated: now_secs(),
            managed_by_home: Some(false),
            ..Default::default()
        };
        if opts.task_goal.is_none() && !task.goal.trim().is_empty() {
            opts.task_goal = Some(task.goal.clone());
        }
        opts.workspace_id = Some(ws_id.clone());
        opts.headless = headless;
        let pane = self.state.update(cx, |s, cx| {
            let id = s.add_pane(provider, opts);
            cx.notify();
            id
        });
        let s = self.state.read(cx);
        if headless || ws_id != s.active_workspace_id || s.view() != View::Workspace {
            self.start_detached(&pane, cx);
        } else {
            self.start_unless_drawn(&pane, cx);
        }
        task.panes.push(pane.clone());
        self.note_direct_pane(&pane);
        self.add_task(task.clone(), cx);
        crate::telemetry::home_task_started("light", Some(provider), task.model.as_deref());
        Ok((task, pane))
    }

    /// A new remote Home task started directly from Welcome, New Thread, or remote workspace `+`
    /// on a paired machine: honors the user's selected provider, model, effort, worktree, and plain
    /// prompt (never forces `"role": "task"`, orchestrator model, or `fork_brief` wrapping).
    #[allow(clippy::too_many_arguments)]
    pub(super) fn start_direct_remote_task(
        &mut self,
        peer: &str,
        machine: &str,
        workspace: &str,
        provider: &str,
        prompt: &str,
        worktree: Option<bool>,
        model: Option<String>,
        effort: Option<String>,
        first: FirstMessage,
        cx: &mut Context<Self>,
    ) -> Result<HomeTask, String> {
        self.load_home(cx);
        if !crate::connect::get().is_some_and(|c| c.is_up(peer)) {
            return Err(format!("{machine} is offline."));
        }
        // An older winferd ignores a mode and attachments it doesn't know: say so for the files
        // (they would vanish), and start in the machine's own mode otherwise.
        let supported = self.peer_supports_pane_options(peer);
        if !supported && !first.attachments.is_empty() {
            return Err(format!("{machine} runs an older winferd that can't take attachments. Update it, or remove them."));
        }
        if first.worktree_branch.is_some() && !self.peer_supports_worktree_branch(peer) {
            return Err(format!("{machine} runs an older winferd that can't name a branch. Update it, or leave the branch empty."));
        }
        let first = if supported { first } else { FirstMessage { mode: None, ..first } };
        // By id first: two projects there can have the same name. Never another project than asked for.
        let (ws_id, workspace) = self
            .connect
            .mirrors
            .get(peer)
            .and_then(|m| {
                let all = &m.workspaces;
                all.iter().find(|(id, _)| id == workspace).or_else(|| all.iter().find(|(_, name)| name == workspace)).cloned()
            })
            .ok_or_else(|| format!("{machine} has no matching workspace “{workspace}”."))?;
        let number = free_number(&self.home.tasks);
        let goal = goal_from_prompt(prompt);
        let task = HomeTask {
            id: new_task_id(number),
            number,
            goal,
            workspace: format!("{machine}/{workspace}"),
            machine: Some(peer.to_string()),
            mode: TaskMode::Remote,
            stage: Stage::Running,
            agent: Some(provider.to_string()),
            model,
            effort,
            created: now_secs(),
            updated: now_secs(),
            managed_by_home: Some(false),
            ..Default::default()
        };
        self.home.pending_remote.insert(task.id.clone(), Instant::now());
        if worktree == Some(true) {
            self.home.pending_remote_worktree.insert(task.id.clone());
        }
        if first.attachments.iter().any(|a| a.path.is_some()) {
            // Local files go to the machine first; the thread starts naming the copies there.
            let (peer_id, machine_name, task_id, files) = (peer.to_string(), machine.to_string(), task.id.clone(), first.attachments.clone());
            let (mode, branch, ws_id, provider_id, prompt_text, model, effort) = (first.mode.clone(), first.worktree_branch.clone(), ws_id.clone(), provider.to_string(), prompt.to_string(), task.model.clone(), task.effort.clone());
            self.add_task(task.clone(), cx);
            cx.spawn(async move |this, cx| {
                let peer_up = peer_id.clone();
                let uploaded = cx.background_executor().spawn(async move { winfer_core::connect_files::upload_attachments(&peer_up, files, |_, _| {}).await }).await;
                let _ = this.update(cx, |this, cx| match uploaded {
                    Ok(files) => {
                        let msg = direct_remote_pane_new_msg(&ws_id, &provider_id, &prompt_text, worktree, branch.as_deref(), model.as_deref(), effort.as_deref(), mode.as_deref(), &files);
                        let call = this.connect_request(&peer_id, msg, Some(format!("Couldn't start a thread on {machine_name}")));
                        this.connect.remote_thread_requests.insert(call, task_id);
                    }
                    Err(e) => {
                        this.home.pending_remote.remove(&task_id);
                        this.drop_task(&task_id, cx);
                        this.toast(e, cx);
                    }
                });
            })
            .detach();
        } else {
            let msg = direct_remote_pane_new_msg(&ws_id, provider, prompt, worktree, first.worktree_branch.as_deref(), task.model.as_deref(), task.effort.as_deref(), first.mode.as_deref(), &first.attachments);
            let call = self.connect_request(peer, msg, Some(format!("Couldn't start a thread on {machine}")));
            self.connect.remote_thread_requests.insert(call, task.id.clone());
            self.add_task(task.clone(), cx);
        }
        crate::telemetry::home_task_started("remote", Some(provider), task.model.as_deref());
        Ok(task)
    }

    pub(super) fn task_goal(&self, id: &str) -> Option<String> {
        self.task(id).map(|t| t.goal.clone())
    }

    pub(super) fn add_task(&mut self, task: HomeTask, cx: &mut Context<Self>) {
        self.load_home(cx);
        self.home.poked.insert(task.id.clone(), Instant::now());
        self.home.tasks.push(task);
        self.save_home(cx);
        cx.notify();
    }

    fn drop_task(&mut self, id: &str, cx: &mut Context<Self>) {
        self.home.tasks.retain(|t| t.id != id);
        self.save_home(cx);
        self.reconcile_orphan_headless(cx);
    }

    /// Starts an agent pane for a task in a workspace here; its id.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn spawn_for_task(&mut self, ws_id: &str, provider: &str, prompt: &str, worktree: Option<bool>, model: Option<&str>, effort: Option<&str>, name: Option<String>, first: FirstMessage, task: &HomeTask, cx: &mut Context<Self>) -> Result<String, String> {
        let s = self.state.read(cx);
        let Some(p) = s.providers.iter().find(|p| p.id == provider && p.installed).cloned() else {
            let available: Vec<&str> = s.providers.iter().filter(|p| p.installed).map(|p| p.id.as_str()).collect();
            return Err(format!("Unknown or uninstalled provider “{provider}”. Available: {}.", available.join(", ")));
        };
        // A light task's own (first) agent is a pane among its project's; the agents a task
        // orchestrator or an agent adds run headless as its sub-threads unless they open as panes.
        let own_agent = task.mode == TaskMode::Light && task.panes.is_empty();
        let headless = p.id != "shell" && !own_agent && !s.open_sub_threads_as_panes();
        let prompt = (!prompt.trim().is_empty()).then(|| prompt.to_string());
        let task_goal = (!task.goal.trim().is_empty()).then(|| task.goal.clone());
        let opts = AddPane { workspace_id: Some(ws_id.to_string()), prompt, worktree, model: model.map(str::to_string).filter(|m| !m.is_empty()), effort: effort.map(str::to_string), task_goal, orchestrator_title: name, worktree_branch: first.worktree_branch, existing_worktree: first.existing_worktree, attachments: first.attachments, mode: first.mode, headless, ..Default::default() };
        let title = task.title();
        let id = self.state.update(cx, |s, cx| {
            let id = s.add_pane(&p.id, opts);
            s.log_activity(ws_id, format!("Home started {} for {title}", p.name), None);
            cx.notify();
            id
        });
        let s = self.state.read(cx);
        if headless || ws_id != s.active_workspace_id || s.view() != View::Workspace {
            self.start_detached(&id, cx);
        } else {
            self.start_unless_drawn(&id, cx);
        }
        Ok(id)
    }

    /// Promotes a light task: a task orchestrator takes over its agents.
    fn fork_task(&mut self, id: &str, context: &str, cx: &mut Context<Self>) -> Result<String, String> {
        let task = self.task(id).cloned().ok_or("That task is gone.")?;
        if task.mode != TaskMode::Light {
            return Err(format!("{} already has its own orchestrator.", task.title()));
        }
        if let Some(t) = self.task_mut(id) {
            t.mode = TaskMode::Fork;
            t.updated = now_secs();
        }
        if let Some(o) = self.home.conductor.as_mut() {
            for p in &task.panes {
                o.owned.remove(p);
            }
        }
        let model = match self.fork(id, cx) {
            Ok(m) => m,
            Err(e) => {
                if let Some(t) = self.task_mut(id) {
                    t.mode = TaskMode::Light;
                }
                return Err(e);
            }
        };
        self.save_home(cx);
        let s = self.state.read(cx);
        let agents: Vec<String> = task
            .panes
            .iter()
            .filter_map(|p| {
                let pane = s.pane(p)?;
                let ws = s.workspaces.iter().find(|w| w.id == pane.workspace_id)?;
                let n = numbered(ws).iter().position(|x| x == p).map_or(0, |n| n + 1);
                Some(format!("pane {n} ({}{})", s.provider_name(&pane.provider), pane.worktree.as_ref().map(|w| format!(", branch {}", w.branch)).unwrap_or_default()))
            })
            .collect();
        let text = format!(
            "{}\n\nThis task ran as a single agent until now and grew: you take it over.\nIts agents: {}.\nSo far: {}",
            fork_brief(&task, ""),
            if agents.is_empty() { "none left".to_string() } else { agents.join(", ") },
            context.trim()
        );
        model.update(cx, |m, cx| m.submit(&text, None, cx));
        self.home.poked.insert(id.to_string(), Instant::now());
        cx.notify();
        Ok(format!("{} now has its own orchestrator; it reports to you.", task.title()))
    }

    /// The conductor's message for a task's orchestrator.
    fn task_say(&mut self, task: &HomeTask, text: &str, cx: &mut Context<Self>) -> Result<String, String> {
        let text = text.trim();
        if text.is_empty() {
            return Err("text is empty".into());
        }
        let message = format!("[Home] {text}");
        self.home.poked.insert(task.id.clone(), Instant::now());
        match task.mode {
            TaskMode::Fork => {
                let model = self.fork(&task.id, cx)?;
                if model.read(cx).state.busy {
                    if let Some(o) = self.home.forks.get_mut(&task.id) {
                        o.queue.push(message);
                    }
                    Ok(format!("{}'s orchestrator is busy; it gets this when it's free.", task.title()))
                } else {
                    model.update(cx, |m, cx| m.submit(&message, None, cx));
                    Ok(format!("Sent to {}'s orchestrator.", task.title()))
                }
            }
            TaskMode::Remote => {
                let (Some(peer), Some(pane)) = (task.machine.clone(), task.remote_pane.clone()) else {
                    return Err(format!("{}'s orchestrator hasn't shown up on the other machine yet.", task.title()));
                };
                if !crate::connect::get().is_some_and(|c| c.is_up(&peer)) {
                    return Err("That machine is offline.".into());
                }
                let me = crate::connect::get().map(|c| c.status().name).unwrap_or_default();
                let call = self.connect_request(&peer, json!({"t": "tool.call", "name": "send_to_pane", "args": {"pane": pane, "text": message}, "caller": format!("Home on {me}")}), None);
                self.home.remote_calls.insert(call, task.id.clone());
                Ok(format!("Sent to {}'s orchestrator.", task.title()))
            }
            TaskMode::Light => Err(format!("{} is light: talk to its agent with send_to_pane, or fork_task it.", task.title())),
        }
    }

    /// A workspace by "name" (this machine, else a paired one's) or "machine/name".
    pub(super) fn find_workspace(&self, target: &str, cx: &App) -> Result<Place, String> {
        let s = self.state.read(cx);
        let target = target.trim().trim_start_matches('@');
        if let Some(w) = s.workspace_named(target) {
            return Ok(Place::Local(w.id.clone(), w.name.clone()));
        }
        // An @mention token: "my-app", "mac-mini/web".
        let wanted = target.to_lowercase();
        if let Some(w) = s.workspaces.iter().filter(|w| w.is_user_workspace()).find(|w| slug(&w.name) == wanted) {
            return Ok(Place::Local(w.id.clone(), w.name.clone()));
        }
        if let Some((m, n)) = wanted.split_once('/')
            && let Some(connect) = crate::connect::get()
        {
            for p in connect.peers().into_iter().filter(|p| slug(&p.name) == m) {
                if let Some((_, wname)) = self.connect.mirrors.get(&p.peer_id).and_then(|x| x.workspaces.iter().find(|(_, w)| slug(w) == n)) {
                    return Ok(Place::Remote { peer: p.peer_id.clone(), machine: p.name.clone(), workspace: wname.clone() });
                }
            }
        }
        let (machine, name) = match target.split_once('/') {
            Some((m, n)) if !m.trim().is_empty() && !n.trim().is_empty() => (Some(m.trim()), n.trim()),
            _ => (None, target),
        };
        let peers: Vec<(String, String)> = match machine {
            Some(m) => {
                let (peer, pname, _) = self.machine(m)?;
                vec![(peer, pname)]
            }
            None => crate::connect::get().map(|c| c.peers().into_iter().map(|p| (p.peer_id, p.name)).collect()).unwrap_or_default(),
        };
        let mut hits = Vec::new();
        for (peer, pname) in &peers {
            if let Some(m) = self.connect.mirrors.get(peer)
                && let Some((_, wname)) = m.workspaces.iter().find(|(_, n)| n.eq_ignore_ascii_case(name))
            {
                hits.push(Place::Remote { peer: peer.clone(), machine: pname.clone(), workspace: wname.clone() });
            }
        }
        match hits.len() {
            1 => Ok(hits.remove(0)),
            0 => Err(format!("No workspace “{target}”. list_workspaces lists them.")),
            _ => Err(format!("“{target}” is on several machines: say which, as machine/{name}.")),
        }
    }
}

/// A light task's stage from its agents' status: running while one works, needs-you while one
/// asks, checking once they're done (the conductor then checks and sets ready or failed).
pub fn light_stage(current: Stage, statuses: &[AgentStatus]) -> Option<Stage> {
    let next = if statuses.contains(&AgentStatus::NeedsInput) {
        Stage::NeedsYou
    } else if statuses.contains(&AgentStatus::Working) {
        Stage::Running
    } else if matches!(current, Stage::Running | Stage::NeedsYou) && statuses.contains(&AgentStatus::Done) {
        Stage::Checking
    } else if current == Stage::NeedsYou && !statuses.is_empty() {
        // Answered, and not working (yet): back to running.
        Stage::Running
    } else {
        return None;
    };
    (next != current).then_some(next)
}

/// Where a task runs.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Place {
    /// This machine's workspace: (id, name).
    Local(String, String),
    Remote { peer: String, machine: String, workspace: String },
}

/// Maps a remote session's mirror status to the corresponding open `HomeTask::stage`.
pub(super) fn stage_from_remote_status(status: AgentStatus, current: Option<Stage>) -> Stage {
    match status {
        AgentStatus::Working => Stage::Running,
        AgentStatus::NeedsInput => Stage::NeedsYou,
        AgentStatus::Error => Stage::Failed,
        AgentStatus::Done => Stage::Ready,
        AgentStatus::Idle => match current {
            Some(Stage::Ready) => Stage::Ready,
            _ => Stage::Running,
        },
    }
}

/// Builds the `pane.new` request for a direct user-started remote thread (Welcome / `+ New thread` /
/// remote workspace `+`). Preserves the user's provider, model, effort, worktree, and plain prompt
/// without adding `"role": "task"` or `fork_brief`.
pub(super) fn direct_remote_pane_new_msg(
    workspace_id: &str,
    provider: &str,
    prompt: &str,
    worktree: Option<bool>,
    worktree_branch: Option<&str>,
    model: Option<&str>,
    effort: Option<&str>,
    mode: Option<&str>,
    attachments: &[crate::code::state::Attachment],
) -> Value {
    let mut msg = json!({
        "t": "pane.new",
        "workspaceId": workspace_id,
        "provider": provider,
    });
    let trimmed = prompt.trim();
    if !trimmed.is_empty() {
        msg["text"] = json!(trimmed);
    }
    if let Some(wt) = worktree {
        msg["worktree"] = json!(wt);
    }
    // Only with a worktree of its own: the branch the user named for it.
    if let Some(b) = worktree_branch.map(str::trim).filter(|b| !b.is_empty()).filter(|_| worktree != Some(false)) {
        msg["worktreeBranch"] = json!(b);
    }
    if let Some(m) = model.map(str::trim).filter(|m| !m.is_empty()) {
        msg["model"] = json!(m);
    }
    if let Some(e) = effort.map(str::trim).filter(|e| !e.is_empty() && *e != "default") {
        msg["effort"] = json!(e);
    }
    // Only WinferCode chats take a permission mode and files.
    if provider == "winfer" {
        if let Some(m) = mode.map(str::trim).filter(|m| !m.is_empty()) {
            msg["mode"] = json!(m);
        }
        if !attachments.is_empty() {
            msg["attachments"] = crate::code::state::attachments_to_json(attachments);
        }
    }
    msg
}

/// Builds the `spawn_agent` args for a Home-orchestrated remote task (`start_task`).
#[cfg_attr(not(test), allow(dead_code))]
pub(super) fn remote_spawn_args(task: &HomeTask, prompt: &str, workspace: &str, orch_model: Option<&str>) -> Value {
    let trimmed = prompt.trim();
    let title = if task.goal.trim().is_empty() {
        format!("{} · New thread", task.title())
    } else {
        format!("{} · {}", task.title(), task.goal)
    };
    let mut args = json!({
        "provider": "winfer",
        "worktree": false,
        "workspace": workspace,
        "role": "task",
        "title": title,
        "model": orch_model,
    });
    if !trimmed.is_empty() {
        args["prompt"] = json!(fork_brief(task, trimmed));
    }
    args
}

/// The first message a task's orchestrator gets.
fn fork_brief(task: &HomeTask, context: &str) -> String {
    let context = context.trim();
    let mut text = if task.goal.trim().is_empty() {
        format!("[Home] {}", task.title())
    } else {
        format!("[Home] {}: {}", task.title(), task.goal)
    };
    if let Some(agent) = &task.agent {
        text.push_str(&format!("\n\nStart this task's agents with provider \"{agent}\" (the user's choice)."));
    }
    if let Some(model) = &task.model {
        let effort = task.effort.as_ref().map(|e| format!(", effort {e}")).unwrap_or_default();
        let why = if task.model_note.is_empty() { String::new() } else { format!(" ({})", task.model_note) };
        text.push_str(&format!("\nRun its agents on model {model}{effort}{why}; switch them mid-run when your model guide says so."));
    }
    if !context.is_empty() {
        text.push_str(&format!("\n\n{context}"));
    }
    text
}

/// The conductor's working folder: a scratch folder of its own, not a project.
pub(super) fn home_dir() -> String {
    let dir = crate::backend::data_dir().join("home");
    let _ = std::fs::create_dir_all(&dir);
    dir.to_string_lossy().into_owned()
}


/// UI tools that change where the user is looking. Only the Home conductor may run them
/// (because the user asked); everything else an orchestrator runs stays in the background.
/// Tools the conductor runs to show the user something: the view stays where it took them.
const NAVIGATION_TOOLS: &[&str] = &[
    "switch_workspace", "create_workspace", "open_settings", "set_theme", "show_shortcuts", "toggle_sidebar", "toggle_browser", "show_side_panel", "show_overview", "show_history", "open_url", "usage_status",
    "zoom_pane", "set_layout", "equalize_panes", "focus_attention", "show_progress", "review_work", "show_changes", "archive_pane", "show_archive", "open_file", "browser_close_tab", "pick_element",
];

/// Whether an orchestrator's `tool` may change what the user sees: the navigation tools, and
/// `focus_pane` from the conductor (it only calls it when the user wants to see a pane).
pub(super) fn navigates(tool: &str, conductor: bool) -> bool {
    conductor && (NAVIGATION_TOOLS.contains(&tool) || tool == "focus_pane")
}

/// What the user is looking at, kept while an orchestrator's action runs in its workspace.
pub(super) struct UserFocus {
    workspace: String,
    pane: Option<String>,
    view: View,
}

impl UserFocus {
    pub(super) fn restore(self, s: &mut AppState) {
        s.active_workspace_id = self.workspace;
        // A pane the user had focused may have been closed by the action.
        s.focused_pane_id = self.pane.filter(|p| s.pane(p).is_some()).or_else(|| s.active().and_then(|w| w.panes.first()).map(|p| p.id.clone()));
        s.set_view(self.view);
    }
}

/// Points the commands at `ws_id` (as if it were on screen) without touching the sidebar;
/// `UserFocus::restore` puts the user's workspace, pane and view back.
pub(super) fn scope_to_workspace(s: &mut AppState, ws_id: &str) -> UserFocus {
    let saved = UserFocus { workspace: s.active_workspace_id.clone(), pane: s.focused_pane_id.clone(), view: s.view() };
    if s.active_workspace_id != ws_id {
        s.active_workspace_id = ws_id.to_string();
        s.focused_pane_id = s.active().and_then(|w| w.panes.first()).map(|p| p.id.clone());
    }
    saved
}

/// Whether the user typed a message (not an app event) after the message a card is anchored to.
/// An anchor that isn't found counts as typed: the card then stays and a new one is added.
fn typed_after_anchor(items: &[Item], anchor: &str) -> bool {
    let Some(from) = items.iter().rposition(|i| matches!(i, Item::User { text, .. } if text.contains(anchor))) else { return true };
    items[from + 1..].iter().any(|i| matches!(i, Item::User { text, .. } if !text.starts_with("[winfer]")))
}

/// Adds `card`; returns the cards dropped (their patch files are to be deleted). Identical
/// summary: the old card goes and the new one is added last. Otherwise the task's latest card,
/// if it is the newest card and `typed_after(it)` is false, is updated in place (id kept).
fn merge_change_card(changes: &mut Vec<ChangeCard>, card: ChangeCard, typed_after: &dyn Fn(&ChangeCard) -> bool) -> Vec<ChangeCard> {
    let mut dropped = Vec::new();
    changes.retain(|c| {
        let same = c.task_id == card.task_id && c.summary == card.summary;
        if same {
            dropped.push(c.clone());
        }
        !same
    });
    match changes.last_mut() {
        Some(last) if dropped.is_empty() && last.task_id == card.task_id && !typed_after(last) => {
            let old = std::mem::replace(&mut last.patch, card.patch);
            last.summary = card.summary;
            last.anchor = card.anchor;
            last.title = card.title;
            last.task = card.task;
            dropped.extend(old.map(|patch| ChangeCard { patch: Some(patch), ..Default::default() }));
        }
        _ => changes.push(card),
    }
    dropped
}

#[cfg(test)]
mod tests {
    use super::{merge_change_card, typed_after_anchor, ChangeCard, AppState, saved_session, session_to_keep, set_session, AgentStatus, HomeTask, Item, Mirror, Origin, Stage, TaskMode, Watch, all_merged, answer_of, ended_answer, speaks_reply, finished, free_number, new_task_id, CONDUCTOR_ROLE, END_VOICE_MODE, remote_pane_open, reopen, current_step, Activity, Shown, chat_activity, ended_activity, pane_activity, shown_stage, find_task, fork_brief, home_tools, light_stage, listed_tasks, pane_event, ui_tools};
    use serde_json::json;

    fn user(text: &str) -> Item {
        Item::User { key: String::new(), text: text.into(), at: 1, images: Vec::new() }
    }
    fn said(text: &str) -> Item {
        Item::Text { key: String::new(), text: text.into(), streaming: false }
    }
    fn tool(title: &str, ended: Option<u64>) -> Item {
        Item::Tool { key: String::new(), name: "Bash".into(), title: title.into(), input: json!({}), output: String::new(), ok: None, diff: None, started: 0, ended }
    }
    fn card(id: &str, task: &str, ins: u64, anchor: &str) -> ChangeCard {
        ChangeCard { id: id.into(), anchor: anchor.into(), task_id: task.into(), summary: winfer_core::change_summary::Summary { insertions: ins, ..Default::default() }, patch: Some(format!("{id}.diff")), ..Default::default() }
    }
    #[test]
    fn same_task_back_to_back_updates_one_card() {
        let mut v = vec![card("a", "t2", 194, "e1")];
        let dropped = merge_change_card(&mut v, card("b", "t2", 241, "e2"), &|_| false);
        assert_eq!(v.len(), 1);
        assert_eq!((v[0].id.as_str(), v[0].summary.insertions, v[0].anchor.as_str(), v[0].patch.as_deref()), ("a", 241, "e2", Some("b.diff")));
        assert_eq!(dropped.len(), 1);
        assert_eq!(dropped[0].patch.as_deref(), Some("a.diff"));
    }
    #[test]
    fn other_task_or_typed_message_in_between_adds_a_card() {
        let mut v = vec![card("a", "t2", 1, "e1"), card("c", "t3", 5, "e2")];
        merge_change_card(&mut v, card("b", "t2", 2, "e3"), &|_| false);
        assert_eq!(v.len(), 3);
        let mut v = vec![card("a", "t2", 1, "e1")];
        merge_change_card(&mut v, card("b", "t2", 2, "e3"), &|_| true);
        assert_eq!(v.len(), 2);
    }
    #[test]
    fn identical_summary_moves_the_card() {
        let mut v = vec![card("a", "t2", 1, "e1"), card("c", "t3", 5, "e2")];
        let dropped = merge_change_card(&mut v, card("b", "t2", 1, "e3"), &|_| false);
        assert_eq!(v.iter().map(|c| c.id.as_str()).collect::<Vec<_>>(), ["c", "b"]);
        assert_eq!(dropped.len(), 1);
    }
    #[test]
    fn typed_message_detection_ignores_app_events() {
        let items = [user("[winfer] Task 2 finished."), said("ok"), user("[winfer] Task 2 finished again.")];
        assert!(!typed_after_anchor(&items, "Task 2 finished."));
        let items = [user("[winfer] Task 2 finished."), user("more please")];
        assert!(typed_after_anchor(&items, "Task 2 finished."));
        assert!(typed_after_anchor(&items, "missing"));
    }
    #[test]
    fn a_welcome_prompt_gets_a_short_one_line_goal() {
        use super::goal_from_prompt;
        assert_eq!(goal_from_prompt("  Fix the login redirect\n\nIt loops after logout."), "Fix the login redirect");
        assert_eq!(goal_from_prompt("\n\nsecond line wins"), "second line wins");
        let long = "word ".repeat(40);
        let g = goal_from_prompt(&long);
        assert!(g.chars().count() <= 81 && g.ends_with("word…"), "{g}");
    }
    #[test]
    fn a_welcome_task_is_new_even_when_an_open_task_has_the_same_goal() {
        // It takes the next free number and a fresh id; nothing matches the open task on topic.
        let open = HomeTask { id: new_task_id(1), number: 1, goal: "Fix login redirect".into(), stage: Stage::Running, ..Default::default() };
        let tasks = [open];
        let number = free_number(&tasks);
        assert_eq!(number, 2);
        assert_ne!(new_task_id(number), tasks[0].id);
    }
    #[test]
    fn keeps_the_chat_to_resume_after_a_restart() {
        // Just started (or a resume that failed): what's saved stays.
        assert_eq!(session_to_keep(None, "new", false), None);
        assert_eq!(session_to_keep(Some("new"), "new", false), None);
        // A message was said in it (or it was resumed): keep it.
        assert_eq!(session_to_keep(None, "a", true), Some(Some("a".into())));
        // The user started a new chat in it: forget the old one.
        assert_eq!(session_to_keep(Some("a"), "b", false), Some(None));
    }

    #[test]
    fn the_conductor_session_survives_a_save_and_restore() {
        let mut state = AppState::default();
        state.hydrate(json!({ "workspaces": [crate::model::Workspace { id: "w".into(), ..Default::default() }], "ui": { "home": { "nextTask": 3 } } }));
        set_session(&mut state.rest, false, Some("77342bb9a276"));
        let saved = state.snapshot();
        let mut restored = AppState::default();
        restored.hydrate(saved);
        assert_eq!(saved_session(&restored.rest, false).as_deref(), Some("77342bb9a276"));
        assert_eq!(restored.rest["home"]["nextTask"], 3);
        set_session(&mut restored.rest, false, None);
        assert_eq!(saved_session(&restored.rest, false), None);

        let task = HomeTask { session: Some("abc".into()), ..Default::default() };
        let back: HomeTask = serde_json::from_value(serde_json::to_value(&task).unwrap()).unwrap();
        assert_eq!(back.session.as_deref(), Some("abc"));
    }

    #[test]
    fn only_an_event_s_answer_is_read_aloud() {
        // A message typed in Home's chat: its answer is shown, never spoken.
        let (origin, answer) = ended_answer(&[user("what's running?"), said("Two agents, both on Opus.")]);
        assert_eq!((origin, answer.as_deref()), (Some(Origin::Typed), Some("Two agents, both on Opus.")));
        assert!(!speaks_reply(origin));
        // An app event: Home's answer is what's said.
        let (origin, answer) = ended_answer(&[user("[winfer] Task 3 · api/1 (Codex) finished."), said("Task 3 is done, sir.")]);
        assert_eq!((origin, answer.as_deref()), (Some(Origin::Event), Some("Task 3 is done, sir.")));
        assert!(speaks_reply(origin));
        // A voice request was spoken as it streamed.
        assert!(!speaks_reply(Some(Origin::Voice)));
        // A typed message sent while an event's turn ran waits for the next turn: the turn that
        // ended was the event's, with its own answer.
        let (origin, answer) = ended_answer(&[user("[winfer] Pane 2 finished."), said("Pane 2 is done."), user("typed meanwhile")]);
        assert_eq!((origin, answer.as_deref()), (Some(Origin::Event), Some("Pane 2 is done.")));
    }

    fn task(n: u32) -> HomeTask {
        HomeTask { id: format!("t{n}"), number: n, goal: "Fix it".into(), workspace: "api".into(), ..Default::default() }
    }

    #[test]
    fn the_answer_is_what_it_said_after_its_last_tool() {
        let items = [user("old"), said("old answer"), user("What changed?"), said("Let me check git."), tool("git log -3", Some(2)), said("The last commit adds telemetry."), said("It's on main.")];
        assert_eq!(answer_of(&items).as_deref(), Some("The last commit adds telemetry. It's on main."));
        assert_eq!(answer_of(&[user("x"), said("Starting three agents."), tool("spawn", Some(1))]).as_deref(), Some("Starting three agents."));
        assert_eq!(answer_of(&[user("x"), tool("spawn", Some(1))]), None);
    }

    #[test]
    fn silence_is_not_passed_on() {
        assert_eq!(answer_of(&[user("[winfer] Pane 2 finished."), tool("read", Some(1)), said("[silent]")]), None);
        assert_eq!(answer_of(&[user("x"), said(" [SILENT]. ")]), None);
    }

    #[test]
    fn the_step_is_the_running_tool() {
        assert_eq!(current_step(&[tool("git log", Some(1)), tool("cargo test", None)]).as_deref(), Some("cargo test"));
        assert_eq!(current_step(&[tool("git log", Some(1))]), None);
    }

    #[test]
    fn panes_report_settled_changes_only() {
        let mut w = Watch::new(AgentStatus::Idle);
        assert_eq!(w.tick(AgentStatus::Working), None);
        assert_eq!(w.tick(AgentStatus::Done), None);
        assert_eq!(w.tick(AgentStatus::Working), None);
        assert_eq!(w.tick(AgentStatus::Done), None);
        assert_eq!(w.tick(AgentStatus::Done), Some("finished"));
        assert_eq!(w.tick(AgentStatus::Done), None);
        let mut w = Watch::new(AgentStatus::Done);
        assert_eq!(w.tick(AgentStatus::Idle), None);
        assert_eq!(w.tick(AgentStatus::Idle), None);
        let mut w = Watch::new(AgentStatus::Working);
        assert_eq!(w.tick(AgentStatus::NeedsInput), None);
        assert_eq!(w.tick(AgentStatus::NeedsInput), Some("needs input"));
        assert_eq!(w.tick(AgentStatus::Error), None);
        assert_eq!(w.tick(AgentStatus::Error), Some("hit an error"));
    }

    #[test]
    fn events_name_the_task_and_pane() {
        assert_eq!(pane_event(None, "pane 2", "Claude Code", Some("winfer/api"), "finished", None), "[winfer] Pane 2 (Claude Code, branch winfer/api) finished.");
        assert_eq!(pane_event(Some(&task(3)), "api/1", "Codex", None, "needs input", Some(" Allow edit? ")), "[winfer] Task 3 · api/1 (Codex) needs input: Allow edit?");
    }

    #[test]
    fn open_tasks_are_listed_first_newest_first() {
        let mut tasks: Vec<HomeTask> = (1..=14).map(|n| HomeTask { updated: n.into(), ..task(n) }).collect();
        tasks[13].stage = Stage::Merged;
        tasks[1].stage = Stage::Cancelled;
        let numbers: Vec<u32> = listed_tasks(&tasks).iter().map(|t| t.number).collect();
        assert_eq!(numbers, [13, 12, 11, 10, 9, 8, 7, 6, 5, 4, 3, 1]);
        tasks.truncate(3);
        assert_eq!(listed_tasks(&tasks).iter().map(|t| t.number).collect::<Vec<_>>(), [3, 1, 2]);
    }

    #[test]
    fn tasks_are_found_by_number_or_id() {
        let tasks = [task(1), task(12)];
        assert_eq!(find_task(&tasks, &json!(12)).map(|t| t.number), Some(12));
        assert_eq!(find_task(&tasks, &json!("Task 1")).map(|t| t.number), Some(1));
        assert_eq!(find_task(&tasks, &json!("t12")).map(|t| t.number), Some(12));
        assert_eq!(find_task(&tasks, &json!("task 3")), None);
    }

    #[test]
    fn numbers_count_over_open_tasks_only() {
        assert_eq!(free_number(&[]), 1);
        let mut tasks = vec![task(1), task(2), task(4)];
        assert_eq!(free_number(&tasks), 3);
        tasks[0].stage = Stage::Merged;
        assert_eq!(free_number(&tasks), 1);
        for t in &mut tasks {
            t.stage = Stage::Cancelled;
        }
        assert_eq!(free_number(&tasks), 1);
        let (a, b) = (new_task_id(1), new_task_id(1));
        assert!(a.starts_with("t1-") && a != b);
    }

    #[test]
    fn a_number_means_the_open_task() {
        let mut old = task(1);
        old.stage = Stage::Merged;
        old.updated = 9;
        let mut new = task(1);
        new.id = "t1-abc".into();
        let mut tasks = vec![old, new];
        for key in [json!(1), json!("Task 1"), json!("t1"), json!("t1-abc")] {
            assert_eq!(find_task(&tasks, &key).map(|t| t.id.as_str()), Some("t1-abc"), "{key}");
        }
        // Both done: the latest.
        tasks[1].stage = Stage::Cancelled;
        assert_eq!(find_task(&tasks, &json!(1)).map(|t| t.id.as_str()), Some("t1"));
    }

    #[test]
    fn a_reopened_task_leaves_a_taken_number() {
        let mut old = task(1);
        old.stage = Stage::Merged;
        old.merged = vec!["/a".into()];
        let mut new = task(1);
        new.id = "t1-abc".into();
        let mut tasks = vec![old, new];
        reopen(&mut tasks, "t1");
        assert_eq!((tasks[0].number, tasks[0].merged.len(), tasks[1].number), (2, 0, 1));
    }

    #[test]
    fn light_tasks_follow_their_agent() {
        use AgentStatus::*;
        // Started, not working yet (a shell, or before its first turn): stays running.
        assert_eq!(light_stage(Stage::Running, &[Idle]), None);
        assert_eq!(light_stage(Stage::Running, &[Working]), None);
        assert_eq!(light_stage(Stage::Running, &[NeedsInput]), Some(Stage::NeedsYou));
        assert_eq!(light_stage(Stage::NeedsYou, &[Working]), Some(Stage::Running));
        assert_eq!(light_stage(Stage::Running, &[Done]), Some(Stage::Checking));
        // The conductor's own calls (checking, ready) aren't undone by an idle agent.
        assert_eq!(light_stage(Stage::Checking, &[Idle]), None);
        assert_eq!(light_stage(Stage::Checking, &[Done]), None);
        assert_eq!(light_stage(Stage::Checking, &[Working]), Some(Stage::Running));
    }

    /// What a light task's card shows after a tick with its agents at `statuses`.
    fn light_shows(current: Stage, statuses: &[AgentStatus]) -> Shown {
        let stage = light_stage(current, statuses).unwrap_or(current);
        let units: Vec<Activity> = statuses.iter().map(|s| pane_activity(*s, None, false)).collect();
        shown_stage(stage, &units, false)
    }

    #[test]
    fn light_cards_run_only_while_their_agent_works() {
        use AgentStatus::*;
        assert_eq!(light_shows(Stage::Running, &[Working]), Shown::Stage(Stage::Running));
        assert_eq!(light_shows(Stage::Running, &[NeedsInput]), Shown::Stage(Stage::NeedsYou));
        assert_eq!(light_shows(Stage::Running, &[Error]), Shown::Stage(Stage::Failed));
        assert_eq!(light_shows(Stage::Running, &[Error, Working]), Shown::Stage(Stage::Running));
        assert_eq!(light_shows(Stage::Running, &[Idle, Idle]), Shown::Idle);
        assert_eq!(light_shows(Stage::Running, &[]), Shown::Idle);
        // Done moves it to checking, which only spins while someone checks.
        assert_eq!(light_stage(Stage::Running, &[Done]), Some(Stage::Checking));
        assert_eq!(shown_stage(Stage::Checking, &[Activity::Quiet, Activity::Working], false), Shown::Stage(Stage::Checking));
        assert_eq!(light_shows(Stage::Running, &[Done]), Shown::Idle);
        // A usage limit, whatever the status says it ended as.
        for status in [Idle, Done, Error] {
            let shown = shown_stage(Stage::Running, &[pane_activity(status, None, true)], false);
            assert_eq!((shown, shown.label(), shown.spins()), (Shown::Paused, "Paused", false), "{status:?}");
        }
        // WinferCode paused on the limit while its status still says working.
        assert_eq!(pane_activity(Working, Some(Activity::Limited), false), Activity::Limited);
        assert_eq!(pane_activity(Working, None, true), Activity::Working);
    }

    #[test]
    fn a_just_started_task_keeps_its_stage_for_a_moment() {
        for stage in [Stage::Planning, Stage::Running, Stage::Checking] {
            assert_eq!(shown_stage(stage, &[Activity::Quiet], true), Shown::Stage(stage));
            assert_eq!(shown_stage(stage, &[Activity::Quiet], false), Shown::Idle);
        }
        assert_eq!(shown_stage(Stage::Running, &[Activity::Limited], true), Shown::Paused);
        assert_eq!(shown_stage(Stage::Running, &[Activity::Failed], true), Shown::Stage(Stage::Failed));
        for stage in [Stage::NeedsYou, Stage::Ready, Stage::Merged, Stage::Failed, Stage::Cancelled] {
            for unit in [Activity::Working, Activity::Limited, Activity::Failed, Activity::Quiet] {
                assert_eq!(shown_stage(stage, &[unit], false), Shown::Stage(stage));
            }
        }
    }

    #[test]
    fn forked_cards_follow_the_orchestrator_and_its_workers() {
        use Activity::{Limited, Quiet, Working};
        let running = Shown::Stage(Stage::Running);
        let idle_worker = pane_activity(AgentStatus::Idle, None, false);
        let done_worker = pane_activity(AgentStatus::Done, None, false);
        assert_eq!(shown_stage(Stage::Running, &[idle_worker, done_worker, Working], false), running);
        let limit = [user("go"), Item::Notice { key: String::new(), text: "You've hit your 5-hour limit · resets 5pm".into(), error: true }];
        assert_eq!(ended_activity(&limit), Limited);
        let shown = shown_stage(Stage::Running, &[idle_worker, Limited], false);
        assert_eq!((shown, shown.spins()), (Shown::Paused, false));
        // After a restart: no orchestrator session, dormant workers.
        let shown = shown_stage(Stage::Running, &[idle_worker, Quiet], false);
        assert_eq!((shown, shown.spins()), (Shown::Idle, false));
        // A worker resumes.
        let resumed = pane_activity(AgentStatus::Working, None, false);
        assert_eq!(shown_stage(Stage::Running, &[resumed, Limited], false), running);
    }

    #[test]
    fn a_chats_last_turn_says_how_it_ended() {
        let error = |text: &str| Item::Notice { key: String::new(), text: text.into(), error: true };
        assert_eq!(ended_activity(&[user("x"), error("API error 500")]), Activity::Failed);
        assert_eq!(ended_activity(&[user("x"), said("You've hit your weekly limit")]), Activity::Limited);
        // Recovered since: a later reply, or a new message.
        assert_eq!(ended_activity(&[user("x"), error("API error 500"), said("Done.")]), Activity::Quiet);
        assert_eq!(ended_activity(&[user("x"), error("Usage limit reached"), user("continue")]), Activity::Quiet);

        let mut st = super::CodeState::default();
        st.busy = true;
        assert_eq!(chat_activity(&st, true), Activity::Working);
        st.paused_until = Some(1);
        assert_eq!(chat_activity(&st, true), Activity::Limited);
    }

    #[test]
    fn tasks_run_as_winfer_code_unless_set() {
        use super::home_settings;
        let mut s = winfer_core::model::AppState::default();
        let winfer = winfer_backend::providers::builtin().iter().find(|p| p.id == "winfer").cloned().unwrap();
        s.providers = vec![winfer_core::model::AgentProvider { info: winfer, installed: true }];
        assert_eq!(home_settings(&s).task_agent.as_deref(), Some("winfer"));
        s.rest.insert("home".into(), json!({ "taskAgent": "codex" }));
        assert_eq!(home_settings(&s).task_agent.as_deref(), Some("codex"));
        s.rest.insert("home".into(), json!({ "taskAgent": "auto" }));
        assert!(!home_settings(&s).brief, "Home stays quiet unless asked to brief");
        assert_eq!(home_settings(&s).task_agent, None);
        // Not installed: the orchestrators pick rather than fail.
        s.rest.clear();
        s.providers[0].installed = false;
        assert_eq!(home_settings(&s).task_agent, None);
    }

    #[test]
    fn the_brief_names_the_tasks_agent() {
        let mut t = task(4);
        assert!(!fork_brief(&t, "").contains("provider"));
        t.agent = Some("codex".into());
        assert!(fork_brief(&t, "ctx").contains("provider \"codex\""));
        assert!(!fork_brief(&t, "").contains("model"));
        t.model = Some("agy/gemini-4-neon".into());
        t.effort = Some("low".into());
        t.model_note = "lots of logs to read".into();
        assert!(fork_brief(&t, "").contains("model agy/gemini-4-neon, effort low (lots of logs to read)"));
    }

    #[test]
    fn the_routing_guide_covers_the_families() {
        // Hidden from the user, but every orchestrator's system prompt carries it.
        for needle in ["claude/", "codex/", "agy/", "set_task_model", "list_models", "usage"] {
            assert!(super::ROUTING.contains(needle), "{needle}");
        }
    }

    #[test]
    fn stages_parse_loosely() {
        assert_eq!(Stage::parse("Needs you"), Some(Stage::NeedsYou));
        assert_eq!(Stage::parse(" ready"), Some(Stage::Ready));
        assert_eq!(Stage::parse("nope"), None);
        assert!(!Stage::Merged.open() && Stage::Ready.open());
    }

    #[test]
    fn done_tasks_go_once_nothing_is_left() {
        let mut t = task(1);
        t.panes = vec!["p".into()];
        t.worktrees = vec!["/w".into()];
        let (yes, no) = (|_: &str| true, |_: &str| false);
        // Open tasks stay, whatever is left of them.
        assert!(!finished(&t, no, no, false));
        for stage in [Stage::Merged, Stage::Cancelled] {
            t.stage = stage;
            assert!(finished(&t, no, no, false));
            assert!(!finished(&t, yes, no, false), "an agent pane is open");
            assert!(!finished(&t, no, yes, false), "a worktree is left");
            assert!(!finished(&t, no, no, true), "its orchestrator elsewhere is open");
        }
        // However old, one with leftovers is still saved with its worktrees.
        let saved: HomeTask = serde_json::from_value(serde_json::to_value(&t).unwrap()).unwrap();
        assert_eq!(saved.worktrees, t.worktrees);
    }

    #[test]
    fn tasks_are_merged_once_every_worktree_is_in_or_gone() {
        let mut t = task(1);
        t.worktrees = vec!["/a".into(), "/b".into()];
        assert!(!all_merged(&t, |_| false), "nothing was merged");
        t.merged = vec!["/a".into()];
        assert!(!all_merged(&t, |_| true), "/b isn't in yet");
        assert!(all_merged(&t, |w| w == "/a"), "/b was discarded");
        t.merged.push("/b".into());
        assert!(all_merged(&t, |_| true));
    }

    #[test]
    fn remote_panes_are_open_until_their_machine_says_otherwise() {
        let mut t = task(3);
        assert!(!remote_pane_open(&t, None, false), "not a remote task");
        t.mode = TaskMode::Remote;
        t.remote_pane = Some("r".into());
        assert!(remote_pane_open(&t, None, false), "offline: unknown");
        let mut mirror = Mirror { loaded: true, ..Default::default() };
        assert!(!remote_pane_open(&t, Some(&mirror), false));
        let pane = super::super::connect_ui::RemotePane { id: "r".into(), title: "Task 3 · fix it".into(), workspace: "web".into(), workspace_id: "w".into(), archived: false, cwd: String::new(), provider: "winfer".into(), status: AgentStatus::Idle, message: None, request_kind: None, request_text: None, reply: None, branch: None, worktree_path: None, local_only: false, head: None, parent: None, setup: None, model: None, background: Vec::new(), orchestrator: false, screen: false, order: None };
        mirror.panes.push(pane);
        assert!(remote_pane_open(&t, Some(&mirror), false));
        // Not seen yet: found by its title, or still starting.
        t.remote_pane = None;
        assert!(remote_pane_open(&t, Some(&mirror), false));
        // An earlier Task 3's orchestrator isn't this one.
        t.earlier_panes = vec!["r".into()];
        assert!(!remote_pane_open(&t, Some(&mirror), false));
        mirror.panes.clear();
        assert!(!remote_pane_open(&t, Some(&mirror), false));
        assert!(remote_pane_open(&t, Some(&mirror), true));
    }

    #[test]
    fn tasks_round_trip_through_the_saved_state() {
        let mut t = task(4);
        t.mode = TaskMode::Remote;
        t.stage = Stage::NeedsYou;
        let v = serde_json::to_value(&t).unwrap();
        assert_eq!(v["mode"], "remote");
        assert_eq!(v["stage"], "needs-you");
        assert_eq!(serde_json::from_value::<HomeTask>(v).unwrap(), t);
        // Older or partial entries still load.
        assert_eq!(serde_json::from_value::<HomeTask>(json!({ "id": "t1", "number": 1 })).unwrap().stage, Stage::Planning);
    }

    #[test]
    fn related_tasks_are_detected_and_hinted() {
        use super::{reuse_hint, reuse_note, topics_overlap};
        assert!(topics_overlap("Fix login redirect bug", "login redirect loops after logout"));
        assert!(topics_overlap("Dark mode", "Add dark mode toggle to settings"));
        assert!(!topics_overlap("Bump serde dependency", "Fix login redirect bug"));
        assert!(!topics_overlap("", "anything"));
        assert_eq!(reuse_hint(&[]), None);
        let h = reuse_hint(&[("Task 2".into(), vec!["api/3".into()]), ("Task 4".into(), vec![])]).unwrap();
        assert!(h.contains("Task 2 (idle: api/3)") && h.contains("Task 4 (no idle agent)") && h.contains("task_say") && h.contains("new: true"));
        assert_eq!(reuse_note(&[]), None);
        assert_eq!(reuse_note(&["idle", "done"]), Some("idle: can take follow-ups"));
        assert_eq!(reuse_note(&["working", "idle"]), Some("some agents idle: can take follow-ups"));
        assert_eq!(reuse_note(&["working"]), None);
        let schema = home_tools(true, None).into_iter().find(|t| t["name"] == "start_task").unwrap();
        assert!(schema["inputSchema"]["properties"]["new"].is_object());
    }

    #[test]
    fn tool_sets_differ_by_role() {
        let names = |c: bool| home_tools(c, None).iter().map(|t| t["name"].as_str().unwrap().to_string()).collect::<Vec<_>>();
        assert!(names(true).contains(&"start_task".to_string()));
        assert!(!names(false).contains(&"start_task".to_string()));
        assert!(names(true).contains(&END_VOICE_MODE.to_string()) && !names(false).contains(&END_VOICE_MODE.to_string()));
        assert!(CONDUCTOR_ROLE.contains(END_VOICE_MODE) && CONDUCTOR_ROLE.contains("beende Aufgabe 2"));
        assert!(names(false).contains(&"update_task".to_string()));
        // Both pick and switch models; only the conductor names the task.
        for c in [true, false] {
            assert!(names(c).contains(&"list_models".to_string()) && names(c).contains(&"set_task_model".to_string()));
        }
        let required = |c: bool| home_tools(c, None).into_iter().find(|t| t["name"] == "set_task_model").unwrap()["inputSchema"]["required"].clone();
        assert_eq!(required(true), json!(["task", "reason"]));
        assert_eq!(required(false), json!(["reason"]));
        let ui = ui_tools(&[("claude".into(), "Claude Code".into())]);
        assert!(ui.iter().find(|t| t["name"] == "merge_worktree").unwrap()["inputSchema"]["properties"]["confirmed"].is_object());
    }

    #[test]
    fn orchestrator_actions_stay_in_the_background() {
        use super::{navigates, scope_to_workspace};
        use winfer_core::model::{AddPane, AppState, View};
        let mut s = AppState::new();
        s.seed_home_workspace();
        let mine = s.active_workspace_id.clone();
        let other = s.create_workspace("other", "/tmp/other");
        s.set_active_workspace(&mine);
        s.set_view(View::Home);
        // A task orchestrator spawns into a workspace that isn't on screen.
        let saved = scope_to_workspace(&mut s, &other);
        let a = s.add_pane("shell", AddPane { worktree: Some(false), ..Default::default() });
        let b = s.add_pane("shell", AddPane { worktree: Some(false), ..Default::default() });
        saved.restore(&mut s);
        assert_eq!(s.view(), View::Home);
        assert_eq!(s.active_workspace_id, mine);
        let w = s.workspaces.iter().find(|w| w.id == other).unwrap();
        assert!(w.panes.iter().any(|p| p.id == a) && w.panes.iter().any(|p| p.id == b));
        assert_ne!(s.focused_pane_id.as_deref(), Some(b.as_str()));
        // Focus and zoom land in that workspace without navigating.
        let saved = scope_to_workspace(&mut s, &other);
        s.focus_pane(&a);
        if let Some(w) = s.active_mut() {
            w.zoomed_pane_id = Some(a.clone());
        }
        saved.restore(&mut s);
        assert_eq!((s.view(), s.active_workspace_id.as_str()), (View::Home, mine.as_str()));
        assert_eq!(s.workspaces.iter().find(|w| w.id == other).unwrap().zoomed_pane_id.as_deref(), Some(a.as_str()));
        for t in ["focus_pane", "zoom_pane", "set_layout", "spawn_agent", "spawn_panes"] {
            assert!(!navigates(t, false), "{t}");
        }
        for t in ["spawn_agent", "spawn_panes"] {
            assert!(!navigates(t, true), "{t}");
        }
        // The conductor's focus_pane and navigation tools do navigate: it shows the user things.
        for t in ["focus_pane", "switch_workspace", "zoom_pane", "set_layout", "show_changes", "open_file", "review_work"] {
            assert!(navigates(t, true), "{t}");
        }
        assert!(!navigates("switch_workspace", false));
    }

    #[test]
    fn empty_thread_omits_remote_prompt_handles_fork_brief_and_survives_restart() {
        use super::{RemotePane, fork_brief, goal_from_prompt, remote_spawn_args};

        let empty = HomeTask {
            id: "t5-empty".into(),
            number: 5,
            goal: goal_from_prompt(""),
            workspace: "mac-studio/api".into(),
            mode: TaskMode::Remote,
            stage: Stage::Running,
            ..Default::default()
        };
        assert_eq!(empty.goal, "");
        assert_eq!(empty.title(), "Task 5");

        // Remote spawn with no prompt omits "prompt" (never starts a model turn or spends usage)
        // and titles the pane so `orchestrated_by` still discovers it.
        let args = remote_spawn_args(&empty, "", "api", Some("claude/sonnet"));
        assert!(args.get("prompt").is_none());
        assert_eq!(args["title"], "Task 5 · New thread");
        let rp = RemotePane {
            id: "rp-1".into(),
            title: args["title"].as_str().unwrap().into(),
            workspace: "api".into(),
            workspace_id: "rws-1".into(),
            archived: false,
            cwd: "/api".into(),
            provider: "winfer".into(),
            status: AgentStatus::Idle,
            message: None,
            request_kind: None,
            request_text: None,
            reply: None,
            branch: None,
            worktree_path: None,
            local_only: false,
            head: None,
            parent: None,
            setup: None,
            model: None,
            background: Vec::new(),
            orchestrator: false,
            screen: false,
            order: None,
        };
        assert!(empty.orchestrated_by(&rp));

        // Non-empty prompt still includes the brief.
        let non_empty = HomeTask { goal: "Add health check".into(), ..empty.clone() };
        let args2 = remote_spawn_args(&non_empty, "Add health check", "api", None);
        assert!(args2["prompt"].as_str().is_some_and(|p| p.contains("Add health check")));
        assert_eq!(args2["title"], "Task 5 · Add health check");

        // Fork brief with empty goal never emits a dangling colon.
        assert_eq!(fork_brief(&empty, ""), "[Home] Task 5");
        assert!(fork_brief(&non_empty, "extra").starts_with("[Home] Task 5: Add health check"));

        // Empty HomeTask round-trips through JSON unchanged (restart persistence).
        let round: HomeTask = serde_json::from_value(serde_json::to_value(&empty).unwrap()).unwrap();
        assert_eq!(round.id, "t5-empty");
        assert_eq!(round.goal, "");
        assert_eq!(round.name, "");
        assert_eq!(round.stage, Stage::Running);
    }

    #[test]
    fn direct_remote_pane_new_honors_user_selection_without_task_role_or_fork_brief() {
        use super::{direct_remote_pane_new_msg, stage_from_remote_status};
        let msg = direct_remote_pane_new_msg(
            "ws-1",
            "claude",
            "Fix the cache race",
            Some(true),
            Some("feature/cache"),
            Some("claude/opus"),
            Some("high"),
            Some("yolo"),
            &[],
        );
        assert_eq!(msg["worktreeBranch"], "feature/cache");
        assert!(msg.get("mode").is_none(), "only WinferCode takes a mode");
        assert_eq!(msg["t"], "pane.new");
        assert_eq!(msg["workspaceId"], "ws-1");
        assert_eq!(msg["provider"], "claude");
        assert_eq!(msg["text"], "Fix the cache race");
        assert_eq!(msg["worktree"], true);
        assert_eq!(msg["model"], "claude/opus");
        assert_eq!(msg["effort"], "high");
        assert!(msg.get("role").is_none(), "direct remote threads must not force role=task");

        // Empty prompt omits text and default effort omits effort.
        let empty = direct_remote_pane_new_msg("ws-1", "winfer", "   ", Some(false), Some("ignored"), None, Some("default"), None, &[]);
        assert!(empty.get("mode").is_none());
        assert!(empty.get("worktreeBranch").is_none(), "a shared checkout has no branch to name");
        assert!(empty.get("attachments").is_none());

        let att = crate::code::state::Attachment { name: "a.png".into(), mime: "image/png".into(), data: "QUJD".into(), path: None };
        let rich = direct_remote_pane_new_msg("ws-1", "winfer", "look", None, None, Some("claude/opus"), Some("high"), Some("plan"), std::slice::from_ref(&att));
        assert_eq!(rich["mode"], "plan");
        assert_eq!(rich["attachments"][0]["name"], "a.png");
        assert_eq!(rich["attachments"][0]["data"], "QUJD");
        assert_eq!(crate::code::state::attachments_from_json(&rich["attachments"]), vec![att]);
        assert!(empty.get("text").is_none());
        assert!(empty.get("effort").is_none());
        assert!(empty.get("model").is_none());
        assert_eq!(empty["worktree"], false);

        // Remote status maps cleanly to open task stages.
        assert_eq!(stage_from_remote_status(AgentStatus::Working, None), Stage::Running);
        assert_eq!(stage_from_remote_status(AgentStatus::NeedsInput, None), Stage::NeedsYou);
        assert_eq!(stage_from_remote_status(AgentStatus::Error, None), Stage::Failed);
        assert_eq!(stage_from_remote_status(AgentStatus::Done, None), Stage::Ready);
        assert_eq!(stage_from_remote_status(AgentStatus::Idle, Some(Stage::Ready)), Stage::Ready);
    }
}
