//! Focused thread view: inline collapsible sub-threads card inside the Main conversation,
//! breadcrumb navigation ("workspace / Thread title / Sub-thread name", the title going back to Main),
//! and inline quick-answer / Approve routing.

use crate::theme::{H_CHIP, ICON_SM, R_SM, SP_7, T_MD, T_SM, T_XS};
use crate::ui::kit;
use super::answer::Via;
use super::commands::{Command, PaneRef};
use super::home::{HomeTask, TaskMode};
use super::home_nav::{self, Who};
use super::home_view::machine_chip;
use super::model_badge;
use super::sidebar::monogram_tile;
use super::threads::{SubThread, ThreadItem};
use super::*;
use crate::code::protocol::{Approval, Cmd, Decision};
use crate::code::state::{CodeState, CodeTask};
use crate::ui::code_view::elapsed;
use crate::model::AgentStatus;
use crate::ui::code_view::{Env, spinner};
use gpui_kit::component::tooltip::Tooltip;
use std::hash::{Hash, Hasher};
use winfer_core::jarvis_policy::{ActionClass, shell::classify_shell};
use winfer_core::question::Asked;

/// Events emitted by the inline sub-threads card rendered inside `CodeView`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SubThreadEvent {
    Drill { task_id: String, pane_id: String },
    Approve { pane_id: String, approval_id: String },
    Answer { pane_id: String, ask_key: String, answer: String },
}

/// Inline action offered on a sub-thread row when it is waiting for the user.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum SubThreadActionKind {
    /// Single-select question with short option buttons answered in place (bound to `ask_key`).
    QuickAnswer { ask_key: String, options: Vec<String> },
    /// Non-destructive structured permission request approved in place (bound to `approval_id`).
    Approve { approval_id: String },
    /// Destructive request, terminal prompt without structured approval, multi-question, multi-select,
    /// or free-text prompt: drill in for normal confirmation.
    ReviewInSubThread { label: &'static str },
}

/// Snapshot of one sub-thread row for rendering inside the Main chat's inline card.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SubThreadRow {
    pub pane_id: String,
    pub name: String,
    pub model_name: String,
    /// Its logo (`model_badge::thread_mark`).
    pub mark: String,
    pub status: AgentStatus,
    pub detail: String,
    pub asks: bool,
    pub diff: Option<(u64, u64)>,
    pub action: Option<SubThreadActionKind>,
    /// Set for a subagent of the chat itself, which has no pane (`pane_id` is empty).
    pub sub: Option<SubagentRef>,
    /// The paired machine it runs on, for an agent started there.
    pub machine: Option<String>,
}

/// What a subagent's row has instead of a pane.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct SubagentRef {
    pub id: String,
    /// How deep it is nested under the subagents that started it.
    pub depth: usize,
    pub running: bool,
    /// "3 tools · 12s".
    pub meta: String,
}

impl Hash for SubThreadRow {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.pane_id.hash(state);
        self.name.hash(state);
        self.model_name.hash(state);
        self.mark.hash(state);
        (self.status as u8).hash(state);
        self.detail.hash(state);
        self.asks.hash(state);
        self.diff.hash(state);
        self.action.hash(state);
        self.sub.hash(state);
        self.machine.hash(state);
    }
}

/// Snapshot of the inline collapsible "Sub-threads" section shown inside a Main chat.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct SubThreadsCard {
    pub task_id: String,
    pub rows: Vec<SubThreadRow>,
    pub elapsed: String,
    pub waiting_line: Option<String>,
    pub has_asks: bool,
    pub working_count: usize,
}

/// Semantic colour tone for the second line of a sub-threads header.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SubStateTone {
    Asking,
    Working,
    Failed,
    Done,
    Idle,
}

/// One "N sub-threads" row of a chat, and where it goes: after the item `after`, or when that isn't
/// known at the end of the turn (user message key) `turn`.
pub(crate) struct TurnCard {
    pub after: Option<String>,
    pub turn: Option<String>,
    pub key: String,
    pub card: SubThreadsCard,
    /// From when to when its subagents worked (unix ms); None for panes, whose time is the thread's.
    span: Option<(u64, u64)>,
}

impl TurnCard {
    /// Takes in a card that ends up in the same place.
    pub(crate) fn absorb(&mut self, mut other: TurnCard) {
        self.card.rows.append(&mut other.card.rows);
        self.card.has_asks |= other.card.has_asks;
        self.card.working_count += other.card.working_count;
        self.card.waiting_line = self.card.waiting_line.take().or(other.card.waiting_line);
        if let (Some(a), Some(b)) = (self.span, other.span) {
            let span = (a.0.min(b.0), a.1.max(b.1));
            self.card.elapsed = span_text(span);
            self.span = Some(span);
        }
    }
}

fn span_text((from, to): (u64, u64)) -> String {
    Some(to.saturating_sub(from)).filter(|ms| *ms >= 1000).map(elapsed).unwrap_or_default()
}

/// A subagent's logo: by its own model, else (or when it only names an unknown id) the main one's.
pub(crate) fn subagent_mark(st: &CodeState, model: Option<&str>) -> String {
    let main = st.running_model();
    let own = model.map(|m| model_badge::thread_mark("winfer", Some(m))).filter(|m| *m != "winfer");
    own.unwrap_or_else(|| model_badge::thread_mark("winfer", main.as_deref())).to_string()
}

pub(crate) fn subagent_row(st: &CodeState, t: &CodeTask, depth: usize, now: u64) -> SubThreadRow {
    let kind = t.ev.agent.clone().unwrap_or_default();
    let name = t.ev.description.clone().or_else(|| t.ev.title.clone()).filter(|n| !n.is_empty()).unwrap_or_else(|| kind.clone());
    let running = t.running() || t.ev.status.as_deref() == Some("pending");
    let status = match t.ev.status.as_deref() {
        _ if running => AgentStatus::Working,
        Some("failed") => AgentStatus::Error,
        Some("done" | "completed") => AgentStatus::Done,
        _ => AgentStatus::Idle,
    };
    let mut meta = Vec::new();
    if let Some(n) = t.ev.tools {
        meta.push(format!("{n} tool{}", if n == 1 { "" } else { "s" }));
    }
    // A time that isn't known (or under a second) is left out rather than shown as 0s.
    if running || t.elapsed_ms(now) >= 1000 {
        meta.push(elapsed(t.elapsed_ms(now)));
    }
    // What it asks is answered with the same guards as a sub-thread pane's.
    let approval = st.sub_approval(&t.ev.id);
    let action = inline_ask_plan(approval, None, false, false);
    let ask = approval.map(|a| a.questions.first().map_or_else(|| if a.title.is_empty() { a.tool.clone() } else { a.title.clone() }, |q| q.question.clone()));
    let status = if approval.is_some() { AgentStatus::NeedsInput } else { status };
    let mark = subagent_mark(st, t.ev.model.as_deref());
    SubThreadRow {
        pane_id: String::new(),
        model_name: if name == kind { String::new() } else { kind },
        name,
        mark,
        status,
        asks: ask.is_some(),
        detail: ask.or_else(|| t.recent_lines.last().filter(|_| running).cloned()).unwrap_or_default(),
        diff: None,
        action,
        sub: Some(SubagentRef { id: t.ev.id.clone(), depth, running, meta: meta.join(" · ") }),
        machine: None,
    }
}

fn subagent_card(st: &CodeState, tasks: &[(&CodeTask, usize)], now: u64) -> (SubThreadsCard, (u64, u64)) {
    let rows: Vec<SubThreadRow> = tasks.iter().map(|(t, depth)| subagent_row(st, t, *depth, now)).collect();
    let working_count = rows.iter().filter(|r| !r.asks && r.status == AgentStatus::Working).count();
    let has_asks = rows.iter().any(|r| r.asks);
    let first = tasks.iter().map(|(t, _)| t.started_at).min().unwrap_or(now);
    let live = rows.iter().any(|r| r.status == AgentStatus::Working);
    let end = if live { now } else { tasks.iter().filter_map(|(t, _)| t.ended_at).max().unwrap_or(first) };
    let span = (first, end);
    (SubThreadsCard { task_id: String::new(), rows, elapsed: span_text(span), waiting_line: None, has_asks, working_count }, span)
}

/// One card per place subagents started at; nested ones go with their outermost parent in `tasks`.
fn cards_by_start(st: &CodeState, tasks: Vec<(&CodeTask, usize)>, prefix: &str, now: u64) -> Vec<TurnCard> {
    type Place = (Option<String>, Option<String>);
    let mut groups: Vec<(Place, Vec<(&CodeTask, usize)>)> = Vec::new();
    let mut at = 0;
    for (task, depth) in tasks {
        if depth == 0 || groups.is_empty() {
            let place = (st.subs.get(&task.ev.id).and_then(|s| s.after.clone()), st.sub_turn(&task.ev.id).map(str::to_string));
            at = groups.iter().position(|g| g.0 == place).unwrap_or_else(|| {
                groups.push((place, Vec::new()));
                groups.len() - 1
            });
        }
        groups[at].1.push((task, depth));
    }
    groups
        .into_iter()
        .map(|((after, turn), tasks)| {
            let (card, span) = subagent_card(st, &tasks, now);
            TurnCard { key: format!("{prefix}-{}", after.as_deref().or(turn.as_deref()).unwrap_or("")), after, turn, card, span: Some(span) }
        })
        .collect()
}

