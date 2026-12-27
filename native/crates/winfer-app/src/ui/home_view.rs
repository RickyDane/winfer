//! The Home view: the conductor's chat (or a forked task's) in the middle, and a live rail with
//! what needs the user, the tasks, the reviews, every machine's workspaces and usage left.
//! The rail is built from app state; no model is involved.

use crate::theme::{ICON, ICON_SM, R_MD, SP_4, T_MD, T_SM, T_XS};
use crate::ui::code_view::spinner;
use super::commands::{Command, PaneRef, ViewTarget};
use super::home::{HomeTask, Shown, Stage, TaskMode};
use super::home_nav::{self, Refs, RowStatus, TaskInfo, Who};
use super::menu::{MenuChoice, MenuItem};
use super::sidebar::{card_bg, monogram_tile};
use super::*;
use crate::model::AgentStatus;
use crate::voice::{CONDUCTOR, task_pane};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::input::{Escape as InputEscape, Input, InputEvent, InputState, MoveDown, MoveUp};

const RAIL_WIDTH: f32 = 320.0;

/// One of a task's threads, as its picker lists it; `pick` is what `home_drill` shows (None: its
/// orchestrator).
pub(super) struct Thread {
    pub(super) pick: Option<String>,
    pub(super) name: String,
    pub(super) status: AgentStatus,
    pub(super) sub: String,
    pub(super) asks: bool,
    pub(super) on: bool,
}

/// A task's thread picker, open.
pub(super) struct ThreadCombo {
    task: String,
    search: Entity<InputState>,
    /// The row Enter picks, moved by the arrow keys and the pointer.
    cursor: usize,
    scroll: ScrollHandle,
    /// Had the keyboard before, and gets it back.
    before: Option<FocusHandle>,
    _events: Subscription,
}

/// A card's stage pill colors.
fn shown_color(status: Shown, c: &Colors) -> Hsla {
    match status {
        Shown::Stage(stage) => stage_color(stage, c),
        Shown::Paused => c.warning,
        Shown::Idle => c.muted,
    }
}

fn stage_color(stage: Stage, c: &Colors) -> Hsla {
    match stage {
        Stage::Planning | Stage::Checking | Stage::Running => c.accent,
        Stage::NeedsYou => c.warning,
        Stage::Ready => c.success,
        Stage::Failed => c.danger,
        Stage::Merged | Stage::Cancelled => c.subtle,
    }
}

fn section(c: Colors, title: &str, count: Option<usize>) -> Div {
    div()
        .flex()
        .items_center()
        .gap_1p5()
        .h(px(26.0))
        .mt_3()
        .px_1()
        .text_size(T_XS)
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(c.subtle)
        .child(title.to_string())
        .children(count.filter(|n| *n > 0).map(|n| div().font_weight(FontWeight::NORMAL).child(n.to_string())))
}

/// Something waiting for the user in a task: (task id, the agent pane to open, what it asks).
pub(super) type Waiting = (String, Option<String>, String);

/// An agent's status dot.
fn status_color(status: AgentStatus, c: &Colors) -> Hsla {
    match status {
        AgentStatus::Working => c.success,
        AgentStatus::NeedsInput => c.warning,
        AgentStatus::Error => c.danger,
        AgentStatus::Done => c.subtle,
        AgentStatus::Idle => c.border_strong,
    }
}

/// A paired machine's name, by its peer id.
pub(super) fn machine_name(peer: &str) -> Option<String> {
    crate::connect::peer_name(peer).or_else(|| (cfg!(debug_assertions) && peer == DEMO_PEER).then(|| "mac-studio".to_string()))
}

/// The machine a remote task of the Home demo runs on (`WINFER_NATIVE_HOME_DEMO`).
pub(super) const DEMO_PEER: &str = "demo-peer";


fn pill(text: &str, color: Hsla) -> Div {
    div().flex_shrink_0().px_1p5().h(px(18.0)).flex().items_center().rounded(px(5.0)).bg(Hsla { a: 0.14, ..color }).text_color(color).text_size(px(10.5)).font_weight(FontWeight::MEDIUM).child(text.to_string())
}

/// Formats the main agent label for a `TaskMode::Remote` thread:
/// `"Orchestrator on {m}"` only when Home-orchestrated (`managed == true`);
/// for direct/adopted remote threads, uses the agent/provider name (e.g. `"WinferCode on {m}"`).
pub(super) fn remote_agent_label(managed: bool, agent: &str, machine: Option<&str>) -> String {
    let base = if managed {
        "Orchestrator"
    } else if agent.trim().is_empty() {
        "Agent"
    } else {
        agent.trim()
    };
    match machine.filter(|m| !m.is_empty()) {
        Some(m) => format!("{base} on {m}"),
        None => base.to_string(),
    }
}

impl Root {
    pub(super) fn render_home(&mut self, threads: &super::threads::ThreadList, c: &Colors, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let c = *c;
        self.load_home(cx);
        let chat = self.render_home_chat(threads, c, window, cx);
        // The sidebar lists the tasks when it groups by them; the panel only when it doesn't (or is closed).
        let rail = (!self.sidebar_lists_tasks(cx)).then(|| self.render_home_rail(c, cx));
        div().size_full().flex().gap_2().child(chat).children(rail)
    }

    /// The thread's chat view, made on first use.
    pub(super) fn home_view_for(&mut self, pane_id: &str, window: &mut Window, cx: &mut Context<Self>) -> Option<Entity<CodeView>> {
        if let Some(v) = self.home.views.get(pane_id) {
            return Some(v.clone());
        }
        let model = self.home_model(pane_id)?;
        let app = self.state.clone();
        let view = cx.new(|cx| CodeView::new(model, app, window, cx));
        let pane = pane_id.to_string();
        cx.subscribe_in(&view, window, move |this, _, OpenLink(href), window, cx| {
            // winfer://task/3 and winfer://pane/api/2: the orchestrator's links to its tasks and agents.
            if let Some(target) = href.strip_prefix("winfer://") {
                this.open_home_link(target, window, cx);
                return;
            }
            if href.starts_with("http://") || href.starts_with("https://") {
                this.open_link(pane.clone(), terminal::Link::Web(href.clone()), false, window, cx);
                return;
            }
            let (name, line) = crate::code::links::split_line(href);
            let path = crate::ui::viewer::percent_decode(name.trim_start_matches("file://"));
            let path = winfer_core::folders::strip_drive_slash(&path).into_owned();
            this.viewer.update(cx, |v, cx| v.open(path, line, false, cx));
        })
        .detach();
        cx.subscribe_in(&view, window, |this, _, ev: &super::thread_view::SubThreadEvent, window, cx| {
            this.handle_sub_thread_event(ev.clone(), window, cx);
        })
        .detach();
        cx.subscribe_in(&view, window, |this, _, ev: &crate::ui::setup_view::SetupActionEvent, window, cx| {
            this.handle_setup_action(ev.clone(), window, cx);
        })
        .detach();
        cx.subscribe_in(&view, window, |this, _, ev: &super::server_card::ServerCardEvent, window, cx| this.server_card_clicked(ev.clone(), window, cx)).detach();
        if pane_id == CONDUCTOR {
            view.update(cx, |v, cx| v.set_changes(&self.home.changes, cx));
            cx.subscribe_in(&view, window, |this, _, ev: &crate::ui::code_view::VoiceAction, window, cx| this.voice_strip_action(ev.0, window, cx)).detach();
        }
        self.home.views.insert(pane_id.to_string(), view.clone());
        Some(view)
    }

    /// Home's task numbers and paired machines, which its chats turn into links and chips.
    fn home_refs(&self, cx: &App) -> Refs {
        let mut tasks: Vec<u32> = self.home.tasks.iter().map(|t| t.number).collect();
        tasks.sort_unstable();
        tasks.dedup();
        let mut machines: Vec<String> = crate::connect::get().map(|c| c.peers().into_iter().map(|p| p.name).filter(|n| !n.trim().is_empty()).collect()).unwrap_or_default();
        if cfg!(debug_assertions) && self.home.tasks.iter().any(|t| t.machine.as_deref() == Some(DEMO_PEER)) {
            machines.push("mac-studio".into());
        }
        let s = self.state.read(cx);
        let first_agent = |t: &HomeTask| t.panes.iter().filter_map(|id| s.pane(id)).find(|p| p.provider != "shell");
        let info = self.home.tasks.iter().map(|t| TaskInfo {
            number: t.number,
            title: if t.name.is_empty() {
                let g = t.goal.lines().map(home_nav::one_line).find(|l| !l.is_empty()).unwrap_or_default();
                if g.is_empty() { t.title() } else { g }
            } else {
                t.name.clone()
            },
            workspace: t.workspace.clone(),
            // What its first agent runs now, else what the task was given (for its row's logo).
            provider: t.agent.clone().or_else(|| first_agent(t).map(|p| p.provider.clone())),
            model: first_agent(t).and_then(|p| p.current_model.clone().or_else(|| p.model.clone())).or_else(|| t.model.clone()),
            status: match t.stage {
                Stage::Planning | Stage::Running | Stage::Checking => RowStatus::Running,
                Stage::NeedsYou => RowStatus::NeedsYou,
                Stage::Failed => RowStatus::Failed,
                Stage::Ready | Stage::Merged | Stage::Cancelled => RowStatus::Ready,
            },
        }).collect();
        Refs { tasks, machines, info }
    }

