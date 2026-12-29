//! Auto-split: a WinferCode thread whose user wrote several independent tasks in one message
//! starts a thread of its own for each (`start_thread`), in the same project with its own
//! worktree, and keeps related or tiny ones itself.
//!
//! The pure parts (arguments, model and effort choice, who may split, the per-message cap) are
//! free functions with tests; the `Root` side finds the caller and starts the thread through
//! Home's one thread-creation entry point (`start_direct_light_task`).

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};

use gpui_kit::*;
use serde_json::{Value, json};

use super::Root;
use super::home::FirstMessage;
use crate::code::names::{self, ModelPick};
use crate::code::protocol::ModelInfo;

/// The tool's name.
pub(super) const TOOL: &str = "start_thread";

/// Threads one user message may be split into.
pub(super) const MAX_PER_MESSAGE: usize = 6;

/// Added to the system prompt of a WinferCode thread that may split (see [`Root::split_prompt`]).
pub(super) const SPLIT_PROMPT: &str = "Parallel threads: before you start on a message from the user, check whether it holds two or more independent tasks (each could be done, checked and committed on its own, without another's result). If it does, your first step is to hand each such task to a thread of its own with winfer's `start_thread` tool (mcp__winfer__start_thread; load it first if it's deferred), one call per task, all in one response: winfer runs them in parallel, each in its own worktree, which is faster than doing them one after another. Keep for yourself only tasks that depend on each other or touch the same code (keep those together), and quick questions or one-line edits. Never split a single task into parts; at most 6 threads per message. Give each thread a short title and a self-contained prompt: the goal, the context it needs from this chat, the files involved, how to check the result, and to commit on its own branch. Threads run on your model and effort; pass `model`/`effort` only when the user named one for all tasks or for that task (\"use Opus for the refactor\", \"do these on Gemini\", \"high effort\"). Set `wait` on each: true when the thread's result belongs in this chat (an investigation, review or comparison you report on, or something you build on); false when it's separate work the user follows in its own thread. winfer watches the ones you wait for and sends you their final replies as messages when they finish: never poll them, set up a watcher or ask the user to tell you; end your turn when nothing else is left and go on when the messages arrive. Then do what you kept, and reply with one short line listing the threads you started, each as the markdown link the tool returns (e.g. \"Started 2 threads: [CSV export](winfer://thread/…), [Docs](winfer://thread/…)\"); if the tool says it used another model than the one named, say so in that line. Don't ask first.";

/// The end of a split-off thread's first prompt: it doesn't split its own task again.
pub(super) fn child_note(parent: &str) -> String {
    format!("\n\n(Started by the thread “{parent}”, which split the user's message into threads. Do this task yourself; don't split it into more threads unless the user asks you to here.)")
}

pub(super) fn tool() -> Value {
    json!({
        "name": TOOL,
        "description": "Start a new thread in this project for one of several independent tasks the user gave in one message: a WinferCode chat of its own, in its own git worktree, shown in the sidebar like any thread (linked back to yours). It runs on your model and effort unless you pass model/effort (only when the user named them). Returns the thread's id, title and a markdown link to list in your reply. At most 6 per user message; never for a single task.",
        "inputSchema": { "type": "object", "properties": {
            "title": { "type": "string", "description": "A short name for the thread (2-5 words, what it works on)" },
            "prompt": { "type": "string", "description": "The task, self-contained: goal, context from this chat, files, how to check it, and to commit on its branch" },
            "model": { "type": "string", "description": "Only when the user named a model for this task or all of them, as said (e.g. \"opus\", \"gemini\") or a model spec; default: yours" },
            "effort": { "type": "string", "description": "Only when the user named one (e.g. low, medium, high); default: yours" },
            "wait": { "type": "boolean", "description": "true: you need its result here (to report, compare or build on): winfer sends you its final reply when it finishes, so don't poll. false: separate work the user follows in its own thread; you won't hear of it" }
        }, "required": ["title", "prompt", "wait"] }
    })
}

/// What kind of chat calls `start_thread`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Caller {
    /// Home's conductor or a task orchestrator.
    Home,
    /// An agent another agent started (a subagent or task agent), or a Home task's agent.
    SubAgent,
    /// A thread started by a split; `user_wrote`: its user has written to it since.
    SplitChild { user_wrote: bool },
    /// The user's own thread.
    Thread,
}