/// The sub-threads rows of a chat, one per place some started at: the thread's own sub-thread
/// panes (`panes`) and its subagents.
pub(crate) fn turn_cards(st: &CodeState, panes: Option<&SubThreadsCard>, now: u64) -> Vec<TurnCard> {
    let mut out: Vec<TurnCard> = Vec::new();
    for row in panes.iter().flat_map(|p| &p.rows) {
        let after = st.pane_spots.get(&row.pane_id).cloned();
        let Some(p) = panes else { break };
        match out.iter_mut().find(|c| c.after == after) {
            Some(c) => c.card.rows.push(row.clone()),
            None => {
                let key = match &after {
                    Some(k) if !out.is_empty() => format!("sub-threads-{}-{k}", p.task_id),
                    _ => format!("sub-threads-{}", p.task_id),
                };
                let card = SubThreadsCard { rows: vec![row.clone()], waiting_line: None, ..p.clone() };
                out.push(TurnCard { after, turn: None, key, card, span: None });
            }
        }
    }
    for c in &mut out {
        c.card.has_asks = c.card.rows.iter().any(|r| r.asks);
        c.card.working_count = c.card.rows.iter().filter(|r| !r.asks && r.status == AgentStatus::Working).count();
    }
    // What the thread waits for is said once, by its newest row.
    if let Some(c) = out.last_mut() {
        c.card.waiting_line = panes.and_then(|p| p.waiting_line.clone());
    }
    out.extend(cards_by_start(st, st.subagents(), "sub-agents", now));
    out
}

/// Inside a subagent's own chat: the ones it started.
pub(crate) fn nested_cards(st: &CodeState, id: &str, now: u64) -> Vec<TurnCard> {
    let all = st.subagents();
    let Some(at) = all.iter().position(|(t, _)| t.ev.id == id) else { return Vec::new() };
    let depth = all[at].1;
    let below: Vec<(&CodeTask, usize)> = all[at + 1..].iter().take_while(|(_, d)| *d > depth).map(|(t, d)| (*t, d - depth - 1)).collect();
    cards_by_start(st, below, &format!("sub-agents-of-{id}"), now)
}

/// Computes `(shown_discs, overflow_count)` for a stack capped at 3 discs + optional `+N` disc.
pub fn model_stack_overflow(total: usize) -> (usize, usize) {
    (total.min(3), total.saturating_sub(3))
}

/// Computes the calm two-line sub-threads state text and tone:
/// - asking: `"2 working · 1 asks"` / `"1 asks"` (warning amber)
/// - working: `"2 working"` (accent)
/// - failed: `"1 failed"` (danger)
/// - all done: `"done"` (green)
/// - otherwise: `"idle"` (muted)
pub fn sub_threads_state_line(working: usize, asks: usize, failed: usize, done: usize, total: usize) -> (String, SubStateTone) {
    if asks > 0 {
        let text = if working > 0 {
            format!("{working} working · {asks} asks")
        } else {
            format!("{asks} asks")
        };
        return (text, SubStateTone::Asking);
    }
    if working > 0 {
        return (format!("{working} working"), SubStateTone::Working);
    }
    if failed > 0 {
        return (format!("{failed} failed"), SubStateTone::Failed);
    }
    if total > 0 && done == total {
        return ("done".to_string(), SubStateTone::Done);
    }
    ("idle".to_string(), SubStateTone::Idle)
}

pub(in crate::ui) fn sub_state_color(tone: SubStateTone, c: Colors) -> Hsla {
    match tone {
        SubStateTone::Asking => c.warning,
        SubStateTone::Working => c.accent,
        SubStateTone::Failed => c.danger,
        SubStateTone::Done => c.success,
        SubStateTone::Idle => c.muted,
    }
}

/// Step-by-step back navigation result for Esc / `⌘[` inside a focused thread.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BackAction {
    /// Do not intercept (leave key to chat/terminal or not in a thread).
    None,
    /// Step back from a drilled-in sub-thread to the thread's Main chat.
    ToMain,
    /// Step back from a thread's Main chat to Home.
    ToHome,
}

/// Breadcrumb segments for the focused thread header.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ThreadBreadcrumb {
    /// Empty for `"No project"` chores so the hidden workspace never appears as a project path.
    pub workspace: String,
    pub is_no_project: bool,
    pub thread_title: String,
    pub sub_thread: Option<(String, AgentStatus)>,
}

/// Resolves what Esc or `⌘[` does in a focused thread.
/// Respects existing rules: Esc is left to the chat/terminal whenever `!chat_idle`.
pub fn resolve_back_step(in_thread: bool, drilled_in_sub: bool, is_esc: bool, chat_idle: bool) -> BackAction {
    if !in_thread {
        return BackAction::None;
    }
    if is_esc && !chat_idle {
        return BackAction::None;
    }
    if drilled_in_sub { BackAction::ToMain } else { BackAction::ToHome }
}

/// Strips redundant `{machine}/` prefixes and ` · {machine}` suffixes from a workspace name
/// when the remote machine chip is shown separately in the header.
pub fn focused_workspace_label(raw_ws: &str, machine: Option<&str>) -> String {
    let trimmed = raw_ws.trim();
    let ws = if let Some(m) = machine.filter(|m| !m.is_empty()) {
        trimmed
            .strip_prefix(&format!("{m}/"))
            .or_else(|| trimmed.strip_suffix(&format!(" · {m}")))
            .unwrap_or(trimmed)
    } else {
        trimmed
    };
    ws.rsplit('/').next().filter(|s| !s.is_empty()).unwrap_or(ws).to_string()
}

/// Builds the focused thread breadcrumb data (`workspace / Thread title [/ Sub-thread name]`).
/// `"No project"` chores omit the workspace prefix and set `is_no_project = true`.
pub fn thread_breadcrumb(workspace: &str, thread_title: &str, drilled_sub: Option<(&str, AgentStatus)>) -> ThreadBreadcrumb {
    let ws = focused_workspace_label(workspace, None);
    let is_no_project = ws.is_empty() || ws == crate::model::NO_PROJECT_LABEL || ws == crate::model::NO_PROJECT_WORKSPACE_ID;
    ThreadBreadcrumb {
        workspace: if is_no_project { String::new() } else { ws },
        is_no_project,
        thread_title: thread_title.to_string(),
        sub_thread: drilled_sub.map(|(n, s)| (n.to_string(), s)),
    }
}

/// Which sub-threads of a task belong in the inline "Sub-threads" card (never listing Main itself).
pub fn visible_sub_threads<'a>(mode: TaskMode, sub_threads: &'a [SubThread], main_pane_id: Option<&str>) -> Vec<&'a SubThread> {
    match mode {
        TaskMode::Fork => sub_threads.iter().collect(),
        TaskMode::Light => {
            if sub_threads.len() <= 1 {
                Vec::new()
            } else {
                sub_threads.iter().filter(|s| Some(s.pane_id.as_str()) != main_pane_id).collect()
            }
        }
        TaskMode::Remote => sub_threads.iter().filter(|s| Some(s.pane_id.as_str()) != main_pane_id).collect(),
    }
}

/// Extracts the bare tool name from MCP display/qualified names
/// (e.g. `"winfer · merge_worktree"`, `"mcp__winfer__merge_worktree"`, `"winfer/merge_worktree"`).
fn normalized_tool_name(tool: &str) -> String {
    let lower = tool.trim().to_lowercase();
    let tail = lower
        .rsplit(" · ")
        .next()
        .unwrap_or(&lower)
        .rsplit('/')
        .next()
        .unwrap_or(&lower)
        .rsplit("__")
        .next()
        .unwrap_or(&lower)
        .trim();
    tail.to_string()
}

/// Whether a permission approval is destructive/disruptive/opaque and must keep its normal full confirmation.
pub fn is_destructive_approval(approval: &Approval) -> bool {
    if !approval.questions.is_empty() {
        return false;
    }
    if approval.plan_file.is_some() {
        return true;
    }
    let tool_raw = approval.tool.trim().to_lowercase();
    let tool = normalized_tool_name(&approval.tool);
    const DESTRUCTIVE_TOOLS: &[&str] = &[
        "merge_worktree",
        "discard_worktree",
        "close_pane",
        "close_all_panes",
        "interrupt_all",
        "update_app",
        "update_server",
        "delete_file",
        "remove_file",
        "rm",
        "remove_workspace",
        "remove_remote_workspace",
        "review_action",
        "remote_pane_action",
        "exitplanmode",
        "exit_plan_mode",
        "permissions",
        "confirm",
    ];
    if DESTRUCTIVE_TOOLS.iter().any(|t| {
        tool == *t
            || tool_raw == *t
            || tool.ends_with(&format!("_{t}"))
            || tool_raw.ends_with(&format!("_{t}"))
            || tool_raw.ends_with(&format!("/{t}"))
            || tool_raw.ends_with(&format!(" {t}"))
    }) {
        return true;
    }

    // Collect any explicit command strings from structured tool input (e.g. Bash/bg/run_with_secrets).
    let mut input_cmds: Vec<&str> = Vec::new();
    if let Some(obj) = approval.input.as_ref().and_then(serde_json::Value::as_object) {
        for key in ["command", "cmd", "script", "text"] {
            if let Some(s) = obj.get(key).and_then(serde_json::Value::as_str).map(str::trim).filter(|s| !s.is_empty()) {
                input_cmds.push(s);
            }
        }
    }

    let is_shell_tool = matches!(tool.as_str(), "sh" | "zsh" | "bg" | "run_with_secrets" | "send_to_pane")
        || ["bash", "shell", "command", "exec", "terminal", "run_command", "powershell", "pwsh"]
            .iter()
            .any(|k| tool.contains(k) || tool_raw.contains(k));

    if is_shell_tool {
        let mut inspected = false;
        for text in input_cmds.iter().copied().chain([approval.title.as_str(), approval.detail.as_str()]) {
            let trimmed = text.trim();
            if !trimmed.is_empty() {
                inspected = true;
                if classify_shell(trimmed).0.rank() >= ActionClass::Disruptive.rank() {
                    return true;
                }
            }
        }
        // Fail closed if a shell-executing approval carries no inspectable command text.
        if !inspected {
            return true;
        }
    } else {
        // Even for non-shell-named tools, classify any embedded command/cmd/script payload.
        for text in input_cmds {
            if classify_shell(text).0.rank() >= ActionClass::Disruptive.rank() {
                return true;
            }
        }
    }
    false
}