    fn render_home_chat(&mut self, threads: &super::threads::ThreadList, c: Colors, window: &mut Window, cx: &mut Context<Self>) -> Div {
        if let Some(t) = self.home.thread.clone()
            && self.task(&t).is_none()
        {
            self.home.thread = None;
        }
        let refs = self.home_refs(cx);
        for v in self.home.views.values() {
            v.update(cx, |v, cx| v.set_refs(refs.clone(), cx));
        }
        if let Some(v) = self.home.views.get(CONDUCTOR) {
            v.update(cx, |v, cx| v.set_changes(&self.home.changes, cx));
        }
        // The sidebar's task rows and "Needs you" show what waits when it lists tasks.
        let waiting = if self.sidebar_lists_tasks(cx) { Vec::new() } else { self.home_waiting(cx) };
        let panel = |d: Div| d.flex_1().min_w_0().h_full().flex().flex_col().overflow_hidden().rounded(crate::theme::R_LG).border_1().border_color(c.edge).bg(c.panel);
        if let Some(task_id) = self.home.thread.clone()
            && let Some(t) = self.task(&task_id).cloned()
        {
            let waiting: Vec<_> = waiting.into_iter().filter(|w| w.0 != task_id).collect();
            return panel(div()).relative().children(self.render_task_chat(&t, threads, &waiting, c, window, cx));
        }

        // The conductor runs while Home's own chat shows (a thread's full page doesn't start it).
        let started = self.conductor(cx).map(|_| ());
        let mut replies = None;
        let body: AnyElement = match started.and_then(|_| self.home_view_for(CONDUCTOR, window, cx).ok_or_else(|| "Couldn't open the chat.".to_string())) {
            Ok(view) => {
                let tail = self.teams_tail(None, c, cx);
                view.update(cx, |v, cx| v.set_tail(tail, cx));
                div().flex_1().min_h_0().child(view).into_any_element()
            }
            Err(e) => {
                replies = self.render_teams_replies(None, c, cx);
                div().flex_1().flex().items_center().justify_center().p_6().text_size(T_MD).text_color(c.muted).child(e).into_any_element()
            }
        };
        let step = self.orchestrator_step(cx);
        // The conductor's running subagents and background shells (e.g. a release it watches), as on agent panes.
        let bg_chip = self.render_bg_chip(CONDUCTOR, c, cx);
        let title = div().flex().items_center().gap(SP_4).flex_shrink_0().text_size(T_MD).text_color(c.fg).font_weight(FontWeight::SEMIBOLD)
            .child(Icon::new(IconName::House).size(ICON).text_color(c.muted))
            .child("Home");
        let header = div()
            .flex()
            .items_center()
            .gap(SP_4)
            .h(crate::theme::H_HEADER)
            .flex_shrink_0()
            .pl(px(16.0))
            .pr(SP_4)
            .border_b_1()
            .border_color(c.edge)
            .child(title)
            .children(self.local_badge(c))
            .child(div().flex_1())
            .children(step.map(|s| div().max_w(px(260.0)).truncate().text_size(T_SM).text_color(c.subtle).child(s)))
            .children(bg_chip)
            .child(
                crate::ui::kit::button(c, "home-fresh", crate::ui::kit::Look::Ghost)
                    .tooltip(|window, cx| Tooltip::new("Start a new conversation with Home's orchestrator (tasks stay)").build(window, cx))
                    .on_click(cx.listener(|this, _, _, cx| this.stop_conductor(cx)))
                    .child(Icon::new(IconName::RotateCcw).size(ICON_SM))
                    .child("New chat"),
            );
        panel(div()).child(header).children(replies).children(self.render_waiting(&waiting, c, cx)).child(body)
    }

    /// What a task's chat shows: its picked agent, else its main chat. A remote task's
    /// orchestrator gets a tile here (as the sidebar opens one), streamed like any.
    pub(super) fn home_who(&mut self, t: &HomeTask, cx: &mut Context<Self>) -> Who {
        let who = {
            let s = self.state.read(cx);
            let remote = t.machine.clone().and_then(|peer| {
                let pane = t.remote_pane.clone().or_else(|| self.connect.mirrors.get(&peer)?.panes.iter().find(|p| t.orchestrated_by(p)).map(|p| p.id.clone()))?;
                Some((peer, pane))
            });
            let tile = remote.as_ref().and_then(|(peer, pane)| s.all_panes().find(|p| p.remote.as_ref().is_some_and(|r| r.peer == *peer && r.pane == *pane)).map(|p| p.id.clone()));
            let picked = self.home.agent.get(&t.id).map(String::as_str);
            home_nav::who(t.mode, picked, &t.panes, |p| s.pane(p).is_some(), tile, remote)
        };
        match who {
            // The demo's remote task: a local chat stands in for that machine's tile.
            Who::Remote(peer, pane) if cfg!(debug_assertions) && peer == DEMO_PEER => if self.state.read(cx).pane(&pane).is_some() { Who::Pane(pane) } else { Who::Nothing },
            Who::Remote(peer, pane) => self.remote_tile(&peer, &pane, cx).map_or(Who::Nothing, Who::Pane),
            w => w,
        }
    }

    /// What to call an agent of a task: its pane's name, or "Orchestrator".
    fn agent_label(&self, t: &HomeTask, who: &Who, cx: &App) -> String {
        match who {
            Who::Pane(id) if t.mode == TaskMode::Remote && !t.panes.iter().any(|p| p == id) => {
                let s = self.state.read(cx);
                let agent = s
                    .pane(id)
                    .map(|p| s.provider_name(&p.provider))
                    .or_else(|| t.agent.as_deref().map(|a| s.provider_name(a)))
                    .unwrap_or_else(|| "Agent".to_string());
                let machine = t
                    .machine
                    .as_deref()
                    .and_then(machine_name)
                    .or_else(|| t.workspace.split_once('/').map(|(m, _)| m.to_string()));
                remote_agent_label(t.managed(), &agent, machine.as_deref())
            }
            Who::Pane(id) => {
                let s = self.state.read(cx);
                s.pane(id).map_or_else(|| "Agent".into(), |p| s.pane_label(p))
            }
            _ => "Orchestrator".into(),
        }
    }

    /// Whether the currently shown chat in `t` is a drilled-in sub-thread (rather than Main).
    pub(super) fn is_drilled_sub_thread(&self, t: &HomeTask, who: &Who, cx: &App) -> Option<String> {
        let Who::Pane(id) = who else { return None };
        match t.mode {
            TaskMode::Fork => Some(id.clone()),
            TaskMode::Light => {
                let s = self.state.read(cx);
                let main = t.panes.iter().find(|p| s.pane(p).is_some());
                (main.map(String::as_str) != Some(id.as_str())).then(|| id.clone())
            }
            TaskMode::Remote => t.panes.iter().any(|p| p == id).then(|| id.clone()),
        }
    }

    /// A task's chat inside Home: breadcrumb, inline sub-threads card in Main chat, drill-in banner,
    /// and the chat/terminal body.
    fn render_task_chat(&mut self, t: &HomeTask, threads: &super::threads::ThreadList, waiting: &[Waiting], c: Colors, window: &mut Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let who = self.home_who(t, cx);
        let label = self.agent_label(t, &who, cx);
        let drilled_pane = self.is_drilled_sub_thread(t, &who, cx);
        let drilled_sub = drilled_pane.as_ref().map(|pid| {
            let status = self.state.read(cx).pane(pid).map(|p| p.status).unwrap_or_default();
            (label.as_str(), status)
        });
        let header = self.render_focused_thread_header(t, &who, drilled_sub, c, cx);

        // Build inline sub-threads card for Main chat (only when viewing Main, not when drilled into a sub-thread).
        let sub_card = if drilled_pane.is_none() {
            let main_pane_id = match &who {
                Who::Pane(id) => Some(id.as_str()),
                _ => None,
            };
            let main_busy = match &who {
                Who::Orchestrator => self.home_model(&task_pane(&t.id)).is_some_and(|m| m.read(cx).state.busy),
                Who::Pane(id) => self.code_models.get(id).is_some_and(|m| m.read(cx).state.busy),
                _ => false,
            };
            threads
                .find(&super::threads::ThreadId::Task(t.id.clone()))
                .or_else(|| threads.archived.iter().find(|i| i.id.as_str() == t.id))
                .and_then(|item| self.build_sub_threads_card(t, item, main_pane_id, main_busy, cx))
        } else {
            None
        };

        // Only show the fallback thread combo if Main isn't rendering the inline CodeView card (e.g. terminal Main).
        let inline_hosted = match &who {
            Who::Orchestrator => true,
            Who::Pane(id) => {
                let provider = self.state.read(cx).pane(id).map(|p| p.provider.clone()).unwrap_or_default();
                self.uses_code(&provider, id, cx)
            }
            _ => false,
        };
        let threads_combo = if drilled_pane.is_none() && (!inline_hosted || sub_card.is_none()) {
            self.render_thread_combo(t, &who, c, cx)
        } else {
            None
        };

        let mut out: Vec<AnyElement> = vec![header.into_any_element()];
        if let Some(pid) = &drilled_pane {
            if let Some(banner) = self.render_sub_thread_banner(pid, c, cx) {
                out.push(banner.into_any_element());
            }
        }
        out.extend(threads_combo.map(IntoElement::into_any_element));
        // In the conversation itself where winfer draws it (`render_task_body`).
        if !matches!(who, Who::Pane(_)) || !inline_hosted {
            out.extend(self.render_teams_replies(Some(&t.panes), c, cx));
        }
        out.extend(self.render_waiting(waiting, c, cx).map(IntoElement::into_any_element));
        out.push(self.render_task_body(t, &who, &label, sub_card, c, window, cx));
        out
    }