/// Whether `caller` gets the tool (and the prompt): a split-off thread too, for when its user
/// asks it to split later ([`guard`] checks each call).
pub(super) fn offered(caller: Caller) -> bool {
    matches!(caller, Caller::Thread | Caller::SplitChild { .. })
}

/// Whether `caller` may split now; why not otherwise.
pub(super) fn guard(caller: Caller) -> Result<(), String> {
    match caller {
        Caller::Home => Err("start_thread is for a thread's own agent; Home starts tasks with start_task.".into()),
        Caller::SubAgent => Err("Sub-agents and task agents don't start threads: do the task yourself.".into()),
        Caller::SplitChild { user_wrote: false } => Err("This thread was split off from another one: do its task yourself (it may split only when its user asks here).".into()),
        Caller::SplitChild { user_wrote: true } | Caller::Thread => Ok(()),
    }
}

/// A checked `start_thread` call.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct ThreadSpec {
    pub title: String,
    pub prompt: String,
    pub model: Option<String>,
    pub effort: Option<String>,
    /// The caller wants its result.
    pub wait: bool,
    /// Said back to the caller when the model or effort differs from what was asked.
    pub note: Option<String>,
}

/// Reads a `start_thread` call: `inherited` is the caller's (model spec, effort), used unless the
/// call names others; `models` what WinferCode offers (empty: not known yet).
pub(super) fn parse(a: &Value, inherited: (Option<String>, Option<String>), models: &[ModelInfo]) -> Result<ThreadSpec, String> {
    let text = |k: &str| a[k].as_str().map(str::trim).filter(|s| !s.is_empty()).map(str::to_string);
    let title = text("title").ok_or("Give the thread a short title.")?;
    let title: String = title.lines().next().unwrap_or_default().chars().take(60).collect();
    let prompt = text("prompt").ok_or("Give the thread its task as prompt.")?;
    let wanted = text("model").filter(|m| !is_default(m));
    let wanted_effort = text("effort").filter(|e| !is_default(e)).map(|e| e.to_lowercase());
    let (inherited_model, inherited_effort) = inherited;
    let mut notes = Vec::new();
    let model = match wanted {
        Some(w) => match pick_model(models, &w) {
            Picked::Exact(spec) => Some(spec),
            Picked::Closest(spec) => {
                notes.push(format!("“{w}” isn't available: it runs on {}", names::model_name(&spec, None)));
                Some(spec)
            }
            Picked::Unknown if models.is_empty() => Some(w),
            Picked::Unknown => {
                let on = inherited_model.as_deref().map_or_else(|| "the default model".to_string(), |m| names::model_name(m, None));
                notes.push(format!("“{w}” isn't available and nothing close is: it runs on {on}"));
                inherited_model.clone()
            }
        },
        None => inherited_model.clone(),
    };
    // A named model with its own effort levels: the effort asked for (or inherited) must be one.
    let effort = wanted_effort.clone().or(inherited_effort);
    let effort = match (effort, model.as_deref().and_then(|m| names::match_model(models, m))) {
        (Some(e), Some(info)) => {
            let levels = names::effort_levels(info.efforts.clone());
            if levels.iter().any(|l| *l == e) {
                Some(e)
            } else {
                let near = nearest_effort(&e, &levels);
                if wanted_effort.is_some() {
                    notes.push(format!("{} has no effort “{e}”: it uses {}", names::model_name(&info.spec, None), near.as_deref().unwrap_or("its default")));
                }
                near
            }
        }
        (e, _) => e,
    };
    let note = (!notes.is_empty()).then(|| notes.join("; "));
    Ok(ThreadSpec { title, prompt, model, effort, wait: a["wait"] == true, note })
}

fn is_default(s: &str) -> bool {
    matches!(s.to_lowercase().as_str(), "default" | "same" | "inherit" | "yours")
}

enum Picked {
    Exact(String),
    Closest(String),
    Unknown,
}

/// The model meant by `wanted`: the one named, else the closest (the first of several, or one
/// matching fewer of the words said, e.g. "opus 9" → the newest Opus).
fn pick_model(models: &[ModelInfo], wanted: &str) -> Picked {
    if models.is_empty() {
        return Picked::Unknown;
    }
    let options: Vec<(&str, &str)> = models.iter().map(|m| (m.spec.as_str(), m.label.as_str())).collect();
    match names::find_model(&options, wanted) {
        ModelPick::Found(i) => return Picked::Exact(models[i].spec.clone()),
        ModelPick::Ambiguous(list) => return list.first().map_or(Picked::Unknown, |i| Picked::Exact(models[*i].spec.clone())),
        ModelPick::Unknown => {}
    }
    let words: Vec<&str> = wanted.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).collect();
    for n in (1..words.len()).rev() {
        match names::find_model(&options, &words[..n].join(" ")) {
            ModelPick::Found(i) => return Picked::Closest(models[i].spec.clone()),
            ModelPick::Ambiguous(list) if !list.is_empty() => return Picked::Closest(models[list[0]].spec.clone()),
            _ => {}
        }
    }
    Picked::Unknown
}