/// Stable fingerprint for a live `PaneAsk` so clicking an inline QuickAnswer button can verify
/// the question hasn't changed or resolved between render and click.
pub(super) fn pane_ask_key(ask: &super::answer::PaneAsk) -> String {
    match &ask.via {
        Via::Chat(aid, prior) => format!("chat:{aid}:{}", prior.len()),
        Via::Tool(call) => format!("tool:{call}:{}", ask.asked.len()),
        Via::Picker(picker) => {
            let opts: Vec<&str> = picker.asked.options.iter().map(|(l, _)| l.as_str()).collect();
            format!("picker:{}:{}", picker.asked.question, opts.join("|"))
        }
        Via::Unsupported => "unsupported".to_string(),
    }
}

/// Decides what inline action (if any) a sub-thread row offers when waiting for the user.
/// Never auto-approves; destructive requests, opaque terminal prompts, and unidentifiable
/// approvals always route to drill-in confirmation.
pub fn inline_ask_plan(
    approval: Option<&Approval>,
    asked: Option<(&str, &[Asked])>,
    unsupported_picker: bool,
    pane_needs_input: bool,
) -> Option<SubThreadActionKind> {
    if unsupported_picker {
        return Some(SubThreadActionKind::ReviewInSubThread { label: "Answer" });
    }
    if let Some((ask_key, questions)) = asked
        && !questions.is_empty()
    {
        if !ask_key.is_empty() && questions.len() == 1 && !questions[0].multi && !questions[0].options.is_empty() {
            let options = questions[0].options.iter().take(2).map(|(label, _)| label.clone()).collect();
            return Some(SubThreadActionKind::QuickAnswer { ask_key: ask_key.to_string(), options });
        }
        return Some(SubThreadActionKind::ReviewInSubThread { label: "Answer" });
    }
    if let Some(a) = approval {
        if !a.questions.is_empty() {
            if !a.id.is_empty() && a.questions.len() == 1 && !a.questions[0].multi && !a.questions[0].options.is_empty() {
                let options = a.questions[0].options.iter().take(2).map(|o| o.label.clone()).collect();
                return Some(SubThreadActionKind::QuickAnswer { ask_key: format!("chat:{}:0", a.id), options });
            }
            return Some(SubThreadActionKind::ReviewInSubThread { label: "Answer" });
        }
        if a.id.is_empty() || is_destructive_approval(a) {
            return Some(SubThreadActionKind::ReviewInSubThread { label: "Review" });
        }
        return Some(SubThreadActionKind::Approve { approval_id: a.id.clone() });
    }
    if pane_needs_input {
        // Unstructured terminal/CLI prompt: we cannot inspect whether it is destructive, so drill in.
        return Some(SubThreadActionKind::ReviewInSubThread { label: "Review" });
    }
    None
}

/// Live status line shown while Main waits on active/asking sub-threads.
pub fn waiting_status_line(rows: &[SubThreadRow], main_busy: bool) -> Option<String> {
    let working = rows.iter().filter(|r| !r.asks && r.status == AgentStatus::Working).count();
    let asks = rows.iter().filter(|r| r.asks || r.status == AgentStatus::NeedsInput).count();
    if working == 0 && asks == 0 {
        return None;
    }
    if !main_busy {
        if asks > 0 && working == 0 {
            if asks == 1 {
                if let Some(r) = rows.iter().find(|r| r.asks || r.status == AgentStatus::NeedsInput) {
                    return Some(format!("Waiting for your answer in {}", r.name));
                }
            }
            return Some(format!("Waiting for your input in {asks} sub-agents"));
        }
        let active = working + asks;
        let noun = if active == 1 { "sub-agent" } else { "sub-agents" };
        let mut parts = Vec::new();
        if working > 0 {
            parts.push(format!("{working} working"));
        }
        if asks > 0 {
            parts.push(format!("{asks} asks"));
        }
        return Some(format!("Waiting on {active} {noun} · {}", parts.join(" · ")));
    }
    let noun = if rows.len() == 1 { "sub-agent" } else { "sub-agents" };
    let mut parts = Vec::new();
    if working > 0 {
        parts.push(format!("{working} working"));
    }
    if asks > 0 {
        parts.push(format!("{asks} asks"));
    }
    Some(format!("Coordinating {} {noun} · {}", rows.len(), parts.join(" · ")))
}

/// Shortens an option button label so inline quick-answer pills stay compact.
pub fn compact_option_label(label: &str) -> String {
    let trimmed = label.trim();
    if trimmed.chars().count() <= 22 {
        return trimmed.to_string();
    }
    let head: String = trimmed.chars().take(21).collect();
    format!("{}…", head.trim_end())
}

pub(super) fn sub_dot_color(status: AgentStatus, asks: bool, c: Colors) -> Hsla {
    if asks || status == AgentStatus::NeedsInput {
        c.warning
    } else {
        match status {
            AgentStatus::Working => c.accent,
            AgentStatus::Done => c.success,
            AgentStatus::Error => c.danger,
            AgentStatus::NeedsInput => c.warning,
            AgentStatus::Idle => c.subtle,
        }
    }
}

/// Renders up to 3 overlapping calm dark circular provider discs (`size` px) plus a matching
/// dark `"+N"` overflow disc when there are more than 3 sub-threads.
pub(in crate::ui) fn render_model_stack(marks: &[&str], size: f32, ring: Hsla, c: Colors) -> Div {
    let mut stack = div().flex().items_center().flex_shrink_0();
    let (shown, extra) = model_stack_overflow(marks.len());
    let overlap = -(size * 0.28).round();
    if shown == 0 {
        return stack.child(model_badge::calm_disc(c, "winfer", ring, size));
    }
    for (i, mark) in marks.iter().take(shown).enumerate() {
        let mut item = div().flex_shrink_0();
        if i > 0 {
            item = item.ml(px(overlap));
        }
        stack = stack.child(item.child(model_badge::calm_disc(c, mark, ring, size)));
    }
    if extra > 0 {
        stack = stack.child(
            div()
                .flex_shrink_0()
                .ml(px(overlap))
                .child(model_badge::overflow_disc(c, extra, ring, size)),
        );
    }
    stack
}

/// Borderless collapsed header shared by the sub-threads card and the subagents card: provider
/// discs, title, colored state, then muted elapsed time and a chevron.
#[allow(clippy::too_many_arguments)]
pub(in crate::ui) fn card_head(id: SharedString, c: Colors, scale: f32, discs: Div, title: String, state: String, state_color: Hsla, elapsed: &str, open: bool, extra: Option<AnyElement>) -> Stateful<Div> {
    // Mockup `.sth`: one line, "3 sub-threads  1 working · 1 asks  · 4m ⌄", left-aligned. No fill:
    // only the text is the click target (the row's id carries it) and it brightens on hover.
    let group = SharedString::from(format!("grp-{id}"));
    div()
        .id(id)
        .group(group.clone())
        .self_start()
        .max_w_full()
        .flex()
        .items_center()
        .gap(px(10.0))
        .py_1()
        .cursor_pointer()
        .child(discs)
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(8.0))
                .min_w_0()
                .child(div().flex_shrink_0().text_size(px(12.0 * scale)).font_weight(FontWeight::MEDIUM).text_color(c.fg).child(title))
                .child(div().min_w_0().truncate().text_size(px(11.0 * scale)).text_color(state_color).child(state)),
        )
        .when(!elapsed.is_empty(), |d| d.child(div().flex_shrink_0().text_size(px(11.0 * scale)).text_color(c.subtle).child(format!("· {elapsed}"))))
        .child(div().flex_shrink_0().flex().items_center().opacity(0.55).group_hover(group, |d| d.opacity(1.0)).child(Icon::new(if open { IconName::ChevronDown } else { IconName::ChevronRight }).size(px(12.0)).text_color(c.fg)))
        .children(extra)
}

/// The calm state line of the subagents card, with its tone: running (accent) first, else
/// failed (danger), else waiting/stopped (muted), else all done (green). Every state present is
/// named, in the order running · waiting · done · stopped · failed.
pub fn agent_state_line(running: usize, waiting: usize, done: usize, stopped: usize, failed: usize, swarm: bool) -> (String, SubStateTone) {
    let mut parts = Vec::new();
    if running > 0 {
        parts.push(format!("{running} {}", if swarm { "working" } else { "running" }));
    }
    if waiting > 0 {
        parts.push(format!("{waiting} waiting"));
    }
    if done > 0 {
        parts.push(format!("{done} done"));
    }
    if stopped > 0 {
        parts.push(format!("{stopped} stopped"));
    }
    if failed > 0 {
        parts.push(format!("{failed} failed"));
    }
    let tone = if running > 0 {
        SubStateTone::Working
    } else if failed > 0 {
        SubStateTone::Failed
    } else if waiting > 0 || stopped > 0 {
        SubStateTone::Idle
    } else {
        SubStateTone::Done
    };
    (parts.join(" · "), tone)
}