    /// A task's threads: a fork's orchestrator, then its agents here, each with its status and
    /// what it asks or does. `who`: the one shown (marked `on`).
    pub(super) fn task_threads(&self, t: &HomeTask, who: Option<&Who>, cx: &App) -> Vec<Thread> {
        let s = self.state.read(cx);
        let ask = |m: Option<&Entity<crate::code::session::CodeModel>>| m.and_then(|m| m.read(cx).state.approvals.first().map(home_nav::ask_text));
        let mut threads = Vec::new();
        if t.mode == TaskMode::Fork {
            let asked = ask(self.home_model(&task_pane(&t.id)).as_ref());
            let step = self.fork_step(&t.id, cx);
            let status = if asked.is_some() { AgentStatus::NeedsInput } else if step.is_some() { AgentStatus::Working } else { AgentStatus::Idle };
            let (sub, asks) = home_nav::thread_sub(asked.as_deref(), step.as_deref(), status);
            threads.push(Thread { pick: None, name: "Orchestrator".into(), status, sub, asks, on: who == Some(&Who::Orchestrator) });
        }
        for p in t.panes.iter().filter_map(|p| s.pane(p)) {
            let asked = ask(self.code_models.get(&p.id));
            let status = if asked.is_some() { AgentStatus::NeedsInput } else { p.status };
            let step = s.progress.get(&p.id).and_then(|e| e.step.clone());
            let (sub, asks) = home_nav::thread_sub(asked.as_deref(), step.as_deref(), status);
            let (status, sub, asks) = match &p.remote {
                Some(r) => home_nav::remote_sub_state(crate::connect::get().is_some_and(|c| c.is_up(&r.peer)), status, sub, asks),
                None => (status, sub, asks),
            };
            threads.push(Thread { pick: Some(p.id.clone()), name: s.pane_label(p), status, sub, asks, on: who == Some(&Who::Pane(p.id.clone())) });
        }
        threads
    }

    /// The open thread picker's task, its threads matching the search, and the search.
    fn thread_matches(&mut self, cx: &mut Context<Self>) -> Option<(String, Vec<Thread>)> {
        let open = self.home.thread_combo.as_ref()?;
        let (task_id, query) = (open.task.clone(), open.search.read(cx).value().to_string());
        let t = self.task(&task_id)?.clone();
        let who = self.home_who(&t, cx);
        let found = self.task_threads(&t, Some(&who), cx).into_iter().filter(|th| crate::ui::android::matches_query(&format!("{} {}", th.name, th.sub), &query)).collect();
        Some((task_id, found))
    }

    fn toggle_thread_combo(&mut self, task_id: &str, window: &mut Window, cx: &mut Context<Self>) {
        if self.home.thread_combo_dismissed.take().is_some_and(|at| at.elapsed() < std::time::Duration::from_millis(300)) {
            return;
        }
        if self.home.thread_combo.is_some() {
            return self.close_thread_combo(window, cx);
        }
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Search threads"));
        let events = cx.subscribe_in(&search, window, |this, _, event: &InputEvent, window, cx| match event {
            InputEvent::Change => this.reset_thread_cursor(cx),
            InputEvent::PressEnter { .. } => this.choose_thread_cursor(window, cx),
            _ => {}
        });
        let before = window.focused(cx);
        search.read(cx).focus_handle(cx).focus(window, cx);
        self.home.thread_combo = Some(ThreadCombo { task: task_id.to_string(), search, cursor: 0, scroll: ScrollHandle::new(), before, _events: events });
        self.reset_thread_cursor(cx);
    }

    fn close_thread_combo(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(open) = self.home.thread_combo.take() else { return };
        if let Some(before) = open.before {
            before.focus(window, cx);
        }
        cx.notify();
    }

    /// Puts the cursor on the thread shown, or on the first match once something is searched.
    fn reset_thread_cursor(&mut self, cx: &mut Context<Self>) {
        let Some((_, found)) = self.thread_matches(cx) else { return };
        let searching = self.home.thread_combo.as_ref().is_some_and(|o| !o.search.read(cx).value().trim().is_empty());
        let at = if searching { 0 } else { found.iter().position(|th| th.on).unwrap_or(0) };
        if let Some(open) = self.home.thread_combo.as_mut() {
            open.cursor = at;
            open.scroll.scroll_to_item(at);
        }
        cx.notify();
    }

    fn move_thread_cursor(&mut self, down: bool, cx: &mut Context<Self>) {
        let Some((_, found)) = self.thread_matches(cx) else { return };
        let last = found.len().saturating_sub(1);
        if let Some(open) = self.home.thread_combo.as_mut() {
            open.cursor = if down { (open.cursor + 1).min(last) } else { open.cursor.min(last).saturating_sub(1) };
            open.scroll.scroll_to_item(open.cursor);
        }
        cx.notify();
    }