/// The level of `levels` closest to `wanted` on the effort scale (none and ultra at its ends).
fn nearest_effort(wanted: &str, levels: &[String]) -> Option<String> {
    let rank = |e: &str| match e {
        "none" | "off" => Some(0),
        "ultra" => Some(names::EFFORTS.len() + 1),
        e => names::EFFORTS.iter().position(|x| *x == e).map(|i| i + 1),
    };
    let target = rank(wanted)?;
    levels.iter().filter_map(|l| rank(l).map(|r| (r.abs_diff(target), l))).min_by_key(|(d, _)| *d).map(|(_, l)| l.clone())
}

/// Threads started per caller pane since its user's last message: (that message's key, count).
static STARTED: LazyLock<Mutex<HashMap<String, (String, usize)>>> = LazyLock::new(Default::default);

/// Counts one more thread for `pane`'s user message `message`; an error past the cap.
pub(super) fn count_one(pane: &str, message: &str) -> Result<(), String> {
    let mut started = STARTED.lock().unwrap_or_else(|e| e.into_inner());
    let entry = started.entry(pane.to_string()).or_insert_with(|| (message.to_string(), 0));
    if entry.0 != message {
        *entry = (message.to_string(), 0);
    }
    if entry.1 >= MAX_PER_MESSAGE {
        return Err(format!("Already {MAX_PER_MESSAGE} threads for this message: do the rest yourself."));
    }
    entry.1 += 1;
    Ok(())
}

/// A parent thread's title short enough for a "from …" label.
pub(super) fn short(title: &str) -> String {
    const MAX: usize = 24;
    let title = title.trim();
    if title.chars().count() <= MAX {
        return title.to_string();
    }
    format!("{}…", title.chars().take(MAX - 1).collect::<String>().trim_end())
}

/// The link a split thread's name gets in a transcript.
pub(super) fn link(task_id: &str, title: &str) -> String {
    format!("[{}](winfer://thread/{task_id})", title.replace(['[', ']'], ""))
}

impl Root {
    /// Who `pane_id` is, for [`guard`].
    pub(super) fn split_caller(&self, pane_id: &str, cx: &App) -> Caller {
        if crate::voice::home_pane(pane_id).is_some() {
            return Caller::Home;
        }
        let s = self.state.read(cx);
        let Some(pane) = s.pane(pane_id) else { return Caller::SubAgent };
        // Someone else's message started it: it starts nothing itself.
        if pane.outside || pane.parent_pane.is_some() || pane.remote.is_some() || pane.provider != "winfer" {
            return Caller::SubAgent;
        }
        match self.home.tasks.iter().find(|t| t.panes.iter().any(|p| p == pane_id)) {
            // A task Home runs, or a pane its first agent (or orchestrator) started.
            Some(t) if t.managed() || t.panes.first().is_some_and(|p| p != pane_id) => Caller::SubAgent,
            Some(t) if t.split_from.is_some() => Caller::SplitChild { user_wrote: self.user_messages(pane_id, cx) > 1 },
            Some(_) => Caller::Thread,
            // Not (yet) a task's: an agent another one started (it named it), else the user's
            // own (a new thread's pane starts before its task is registered).
            None if pane.orchestrator_title.is_some() => Caller::SubAgent,
            None => Caller::Thread,
        }
    }

    /// How many messages the chat of `pane_id` got from its user (a split thread's first one is
    /// the prompt its parent wrote).
    fn user_messages(&self, pane_id: &str, cx: &App) -> usize {
        self.code_models.get(pane_id).map_or(0, |m| m.read(cx).state.items.iter().filter(|i| matches!(i, crate::code::state::Item::User { .. })).count())
    }