/// Renders the calm "T3 Code" style inline collapsible sub-threads header + indented list
/// aligned to the chat column inside a `CodeView` conversation row.
pub(crate) fn render_inline_sub_threads_card(env: &Env, key: &str, card: &SubThreadsCard) -> AnyElement {
    let c = env.c;
    // Collapsed until the user opens it; nothing opens it for them.
    let open = env.open(key, false);
    let view = env.view.clone();
    let toggle_key = key.to_string();
    let marks: Vec<&str> = card.rows.iter().map(|r| r.mark.as_str()).collect();
    let count = card.rows.len();
    let count_label = format!("{count} sub-agent{}", if count == 1 { "" } else { "s" });

    let asks_count = card.rows.iter().filter(|r| r.asks || r.status == AgentStatus::NeedsInput).count();
    let working_count = card.rows.iter().filter(|r| !r.asks && r.status == AgentStatus::Working).count();
    let failed_count = card.rows.iter().filter(|r| !r.asks && r.status == AgentStatus::Error).count();
    let done_count = card.rows.iter().filter(|r| !r.asks && r.status == AgentStatus::Done).count();
    let (state_text, state_tone) = sub_threads_state_line(working_count, asks_count, failed_count, done_count, count);
    let state_color = sub_state_color(state_tone, c);

    let head_id = format!("{key}-head");
    let head = card_head(SharedString::from(head_id.clone()), c, env.scale, render_model_stack(&marks, 20.0, c.panel, c), count_label, state_text, state_color, &card.elapsed, open, None)
        .debug_selector(move || head_id.clone())
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(move |_, _, cx| {
            let _ = view.update(cx, |v, cx| v.toggle(&toggle_key, open, cx));
        });

    let mut wrap = div()
        .w_full()
        .flex()
        .flex_col()
        .gap_0p5()
        .child(head);

    if open {
        // Mockup `.stb`: the rows hang off a hairline under the first disc.
        let mut rows_box = div()
            .w_full()
            .ml(px(9.0))
            .pl(SP_7)
            .border_l_1()
            .border_color(c.border_strong)
            .flex()
            .flex_col()
            .gap(px(2.0));
        for (i, row) in card.rows.iter().enumerate() {
            let dot = sub_dot_color(row.status, row.asks, c);
            let drill_view = env.view.clone();
            let (tid, pid) = (card.task_id.clone(), row.pane_id.clone());
            let sub = row.sub.clone();

            let mut actions = div().flex().items_center().gap_1p5().flex_shrink_0();
            if let Some(s) = &row.sub {
                actions = actions.child(div().text_size(px(11.0 * env.scale)).text_color(c.subtle).child(s.meta.clone()));
                if s.running {
                    let (v, id) = (env.view.clone(), s.id.clone());
                    actions = actions.child(
                        div()
                            .id(SharedString::from(format!("sub-stop-{}", s.id)))
                            .debug_selector({ let sel = format!("sub-stop-{}", s.id); move || sel.clone() })
                            .p_0p5()
                            .rounded_md()
                            .cursor_pointer()
                            .opacity(0.6)
                            .hover(move |d| d.opacity(1.0).bg(Hsla { a: 0.14, ..c.danger }))
                            .tooltip(|window, cx| Tooltip::new("Stop this sub-agent").build(window, cx))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(move |_, _, cx| {
                                cx.stop_propagation();
                                let _ = v.update(cx, |v, cx| v.send(Cmd::StopTask(id.clone()), cx));
                            })
                            .child(Icon::new(IconName::CircleStop).size(px(12.0)).text_color(c.danger)),
                    );
                }
            }
            if let Some((adds, dels)) = row.diff.filter(|(a, d)| *a > 0 || *d > 0) {
                actions = actions.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1()
                        .font_family(env.mono.clone())
                        .text_size(px(10.5 * env.scale))
                        .child(div().text_color(c.success).child(format!("+{adds}")))
                        .child(div().text_color(c.danger).child(format!("\u{2212}{dels}"))),
                );
            }

            if let Some(act) = &row.action {
                match act {
                    SubThreadActionKind::QuickAnswer { ask_key, options } => {
                        for (oi, opt) in options.iter().enumerate() {
                            let v = env.view.clone();
                            let pane = row.pane_id.clone();
                            let expected_key = ask_key.clone();
                            let ans = opt.clone();
                            let asker = row.sub.as_ref().map(|s| s.id.clone());
                            let primary = oi == 0;
                            actions = actions.child(
                                div()
                                    .id(SharedString::from(format!("{key}-ans-{i}-{oi}")))
                                    .h(px(22.0))
                                    .px_2()
                                    .flex()
                                    .items_center()
                                    .rounded_md()
                                    .text_size(T_XS)
                                    .cursor_pointer()
                                    // Mockup: quiet line buttons ("Answer"); the first option leads in the foreground.
                                    .border_1()
                                    .border_color(c.border_strong)
                                    .text_color(if primary { c.fg } else { c.muted })
                                    .hover(move |d| d.bg(c.hover).text_color(c.fg))
                                    .tooltip({
                                        let full = opt.clone();
                                        move |window, cx| Tooltip::new(format!("Answer: {full}")).build(window, cx)
                                    })
                                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                    .on_click(move |_, window, cx| {
                                        cx.stop_propagation();
                                        let _ = v.update(cx, |v, cx| match &asker {
                                            Some(id) => v.answer_sub(id, &expected_key, &ans, window, cx),
                                            None => cx.emit(SubThreadEvent::Answer {
                                                pane_id: pane.clone(),
                                                ask_key: expected_key.clone(),
                                                answer: ans.clone(),
                                            }),
                                        });
                                    })
                                    .child(compact_option_label(opt)),
                            );
                        }
                    }
                    SubThreadActionKind::Approve { approval_id } => {
                        let v = env.view.clone();
                        let pane = row.pane_id.clone();
                        let expected_id = approval_id.clone();
                        let asker = row.sub.as_ref().map(|s| s.id.clone());
                        actions = actions.child(
                            div()
                                .id(SharedString::from(format!("{key}-appr-{i}")))
                                .h(px(22.0))
                                .px_2()
                                .flex()
                                .items_center()
                                .rounded_md()
                                .border_1()
                                .border_color(c.border_strong)
                                .text_color(c.fg)
                                .text_size(T_XS)
                                .cursor_pointer()
                                .hover(move |d| d.bg(c.hover))
                                .tooltip(|window, cx| Tooltip::new("Approve this request").build(window, cx))
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .debug_selector({ let sel = asker.as_ref().map(|id| format!("sub-approve-{id}")).unwrap_or_default(); move || sel.clone() })
                                .on_click(move |_, window, cx| {
                                    cx.stop_propagation();
                                    let _ = v.update(cx, |v, cx| match &asker {
                                        Some(id) => v.approve_sub(id, &expected_id, window, cx),
                                        None => cx.emit(SubThreadEvent::Approve {
                                            pane_id: pane.clone(),
                                            approval_id: expected_id.clone(),
                                        }),
                                    });
                                })
                                .child("Approve"),
                        );
                    }
                    SubThreadActionKind::ReviewInSubThread { label } => {
                        let v = env.view.clone();
                        let (t, p) = (card.task_id.clone(), row.pane_id.clone());
                        let asker = row.sub.as_ref().map(|s| s.id.clone());
                        actions = actions.child(
                            div()
                                .id(SharedString::from(format!("{key}-rev-{i}")))
                                .h(px(22.0))
                                .px_2()
                                .flex()
                                .items_center()
                                .rounded_md()
                                .text_color(c.fg)
                                .text_size(T_XS)
                                .cursor_pointer()
                                .hover(move |d| d.bg(c.hover))
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .on_click(move |_, window, cx| {
                                    cx.stop_propagation();
                                    let _ = v.update(cx, |v, cx| match &asker {
                                        Some(id) => v.open_sub(Some(id.clone()), window, cx),
                                        None => cx.emit(SubThreadEvent::Drill { task_id: t.clone(), pane_id: p.clone() }),
                                    });
                                })
                                .child(label.to_string()),
                        );
                    }
                }
            }

            // Mockup `.str`: status mark, then "name ……… model" over "activity ……… actions".
            let mark: AnyElement = if row.status == AgentStatus::Working && !row.asks {
                spinner(c.muted, 11.0, SharedString::from(format!("{key}-row-sp-{i}"))).into_any_element()
            } else {
                div().size(px(6.0)).rounded_full().bg(dot).into_any_element()
            };
            let model = (!row.model_name.is_empty()).then(|| {
                div().flex().flex_shrink_0().items_center().gap(px(5.0)).text_size(px(11.0 * env.scale)).text_color(c.subtle)
                    .child(model_badge::calm_disc(c, &row.mark, c.panel, 14.0))
                    .child(row.model_name.clone())
            });
            let line1 = div().flex().items_center().gap_2().min_w_0()
                .child(div().min_w_0().truncate().text_size(px(12.0 * env.scale)).font_weight(FontWeight::MEDIUM).child(row.name.clone()))
                .child(div().flex_1())
                .children(row.machine.as_deref().map(|m| super::home_view::machine_chip(m, c)))
                .children(model);
            let line2 = div().flex().items_center().gap(px(6.0)).min_h(px(20.0)).min_w_0().text_size(px(11.0 * env.scale)).text_color(c.subtle)
                .when(!row.detail.is_empty(), |d| {
                    d.child(div().min_w_0().truncate().when(row.asks, |d| d.child(div().flex_shrink_0().text_color(c.warning).child("Asks:"))).flex().gap(px(5.0)).child(div().min_w_0().truncate().child(row.detail.clone())))
                })
                .child(div().flex_1())
                .child(actions);
            let left = div().flex_1().min_w_0().flex().gap(px(10.0))
                .child(div().w(px(12.0)).h(px(20.0)).flex_shrink_0().flex().items_center().justify_center().child(mark))
                .child(div().flex_1().min_w_0().flex().flex_col().child(line1).child(line2));

            rows_box = rows_box.child(
                div()
                    .id(SharedString::from(format!("{key}-row-{i}")))
                    .debug_selector({ let sel = sub.as_ref().map_or_else(|| format!("{key}-row-{i}"), |s| format!("sub-row-{}", s.id)); move || sel.clone() })
                    .w_full()
                    .flex()
                    .py(px(5.0))
                    // Nested subagents step in under their parent.
                    .when_some(row.sub.as_ref().filter(|s| s.depth > 0), |d, s| d.pl(px(16.0 * s.depth.min(4) as f32)))
                    .cursor_pointer()
                    .text_color(c.muted)
                    .hover(move |d| d.text_color(c.fg))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(move |_, window, cx| {
                        let _ = drill_view.update(cx, |v, cx| match &sub {
                            Some(s) => v.open_sub(Some(s.id.clone()), window, cx),
                            None => cx.emit(SubThreadEvent::Drill { task_id: tid.clone(), pane_id: pid.clone() }),
                        });
                    })
                    .child(left),
            );
        }
        wrap = wrap.child(rows_box);
    }

    if let Some(wait) = &card.waiting_line {
        let wait_color = if card.has_asks { c.warning } else { c.accent };
        let lead: AnyElement = if card.working_count > 0 {
            spinner(c.accent, 11.0, SharedString::from(format!("{key}-wait-sp"))).into_any_element()
        } else {
            div().size(px(6.0)).flex_shrink_0().rounded_full().bg(wait_color).into_any_element()
        };
        // A thread waiting on the user stays reachable while the card is collapsed: its line
        // drills into the first one that asks.
        let ask_target = card.rows.iter().find(|r| r.asks || r.status == AgentStatus::NeedsInput).map(|r| (card.task_id.clone(), r.pane_id.clone()));
        let drill_view = env.view.clone();
        wrap = wrap.child(
            div()
                .id(SharedString::from(format!("{key}-wait")))
                .w_full()
                .flex()
                .items_center()
                .gap_2()
                .pl(px(4.0))
                .pr_2()
                .py_1()
                .text_size(px(12.0 * env.scale))
                .text_color(c.muted)
                .when_some(ask_target, |d, (task_id, pane_id)| {
                    d.cursor_pointer()
                        .hover(move |d| d.text_color(c.warning))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(move |_, _, cx| {
                            let _ = drill_view.update(cx, |_, cx| cx.emit(SubThreadEvent::Drill { task_id: task_id.clone(), pane_id: pane_id.clone() }));
                        })
                })
                .child(lead)
                .child(div().min_w_0().truncate().child(wait.clone())),
        );
    }

    div().w_full().py_1().child(wrap).into_any_element()
}