    fn choose_thread_cursor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((task_id, mut found)) = self.thread_matches(cx) else { return };
        if found.is_empty() {
            return;
        }
        let cursor = self.home.thread_combo.as_ref().map_or(0, |o| o.cursor).min(found.len() - 1);
        let pick = found.swap_remove(cursor).pick;
        self.choose_thread(&task_id, pick, window, cx);
    }

    fn choose_thread(&mut self, task_id: &str, pick: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        self.close_thread_combo(window, cx);
        self.home_drill(task_id, Some(pick), cx);
    }

    /// A task's thread picker (like the side panel's device picker): a button naming the thread
    /// shown and how many others ask; open, a search field over its threads. None with one thread.
    fn render_thread_combo(&mut self, t: &HomeTask, who: &Who, c: Colors, cx: &mut Context<Self>) -> Option<Div> {
        let threads = self.task_threads(t, Some(who), cx);
        if threads.len() < 2 {
            if self.home.thread_combo.as_ref().is_some_and(|o| o.task == t.id) {
                self.home.thread_combo = None;
            }
            return None;
        }
        let open = self.home.thread_combo.as_ref().filter(|o| o.task == t.id);
        let asking = threads.iter().filter(|th| th.asks && !th.on).count();
        let shown = threads.iter().find(|th| th.on);
        let (dot, name, sub, sub_warn) = shown.map_or((AgentStatus::Idle, "Pick a thread".to_string(), String::new(), false), |th| (th.status, th.name.clone(), th.sub.clone(), th.asks));
        let border = if open.is_some() { Hsla { a: 0.45, ..c.accent } } else { c.edge };
        let task_id = t.id.clone();
        let tip = format!("{} threads · click or type to switch", threads.len());
        let trigger = div().id("home-thread-combo").w(px(360.0)).max_w_full().h(px(30.0)).flex().items_center().gap_2().rounded_md().border_1().border_color(border).bg(c.raised).px_2().text_size(T_SM).text_color(c.fg).cursor_pointer().hover(move |d| d.bg(c.hover))
            .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
            .on_click(cx.listener(move |this, _, window, cx| this.toggle_thread_combo(&task_id, window, cx)))
            .child(div().size(px(7.0)).flex_shrink_0().rounded_full().bg(status_color(dot, &c)))
            .child(div().flex_shrink_0().max_w(px(160.0)).truncate().font_weight(FontWeight::MEDIUM).child(name))
            .child(div().flex_1().min_w_0().truncate().text_size(T_XS).text_color(if sub_warn { c.warning } else { c.subtle }).child(sub))
            .when(asking > 0, |d| d.child(div().flex_shrink_0().px_1p5().rounded(px(5.0)).bg(Hsla { a: 0.16, ..c.warning }).text_size(px(10.5)).text_color(c.warning).child(format!("{asking} more ask{}", if asking == 1 { "s" } else { "" }))))
            .child(Icon::new(IconName::ChevronDown).size(px(12.0)).flex_shrink_0().text_color(c.subtle));
        let combo = div().relative().child(trigger);
        let row = div().flex_shrink_0().flex().items_center().gap_2().px_3().pt_2().child(div().text_size(px(10.5)).font_weight(FontWeight::SEMIBOLD).text_color(c.subtle).child(format!("THREADS · {}", threads.len())));
        let Some(open) = open else { return Some(row.child(combo)) };
        let query = open.search.read(cx).value().to_string();
        let found: Vec<Thread> = threads.into_iter().filter(|th| crate::ui::android::matches_query(&format!("{} {}", th.name, th.sub), &query)).collect();
        let cursor = open.cursor.min(found.len().saturating_sub(1));
        let (search_state, scroll) = (open.search.clone(), open.scroll.clone());
        let mut list = div().id("home-thread-combo-list").max_h(px(320.0)).overflow_y_scroll().track_scroll(&scroll).flex().flex_col().p_1();
        if found.is_empty() {
            list = list.child(div().px_2().py_3().text_center().text_color(c.subtle).child(format!("No thread matches “{}”", query.trim())));
        }
        for (i, th) in found.into_iter().enumerate() {
            let (task_id, pick) = (t.id.clone(), th.pick.clone());
            list = list.child(div().id(("home-thread-option", i)).flex().flex_shrink_0().items_start().gap_2().rounded_md().px_2().py_1p5().cursor_pointer()
                .when(i == cursor, |d| d.bg(c.hover))
                .on_mouse_move(cx.listener(move |this, _, _, cx| {
                    if let Some(o) = this.home.thread_combo.as_mut().filter(|o| o.cursor != i) {
                        o.cursor = i;
                        cx.notify();
                    }
                }))
                .on_click(cx.listener(move |this, _, window, cx| this.choose_thread(&task_id, pick.clone(), window, cx)))
                .child(div().mt(px(4.0)).size(px(7.0)).flex_shrink_0().rounded_full().bg(status_color(th.status, &c)))
                .child(div().flex_1().min_w_0().flex().flex_col()
                    .child(div().flex().items_center().gap_1p5()
                        .child(div().flex_1().min_w_0().truncate().text_color(c.fg).when(th.on, |d| d.font_weight(FontWeight::MEDIUM)).child(th.name))
                        .when(th.asks, |d| d.child(div().flex_shrink_0().text_size(px(10.0)).text_color(c.warning).child("asks"))))
                    .child(div().truncate().text_size(px(10.5)).text_color(if th.asks { c.warning } else { c.subtle }).child(th.sub)))
                .when(th.on, |d| d.child(Icon::new(IconName::Check).size(px(13.0)).flex_shrink_0().text_color(c.accent))));
        }
        let search = div().flex().items_center().gap_2().h(px(34.0)).px_2p5().border_b_1().border_color(c.edge)
            .child(Icon::new(IconName::Search).size(px(13.0)).flex_shrink_0().text_color(c.subtle))
            .child(div().flex_1().min_w_0().child(Input::new(&search_state).appearance(false).text_size(T_SM)))
            .when(!query.is_empty(), |d| d.child(div().id("home-thread-combo-clear").rounded_sm().p_0p5().text_color(c.subtle).cursor_pointer().hover(move |d| d.bg(c.hover).text_color(c.fg))
                .on_click(cx.listener(|this, _, window, cx| {
                    let Some(search) = this.home.thread_combo.as_ref().map(|o| o.search.clone()) else { return };
                    search.update(cx, |s, cx| s.set_value("", window, cx));
                    this.reset_thread_cursor(cx);
                }))
                .child(Icon::new(IconName::X).size(px(12.0)))));
        let panel = div().id("home-thread-combo-pop").w(px(360.0)).flex().flex_col().overflow_hidden().rounded_lg().border_1().border_color(c.edge).bg(c.raised).shadow_lg().text_xs()
            .occlude()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_down_out(cx.listener(|this, _, window, cx| {
                this.home.thread_combo_dismissed = Some(std::time::Instant::now());
                this.close_thread_combo(window, cx);
            }))
            .capture_action(cx.listener(|this, _: &MoveDown, _, cx| {
                cx.stop_propagation();
                this.move_thread_cursor(true, cx);
            }))
            .capture_action(cx.listener(|this, _: &MoveUp, _, cx| {
                cx.stop_propagation();
                this.move_thread_cursor(false, cx);
            }))
            .capture_action(cx.listener(|this, _: &InputEscape, window, cx| {
                cx.stop_propagation();
                this.close_thread_combo(window, cx);
            }))
            .child(search)
            .child(list);
        Some(row.child(combo.child(deferred(anchored().snap_to_window_with_margin(px(8.0)).child(div().pt_1().child(panel))).with_priority(10))))
    }

    fn render_task_body(
        &mut self,
        t: &HomeTask,
        who: &Who,
        label: &str,
        sub_card: Option<super::thread_view::SubThreadsCard>,
        c: Colors,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let drilled = self.is_drilled_sub_thread(t, who, cx).is_some();
        let hint = if drilled { format!("Steer {label}…") } else { format!("Message {label} ({})…", t.title()) };
        let note = |text: String| div().flex_1().flex().flex_col().items_center().justify_center().gap_3().p_6().text_size(T_MD).text_color(c.muted).child(text);
        match who {
            Who::Orchestrator => {
                // A closed task with a chat opens it, to show its history.
                if self.home_model(&task_pane(&t.id)).is_none() && !t.stage.open() && t.session.is_none() {
                    let id = t.id.clone();
                    return note(format!("{} is closed; its orchestrator isn't running.", t.title()))
                        .child(div().id("home-resume").h(px(28.0)).px_3().flex().items_center().rounded_lg().border_1().border_color(c.edge).text_size(px(12.5)).text_color(c.fg).cursor_pointer().hover(move |d| d.bg(c.hover))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if let Err(e) = this.open_fork(&id, cx) {
                                    this.toast(e, cx);
                                }
                                cx.notify();
                            }))
                            .child("Resume its orchestrator"))
                        .into_any_element();
                }
                let pane = task_pane(&t.id);
                match self.home_fork_model(&t.id, cx).and_then(|_| self.home_view_for(&pane, window, cx).ok_or_else(|| "Couldn't open the chat.".to_string())) {
                    Ok(view) => {
                        view.update(cx, |v, cx| {
                            v.set_host_tile(None);
                            v.set_placeholder(&hint, window, cx);
                            v.set_sub_threads(sub_card, cx);
                        });
                        div().flex_1().min_h_0().child(view).into_any_element()
                    }
                    Err(e) => note(e).into_any_element(),
                }
            }
            Who::Pane(id) => {
                let provider = self.state.read(cx).pane(id).map(|p| p.provider.clone()).unwrap_or_default();
                if self.uses_code(&provider, id, cx)
                    && let Some(view) = self.code_view(id, window, cx)
                {
                    let tail = self.teams_tail(Some(id), c, cx);
                    view.update(cx, |v, cx| {
                        v.set_host_tile(None);
                        v.set_placeholder(&hint, window, cx);
                        v.set_sub_threads(sub_card, cx);
                        v.set_tail(tail, cx);
                    });
                    if self.thread_ui.pending_code_focus.as_deref() == Some(id.as_str())
                        || self.thread_ui.pending_code_focus.as_deref() == Some(t.id.as_str())
                    {
                        self.thread_ui.pending_code_focus = None;
                        view.update(cx, |v, cx| v.focus_composer(window, cx));
                    }
                    return div().flex_1().min_h_0().child(view).into_any_element();
                }
                // An agent CLI: its terminal, focused on drill-in and answered right here.
                let term = self.terminal(id, cx);
                term.update(cx, |t, _| t.host_tile_id = None);
                if self.thread_ui.pending_terminal_focus.as_deref() == Some(id.as_str()) {
                    self.thread_ui.pending_terminal_focus = None;
                    term.read(cx).focus.clone().focus(window, cx);
                }
                div().flex_1().min_h_0().p_2().child(term).into_any_element()
            }
            Who::Remote(..) | Who::Nothing => {
                // A thread asked for on another machine, not shown there yet: its setup steps, as
                // they will read once it is (the machine's own then take over).
                if t.mode == TaskMode::Remote && !t.managed() && self.home.pending_remote.contains_key(&t.id) {
                    let now = winfer_core::setup::now_ms();
                    let machine = t.machine.as_deref().and_then(machine_name).unwrap_or_else(|| "the remote machine".into());
                    let mut setup = if self.home.pending_remote_worktree.contains(&t.id) {
                        let mut s = winfer_core::setup::ThreadSetup::new_worktree(machine, now);
                        s.start_step(winfer_core::setup::SetupStepId::FetchBase, now);
                        s
                    } else {
                        let mut s = winfer_core::setup::ThreadSetup::new_direct(machine, now);
                        s.start_step(winfer_core::setup::SetupStepId::StartAgent, now);
                        s
                    };
                    setup.started_ms = now;
                    let mono = crate::fonts::mono(cx);
                    return div().flex_1().min_h_0().child(crate::ui::setup_view::pending_setup_block(&t.id, &setup, c, mono, 720.0, cx)).into_any_element();
                }
                let why = match t.mode {
                    TaskMode::Remote if self.home.pending_remote.contains_key(&t.id) => {
                        let machine = t.machine.as_deref().and_then(machine_name).unwrap_or_else(|| "the remote machine".into());
                        if t.managed() {
                            format!("Starting {}'s orchestrator on {machine}…", t.title())
                        } else {
                            format!("Starting thread on {machine}…")
                        }
                    }
                    TaskMode::Remote => {
                        if t.managed() {
                            format!("{}'s orchestrator isn't reachable: its machine is offline or the pane closed there.", t.title())
                        } else {
                            "This remote thread isn't reachable: its machine is offline or the session closed there.".into()
                        }
                    }
                    _ => format!("No agent of {} is open anymore.", t.title()),
                };
                note(why).into_any_element()
            }
        }
    }

    /// The ⋯ menu of a task's chat: the pane, the worktree, all the task's panes, closing it.
    pub(super) fn task_menu(&self, t: &HomeTask, shown: Option<&str>, cx: &App) -> Vec<MenuItem> {
        let s = self.state.read(cx);
        let mut items = Vec::new();
        let pane = shown.and_then(|p| s.pane(p));
        if let Some(p) = pane {
            let id = p.id.clone();
            if p.headless && !p.archived {
                items.push(MenuItem::run("Pop out into pane", move |this, window, cx| this.pop_out_pane(&id, window, cx)));
            } else {
                items.push(MenuItem::run(format!("Open {}'s pane", s.pane_label(p)), move |this, window, cx| this.home_focus_pane(&id, window, cx)));
                if self.can_fold_back(p) {
                    let fold = p.id.clone();
                    items.push(MenuItem::run("Fold back into thread", move |this, _, cx| this.fold_back_pane(&fold, cx)));
                }
            }
        }
        items.extend(pane.and_then(|p| self.convert_step(p, cx)));
        let worktree = pane.and_then(|p| p.worktree.as_ref().map(|w| w.path.clone())).or_else(|| t.worktrees.iter().find(|w| std::path::Path::new(w).exists()).cloned());
        if let Some(p) = pane.filter(|p| self.pane_has_diff(&p.id, cx)) {
            items.push(MenuItem::command("Show changes", Command::ShowChanges(PaneRef::Id(p.id.clone()))));
        }
        for (id, label) in super::thread_overview::thread_merge_targets(s, t, shown) {
            items.push(MenuItem::command(label, Command::MergeWorktree(PaneRef::Id(id))));
        }
        if let Some(path) = worktree {
            items.push(MenuItem::run(if cfg!(target_os = "macos") { "Open worktree in Finder" } else { "Open worktree in Explorer" }, move |_, _, _| super::sidebar::reveal_path(&path)));
        }
        let archived = !super::thread_overview::archived_thread_panes(s, t).is_empty();
        if archived {
            let id = t.id.clone();
            items.push(MenuItem::run("Restore from archive", move |this, _, cx| this.restore_thread(&id, cx)));
        }
        if t.stage.open() {
            let rename_tid = t.id.clone();
            let main_pid = pane.filter(|p| p.remote.is_none()).map(|p| p.id.clone());
            items.push(MenuItem::run("Rename…", move |this, window, cx| {
                this.start_rename_task(&rename_tid, main_pid.clone(), window, cx);
            }));
            if let Some(p) = pane.filter(|_| !archived) {
                let arch_tid = t.id.clone();
                let arch_title = super::sidebar::task_row_title(t);
                let sub_count = t
                    .panes
                    .iter()
                    .filter(|pid| *pid != &p.id && s.pane(pid).is_some_and(|sp| !sp.archived))
                    .count();
                let remote_info = p.remote.as_ref().map(|r| (p.id.clone(), r.machine.clone()));
                items.push(MenuItem::run("Archive thread…", move |this, window, cx| {
                    this.confirm_archive_thread(&arch_tid, &arch_title, sub_count, remote_info.clone(), window, cx);
                }));
            }
        }
        let all = t.clone();
        let n = t.panes.iter().filter(|p| s.pane(p).is_some()).count();
        let is_no_project = t.workspace_id.as_deref() == Some(crate::model::NO_PROJECT_WORKSPACE_ID);
        // An archived thread has no panes in the tiles to show.
        if !archived && (n > 0 || !is_no_project) {
            let label = if n > 1 {
                format!("Show all {n} panes")
            } else if is_no_project {
                "Show in Overview".to_string()
            } else {
                "Show in its workspace".to_string()
            };
            items.push(MenuItem::run(label, move |this, window, cx| this.home_show_panes(&all, window, cx)));
        }
        if t.stage.open() {
            let id = t.id.clone();
            let title = super::sidebar::task_row_title(t);
            let sub_count = t.panes.iter().filter(|pid| Some(pid.as_str()) != shown && s.pane(pid).is_some_and(|p| !p.archived)).count();
            items.push(MenuItem::Separator);
            if t.mode == TaskMode::Remote {
                items.push(
                    MenuItem::run("Close thread…", move |this, window, cx| {
                        this.confirm_close_thread(&id, &title, sub_count, window, cx);
                    })
                    .danger(),
                );
            } else {
                let keep = id.clone();
                items.push(MenuItem::choice("Close task", vec![
                    MenuChoice::new("Remove agents", move |this, _, cx| this.close_task_with(&id, false, cx)).danger().tip("Close the task and its agents' panes (their worktrees stay)"),
                    MenuChoice::new("Keep agents", move |this, _, cx| this.close_task_with(&keep, true, cx)).tip("Close the task; its agents stay, under \"Other agents\""),
                ]).danger());
            }
        }
        items
    }

    /// Leaves Home for the task's workspace (or its machine's tile), where all its panes are.
    fn home_show_panes(&mut self, t: &HomeTask, window: &mut Window, cx: &mut Context<Self>) {
        match (t.mode, t.machine.clone()) {
            (TaskMode::Remote, Some(_)) => {
                if let Who::Pane(id) = self.home_who(t, cx) {
                    self.home_focus_pane(&id, window, cx);
                }
            }
            _ => {
                let live: Vec<String> = {
                    let s = self.state.read(cx);
                    t.panes.iter().filter(|p| s.pane(p).is_some_and(|pane| !pane.archived)).cloned().collect()
                };
                if !live.is_empty() {
                    self.update_state(cx, |s| {
                        for p in &live {
                            s.pop_out(p);
                        }
                    });
                    self.home_focus_pane(&live[0], window, cx);
                } else if let Some(p) = t.panes.iter().find(|p| self.state.read(cx).pane(p).is_some()).cloned() {
                    self.home_focus_pane(&p, window, cx);
                } else if let Some(ws) = t.workspace_id.clone() {
                    if ws == crate::model::NO_PROJECT_WORKSPACE_ID {
                        self.update_state(cx, |s| s.set_view(View::Overview));
                    } else {
                        self.update_state(cx, |s| s.set_view(View::Workspace));
                        self.execute(Command::WorkspaceSwitch(ws), window, cx);
                    }
                }
            }
        }
    }

    /// Opens a task's chat in Home. `pick`: None keeps the agent picked before; Some(None) its
    /// main chat; Some(Some(pane)) that agent.
    pub(super) fn home_drill(&mut self, task_id: &str, pick: Option<Option<String>>, cx: &mut Context<Self>) {
        if self.home.thread.is_none() {
            self.home.seen = self.home_model(CONDUCTOR).map_or(0, |m| m.read(cx).state.items.len());
        }
        match pick {
            Some(Some(p)) => {
                self.home.agent.insert(task_id.to_string(), p);
            }
            Some(None) => {
                self.home.agent.remove(task_id);
            }
            None => {}
        }
        let mut page = self.home.thread.take();
        let mut from = None;
        self.update_state(cx, |s| from = super::thread_first::show_thread_page(s, &mut page, task_id));
        self.home.thread = page;
        if from.is_some() {
            self.home.back_to = from;
        }
        cx.notify();
    }

    /// Back from a task's chat to Home's.
    pub(super) fn home_back(&mut self, cx: &mut Context<Self>) {
        self.home.back_to = None;
        if self.home.thread.take().is_some() {
            cx.notify();
        }
    }

    /// Esc or ⌘[ in a task's chat: drilled sub-thread -> Main -> Home.
    /// Esc only when the chat wouldn't use it (nothing typed, not working, nothing asked; a
    /// terminal agent keeps Esc).
    pub(super) fn home_back_key(&mut self, e: &KeyDownEvent, cx: &mut Context<Self>) -> bool {
        let k = &e.keystroke;
        let Some(task_id) = self.home.thread.clone() else { return false };
        if self.state.read(cx).view() != View::Home || self.menu.is_some() {
            return false;
        }
        let cmd_bracket = k.key == "[" && k.modifiers.platform && !k.modifiers.shift && !k.modifiers.alt && !k.modifiers.control;
        let esc = k.key == "escape" && !k.modifiers.modified();
        if !cmd_bracket && !esc {
            return false;
        }
        let drilled = self
            .task(&task_id)
            .cloned()
            .is_some_and(|t| {
                let who = self.home_who(&t, cx);
                self.is_drilled_sub_thread(&t, &who, cx).is_some()
            });
        let idle = !esc || self.home_chat_idle(cx);
        match super::thread_view::resolve_back_step(true, drilled, esc, idle) {
            super::thread_view::BackAction::None => false,
            super::thread_view::BackAction::ToMain => {
                self.home_drill(&task_id, Some(None), cx);
                true
            }
            // Esc never closes a thread's page (⌘W does, asking about its worktree); ⌘[ goes
            // back to where it was opened from (Home's chat when that was Home).
            super::thread_view::BackAction::ToHome if esc => false,
            super::thread_view::BackAction::ToHome => {
                match self.home.back_to.take() {
                    Some(view) => {
                        self.home.thread = None;
                        self.update_state(cx, |s| s.set_view(view));
                    }
                    None => self.home_back(cx),
                }
                true
            }
        }
    }

    /// The task chat on screen is idle: a chat with nothing typed, working or asked.
    fn home_chat_idle(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(t) = self.home.thread.clone().and_then(|t| self.task(&t).cloned()) else { return false };
        let (model, view) = match self.home_who(&t, cx) {
            Who::Orchestrator => (self.home_model(&task_pane(&t.id)), self.home.views.get(&task_pane(&t.id)).cloned()),
            Who::Pane(id) => match self.code_models.get(&id) {
                Some(m) => (Some(m.clone()), self.code_views.get(&id).cloned()),
                None => return false,
            },
            _ => return true,
        };
        let quiet = model.is_none_or(|m| {
            let st = &m.read(cx).state;
            !st.busy && st.approvals.is_empty() && st.sheet.is_none()
        });
        quiet && view.is_none_or(|v| v.read(cx).composer_empty(cx))
    }

    /// A task card's ×, over the end of its meta (no room taken until hovered). A finished
    /// card's removes the card; an open task's turns in place into "Remove agents | Keep
    /// agents", like "Close task" in its menu (a click elsewhere folds it back).
    fn render_card_close(&self, id: &str, done: bool, c: Colors, cx: &mut Context<Self>) -> AnyElement {
        let id = id.to_string();
        if !done && self.home.closing_card.as_deref() == Some(id.as_str()) {
            let choice = |key: &str, label: &'static str, tip: &'static str, danger: bool, keep: bool| {
                let task = id.clone();
                let color = if danger { c.danger } else { c.fg };
                div().id(SharedString::from(format!("home-task-{key}-{id}"))).h(px(22.0)).px_2().flex().items_center().rounded_md().border_1()
                    .border_color(if danger { Hsla { a: 0.4, ..c.danger } } else { c.edge })
                    .bg(if danger { Hsla { a: 0.08, ..c.danger } } else { c.panel })
                    .text_size(T_XS).font_weight(FontWeight::MEDIUM).text_color(color).cursor_pointer()
                    .hover(move |d| d.bg(if danger { Hsla { a: 0.16, ..c.danger } } else { c.hover }))
                    .tooltip(move |window, cx| Tooltip::new(tip).build(window, cx))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.home.closing_card = None;
                        this.close_task_with(&task, keep, cx);
                    }))
                    .child(label)
            };
            return div()
                .id(SharedString::from(format!("home-task-closing-{id}")))
                .absolute().top(px(3.0)).right(px(3.0))
                .flex().items_center().gap_1().p(px(2.0)).rounded_lg().bg(c.raised).shadow_md()
                .occlude()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                    this.home.closing_card = None;
                    cx.notify();
                }))
                .child(choice("remove", "Remove agents", "Close the task and its agents' panes (their worktrees stay)", true, false))
                .child(choice("keep", "Keep agents", "Close the task; its agents stay, under \"Other agents\"", false, true))
                .into_any_element();
        }
        div()
            .id(SharedString::from(format!("home-task-close-{id}")))
            .absolute()
            .top(px(4.0))
            .right(px(4.0))
            .invisible()
            .group_hover("home-task", |d| d.visible())
            .rounded_sm()
            .p_0p5()
            .bg(c.panel)
            .text_color(c.subtle)
            .hover(move |d| d.text_color(c.fg))
            .tooltip(move |window, cx| Tooltip::new(if done { "Remove the card" } else { "Close the task…" }).build(window, cx))
            .on_click(cx.listener(move |this, _, _, cx| {
                cx.stop_propagation();
                if done {
                    this.forget_thread(&id, cx);
                } else {
                    this.home.closing_card = Some(id.clone());
                }
                cx.notify();
            }))
            .child(Icon::new(IconName::Close).size(px(12.0)))
            .into_any_element()
    }

    /// The threads-first sidebar always lists tasks when open (both Lifecycle and Workspace modes):
    /// Home's legacy task panel and waiting banner step aside then.
    pub(super) fn sidebar_lists_tasks(&self, cx: &App) -> bool {
        self.state.read(cx).sidebar_open
    }

    /// Switches to Home's main orchestrator chat (clearing any open focused thread).
    /// Shared by the sidebar Home row, collapsed icon rail Home button, and Home `Chat | Overview` switch.
    pub(super) fn open_home_chat(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.home_back(cx);
        self.execute(Command::View(ViewTarget::Set(View::Home)), window, cx);
    }

    /// The tasks something waits in for the user (an agent's or orchestrator's request, or "needs you").
    pub(super) fn waiting_task_ids(&self, cx: &App) -> std::collections::HashSet<String> {
        self.home_waiting(cx).into_iter().map(|w| w.0).collect()
    }

    /// What waits for the user in each task: approvals and questions of its agents and
    /// orchestrator, agents needing input, or the task's own "needs you".
    pub(super) fn home_waiting(&self, cx: &App) -> Vec<Waiting> {
        let s = self.state.read(cx);
        let first = |m: Option<&Entity<crate::code::session::CodeModel>>| m.and_then(|m| m.read(cx).state.approvals.first().cloned());
        let mut out = Vec::new();
        for t in super::home::listed_tasks(&self.home.tasks).into_iter().filter(|t| t.stage.open()) {
            // A fork's orchestrator (its questions wait in its approvals), the agent panes, and a
            // remote task's orchestrator tile; each one's first pending approval.
            let orch = first(self.home_model(&task_pane(&t.id)).as_ref());
            let agents: Vec<_> = t.panes.iter().filter_map(|p| s.pane(p)).map(|p| (Some(p.id.clone()), s.pane_label(p), first(self.code_models.get(&p.id)), p.status == AgentStatus::NeedsInput)).collect();
            let tile = match (&t.machine, &t.remote_pane) {
                (Some(peer), Some(pane)) if t.mode == TaskMode::Remote => s.all_panes().find(|p| p.remote.as_ref().is_some_and(|r| r.peer == *peer && r.pane == *pane)),
                _ => None,
            };
            let tile = tile.map(|p| (None, "Orchestrator".to_string(), first(self.code_models.get(&p.id)), p.status == AgentStatus::NeedsInput));
            let all: Vec<_> = std::iter::once((None, "Orchestrator".to_string(), orch, false)).chain(agents).chain(tile).collect();
            let askers: Vec<home_nav::Asker> = all.iter().map(|(pane, name, a, needs)| home_nav::Asker { pane: pane.clone(), name: name.clone(), approval: a.as_ref(), needs_input: *needs }).collect();
            let needs_you = (t.stage == Stage::NeedsYou).then(|| home_nav::one_line(&t.summary));
            out.extend(home_nav::task_waiting(&t.title(), &askers, needs_you.as_deref()).into_iter().map(|(pane, text)| (t.id.clone(), pane, text)));
        }
        out
    }

    /// The "needs you" banner: what waits in the tasks, each a click away.
    fn render_waiting(&self, waiting: &[Waiting], c: Colors, cx: &mut Context<Self>) -> Option<Div> {
        if waiting.is_empty() {
            return None;
        }
        let mut row = div().flex_1().min_w_0().flex().flex_wrap().items_center().gap_1p5();
        for (i, (task, agent, text)) in waiting.iter().take(4).enumerate() {
            let (task, agent) = (task.clone(), agent.clone());
            let tip = text.clone();
            row = row.child(
                div()
                    .id(SharedString::from(format!("home-wait-{i}")))
                    .min_w_0()
                    .max_w(px(360.0))
                    .overflow_hidden()
                    .h(px(22.0))
                    .px_2()
                    .flex()
                    .items_center()
                    .rounded_md()
                    .bg(Hsla { a: 0.10, ..c.warning })
                    .text_color(c.fg)
                    .cursor_pointer()
                    .hover(move |d| d.bg(Hsla { a: 0.2, ..c.warning }))
                    .on_click(cx.listener(move |this, _, _, cx| this.home_drill(&task, Some(agent.clone()), cx)))
                    .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                    // The ellipsis needs a block of its own: bare text in a flex box is only clipped.
                    .child(div().min_w_0().truncate().child(text.clone())),
            );
        }
        if waiting.len() > 4 {
            row = row.child(div().text_color(c.subtle).child(format!("+{} more", waiting.len() - 4)));
        }
        Some(
            div()
                .flex_shrink_0()
                .mx_3()
                .mt_2()
                .flex()
                .items_center()
                .gap_2()
                .px_2p5()
                .py_1p5()
                .rounded_lg()
                .border_1()
                .border_color(Hsla { a: 0.35, ..c.warning })
                .bg(Hsla { a: 0.06, ..c.warning })
                .text_size(T_SM)
                .child(Icon::new(IconName::ShieldQuestionMark).size(px(14.0)).text_color(c.warning))
                .child(div().flex_shrink_0().font_weight(FontWeight::SEMIBOLD).text_color(c.warning).child(format!("{} waiting", waiting.len())))
                .child(row),
        )
    }

    /// A forked task's orchestrator for its thread, started (or resumed) when the user opens it.
    fn home_fork_model(&mut self, task_id: &str, cx: &mut Context<Self>) -> Result<(), String> {
        if self.home_model(&task_pane(task_id)).is_some() {
            return Ok(());
        }
        self.open_fork(task_id, cx)
    }

    fn render_home_rail(&mut self, c: Colors, cx: &mut Context<Self>) -> Div {
        let mut rail = div().id("home-rail").flex_1().min_h_0().overflow_y_scroll().px_2().pb_3();
        rail = rail.child(self.home_tasks(c, cx));
        div().w(px(RAIL_WIDTH)).h_full().flex_shrink_0().flex().flex_col().overflow_hidden().rounded(crate::theme::R_LG).border_1().border_color(c.edge).bg(c.panel).child(rail)
    }

    /// A click on an agent that waits for the user (the sidebar's "Needs you", a notification, an
    /// "Answer" link): with Home open, a task's agent opens in the task's chat; else its pane is
    /// focused.
    pub(super) fn open_waiting_pane(&mut self, pane_id: &str, window: &mut Window, cx: &mut Context<Self>) {
        if !self.show_in_home(pane_id, cx) {
            self.execute(Command::Focus(PaneRef::Id(pane_id.to_string())), window, cx);
        }
    }

    /// Opens the pane's task chat in Home, at its latest (where its question is), when the pane is
    /// a headless sub-thread of any remaining task (open or settled, preferring open), or when Home
    /// is already open and the pane belongs to a task.
    pub(super) fn show_in_home(&mut self, pane_id: &str, cx: &mut Context<Self>) -> bool {
        let s = self.state.read(cx);
        let pane = s.pane(pane_id);
        let headless = pane.is_some_and(|p| p.headless && !p.archived);
        let remote = pane.and_then(|p| p.remote.as_ref()).map(|r| (r.peer.as_str(), r.pane.as_str()));
        let task = if headless {
            home_nav::owning_task(&self.home.tasks, pane_id, remote).map(str::to_string)
        } else {
            home_nav::waiting_target(s.view() == View::Home, &self.home.tasks, pane_id, remote).map(str::to_string)
        };
        let Some(task) = task else { return false };
        self.update_state(cx, |s| s.overlay = crate::model::Overlay::None);
        self.home_drill(&task, Some(Some(pane_id.to_string())), cx);
        if let Some(v) = self.code_views.get(pane_id).cloned() {
            v.update(cx, |v, cx| v.show_latest(cx));
        }
        true
    }

    /// The agent open in Home's task chat.
    pub(super) fn home_shown_pane(&mut self, cx: &mut Context<Self>) -> Option<String> {
        let t = self.home.thread.clone().and_then(|t| self.task(&t).cloned())?;
        match self.home_who(&t, cx) {
            Who::Pane(id) => Some(id),
            _ => None,
        }
    }

    /// Whether a tiled pane belongs to a task still on Home (open or settled) and can be folded
    /// back into a headless sub-thread.
    pub(super) fn can_fold_back(&self, pane: &Pane) -> bool {
        !pane.headless
            && !pane.archived
            && pane.remote.is_none()
            && pane.provider != "shell"
            && home_nav::owning_task(&self.home.tasks, &pane.id, None).is_some()
    }

    /// Promotes a headless sub-thread into a normal tiled pane and focuses it in its workspace.
    pub(super) fn pop_out_pane(&mut self, pane_id: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.update_state(cx, |s| {
            s.pop_out(pane_id);
        });
        self.home_focus_pane(pane_id, window, cx);
    }

    /// Folds a popped-out task agent back into a headless sub-thread while keeping it running.
    pub(super) fn fold_back_pane(&mut self, pane_id: &str, cx: &mut Context<Self>) {
        let can = self.state.read(cx).pane(pane_id).is_some_and(|p| self.can_fold_back(p));
        if !can {
            return;
        }
        self.update_state(cx, |s| {
            s.fold_back(pane_id);
        });
    }

    /// Focuses an agent pane (leaving Home): a thread's agent opens its thread (in its project's
    /// panes, or its tile on the Overview while that shows); another headless pane is popped out
    /// into a tile first so its workspace shows it.
    pub(super) fn home_focus_pane(&mut self, pane_id: &str, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(task) = super::home_nav::owning_task(&self.home.tasks, pane_id, None).map(str::to_string) {
            self.open_thread(&task, Some(pane_id), cx);
            return;
        }
        self.update_state(cx, |s| {
            let is_no_project = s.pane(pane_id).is_some_and(|p| p.workspace_id == crate::model::NO_PROJECT_WORKSPACE_ID);
            if s.pane(pane_id).is_some_and(|p| p.headless && !p.archived) {
                s.pop_out(pane_id);
            }
            s.set_view(if is_no_project { View::Overview } else { View::Workspace });
        });
        self.execute(Command::Focus(PaneRef::Id(pane_id.to_string())), window, cx);
    }

    fn home_tasks(&mut self, c: Colors, cx: &mut Context<Self>) -> Div {
        let tasks: Vec<HomeTask> = super::home::listed_tasks(&self.home.tasks).into_iter().cloned().collect();
        let open = self.home.tasks.iter().filter(|t| t.stage.open()).count();
        let mut sec = div().w_full().min_w_0().flex().flex_col().gap_1().child(section(c, "Tasks", Some(open)));
        if tasks.is_empty() {
            return sec.child(div().px_1().text_size(T_SM).text_color(c.subtle).child("Ask Home for something to build: it becomes a task here."));
        }
        for t in tasks {
            let status = self.task_status(&t, cx);
            let color = shown_color(status, &c);
            let how = match t.mode {
                TaskMode::Light => "one agent".to_string(),
                TaskMode::Fork => "orchestrated".to_string(),
                TaskMode::Remote => format!("on {}", t.machine.as_deref().and_then(crate::connect::peer_name).unwrap_or_else(|| "another machine".into())),
            };
            let step = self.fork_step(&t.id, cx);
            let on = self.home.thread.as_deref() == Some(t.id.as_str());
            let (click, close) = (t.clone(), t.id.clone());
            let done = !t.stage.open();
            let mut meta = format!("{} · {how}", t.workspace);
            if let Some(m) = t.model.as_deref() {
                meta = format!("{meta} · {}", crate::code::names::model_name(m, None));
                if let Some(e) = &t.effort {
                    meta = format!("{meta} · {e}");
                }
            }
            let meta_tip = if t.model_note.is_empty() { meta.clone() } else { format!("{meta}: {}", t.model_note) };
            // The workspace of a remote task already names its machine.
            let machine = t.machine.as_deref().and_then(machine_name).filter(|m| !t.workspace.starts_with(&format!("{m}/")));
            let goal = home_nav::one_line(&t.goal);
            let summary = home_nav::one_line(&t.summary);
            sec = sec.child(
                div()
                    .id(SharedString::from(format!("home-task-{}", t.id)))
                    .group("home-task")
                    .relative()
                    .w_full()
                    .min_w_0()
                    .overflow_hidden()
                    .flex()
                    .flex_col()
                    .gap_0p5()
                    .rounded_lg()
                    .px_2()
                    .py_1()
                    .bg(card_bg(c))
                    .border_1()
                    .border_color(if on { c.accent } else { c.edge })
                    .cursor_pointer()
                    .when(done, |d| d.opacity(0.6))
                    .hover(move |d| d.bg(c.hover))
                    .on_click(cx.listener(move |this, _, window, cx| this.open_task_card(&click, window, cx)))
                    .child(
                        div()
                            .w_full()
                            .min_w_0()
                            .flex()
                            .items_center()
                            .gap_1p5()
                            .child(div().flex_shrink_0().text_size(px(11.5)).font_weight(FontWeight::SEMIBOLD).text_color(c.muted).child(t.title()))
                            .child(pill(status.label(), color))
                            .when(status.spins(), |d| d.child(spinner(color, 12.0, SharedString::from(format!("home-task-sp-{}", t.id)))))
                            .children(machine.map(|m| super::machines::named_pill(SharedString::from(format!("home-task-machine-{}", t.id)), &m, c)))
                            .child(
                                div()
                                    .id(SharedString::from(format!("home-task-meta-{}", t.id)))
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .items_center()
                                    .gap_1()
                                    .text_size(px(10.5))
                                    .text_color(c.subtle)
                                    .child(monogram_tile(t.workspace.rsplit('/').next().unwrap_or(&t.workspace)).size(px(13.0)).rounded(px(4.0)).text_size(px(8.0)))
                                    .child(div().flex_1().min_w_0().truncate().child(meta))
                                    .tooltip(move |window, cx| Tooltip::new(meta_tip.clone()).build(window, cx)),
                            )
                            .child(self.render_card_close(&close, done, c, cx)),
                    )
                    .child({
                        let tip = t.goal.clone();
                        div()
                            .id(SharedString::from(format!("home-task-goal-{}", t.id)))
                            .w_full()
                            .min_w_0()
                            .truncate()
                            .text_size(px(12.5))
                            .text_color(c.fg)
                            .child(goal)
                            .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                    })
                    .when(!done && !summary.is_empty(), |d| d.child(div().w_full().min_w_0().truncate().text_size(px(11.5)).text_color(c.muted).child(summary)))
                    .children(step.filter(|_| !done).map(|s| div().w_full().min_w_0().flex().items_center().gap_1().text_size(T_XS).text_color(c.accent).child(div().flex_shrink_0().size(px(5.0)).rounded_full().bg(c.accent)).child(div().flex_1().min_w_0().truncate().child(s)))),
            );
        }
        sec
    }

    /// A winfer:// link in a Home chat: "task/3", "pane/api/2", "workspace/api".
    fn open_home_link(&mut self, target: &str, window: &mut Window, cx: &mut Context<Self>) {
        let target = crate::ui::viewer::percent_decode(target.trim_end_matches('/'));
        if let Some(n) = target.strip_prefix("task/") {
            match super::home::find_task(&self.home.tasks, &serde_json::json!(n)).cloned() {
                Some(t) => self.open_task_card(&t, window, cx),
                None => self.toast(format!("No task {n} anymore."), cx),
            }
        } else if let Some(rest) = target.strip_prefix("pane/") {
            let found = rest.rsplit_once('/').and_then(|(ws, n)| {
                let s = self.state.read(cx);
                let w = s.workspace_named(ws)?;
                let i: usize = n.parse().ok()?;
                super::home::numbered(w).get(i.checked_sub(1)?).cloned()
            });
            match found {
                Some(id) if self.show_in_home(&id, cx) => {}
                Some(id) => self.home_focus_pane(&id, window, cx),
                None => self.toast(format!("No pane {rest} here."), cx),
            }
        } else if let Some(name) = target.strip_prefix("machine/") {
            // A machine chip: its task (the one needing the user first), else its workspaces.
            let peer = crate::connect::get().and_then(|c| c.peers().into_iter().find(|p| p.name == name)).map(|p| p.peer_id);
            let task = peer.as_ref().and_then(|peer| {
                let mut on: Vec<&HomeTask> = super::home::listed_tasks(&self.home.tasks).into_iter().filter(|t| t.machine.as_ref() == Some(peer) && t.stage.open()).collect();
                on.sort_by_key(|t| t.stage != Stage::NeedsYou);
                on.first().map(|t| t.id.clone())
            });
            match (task, peer) {
                (Some(t), _) => self.home_drill(&t, None, cx),
                (None, Some(_)) => {
                    // Its threads, in the sidebar's filter.
                    self.sidebar.filter_workspace = Some(super::threads::machine_key(&name));
                    self.toast(format!("{name} has no open task; its threads are in the sidebar."), cx);
                }
                (None, None) => self.toast(format!("{name} isn't paired anymore."), cx),
            }
        } else if let Some(name) = target.strip_prefix("workspace/") {
            if let Some(id) = self.state.read(cx).workspace_named(name).map(|w| w.id.clone()) {
                self.execute(Command::WorkspaceSwitch(id), window, cx);
            }
        }
    }

    /// A task card (or a link to it) was clicked: its chat opens inside Home.
    fn open_task_card(&mut self, t: &HomeTask, _window: &mut Window, cx: &mut Context<Self>) {
        self.home_drill(&t.id, None, cx);
    }

    /// Home's entry in the sidebar.
    pub(super) fn render_home_nav(&mut self, rail: bool, c: Colors, cx: &mut Context<Self>) -> Stateful<Div> {
        let on = self.state.read(cx).view() == View::Home;
        let waiting = self.home.tasks.iter().filter(|t| t.stage == Stage::NeedsYou).count();
        let busy = self.orchestrator_step(cx).is_some();
        let keys = super::commands::keys_for(&Command::View(ViewTarget::Set(View::Home)), self.state.read(cx));
        let tip = keys.map_or("Home: your orchestrator for every workspace".to_string(), |k| format!("Home: your orchestrator for every workspace ({k})"));
        let base = div()
            .id(if rail { "rail-home" } else { "nav-home" })
            .relative()
            .flex()
            .items_center()
            .cursor_pointer()
            .rounded(R_MD)
            .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
            .on_click(cx.listener(|this, _, window, cx| this.open_home_chat(window, cx)))
            .when(on, |d| d.bg(c.active).text_color(c.fg))
            .when(!on, |d| d.text_color(c.muted).hover(move |d| d.bg(c.hover).text_color(c.fg)));
        let dot = (busy || waiting > 0).then(|| div().size(px(6.0)).rounded_full().bg(if waiting > 0 { c.warning } else { c.success }));
        if rail {
            return base.size(px(36.0)).justify_center().child(Icon::new(IconName::LayoutDashboard).size(px(15.0))).children(dot.map(|d| d.absolute().top(px(5.0)).right(px(5.0))));
        }
        base.gap_2()
            .h(px(32.0))
            .px_2p5()
            .text_size(T_MD)
            .font_weight(FontWeight::MEDIUM)
            .child(Icon::new(IconName::LayoutDashboard).size(px(14.0)))
            .child(div().flex_1().child("Home"))
            .children(dot)
    }

    /// Development aid (`WINFER_NATIVE_HOME_DEMO=1`, with `WINFER_NATIVE_CODE_DEMO=home`): Home with
    /// a light, a forked, a remote and a merged task whose chats play scripts;
    /// `WINFER_NATIVE_HOME_TASK=2` (or `2/backend`) opens that task's chat.
    #[cfg(debug_assertions)]
    pub(super) fn home_demo(&mut self, cx: &mut Context<Self>) {
        if std::env::var_os("WINFER_NATIVE_HOME_DEMO").is_none() {
            return;
        }
        self.load_home(cx);
        if self.home.tasks.is_empty() {
            let (ws_id, ws) = {
                let s = self.state.read(cx);
                (s.active_workspace_id.clone(), s.workspaces.iter().find(|w| w.id == s.active_workspace_id).map_or("web".to_string(), |w| w.name.clone()))
            };
            let add = |this: &mut Self, title: &str, cx: &mut Context<Self>| -> String {
                this.state.update(cx, |s, cx| {
                    let id = s.add_pane("winfer", crate::model::AddPane { worktree: Some(false), custom_title: Some(title.to_string()), ..Default::default() });
                    cx.notify();
                    id
                })
            };
            let light = add(self, "fix-login-flake", cx);
            let fork: Vec<String> = ["backend", "frontend", "tests"].iter().map(|t| add(self, t, cx)).collect();
            let remote = add(self, "Task 3 · mac-studio", cx);
            let now = super::home::now_secs();
            let task = |n: u32, goal: &str, mode: TaskMode, stage: Stage, panes: Vec<String>, model: &str| HomeTask {
                id: format!("t{n}-demo"), number: n, goal: goal.into(), workspace: ws.clone(), workspace_id: Some(ws_id.clone()), mode, stage, panes, model: Some(model.into()), created: now, updated: now + u64::from(10 - n), ..Default::default()
            };
            let mut r = task(3, "Bump tokio to 1.48 and fix the deprecations", TaskMode::Remote, Stage::Ready, Vec::new(), "claude/opus");
            r.machine = Some(DEMO_PEER.into());
            r.remote_pane = Some(remote);
            r.workspace = "mac-studio/core".into();
            r.workspace_id = None;
            self.home.tasks = vec![
                task(2, "Add CSV export to the reports page", TaskMode::Fork, Stage::NeedsYou, fork, "claude/opus"),
                task(1, "Fix the flaky login e2e test on CI", TaskMode::Light, Stage::Running, vec![light], "claude/sonnet"),
                r,
                HomeTask { worktrees: vec!["/tmp".into()], ..task(4, "Dark mode toggle on the settings page", TaskMode::Light, Stage::Merged, Vec::new(), "claude/sonnet") },
            ];
            // `=archived`: the forked thread, a merged one and a shell start in the archive.
            if std::env::var("WINFER_NATIVE_HOME_DEMO").is_ok_and(|v| v == "archived") {
                let merged = add(self, "dark-mode-toggle", cx);
                let shell = self.state.update(cx, |s, _| s.add_pane("shell", crate::model::AddPane { custom_title: Some("dev server".into()), ..Default::default() }));
                let mut gone = Vec::new();
                for t in &mut self.home.tasks {
                    if t.number == 4 {
                        t.panes = vec![merged.clone()];
                    }
                    if matches!(t.number, 2 | 4) {
                        gone.extend(t.panes.clone());
                    }
                }
                self.update_state(cx, |s| gone.iter().chain([&shell]).for_each(|p| s.archive_pane(p)));
            }
            // Their chats start now (as when the workspace showed them), so what they ask shows.
            for p in self.home.tasks.iter().flat_map(|t| t.panes.clone().into_iter().chain(t.remote_pane.clone())).collect::<Vec<_>>() {
                self.code_model(&p, cx);
            }
        }
        self.update_state(cx, |s| s.set_view(View::Home));
        if let Ok(target) = std::env::var("WINFER_NATIVE_HOME_TASK") {
            let (n, agent) = target.split_once('/').map_or((target.as_str(), None), |(n, a)| (n, Some(a)));
            if let Some(t) = super::home::find_task(&self.home.tasks, &serde_json::json!(n)).cloned() {
                let s = self.state.read(cx);
                let pane = agent.and_then(|a| t.panes.iter().find(|p| s.pane(p).is_some_and(|p| p.custom_title.as_deref() == Some(a))).cloned());
                self.home_drill(&t.id, Some(pane), cx);
            }
        }
        // `WINFER_NATIVE_MENU=1`: the right-click menu of that task's thread, its first pane given a
        // worktree; `1/Copy` with that step showing its choices.
        if let Ok(want) = std::env::var("WINFER_NATIVE_MENU")
            && let (n, step) = want.split_once('/').unwrap_or((want.as_str(), ""))
            && let Some(t) = super::home::find_task(&self.home.tasks, &serde_json::json!(n)).cloned()
        {
            self.update_state(cx, |s| {
                if let Some(p) = t.panes.first().and_then(|p| s.pane_mut(p)) {
                    p.worktree = Some(crate::model::WorktreeInfo { repo: "/tmp".into(), path: "/tmp/demo".into(), branch: "fix/login-flake".into(), base: "main".into() });
                }
            });
            let item = self.threads(cx).items.into_iter().find(|i| matches!(&i.kind, super::threads::ThreadKind::Task { task_id, .. } if *task_id == t.id));
            if let Some(item) = item {
                let (title, items) = self.thread_menu(&item, cx);
                self.open_menu(point(px(150.0), px(120.0)), title, items, cx);
                if let Some(m) = self.menu.as_mut() {
                    m.choosing = m.items.iter().position(|i| matches!(i, MenuItem::Choice { label, .. } if label == step));
                    m.active = m.choosing.or(Some(1));
                }
            }
        }
    }

    /// What winfer starts on: always the start page (the welcome screen of the last project),
    /// whatever showed when it quit. Home and the Overview are a click away.
    pub(super) fn start_page_on_launch(&mut self, cx: &mut Context<Self>) {
        let s = self.state.read(cx);
        // Development aids ask for a view or panes of their own.
        let aids = ["WINFER_NATIVE_VIEW", "WINFER_NATIVE_SPAWN", "WINFER_NATIVE_HOME_DEMO", "WINFER_NATIVE_CODE_DEMO"];
        if cfg!(debug_assertions) && aids.iter().any(|v| std::env::var_os(v).is_some()) {
            return;
        }
        let last = s.active_workspace_id.clone();
        self.show_welcome_after(Some(last), cx);
    }
}