    /// The extra system prompt for a WinferCode chat that may split its user's messages.
    pub(super) fn split_prompt(&self, pane_id: &str, cx: &App) -> Option<&'static str> {
        offered(self.split_caller(pane_id, cx)).then_some(SPLIT_PROMPT)
    }

    /// The caller's model spec and effort: what its chat runs now, else what its pane started on.
    fn caller_model(&self, pane_id: &str, cx: &App) -> (Option<String>, Option<String>) {
        let pane = self.state.read(cx).pane(pane_id);
        let live = self.code_models.get(pane_id).map(|m| {
            let st = &m.read(cx).state;
            (Some(st.model.clone()).filter(|m| !m.is_empty()), Some(st.effort.clone()).filter(|e| !e.is_empty() && e != "default"))
        });
        let (model, effort) = live.unwrap_or_default();
        (model.or_else(|| pane.and_then(|p| p.model.clone())), effort.or_else(|| pane.and_then(|p| p.effort.clone())))
    }

    /// `start_thread`: a new thread of the user's own for one of the tasks in the caller's message.
    pub(super) fn tool_start_thread(&mut self, pane_id: &str, a: &Value, cx: &mut Context<Self>) -> Result<String, String> {
        self.load_home(cx);
        guard(self.split_caller(pane_id, cx))?;
        let models = self.code_models.get(pane_id).map(|m| m.read(cx).state.models.clone()).filter(|m| !m.is_empty()).unwrap_or_else(|| self.known_models(pane_id, cx));
        let spec = parse(a, self.caller_model(pane_id, cx), &models)?;
        let message = self.code_models.get(pane_id).and_then(|m| {
            // Not winfer's own messages: news of a thread doesn't start the count over.
            let users = |i: &&crate::code::state::Item| matches!(i, crate::code::state::Item::User { text, .. } if !crate::code::home_event::is_injected(text));
            m.read(cx).state.items.iter().rev().find(users).map(|i| i.key().to_string())
        });
        count_one(pane_id, message.as_deref().unwrap_or_default())?;
        let (ws_id, ws_name, provider) = {
            let s = self.state.read(cx);
            let pane = s.pane(pane_id).ok_or("Your pane is gone.")?;
            let ws = s.workspaces.iter().find(|w| w.id == pane.workspace_id).ok_or("Your project is gone.")?;
            (ws.id.clone(), ws.name.clone(), pane.provider.clone())
        };
        let parent = self.home.tasks.iter().find(|t| t.panes.first().is_some_and(|p| p == pane_id)).cloned();
        let parent_title = match &parent {
            Some(t) if !t.name.is_empty() => t.name.clone(),
            Some(t) => t.goal.clone(),
            None => self.pane_label(pane_id, cx),
        };
        let report = if spec.wait { super::thread_waits::REPORT_NOTE } else { "" };
        let prompt = format!("{}{}{report}", spec.prompt, child_note(&parent_title));
        // The split-off thread starts in the background: the user stays on the parent thread.
        let (task, pane) = self.keeping_focus(cx, |this, cx| {
            this.start_direct_light_task(&ws_id, &ws_name, &provider, &prompt, Some(true), spec.model.clone(), spec.effort.clone(), FirstMessage::default(), cx)
        })?;
        if let Some(t) = self.task_mut(&task.id) {
            t.name = spec.title.clone();
            t.split_from = Some(parent.as_ref().map_or_else(|| pane_id.to_string(), |p| p.id.clone()));
        }
        if spec.wait {
            self.wait_for_thread(pane_id, &pane, &spec.title);
        }
        self.save_home(cx);
        self.update_state(cx, |s| s.log_activity(&ws_id, format!("Split off thread “{}”", spec.title), Some(provider.clone())));
        cx.notify();
        let on = spec.model.as_deref().map_or_else(|| "the default model".to_string(), |m| names::model_name(m, None));
        let effort = spec.effort.as_deref().map(|e| format!(" · {e}")).unwrap_or_default();
        let note = spec.note.map(|n| format!(" Note: {n}.")).unwrap_or_default();
        Ok(format!("Started thread {} (id {}) on {on}{effort}, in its own worktree. Link: {}{note} {}", spec.title, task.id, link(&task.id, &spec.title), if spec.wait { super::thread_waits::WAITING } else { super::thread_waits::NOT_WAITING }))
    }

    /// A `winfer://thread/<task id>` link in a chat: opens that thread.
    pub(super) fn open_split_thread(&mut self, task_id: &str, cx: &mut Context<Self>) {
        let id = task_id.trim_end_matches('/').to_string();
        if self.task(&id).is_some() {
            self.open_thread(&id, None, cx);
        } else if self.state.read(cx).pane(&id).is_some() {
            // A parent that is a pane of the user's own.
            self.update_state(cx, |s| s.focus_pane(&id));
        } else {
            self.toast("That thread is gone.".to_string(), cx);
        }
    }

    /// "from <thread>" in a split-off thread's header: opens the thread it came from.
    pub(super) fn split_from_link(&self, task: &super::home::HomeTask, c: crate::theme::Colors, cx: &Context<Self>) -> Option<AnyElement> {
        let title = short(&self.split_parent_title(task, cx)?);
        let from = task.split_from.clone()?;
        Some(
            div()
                .id(SharedString::from(format!("split-from-{}", task.id)))
                .flex_shrink_0()
                .text_color(c.subtle)
                .cursor_pointer()
                .hover(|d| d.underline())
                .child(format!("from {title}"))
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.open_split_thread(&from, cx);
                }))
                .into_any_element(),
        )
    }

    /// [`Self::split_parent_title`] of a sidebar or Overview thread.
    pub(super) fn split_parent_of(&self, item: &super::threads::ThreadItem, cx: &App) -> Option<String> {
        match &item.kind {
            super::threads::ThreadKind::Task { task_id, .. } => self.task(task_id).and_then(|t| self.split_parent_title(t, cx)).map(|t| short(&t)),
            super::threads::ThreadKind::Pane { .. } => None,
        }
    }

    /// The title of the thread `task` was split off from, for "from …" labels.
    pub(super) fn split_parent_title(&self, task: &super::home::HomeTask, cx: &App) -> Option<String> {
        let from = task.split_from.as_deref()?;
        Some(match self.task(from) {
            Some(t) if !t.name.is_empty() => t.name.clone(),
            Some(t) => super::home::goal_from_prompt(&t.goal),
            // A pane of the user's own that wasn't a task's.
            None if self.state.read(cx).pane(from).is_some() => self.pane_label(from, cx),
            None => "another thread".to_string(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::{Caller, MAX_PER_MESSAGE, ModelInfo, child_note, count_one, guard, link, offered, parse, short, tool};
    use serde_json::json;

    fn models() -> Vec<ModelInfo> {
        let m = |spec: &str, label: &str, efforts: Option<&[&str]>| ModelInfo { spec: spec.into(), label: label.into(), detail: String::new(), efforts: efforts.map(|e| e.iter().map(|s| s.to_string()).collect()) };
        vec![
            m("claude/opus", "Opus 5.5", Some(&["low", "medium", "high", "xhigh", "max"])),
            m("claude/sonnet", "Sonnet 5.5", Some(&["low", "medium", "high"])),
            m("claude/haiku", "Haiku 5", Some(&[])),
            m("codex/gpt-6.1-sol", "GPT-6.1 Sol", Some(&["minimal", "low", "medium", "high"])),
        ]
    }

    fn inherited() -> (Option<String>, Option<String>) {
        (Some("claude/sonnet".into()), Some("high".into()))
    }

    #[test]
    fn needs_title_and_prompt() {
        assert!(parse(&json!({ "prompt": "x" }), inherited(), &models()).unwrap_err().contains("title"));
        assert!(parse(&json!({ "title": "x", "prompt": "  " }), inherited(), &models()).unwrap_err().contains("prompt"));
        let long = "a".repeat(200);
        let spec = parse(&json!({ "title": format!("{long}\nmore"), "prompt": " do it " }), inherited(), &models()).unwrap();
        assert_eq!(spec.title.chars().count(), 60);
        assert_eq!(spec.prompt, "do it");
        assert!(!spec.wait);
        assert!(parse(&json!({ "title": "x", "prompt": "y", "wait": true }), inherited(), &models()).unwrap().wait);
    }

    #[test]
    fn inherits_model_and_effort_by_default() {
        let spec = parse(&json!({ "title": "Docs", "prompt": "write docs" }), inherited(), &models()).unwrap();
        assert_eq!((spec.model.as_deref(), spec.effort.as_deref(), spec.note), (Some("claude/sonnet"), Some("high"), None));
        // "default" means the caller's too.
        let spec = parse(&json!({ "title": "Docs", "prompt": "x", "model": "default", "effort": "" }), inherited(), &models()).unwrap();
        assert_eq!((spec.model.as_deref(), spec.effort.as_deref()), (Some("claude/sonnet"), Some("high")));
        // Nothing known about the caller: the agent's defaults.
        let spec = parse(&json!({ "title": "Docs", "prompt": "x" }), (None, None), &models()).unwrap();
        assert_eq!((spec.model, spec.effort), (None, None));
    }

    #[test]
    fn explicit_model_and_effort_win() {
        let spec = parse(&json!({ "title": "Refactor", "prompt": "x", "model": "opus", "effort": "max" }), inherited(), &models()).unwrap();
        assert_eq!((spec.model.as_deref(), spec.effort.as_deref(), spec.note), (Some("claude/opus"), Some("max"), None));
        // Only the effort named: the caller's model at that effort.
        let spec = parse(&json!({ "title": "R", "prompt": "x", "effort": "Low" }), inherited(), &models()).unwrap();
        assert_eq!((spec.model.as_deref(), spec.effort.as_deref()), (Some("claude/sonnet"), Some("low")));
    }

    #[test]
    fn per_task_models() {
        let calls = [json!({ "title": "Refactor", "prompt": "a", "model": "Opus" }), json!({ "title": "Docs", "prompt": "b", "model": "haiku" }), json!({ "title": "Tests", "prompt": "c" })];
        let got: Vec<Option<String>> = calls.iter().map(|a| parse(a, inherited(), &models()).unwrap().model).collect();
        assert_eq!(got, [Some("claude/opus".into()), Some("claude/haiku".into()), Some("claude/sonnet".into())]);
        // Haiku takes no effort levels: the inherited "high" gives way to its default, silently.
        let spec = parse(&calls[1], inherited(), &models()).unwrap();
        assert_eq!((spec.effort, spec.note), (None, None));
    }

    #[test]
    fn unavailable_model_falls_back_and_says_so() {
        // Nothing like Gemini here: the caller's model, with a note.
        let spec = parse(&json!({ "title": "T", "prompt": "x", "model": "gemini" }), inherited(), &models()).unwrap();
        assert_eq!(spec.model.as_deref(), Some("claude/sonnet"));
        assert!(spec.note.unwrap().contains("“gemini” isn't available"));
        // A version that isn't offered: the closest one.
        let spec = parse(&json!({ "title": "T", "prompt": "x", "model": "opus 9" }), inherited(), &models()).unwrap();
        assert_eq!(spec.model.as_deref(), Some("claude/opus"));
        assert!(spec.note.unwrap().contains("isn't available"));
        // An effort the model lacks: the nearest it has.
        let spec = parse(&json!({ "title": "T", "prompt": "x", "model": "sonnet", "effort": "xhigh" }), inherited(), &models()).unwrap();
        assert_eq!(spec.effort.as_deref(), Some("high"));
        assert!(spec.note.unwrap().contains("no effort “xhigh”"));
        // Models not listed yet: the name passes as said.
        let spec = parse(&json!({ "title": "T", "prompt": "x", "model": "claude/opus" }), inherited(), &[]).unwrap();
        assert_eq!(spec.model.as_deref(), Some("claude/opus"));
    }

    #[test]
    fn recursion_guard() {
        assert!(guard(Caller::Thread).is_ok());
        assert!(guard(Caller::Home).is_err());
        assert!(guard(Caller::SubAgent).is_err());
        assert!(guard(Caller::SplitChild { user_wrote: false }).unwrap_err().contains("split off"));
        assert!(guard(Caller::SplitChild { user_wrote: true }).is_ok());
        assert!(offered(Caller::Thread) && offered(Caller::SplitChild { user_wrote: false }));
        assert!(!offered(Caller::Home) && !offered(Caller::SubAgent));
        assert!(child_note("Big refactor").contains("don't split it"));
    }

    #[test]
    fn caps_threads_per_message() {
        let pane = "pane-cap-test";
        for _ in 0..MAX_PER_MESSAGE {
            count_one(pane, "m1").unwrap();
        }
        assert!(count_one(pane, "m1").is_err());
        // The next message starts over.
        assert!(count_one(pane, "m2").is_ok());
    }

    #[test]
    fn links_name_the_thread() {
        assert_eq!(link("t-3", "CSV [export]"), "[CSV export](winfer://thread/t-3)");
        assert_eq!(short("Docs"), "Docs");
        assert_eq!(short("Please do these: 1) build a small CLI"), "Please do these: 1) bui…");
        assert_eq!(tool()["inputSchema"]["required"], json!(["title", "prompt", "wait"]));
    }
}