impl Root {
    /// Computes the inline action for a sub-thread pane using the live approval and ask state.
    pub(super) fn sub_thread_ask_action(&self, pane_id: &str, cx: &App) -> Option<SubThreadActionKind> {
        let approval = self
            .code_models
            .get(pane_id)
            .and_then(|m| m.read(cx).state.approvals.first().cloned());
        let ask = self.pane_asks(pane_id, cx);
        let unsupported = ask.as_ref().is_some_and(|a| matches!(a.via, Via::Unsupported));
        let ask_key = ask.as_ref().map(pane_ask_key);
        let asked_pair = ask
            .as_ref()
            .zip(ask_key.as_deref())
            .map(|(a, key)| (key, a.asked.as_slice()));
        let needs_input = self.state.read(cx).pane(pane_id).is_some_and(|p| p.status == AgentStatus::NeedsInput);
        inline_ask_plan(approval.as_ref(), asked_pair, unsupported, needs_input)
    }

    /// Builds the `SubThreadsCard` for a task's Main chat (returns `None` when it has 0 visible sub-threads).
    pub(super) fn build_sub_threads_card(&self, t: &HomeTask, item: &ThreadItem, main_pane_id: Option<&str>, main_busy: bool, cx: &App) -> Option<SubThreadsCard> {
        let subs = visible_sub_threads(t.mode, &item.sub_threads, main_pane_id);
        if subs.is_empty() {
            return None;
        }
        let rows: Vec<SubThreadRow> = subs
            .iter()
            .map(|s| {
                let model_name = s
                    .model
                    .badge
                    .as_ref()
                    .map(|b| b.name.clone())
                    .unwrap_or_else(|| self.state.read(cx).provider_name(&s.provider));
                let diff = self.cached_pane_diff(&s.pane_id, cx).map(|d| (d.adds, d.dels));
                // Nothing is asked of the user by a machine that's away.
                let action = if s.detail == super::home_nav::OFFLINE { None } else { self.sub_thread_ask_action(&s.pane_id, cx) };
                let asks = s.asks || action.is_some();
                SubThreadRow {
                    pane_id: s.pane_id.clone(),
                    name: s.name.clone(),
                    model_name,
                    mark: s.model.mark.clone(),
                    status: s.status,
                    detail: s.detail.clone(),
                    asks,
                    diff,
                    action,
                    sub: None,
                    machine: s.remote.clone(),
                }
            })
            .collect();
        let has_asks = rows.iter().any(|r| r.asks);
        let working_count = rows.iter().filter(|r| !r.asks && r.status == AgentStatus::Working).count();
        let waiting_line = waiting_status_line(&rows, main_busy);
        Some(SubThreadsCard {
            task_id: t.id.clone(),
            rows,
            elapsed: item.summary.elapsed.clone(),
            waiting_line,
            has_asks,
            working_count,
        })
    }

    /// Esc or ⌘[ while a subagent's chat has the keyboard steps back there before the thread does.
    pub(super) fn subagent_back_key(&mut self, e: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let views = self.code_views.values().chain(self.home.views.values()).chain(self.thread_ui.tile_code_views.values());
        let focused = views.into_iter().find(|v| v.read(cx).sub_focused(window, cx)).cloned();
        focused.is_some_and(|v| v.update(cx, |v, cx| v.back_key(e, window, cx)))
    }

    /// Handles an event emitted by an inline sub-threads card inside `CodeView`.
    pub(super) fn handle_sub_thread_event(&mut self, event: SubThreadEvent, window: &mut Window, cx: &mut Context<Self>) {
        match event {
            SubThreadEvent::Drill { task_id, pane_id } => {
                self.drill_into_sub_thread(&task_id, &pane_id, cx);
            }
            SubThreadEvent::Approve { pane_id, approval_id } => {
                self.approve_sub_thread(&pane_id, &approval_id, window, cx);
            }
            SubThreadEvent::Answer { pane_id, ask_key, answer } => {
                self.answer_sub_thread(&pane_id, &ask_key, &answer, window, cx);
            }
        }
    }

    /// Drills into a sub-thread of `task_id` in place and queues terminal focus when it's a CLI pane.
    pub(super) fn drill_into_sub_thread(&mut self, task_id: &str, pane_id: &str, cx: &mut Context<Self>) {
        let is_terminal = self.state.read(cx).pane(pane_id).is_some_and(|p| !self.uses_code(&p.provider, &p.id, cx));
        if is_terminal {
            self.thread_ui.pending_terminal_focus = Some(pane_id.to_string());
        }
        self.home_drill(task_id, Some(Some(pane_id.to_string())), cx);
        if let Some(v) = self.code_views.get(pane_id).cloned() {
            v.update(cx, |v, cx| v.show_latest(cx));
        }
    }

    /// Approves the exact non-destructive structured approval (`approval_id`) on `pane_id`.
    /// Verifies at execution time that the pending approval still matches `approval_id`, is not a
    /// question, and is not destructive; never falls through to blind PTY approval.
    pub(super) fn approve_sub_thread(&mut self, pane_id: &str, approval_id: &str, _window: &mut Window, cx: &mut Context<Self>) {
        let Some(model) = self.code_models.get(pane_id).cloned() else {
            self.toast("That request is no longer active.", cx);
            return;
        };
        let Some(current) = model.read(cx).state.approvals.first().cloned() else {
            self.toast("That request was already resolved.", cx);
            return;
        };
        if current.id != approval_id || !current.questions.is_empty() {
            self.toast("That request changed — open the sub-agent to review.", cx);
            cx.notify();
            return;
        }
        if is_destructive_approval(&current) {
            if let Some(tid) = self.home.tasks.iter().find(|t| t.panes.iter().any(|p| p == pane_id)).map(|t| t.id.clone()) {
                self.drill_into_sub_thread(&tid, pane_id, cx);
            }
            return;
        }
        model.update(cx, |m, cx| m.send(Cmd::Approve { id: current.id.clone(), decision: Decision::Allow }, cx));
        if let Some(pane) = self.state.read(cx).pane(pane_id).cloned() {
            let label = self.pane_label(pane_id, cx);
            let what = if current.title.is_empty() { current.tool.clone() } else { current.title.clone() };
            let line = if what.is_empty() {
                format!("Approved {label}'s request")
            } else {
                format!("Approved {label}: {what}")
            };
            self.update_state(cx, |s| s.log_activity(&pane.workspace_id, line, Some(pane.provider.clone())));
        }
        cx.notify();
    }

    /// Answers a sub-thread's single-choice question directly on behalf of the user after verifying
    /// the live question still matches `ask_key` (never submits a stale click to a different prompt).
    pub(super) fn answer_sub_thread(&mut self, pane_id: &str, ask_key: &str, answer: &str, window: &mut Window, cx: &mut Context<Self>) {
        let current_key = self.pane_asks(pane_id, cx).map(|a| pane_ask_key(&a));
        if current_key.as_deref() != Some(ask_key) {
            self.toast("That question already changed — open the sub-agent to review.", cx);
            cx.notify();
            return;
        }
        let payload = serde_json::json!([answer]);
        if let Err(e) = self.answer_pane_by_user(pane_id, &payload, window, cx) {
            self.toast(e, cx);
        }
        cx.notify();
    }

    /// Renders the focused thread header with clickable `workspace / Thread title [/ Sub-thread]`
    /// breadcrumb, cached `+/-` diff stat, and `Overview`.
    pub(super) fn render_focused_thread_header(
        &mut self,
        t: &HomeTask,
        who: &Who,
        drilled_sub: Option<(&str, AgentStatus)>,
        c: Colors,
        cx: &mut Context<Self>,
    ) -> Div {
        let name = if t.name.trim().is_empty() {
            let g = home_nav::one_line(&t.goal);
            if g.is_empty() { t.title() } else { g }
        } else {
            t.name.trim().to_string()
        };
        let machine_label = t
            .machine
            .as_deref()
            .and_then(super::home_view::machine_name)
            .or_else(|| (t.mode == TaskMode::Remote).then(|| t.workspace.split_once('/').map(|(m, _)| m.to_string())).flatten());
        let is_no_project_task = t.workspace_id.as_deref() == Some(crate::model::NO_PROJECT_WORKSPACE_ID)
            || (t.workspace_id.is_none() && t.workspace == crate::model::NO_PROJECT_LABEL);
        let ws_name = if is_no_project_task {
            String::new()
        } else {
            let raw = t
                .workspace_id
                .as_deref()
                .and_then(|wid| self.state.read(cx).workspaces.iter().find(|w| w.id == wid && !w.is_no_project()).map(|w| w.name.clone()))
                .unwrap_or_else(|| t.workspace.clone());
            focused_workspace_label(&raw, machine_label.as_deref())
        };
        let crumb_data = thread_breadcrumb(&ws_name, &name, drilled_sub);
        let picked = crumb_data.sub_thread.is_some();
        // A subagent's chat open in the shown view is the last part of this same breadcrumb.
        let sub_view = match who {
            Who::Orchestrator => self.home.views.get(&crate::voice::task_pane(&t.id)),
            Who::Pane(id) => self.code_views.get(id),
            _ => None,
        }
        .cloned();
        if let Some(v) = &sub_view {
            v.update(cx, |v, _| v.host_header = true);
        }
        let sub_crumb = sub_view.as_ref().and_then(|v| v.read(cx).sub_crumb(c, cx).map(|s| (v.clone(), s)));
        let deeper = picked || sub_crumb.is_some();

        let sep = || div().flex_shrink_0().px_0p5().text_color(c.subtle).child("/");

        let has_ws = !crumb_data.workspace.is_empty();
        let badge: Option<AnyElement> = (!crumb_data.is_no_project && has_ws).then(|| {
            monogram_tile(&crumb_data.workspace).size(px(16.0)).rounded(px(4.0)).text_size(px(8.5)).into_any_element()
        });
        let task_id_for_crumb = t.id.clone();
        // "Rename…" from this header's menu (`start_rename_task`): the title becomes the field.
        let rename_key = super::thread_overview::thread_tile_id(&t.id);
        let renaming = self
            .sidebar
            .renaming
            .as_ref()
            .filter(|(k, _)| !self.sidebar.renaming_workspace && self.sidebar.rename_in_header && *k == rename_key)
            .map(|(_, i)| i.clone());
        let ws_and_title = if let Some(input) = renaming {
            div()
                .flex()
                .items_center()
                .gap_1p5()
                .min_w_0()
                .px_1p5()
                .children(badge)
                .when(has_ws, |d| d.child(div().flex_shrink_0().text_color(c.muted).child(crumb_data.workspace.clone())).child(sep()))
                .child(div().w(px(260.0)).min_w_0().child(gpui_kit::component::input::Input::new(&input)))
                .into_any_element()
        } else if deeper {
            let view = sub_view.clone();
            div()
                .id("thread-crumb-main")
                .debug_selector(|| "thread-crumb-main".to_string())
                .flex()
                .items_center()
                .h(px(24.0))
                .px_1p5()
                .rounded(R_SM)
                .cursor_pointer()
                .min_w_0()
                .gap_1p5()
                .text_color(c.muted)
                .hover(move |d| d.text_color(c.fg))
                .tooltip(|window, cx| Tooltip::new("Back to Main (Esc, ⌘[)").build(window, cx))
                .on_click(cx.listener(move |this, _, window, cx| {
                    if let Some(v) = &view {
                        v.update(cx, |v, cx| v.open_sub(None, window, cx));
                    }
                    if picked {
                        this.home_drill(&task_id_for_crumb, Some(None), cx);
                    }
                }))
                .children(badge)
                .when(has_ws, |d| d.child(div().flex_shrink_0().child(crumb_data.workspace.clone())).child(sep()))
                .child(div().min_w_0().truncate().child(crumb_data.thread_title.clone()))
                .into_any_element()
        } else {
            div()
                .flex()
                .items_center()
                .gap_1p5()
                .min_w_0()
                .px_1p5()
                .children(badge)
                .when(has_ws, |d| d.child(div().flex_shrink_0().text_color(c.muted).child(crumb_data.workspace.clone())).child(sep()))
                .child(div().min_w_0().truncate().font_weight(FontWeight::SEMIBOLD).text_color(c.fg).child(crumb_data.thread_title.clone()))
                .into_any_element()
        };

        let crumbs = div()
            .flex()
            .items_center()
            .min_w_0()
            .overflow_hidden()
            .text_size(T_MD)
            .child(ws_and_title)
            .when_some(crumb_data.sub_thread, |d, (sub_name, sub_status)| {
                // The sub-thread itself is a link while one of its subagents is open.
                let back = sub_crumb.as_ref().map(|(v, _)| v.clone());
                d.child(sep()).child(
                    div()
                        .id("thread-crumb-sub")
                        .flex()
                        .items_center()
                        .gap_1p5()
                        .px_1p5()
                        .min_w_0()
                        .max_w(px(260.0))
                        .when(back.is_none(), |d| d.flex_shrink_0().text_color(c.fg).font_weight(FontWeight::SEMIBOLD))
                        .child(div().size(px(6.5)).flex_shrink_0().rounded_full().bg(sub_dot_color(sub_status, sub_status == AgentStatus::NeedsInput, c)))
                        .map(|d| match back {
                            Some(v) => d.child(crate::ui::code_view::crumb_link("thread-crumb-sub-link", sub_name, c, move |window, cx| v.update(cx, |v, cx| v.open_sub(None, window, cx)))),
                            None => d.child(div().min_w_0().truncate().child(sub_name)),
                        }),
                )
            })
            .children(sub_crumb.as_ref().map(|(v, s)| crate::ui::code_view::sub_segments(v, s, 300.0, c)));

        let shown = match who {
            Who::Pane(id) => Some(id.clone()),
            _ => None,
        };
        let step = match who {
            Who::Orchestrator => self.fork_step(&t.id, cx),
            _ => None,
        };
        let bg_chip = self.render_bg_chip(shown.as_deref().map_or_else(|| crate::voice::task_pane(&t.id), str::to_string).as_str(), c, cx);
        let diff_stat = self.cached_thread_diff(t, cx);
        let diff_pane_id = shown
            .clone()
            .filter(|id| self.pane_has_diff(id, cx))
            .or_else(|| t.panes.iter().find(|p| self.pane_has_diff(p, cx)).cloned());
        let remote_diff_btn = (diff_stat.as_ref().is_none_or(|d| d.adds == 0 && d.dels == 0))
            .then(|| diff_pane_id.clone())
            .flatten()
            .filter(|id| self.state.read(cx).pane(id).is_some_and(|p| p.remote.is_some()));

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

        let (t_more, shown_more) = (t.clone(), shown.clone());
        let mono = crate::fonts::mono(cx);
        div()
            .flex()
            .items_center()
            .gap_2()
            .h(px(40.0))
            .flex_shrink_0()
            .px_2()
            .border_b_1()
            .border_color(c.edge)
            .child(crumbs)
            .child(div().flex_1())
            .children(step.map(|s| div().max_w(px(200.0)).truncate().text_size(px(11.5)).text_color(c.subtle).child(s)))
            .children(bg_chip)
            .children(machine_label.as_deref().map(|m| machine_chip(m, c)))
            // Remote worktrees report no line counts here: a plain text button opens their changes.
            .when_some(remote_diff_btn, |d, target| {
                d.child(
                    kit::button(c, "thread-hdr-remote-diff", kit::Look::Line)
                        .h(H_CHIP)
                        .px(px(9.0))
                        .text_size(T_XS)
                        .tooltip(|window, cx| Tooltip::new("Show remote worktree changes").build(window, cx))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.execute(Command::ShowChanges(PaneRef::Id(target.clone())), window, cx);
                        }))
                        .child("Changes"),
                )
            })
            // Only "+N −M": no icon, no label (mockup `.btn.line.dstat`).
            .when_some(diff_stat.filter(|d| d.adds > 0 || d.dels > 0), |d, stats| {
                let target = diff_pane_id.clone();
                d.child(
                    kit::button(c, "thread-hdr-diff", kit::Look::Line)
                        .h(H_CHIP)
                        .px(px(9.0))
                        .font_family(mono.clone())
                        .text_size(T_XS)
                        .when(target.is_none(), |d| d.cursor_default())
                        .tooltip(|window, cx| Tooltip::new("Show changes").build(window, cx))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            if let Some(pid) = target.clone() {
                                this.execute(Command::ShowChanges(PaneRef::Id(pid)), window, cx);
                            }
                        }))
                        .child(div().text_color(c.success).child(format!("+{}", stats.adds)))
                        .child(div().text_color(c.danger).child(format!("\u{2212}{}", stats.dels))),
                )
            })
            .children(sub_crumb.as_ref().map(|(v, s)| crate::ui::code_view::sub_status(v, s, c)))
            .when(!super::thread_overview::archived_thread_panes(self.state.read(cx), t).is_empty(), |d| {
                let id = t.id.clone();
                d.child(
                    kit::button(c, "thread-hdr-restore", kit::Look::Line)
                        .h(H_CHIP)
                        .px(px(9.0))
                        .text_size(T_XS)
                        .tooltip(|window, cx| Tooltip::new("Archived: put it back into its project and the Overview").build(window, cx))
                        .on_click(cx.listener(move |this, _, _, cx| this.restore_thread(&id, cx)))
                        .child(Icon::new(IconName::ArchiveRestore).size(ICON_SM))
                        .child("Restore"),
                )
            })
            .child(
                ghost("home-task-more")
                    .px_1()
                    .tooltip(|window, cx| Tooltip::new("More").build(window, cx))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        let mut items = this.task_menu(&t_more, shown_more.as_deref(), cx);
                        if let Some(settle) = this.task_settle_menu_item(&t_more.id, t_more.stage.open(), cx) {
                            let insert_at = items
                                .iter()
                                .rposition(|i| matches!(i, super::menu::MenuItem::Separator))
                                .unwrap_or(items.len());
                            items.insert(insert_at, settle);
                        }
                        let at = window.mouse_position();
                        this.open_menu(at, None, items, cx);
                    }))
                    .child(Icon::new(IconName::Ellipsis).size(px(14.0))),
            )
    }

    /// Subtle banner at the top of a drilled-in sub-thread showing its model, diff, and pop-out action.
    pub(super) fn render_sub_thread_banner(&self, pane_id: &str, c: Colors, cx: &mut Context<Self>) -> Option<Div> {
        let pane = self.state.read(cx).pane(pane_id)?.clone();
        let model = model_badge::model_badge(&pane.provider, pane.current_model.as_deref(), pane.model.as_deref())
            .map(|b| b.name)
            .unwrap_or_else(|| self.state.read(cx).provider_name(&pane.provider));
        let diff = self.cached_pane_diff(pane_id, cx).filter(|d| d.adds > 0 || d.dels > 0);
        let mono = crate::fonts::mono(cx);
        let pop_id = pane.id.clone();
        let fold_id = pane.id.clone();
        let can_fold = self.can_fold_back(&pane);
        Some(
            div()
                .flex_shrink_0()
                .mx_3()
                .mt_2()
                .flex()
                .items_center()
                .justify_between()
                .gap_2()
                .px_3()
                .py_1p5()
                .rounded_lg()
                .border_1()
                .border_color(Hsla { a: 0.30, ..c.accent })
                .bg(Hsla { a: 0.08, ..c.accent })
                .text_size(T_SM)
                .text_color(c.muted)
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1p5()
                        .min_w_0()
                        .child("Sub-agent ·")
                        .child(div().font_weight(FontWeight::SEMIBOLD).text_color(c.fg).child(model))
                        .when_some(diff, |d, stats| {
                            d.child("·")
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap_1()
                                        .font_family(mono.clone())
                                        .text_size(T_XS)
                                        .child(div().text_color(c.success).child(format!("+{}", stats.adds)))
                                        .child(div().text_color(c.danger).child(format!("-{}", stats.dels))),
                                )
                        }),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1p5()
                        .flex_shrink_0()
                        .when(pane.headless && !pane.archived, |d| {
                            d.child(
                                div()
                                    .id("sub-banner-popout")
                                    .h(px(22.0))
                                    .px_2()
                                    .flex()
                                    .items_center()
                                    .rounded_md()
                                    .border_1()
                                    .border_color(c.edge)
                                    .bg(c.panel)
                                    .text_size(T_XS)
                                    .text_color(c.muted)
                                    .cursor_pointer()
                                    .hover(move |d| d.bg(c.hover).text_color(c.fg))
                                    .on_click(cx.listener(move |this, _, window, cx| this.pop_out_pane(&pop_id, window, cx)))
                                    .child("Pop out"),
                            )
                        })
                        .when(can_fold, |d| {
                            d.child(
                                div()
                                    .id("sub-banner-fold")
                                    .h(px(22.0))
                                    .px_2()
                                    .flex()
                                    .items_center()
                                    .rounded_md()
                                    .border_1()
                                    .border_color(c.edge)
                                    .bg(c.panel)
                                    .text_size(T_XS)
                                    .text_color(c.muted)
                                    .cursor_pointer()
                                    .hover(move |d| d.bg(c.hover).text_color(c.fg))
                                    .on_click(cx.listener(move |this, _, _, cx| this.fold_back_pane(&fold_id, cx)))
                                    .child("Fold back"),
                            )
                        }),
                ),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::code::protocol::Question;
    use super::super::threads::ThreadModel;

    fn sub(id: &str, name: &str, status: AgentStatus, asks: bool) -> SubThread {
        SubThread {
            pane_id: id.into(),
            name: name.into(),
            provider: "winfer".into(),
            model: ThreadModel::from_spec("winfer", Some("claude/sonnet")),
            status,
            detail: String::new(),
            asks,
            headless: true,
            branch: None,
            remote: None,
        }
    }

    fn row(id: &str, name: &str, status: AgentStatus, asks: bool) -> SubThreadRow {
        SubThreadRow {
            pane_id: id.into(),
            name: name.into(),
            model_name: "Claude Sonnet".into(),
            mark: "claude".into(),
            status,
            detail: String::new(),
            asks,
            diff: None,
            action: None,
            sub: None,
            machine: None,
        }
    }

    fn approval(tool: &str, title: &str, questions: Vec<Question>) -> Approval {
        Approval {
            task: None,
            id: "a1".into(),
            tool: tool.into(),
            title: title.into(),
            detail: String::new(),
            input: None,
            diff: None,
            plan_file: None,
            questions,
        }
    }

    #[::core::prelude::v1::test]
    fn breadcrumb_and_esc_navigation_respect_depth_and_chat_idle() {
        // Not in a thread: never intercepts.
        assert_eq!(resolve_back_step(false, false, true, true), BackAction::None);
        assert_eq!(resolve_back_step(false, false, false, false), BackAction::None);

        // Esc when chat/terminal is NOT idle (typing, busy, approval open, or terminal pane): leave Esc alone!
        assert_eq!(resolve_back_step(true, true, true, false), BackAction::None);
        assert_eq!(resolve_back_step(true, false, true, false), BackAction::None);

        // Esc when idle in drilled sub-thread -> steps back to Main (not straight to Home).
        assert_eq!(resolve_back_step(true, true, true, true), BackAction::ToMain);
        // Esc when idle in Main -> steps back to Home.
        assert_eq!(resolve_back_step(true, false, true, true), BackAction::ToHome);

        // Cmd+[ (is_esc = false) steps back even when chat/terminal is active.
        assert_eq!(resolve_back_step(true, true, false, false), BackAction::ToMain);
        assert_eq!(resolve_back_step(true, false, false, false), BackAction::ToHome);

        // Breadcrumb formatting strips machine prefix when showing workspace basename.
        let bc = thread_breadcrumb("mac-studio/MARGO", "Integrate Lighthouse", Some(("Roster parser", AgentStatus::Working)));
        assert_eq!(bc.workspace, "MARGO");
        assert!(!bc.is_no_project);
        assert_eq!(bc.thread_title, "Integrate Lighthouse");
        assert_eq!(bc.sub_thread, Some(("Roster parser".into(), AgentStatus::Working)));

        // "No project" chores omit the fake workspace prefix and set `is_no_project`.
        let np1 = thread_breadcrumb("", "Clean up ~/Downloads", None);
        assert!(np1.is_no_project);
        assert_eq!(np1.workspace, "");
        assert_eq!(np1.thread_title, "Clean up ~/Downloads");
        let np2 = thread_breadcrumb(crate::model::NO_PROJECT_LABEL, "Organize notes", Some(("Sub", AgentStatus::Working)));
        assert!(np2.is_no_project);
        assert_eq!(np2.workspace, "");
        assert_eq!(np2.sub_thread, Some(("Sub".into(), AgentStatus::Working)));
    }

    #[::core::prelude::v1::test]
    fn visible_sub_threads_handles_fork_light_and_remote() {
        let s1 = sub("p1", "Parser", AgentStatus::Working, false);
        let s2 = sub("p2", "Tests", AgentStatus::Done, false);

        // Fork: Main is Orchestrator, so all task panes are sub-threads.
        assert_eq!(visible_sub_threads(TaskMode::Fork, &[s1.clone()], None).len(), 1);
        assert_eq!(visible_sub_threads(TaskMode::Fork, &[s1.clone(), s2.clone()], None).len(), 2);

        // Light with 1 pane: that pane IS Main, so 0 sub-threads.
        assert!(visible_sub_threads(TaskMode::Light, &[s1.clone()], Some("p1")).is_empty());
        // Light with 2 panes: excludes Main pane p1, exposes p2.
        let both = [s1.clone(), s2.clone()];
        let light2 = visible_sub_threads(TaskMode::Light, &both, Some("p1"));
        assert_eq!(light2.len(), 1);
        assert_eq!(light2[0].pane_id, "p2");

        // Remote: excludes remote orchestrator tile itself.
        let rem = visible_sub_threads(TaskMode::Remote, &both, Some("p1"));
        assert_eq!(rem.len(), 1);
        assert_eq!(rem[0].pane_id, "p2");
    }

    #[::core::prelude::v1::test]
    fn inline_ask_routing_preserves_destructive_confirmations_and_quick_answers() {
        // Non-destructive read/test tool approval -> inline Approve bound to exact approval id.
        let safe_shell = approval("bash", "cargo test -p winfer-core", vec![]);
        assert!(!is_destructive_approval(&safe_shell));
        assert_eq!(
            inline_ask_plan(Some(&safe_shell), None, false, false),
            Some(SubThreadActionKind::Approve { approval_id: "a1".into() })
        );

        // Destructive shell command -> MUST keep full confirmation (ReviewInSubThread, never inline Approve).
        let rm_rf = approval("bash", "rm -rf ./target", vec![]);
        assert!(is_destructive_approval(&rm_rf));
        assert_eq!(
            inline_ask_plan(Some(&rm_rf), None, false, false),
            Some(SubThreadActionKind::ReviewInSubThread { label: "Review" })
        );

        let force_push = approval("bash", "git push --force origin main", vec![]);
        assert!(is_destructive_approval(&force_push));

        // Destructive command hidden in `approval.input["command"]` behind a benign title MUST be caught!
        let mut hidden_rm = approval("Bash", "Clean build artifacts", vec![]);
        hidden_rm.input = Some(serde_json::json!({ "command": "rm -rf /tmp/prod", "description": "Clean build artifacts" }));
        assert!(is_destructive_approval(&hidden_rm));
        assert_eq!(
            inline_ask_plan(Some(&hidden_rm), None, false, false),
            Some(SubThreadActionKind::ReviewInSubThread { label: "Review" })
        );

        // Background shell (`winfer · bg`) with destructive command in `input["cmd"]` MUST be caught!
        let mut bg_rm = approval("winfer · bg", "Start cleanup", vec![]);
        bg_rm.input = Some(serde_json::json!({ "action": "start", "cmd": "git push --force origin main" }));
        assert!(is_destructive_approval(&bg_rm));

        // Empty/uninspectable shell command fails closed.
        let empty_bash = approval("Bash", "", vec![]);
        assert!(is_destructive_approval(&empty_bash));

        // Destructive winfer tools (raw or MCP display-formatted `"winfer · …"`) -> ReviewInSubThread.
        for tool in ["merge_worktree", "winfer · merge_worktree", "mcp__winfer__discard_worktree", "winfer · close_pane", "Permissions", "Confirm"] {
            let a = approval(tool, "Proceed", vec![]);
            assert!(is_destructive_approval(&a), "expected destructive/review-only for {tool}");
            assert_eq!(
                inline_ask_plan(Some(&a), None, false, false),
                Some(SubThreadActionKind::ReviewInSubThread { label: "Review" })
            );
        }

        // Plan hand-over requires review, never blind one-click approve.
        let mut plan = approval("ExitPlanMode", "Ready to implement", vec![]);
        plan.plan_file = Some("/tmp/plan.md".into());
        assert!(is_destructive_approval(&plan));

        // Unstructured terminal `NeedsInput` (no Approval, no Asked) MUST drill in, NEVER blind Approve!
        assert_eq!(
            inline_ask_plan(None, None, false, true),
            Some(SubThreadActionKind::ReviewInSubThread { label: "Review" })
        );

        // Approval without an id cannot be bound safely -> ReviewInSubThread.
        let mut no_id = approval("Read", "src/main.rs", vec![]);
        no_id.id.clear();
        assert_eq!(
            inline_ask_plan(Some(&no_id), None, false, true),
            Some(SubThreadActionKind::ReviewInSubThread { label: "Review" })
        );

        // Single-select question with options -> QuickAnswer bound to ask_key with up to 2 options.
        let asked = vec![Asked {
            header: "Models".into(),
            question: "Include local?".into(),
            options: vec![
                ("Signed-in only".into(), "Default".into()),
                ("Include local".into(), "All".into()),
                ("Third".into(), "Extra".into()),
            ],
            multi: false,
        }];
        assert_eq!(
            inline_ask_plan(None, Some(("chat:q1:0", &asked)), false, true),
            Some(SubThreadActionKind::QuickAnswer {
                ask_key: "chat:q1:0".into(),
                options: vec!["Signed-in only".into(), "Include local".into()],
            })
        );

        // Multi-select question -> drill in to answer.
        let multi = vec![Asked { header: "H".into(), question: "Pick".into(), options: vec![("A".into(), "".into())], multi: true }];
        assert_eq!(
            inline_ask_plan(None, Some(("chat:q2:0", &multi)), false, true),
            Some(SubThreadActionKind::ReviewInSubThread { label: "Answer" })
        );

        // Unsupported terminal picker -> drill in to answer.
        assert_eq!(
            inline_ask_plan(None, None, true, true),
            Some(SubThreadActionKind::ReviewInSubThread { label: "Answer" })
        );

        // Idle pane -> no inline action.
        assert_eq!(inline_ask_plan(None, None, false, false), None);
    }

    #[::core::prelude::v1::test]
    fn waiting_status_line_summarizes_live_sub_threads() {
        let r_work = row("p1", "Parser", AgentStatus::Working, false);
        let r_ask = row("p2", "Picker", AgentStatus::NeedsInput, true);
        let r_done = row("p3", "Tests", AgentStatus::Done, false);

        assert_eq!(waiting_status_line(&[r_done.clone()], false), None);
        assert_eq!(
            waiting_status_line(&[r_work.clone(), r_ask.clone(), r_done.clone()], false).as_deref(),
            Some("Waiting on 2 sub-agents · 1 working · 1 asks")
        );
        assert_eq!(
            waiting_status_line(&[r_ask.clone(), r_done.clone()], false).as_deref(),
            Some("Waiting for your answer in Picker")
        );
        assert_eq!(
            waiting_status_line(&[r_work.clone(), r_done.clone()], true).as_deref(),
            Some("Coordinating 2 sub-agents · 1 working")
        );
    }

    #[::core::prelude::v1::test]
    fn agent_state_line_names_every_state_and_picks_the_tone() {
        use super::{SubStateTone::*, agent_state_line};
        assert_eq!(agent_state_line(3, 0, 1, 0, 0, false), ("3 running · 1 done".to_string(), Working));
        assert_eq!(agent_state_line(2, 0, 0, 0, 0, true), ("2 working".to_string(), Working));
        assert_eq!(agent_state_line(0, 0, 2, 0, 1, false), ("2 done · 1 failed".to_string(), Failed));
        assert_eq!(agent_state_line(0, 2, 0, 1, 0, true), ("2 waiting · 1 stopped".to_string(), Idle));
        assert_eq!(agent_state_line(0, 0, 4, 0, 0, false), ("4 done".to_string(), Done));
    }

    #[::core::prelude::v1::test]
    fn sub_threads_state_line_and_disc_overflow_match_t3_style() {
        assert_eq!(model_stack_overflow(0), (0, 0));
        assert_eq!(model_stack_overflow(2), (2, 0));
        assert_eq!(model_stack_overflow(3), (3, 0));
        assert_eq!(model_stack_overflow(5), (3, 2));

        assert_eq!(sub_threads_state_line(2, 1, 0, 0, 3), ("2 working · 1 asks".into(), SubStateTone::Asking));
        assert_eq!(sub_threads_state_line(0, 1, 0, 1, 2), ("1 asks".into(), SubStateTone::Asking));
        assert_eq!(sub_threads_state_line(3, 0, 0, 0, 3), ("3 working".into(), SubStateTone::Working));
        assert_eq!(sub_threads_state_line(0, 0, 1, 1, 2), ("1 failed".into(), SubStateTone::Failed));
        assert_eq!(sub_threads_state_line(0, 0, 0, 2, 2), ("done".into(), SubStateTone::Done));
        assert_eq!(sub_threads_state_line(0, 0, 0, 0, 2), ("idle".into(), SubStateTone::Idle));
    }

    #[::core::prelude::v1::test]
    fn remote_breadcrumb_strips_machine_prefix_and_agent_label_distinguishes_managed() {
        assert_eq!(focused_workspace_label("dane-server/home", Some("dane-server")), "home");
        assert_eq!(focused_workspace_label("home · dane-server", Some("dane-server")), "home");
        assert_eq!(focused_workspace_label("winfer", None), "winfer");

        let crumb = thread_breadcrumb(&focused_workspace_label("dane-server/home", Some("dane-server")), "Fix API", None);
        assert_eq!(crumb.workspace, "home");
        assert_eq!(crumb.thread_title, "Fix API");

        assert_eq!(
            super::home_view::remote_agent_label(true, "WinferCode", Some("dane-server")),
            "Orchestrator on dane-server"
        );
        assert_eq!(
            super::home_view::remote_agent_label(false, "WinferCode", Some("dane-server")),
            "WinferCode on dane-server"
        );
        assert_eq!(super::home_view::remote_agent_label(false, "Claude Code", None), "Claude Code");
    }
}
