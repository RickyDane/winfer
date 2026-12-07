//! Direct `+` New Thread modal: choose a workspace or "No project" (standalone chore in `~`
//! without a worktree), type the goal, pick agent/model/effort/mode, and launch a normal light
//! `HomeTask` via `begin_light_task` (headless main agent) and open its thread immediately.

use super::home::FirstMessage;
use super::sidebar::monogram_tile;
use super::welcome::{WelcomeModel, default_model};
use super::*;
use crate::code::names::{backend_of, model_name};
use crate::code::protocol::Mode;
use crate::model::{AppState, NO_PROJECT_LABEL, NO_PROJECT_WORKSPACE_ID};
use crate::ui::code_pickers::{effort_glyph, effort_hint, effort_label, mark};
use crate::ui::code_view::{pill, tip};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::tooltip::Tooltip;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RemoteTarget {
    pub peer: String,
    pub machine: String,
    pub workspace_id: String,
    pub workspace_name: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TargetChoice {
    Workspace(String),
    Remote(RemoteTarget),
    NoProject,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResolvedTarget {
    pub ws_id: String,
    pub ws_name: String,
    pub worktree: Option<bool>,
    pub is_no_project: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Picker {
    Model,
    Effort,
    Mode,
}

pub(super) struct NewThreadUi {
    pub input: Entity<InputState>,
    search: Option<Entity<InputState>>,
    pub target: TargetChoice,
    provider: Option<String>,
    model: Option<String>,
    effort: Option<String>,
    mode: Option<Mode>,
    /// Override for git worktree creation (`None` = follow workspace default; always `false` for No project).
    use_worktree: Option<bool>,
    open: Option<Picker>,
    error: Option<String>,
}

/// Picks the initial target workspace when opening the New Thread modal.
pub fn default_target(state: &AppState, preferred: Option<&str>, remotes: &[RemoteTarget]) -> TargetChoice {
    if let Some(pref) = preferred.filter(|p| !p.is_empty()) {
        if pref == NO_PROJECT_WORKSPACE_ID {
            return TargetChoice::NoProject;
        }
        if state.workspaces.iter().any(|w| w.id == pref && w.is_user_workspace()) {
            return TargetChoice::Workspace(pref.to_string());
        }
        if let Some(ws) = state.workspaces.iter().find(|w| w.id == pref)
            && let Some(rem) = ws.remote.as_ref()
            && let Some(found) = remotes.iter().find(|r| r.peer == rem.peer && r.workspace_id == rem.workspace)
        {
            return TargetChoice::Remote(found.clone());
        }
        if let Some(found) = remotes
            .iter()
            .find(|r| r.workspace_id == pref || format!("{}/{}", r.machine, r.workspace_name) == pref)
        {
            return TargetChoice::Remote(found.clone());
        }
    }
    if let Some(active) = state.active().filter(|w| w.is_user_workspace()) {
        return TargetChoice::Workspace(active.id.clone());
    }
    if let Some(first) = state.workspaces.iter().find(|w| w.is_user_workspace()) {
        return TargetChoice::Workspace(first.id.clone());
    }
    TargetChoice::NoProject
}

/// Resolves the WinferCode permission mode for a new thread.
/// `"No project"` chores run directly in `~` without a git worktree, so they never silently
/// inherit a global `default_mode` (e.g. `Yolo` or `AutoEdit`) and default safely to `Mode::Ask`.
pub fn effective_mode(target: &TargetChoice, picked: Option<Mode>, default_mode: Option<Mode>) -> Mode {
    if matches!(target, TargetChoice::NoProject) {
        picked.unwrap_or(Mode::Ask)
    } else {
        picked.or(default_mode).unwrap_or_default()
    }
}

/// Resolves a [`TargetChoice`] into concrete workspace parameters for `begin_light_task`.
/// `"No project"` ensures the hidden no-project workspace exists (running in `~`, no worktree)
/// without altering the user's active workspace or cluttering the workspace list.
pub fn resolve_target(state: &mut AppState, choice: &TargetChoice, use_worktree: Option<bool>) -> ResolvedTarget {
    if let TargetChoice::Workspace(id) = choice
        && let Some(ws) = state.workspaces.iter().find(|w| w.id == *id && w.is_user_workspace())
    {
        return ResolvedTarget {
            ws_id: ws.id.clone(),
            ws_name: ws.name.clone(),
            worktree: Some(use_worktree.unwrap_or(ws.use_worktrees)),
            is_no_project: false,
        };
    }
    let ws_id = state.ensure_no_project_workspace();
    ResolvedTarget {
        ws_id,
        ws_name: NO_PROJECT_LABEL.to_string(),
        worktree: Some(false),
        is_no_project: true,
    }
}

impl Root {
    fn online_remote_targets(&self) -> Vec<RemoteTarget> {
        let Some(connect) = crate::connect::get() else { return Vec::new() };
        let mut out = Vec::new();
        for peer in connect.status().peers {
            if peer.link.via.is_none() {
                continue;
            }
            let Some(mirror) = self.connect.mirrors.get(&peer.peer_id) else { continue };
            if !mirror.loaded {
                continue;
            }
            for (ws_id, ws_name) in &mirror.workspaces {
                if ws_id == NO_PROJECT_WORKSPACE_ID {
                    continue;
                }
                out.push(RemoteTarget {
                    peer: peer.peer_id.clone(),
                    machine: peer.name.clone(),
                    workspace_id: ws_id.clone(),
                    workspace_name: ws_name.clone(),
                });
            }
        }
        out
    }

    /// Opens the direct New Thread modal (pre-selecting `workspace_id`, the active filter chip, or
    /// the active workspace).
    pub(super) fn open_new_thread(&mut self, workspace_id: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        let preferred = workspace_id.or_else(|| self.sidebar.filter_workspace.clone());
        let remotes = self.online_remote_targets();
        let target = default_target(self.state.read(cx), preferred.as_deref(), &remotes);
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("What should this thread work on? — Enter to start"));
        cx.subscribe_in(&input, window, |this, _, event: &InputEvent, window, cx| match event {
            InputEvent::PressEnter { .. } => this.submit_new_thread(window, cx),
            InputEvent::Change => {
                if let Some(nt) = this.sidebar.new_thread.as_mut() {
                    nt.error = None;
                }
                cx.notify();
            }
            _ => {}
        })
        .detach();
        input.update(cx, |i, cx| i.focus(window, cx));
        let provider = Some(self.welcome_provider(cx));
        self.sidebar.new_thread = Some(NewThreadUi {
            input,
            search: None,
            target,
            provider,
            model: None,
            effort: None,
            mode: None,
            use_worktree: None,
            open: None,
            error: None,
        });
        self.focused_view = None;
        cx.notify();
    }

    /// Closes an open sub-picker inside the New Thread modal, or the modal itself.
    pub(super) fn close_new_thread(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(nt) = self.sidebar.new_thread.as_mut() else { return false };
        if nt.open.take().is_some() {
            cx.notify();
            return true;
        }
        self.sidebar.new_thread = None;
        self.focused_view = None;
        cx.notify();
        true
    }

    fn new_thread_provider(&self, cx: &App) -> String {
        let s = self.state.read(cx);
        if let Some(p) = self.sidebar.new_thread.as_ref().and_then(|nt| nt.provider.as_deref())
            && s.providers.iter().any(|x| x.id == p && x.installed)
        {
            return p.to_string();
        }
        self.welcome_provider(cx)
    }

    fn new_thread_search(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<Entity<InputState>> {
        let existing = self.sidebar.new_thread.as_ref()?.search.clone();
        if existing.is_some() {
            return existing;
        }
        let s = cx.new(|cx| InputState::new(window, cx).placeholder("Filter models…"));
        cx.subscribe_in(&s, window, |_, _, event: &InputEvent, _, cx| {
            if matches!(event, InputEvent::Change) {
                cx.notify();
            }
        })
        .detach();
        if let Some(nt) = self.sidebar.new_thread.as_mut() {
            nt.search = Some(s.clone());
        }
        Some(s)
    }

    fn submit_new_thread(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(nt) = self.sidebar.new_thread.as_ref() else { return };
        let goal = nt.input.read(cx).value().trim().to_string();
        if goal.is_empty() {
            if let Some(nt) = self.sidebar.new_thread.as_mut() {
                nt.error = Some("Enter a goal for this thread.".to_string());
            }
            cx.notify();
            return;
        }
        let target_choice = nt.target.clone();
        let use_worktree = nt.use_worktree;
        let provider = self.new_thread_provider(cx);
        let model = nt.model.clone();
        let effort = nt.effort.clone().filter(|e| !e.is_empty() && e != "default");
        let mode = (provider == "winfer").then(|| effective_mode(&target_choice, nt.mode, self.welcome.default_mode).id().to_string());

        let first = FirstMessage { attachments: Vec::new(), mode };
        if let TargetChoice::Remote(remote) = target_choice {
            match self.start_direct_remote_task(&remote.peer, &remote.machine, &remote.workspace_name, "winfer", &goal, None, None, cx) {
                Ok(task) => {
                    self.sidebar.new_thread = None;
                    self.focused_view = None;
                    self.home_drill(&task.id, Some(None), cx);
                    let _ = window;
                }
                Err(err) => {
                    if let Some(nt) = self.sidebar.new_thread.as_mut() {
                        nt.error = Some(err);
                    }
                    cx.notify();
                }
            }
            return;
        }

        let mut resolved: Option<ResolvedTarget> = None;
        self.update_state(cx, |s| {
            resolved = Some(resolve_target(s, &target_choice, use_worktree));
        });
        let Some(target) = resolved else { return };

        match self.start_direct_light_task(&target.ws_id, &target.ws_name, &provider, &goal, target.worktree, model, effort, first, cx) {
            Ok((task, pane)) => {
                self.sidebar.new_thread = None;
                self.focused_view = None;
                self.home_drill(&task.id, Some(Some(pane)), cx);
                let _ = window;
            }
            Err(err) => {
                if let Some(nt) = self.sidebar.new_thread.as_mut() {
                    nt.error = Some(err);
                }
                cx.notify();
            }
        }
    }

    pub(super) fn render_new_thread(&mut self, c: &Colors, window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        if self.sidebar.new_thread.is_none() {
            return None;
        }
        let c = *c;
        let selected_provider = self.new_thread_provider(cx);
        self.ensure_welcome_models(&selected_provider, cx);
        let (models, models_loading) = self.welcome_models_for(&selected_provider);

        let (input, target, picked_model, picked_effort, picked_mode, use_worktree, open, error) = {
            let nt = self.sidebar.new_thread.as_ref()?;
            (
                nt.input.clone(),
                nt.target.clone(),
                nt.model.clone(),
                nt.effort.clone(),
                nt.mode,
                nt.use_worktree,
                nt.open,
                nt.error.clone(),
            )
        };
        let has_goal = !input.read(cx).value().trim().is_empty();

        let s = self.state.read(cx);
        let workspaces: Vec<(String, String, bool)> = s
            .workspaces
            .iter()
            .filter(|w| w.is_user_workspace())
            .map(|w| (w.id.clone(), w.name.clone(), w.use_worktrees))
            .collect();
        let agents: Vec<(String, String)> = s
            .providers
            .iter()
            .filter(|p| p.id != "shell" && p.installed)
            .map(|p| (p.id.clone(), p.name.clone()))
            .collect();
        let selected_name = s.provider_name(&selected_provider);
        let provider_supports_model = s.providers.iter().any(|p| p.id == selected_provider && p.model_arg.is_some());
        let harness_model = self.welcome.harness_defaults.as_ref().and_then(|(m, _)| m.as_deref());
        let saved_agent_model = default_model(&selected_provider, &s.agent_models, harness_model);
        let saved_effort = if selected_provider == "winfer" {
            self.welcome.harness_defaults.as_ref().and_then(|(_, e)| e.clone())
        } else {
            None
        };

        let effective_model = picked_model.as_deref().or(saved_agent_model.as_deref());
        let model_label = match effective_model {
            Some(id) => models.iter().find(|m| m.id == id).map(|m| m.label.clone()).unwrap_or_else(|| {
                if selected_provider == "winfer" { model_name(id, None) } else { id.to_string() }
            }),
            None => "Default model".to_string(),
        };
        let model_icon_provider = if selected_provider == "winfer" {
            effective_model.and_then(backend_of).map(|b| b.0).unwrap_or("winfer")
        } else {
            selected_provider.as_str()
        };
        let efforts = self.welcome_efforts_for(&selected_provider, &models, effective_model);
        let active_effort = picked_effort
            .as_deref()
            .or(saved_effort.as_deref())
            .filter(|e| !e.is_empty() && efforts.iter().any(|x| x == e))
            .unwrap_or("default")
            .to_string();
        let show_model_picker = provider_supports_model || !models.is_empty();
        let show_effort_picker = !efforts.is_empty();
        let is_winfer = selected_provider == "winfer";
        let mode = effective_mode(&target, picked_mode, self.welcome.default_mode);
        let mode_color = if matches!(mode, Mode::Yolo | Mode::YoloPlan) { c.warning } else { c.muted };

        let selected_ws_info = match &target {
            TargetChoice::Workspace(id) => workspaces.iter().find(|(wid, _, _)| wid == id).cloned(),
            TargetChoice::Remote(_) | TargetChoice::NoProject => None,
        };
        let selected_remote = match &target {
            TargetChoice::Remote(r) => Some(r.clone()),
            _ => None,
        };
        let remote_targets = self.online_remote_targets();
        let effective_worktree = selected_ws_info.as_ref().map(|(_, _, def)| use_worktree.unwrap_or(*def)).unwrap_or(false);

        // Model popover
        let model_popover = (open == Some(Picker::Model)).then(|| {
            let show_search = models.len() > 8;
            let search = if show_search { self.new_thread_search(window, cx) } else { None };
            let query = search.as_ref().map(|s| s.read(cx).value().trim().to_lowercase()).unwrap_or_default();
            let filtered: Vec<&WelcomeModel> = models
                .iter()
                .filter(|m| query.is_empty() || m.label.to_lowercase().contains(&query) || m.id.to_lowercase().contains(&query))
                .take(80)
                .collect();
            let is_default = picked_model.is_none();
            let default_desc = saved_agent_model
                .as_deref()
                .map(|m| format!("Default ({})", if selected_provider == "winfer" { model_name(m, None) } else { m.to_string() }))
                .unwrap_or_else(|| "Default model".to_string());
            let mut list = div().id("nt-model-list").flex().flex_col().gap_px().max_h(px(220.0)).overflow_y_scroll().p_1p5();
            list = list.child(
                div().id("nt-m-default").flex().items_center().gap_2().h(px(28.0)).px_2p5().rounded_md().cursor_pointer().text_size(px(12.0))
                    .when(is_default, |d| d.bg(Hsla { a: 0.14, ..c.accent }).text_color(c.fg))
                    .when(!is_default, |d| d.text_color(c.muted).hover(move |d| d.bg(c.hover).text_color(c.fg)))
                    .on_click(cx.listener(|this, _, _, cx| {
                        if let Some(nt) = this.sidebar.new_thread.as_mut() {
                            nt.model = None;
                            nt.effort = None;
                            nt.open = None;
                        }
                        cx.notify();
                    }))
                    .child(div().flex_1().truncate().child(default_desc))
                    .when(is_default, |d| d.child(Icon::new(IconName::Check).size(px(12.0)).text_color(c.accent))),
            );
            if models_loading && filtered.is_empty() {
                list = list.child(div().px_2p5().py_2().text_size(px(11.5)).text_color(c.subtle).child(format!("Loading {selected_name} models…")));
            }
            for (i, m) in filtered.into_iter().enumerate() {
                let on = picked_model.as_deref() == Some(m.id.as_str());
                let pick_id = m.id.clone();
                let pick_efforts = m.efforts.clone();
                let icon_id = m.backend.as_deref().unwrap_or(&selected_provider).to_string();
                let show_icon = m.backend.is_some();
                list = list.child(
                    div().id(("nt-m-opt", i)).flex().items_center().gap_2().h(px(28.0)).px_2p5().rounded_md().cursor_pointer().text_size(px(12.0))
                        .when(on, |d| d.bg(Hsla { a: 0.14, ..c.accent }).text_color(c.fg))
                        .when(!on, |d| d.text_color(c.muted).hover(move |d| d.bg(c.hover).text_color(c.fg)))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(nt) = this.sidebar.new_thread.as_mut() {
                                nt.model = Some(pick_id.clone());
                                if let Some(cur) = &nt.effort {
                                    let keep = match &pick_efforts {
                                        Some(v) => v.iter().any(|x| x == cur),
                                        None => true,
                                    };
                                    if !keep {
                                        nt.effort = None;
                                    }
                                }
                                nt.open = None;
                            }
                            cx.notify();
                        }))
                        .when(show_icon, |d| d.child(mark(c, &icon_id, 13.0, 1.0)))
                        .child(div().flex_1().min_w_0().truncate().child(m.label.clone()))
                        .when(on, |d| d.child(Icon::new(IconName::Check).size(px(12.0)).text_color(c.accent))),
                );
            }
            let panel = div().id("nt-model-pop").w(px(280.0)).rounded_xl().border_1().border_color(c.border_strong).bg(c.raised).shadow_lg().occlude()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .when_some(search, |d, s| {
                    d.child(div().flex().items_center().gap_2().px_2p5().py_1p5().border_b_1().border_color(c.edge)
                        .child(Icon::new(IconName::Search).size(px(12.0)).text_color(c.subtle))
                        .child(div().flex_1().min_w_0().child(Input::new(&s).appearance(false).text_size(px(12.0)))))
                })
                .child(list);
            deferred(anchored().snap_to_window_with_margin(px(8.0)).child(div().pt_1p5().child(panel))).with_priority(20)
        });

        // Effort popover
        let effort_popover = (open == Some(Picker::Effort) && show_effort_picker).then(|| {
            let mut list = div().flex().flex_col().gap_px().p_1p5();
            for (i, lvl) in efforts.iter().enumerate() {
                let on = active_effort == *lvl;
                let pick = lvl.clone();
                let hint = effort_hint(lvl);
                list = list.child(
                    div().id(("nt-e-opt", i)).flex().items_center().gap_2().h(px(30.0)).px_2p5().rounded_md().cursor_pointer().text_size(px(12.0))
                        .when(on, |d| d.bg(Hsla { a: 0.14, ..c.accent }).text_color(c.fg))
                        .when(!on, |d| d.text_color(c.muted).hover(move |d| d.bg(c.hover).text_color(c.fg)))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(nt) = this.sidebar.new_thread.as_mut() {
                                nt.effort = if pick == "default" { None } else { Some(pick.clone()) };
                                nt.open = None;
                            }
                            cx.notify();
                        }))
                        .child(effort_glyph(if on { c.accent } else { c.muted }, lvl, 14.0))
                        .child(div().flex_1().min_w_0().flex().items_center().gap_1p5()
                            .child(effort_label(lvl))
                            .when(!hint.is_empty(), |d| d.child(div().truncate().text_size(px(10.5)).text_color(c.subtle).child(hint))))
                        .when(on, |d| d.child(Icon::new(IconName::Check).size(px(12.0)).text_color(c.accent))),
                );
            }
            let panel = div().id("nt-effort-pop").w(px(250.0)).rounded_xl().border_1().border_color(c.border_strong).bg(c.raised).shadow_lg().occlude()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(list);
            deferred(anchored().snap_to_window_with_margin(px(8.0)).child(div().pt_1p5().child(panel))).with_priority(20)
        });

        // Mode popover (winfer code)
        let mode_popover = (open == Some(Picker::Mode) && is_winfer).then(|| {
            let mut list = div().p_1p5().flex().flex_col().gap_0p5();
            for (i, m) in Mode::ALL.into_iter().enumerate() {
                let on = m == mode;
                list = list.child(div().id(("nt-mode-opt", i)).flex().items_center().gap_2p5().px_2p5().py_1p5().rounded_lg().cursor_pointer()
                    .when(on, |d| d.bg(Hsla { a: 0.12, ..c.accent }))
                    .when(!on, |d| d.hover(move |d| d.bg(c.hover)))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(nt) = this.sidebar.new_thread.as_mut() {
                            nt.mode = Some(m);
                            nt.open = None;
                        }
                        cx.notify();
                    }))
                    .child(crate::ui::code_pickers::mode_glyph(if on { c.accent } else { c.muted }, m, 16.0))
                    .child(div().flex_1().flex().flex_col()
                        .child(div().text_size(px(12.5)).text_color(c.fg).child(m.label()))
                        .child(div().text_size(px(11.0)).text_color(c.subtle).child(m.hint())))
                    .when(on, |d| d.child(Icon::new(IconName::Check).size(px(13.0)).text_color(c.accent))));
            }
            let panel = div().id("nt-mode-pop").w(px(310.0)).rounded_xl().border_1().border_color(c.border_strong).bg(c.raised).shadow_lg().occlude()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(list);
            deferred(anchored().snap_to_window_with_margin(px(8.0)).child(div().pt_1p5().child(panel))).with_priority(20)
        });

        // Workspace chips + No project
        let mut ws_row = div().flex().flex_wrap().items_center().gap_1p5();
        for (i, (id, name, _)) in workspaces.iter().enumerate() {
            let on = target == TargetChoice::Workspace(id.clone());
            let pick_id = id.clone();
            ws_row = ws_row.child(
                div().id(("nt-ws", i)).flex().items_center().gap_1p5().h(px(28.0)).pl_1().pr_2p5().rounded_lg().border_1().cursor_pointer().text_size(px(12.0))
                    .when(on, |d| d.bg(c.active).border_color(c.border_strong).text_color(c.fg).font_weight(FontWeight::MEDIUM))
                    .when(!on, |d| d.border_color(c.edge).text_color(c.muted).hover(move |d| d.bg(c.hover).text_color(c.fg)))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(nt) = this.sidebar.new_thread.as_mut() {
                            nt.target = TargetChoice::Workspace(pick_id.clone());
                            nt.use_worktree = None;
                        }
                        cx.notify();
                    }))
                    .child(monogram_tile(name))
                    .child(name.clone()),
            );
        }
        for (i, remote) in remote_targets.iter().enumerate() {
            let on = matches!(&target, TargetChoice::Remote(cur) if cur.peer == remote.peer && cur.workspace_id == remote.workspace_id);
            let pick = remote.clone();
            let remote_tip = format!("Remote workspace on {}", remote.machine);
            ws_row = ws_row.child(
                div().id(("nt-ws-remote", i)).flex().items_center().gap_1p5().h(px(28.0)).px_2p5().rounded_lg().border_1().cursor_pointer().text_size(px(12.0))
                    .when(on, |d| d.bg(c.active).border_color(c.border_strong).text_color(c.fg).font_weight(FontWeight::MEDIUM))
                    .when(!on, |d| d.border_color(c.edge).text_color(c.muted).hover(move |d| d.bg(c.hover).text_color(c.fg)))
                    .tooltip(move |window, cx| Tooltip::new(remote_tip.clone()).build(window, cx))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(nt) = this.sidebar.new_thread.as_mut() {
                            nt.target = TargetChoice::Remote(pick.clone());
                            nt.use_worktree = None;
                            nt.open = None;
                        }
                        cx.notify();
                    }))
                    .child(Icon::new(IconName::Server).size(px(12.0)).text_color(if on { c.accent } else { c.subtle }))
                    .child(format!("{}/{}", remote.machine, remote.workspace_name)),
            );
        }
        let no_proj_on = target == TargetChoice::NoProject;
        ws_row = ws_row.child(
            div().id("nt-ws-none").flex().items_center().gap_1p5().h(px(28.0)).px_2p5().rounded_lg().border_1().cursor_pointer().text_size(px(12.0))
                .when(no_proj_on, |d| d.bg(c.active).border_color(c.border_strong).text_color(c.fg).font_weight(FontWeight::MEDIUM))
                .when(!no_proj_on, |d| d.border_color(c.edge).text_color(c.muted).hover(move |d| d.bg(c.hover).text_color(c.fg)))
                .tooltip(tip("Standalone chore in ~ without a git worktree"))
                .on_click(cx.listener(|this, _, _, cx| {
                    if let Some(nt) = this.sidebar.new_thread.as_mut() {
                        nt.target = TargetChoice::NoProject;
                        nt.use_worktree = None;
                        nt.mode = None;
                    }
                    cx.notify();
                }))
                .child(Icon::new(IconName::Sparkles).size(px(12.5)).text_color(if no_proj_on { c.accent } else { c.subtle }))
                .child(NO_PROJECT_LABEL),
        );

        // Agent selector chips
        let mut agent_row = div().flex().flex_wrap().items_center().gap_1();
        for (i, (pid, pname)) in agents.iter().enumerate() {
            let on = *pid == selected_provider;
            let pick = pid.clone();
            agent_row = agent_row.child(
                div().id(("nt-agent", i)).flex().items_center().gap_1p5().h(px(26.0)).px_2().rounded_md().border_1().cursor_pointer().text_size(px(11.5))
                    .when(on, |d| d.bg(c.active).border_color(c.border_strong).text_color(c.fg).font_weight(FontWeight::MEDIUM))
                    .when(!on, |d| d.border_color(gpui_kit::transparent_black()).text_color(c.muted).hover(move |d| d.bg(c.hover).text_color(c.fg)))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(nt) = this.sidebar.new_thread.as_mut() {
                            nt.provider = Some(pick.clone());
                            nt.model = None;
                            nt.effort = None;
                            nt.open = None;
                        }
                        cx.notify();
                    }))
                    .child(mark(c, pid, 13.0, 1.0))
                    .child(pname.clone()),
            );
        }

        // Model / effort / mode / worktree row
        let mut controls = div().flex().flex_wrap().items_center().gap_1p5();
        if is_winfer {
            controls = controls.child(
                div().relative().flex_shrink_0().children(mode_popover).child(
                    pill(c, "nt-mode-btn", Some(crate::ui::code_pickers::mode_glyph(mode_color, mode, 14.0)), Some(SharedString::from(mode.label())), 26.0)
                        .text_color(mode_color)
                        .tooltip(tip(format!("Mode: {}", mode.label())))
                        .when(open == Some(Picker::Mode), |d| d.bg(c.hover).text_color(c.fg))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(|this, _, _, cx| {
                            if let Some(nt) = this.sidebar.new_thread.as_mut() {
                                nt.open = if nt.open == Some(Picker::Mode) { None } else { Some(Picker::Mode) };
                            }
                            cx.notify();
                        })),
                ),
            );
        }
        if show_model_picker {
            controls = controls.child(
                div().relative()
                    .child(
                        div().id("nt-model-btn").flex().items_center().gap_1p5().h(px(26.0)).px_2().rounded_md().border_1().border_color(c.edge).cursor_pointer().text_size(px(12.0))
                            .text_color(if open == Some(Picker::Model) { c.fg } else { c.muted })
                            .when(open == Some(Picker::Model), |d| d.bg(c.hover))
                            .hover(move |d| d.bg(c.hover).text_color(c.fg))
                            .tooltip(tip("Choose model"))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(cx.listener(|this, _, window, cx| {
                                if let Some(nt) = this.sidebar.new_thread.as_mut() {
                                    nt.open = if nt.open == Some(Picker::Model) { None } else { Some(Picker::Model) };
                                    if nt.open == Some(Picker::Model)
                                        && let Some(s) = &nt.search
                                    {
                                        s.update(cx, |st, cx| st.set_value("", window, cx));
                                    }
                                }
                                cx.notify();
                            }))
                            .child(mark(c, model_icon_provider, 13.0, 1.0))
                            .child(div().max_w(px(190.0)).truncate().child(model_label))
                            .child(Icon::new(IconName::ChevronDown).size(px(11.0)).text_color(c.subtle)),
                    )
                    .children(model_popover),
            );
        }
        if show_effort_picker {
            let eff_tip = format!("Reasoning effort: {}", effort_label(&active_effort));
            controls = controls.child(
                div().relative()
                    .child(
                        div().id("nt-effort-btn").flex().items_center().gap_1p5().h(px(26.0)).px_2().rounded_md().border_1().border_color(c.edge).cursor_pointer().text_size(px(12.0))
                            .text_color(if open == Some(Picker::Effort) { c.fg } else { c.muted })
                            .when(open == Some(Picker::Effort), |d| d.bg(c.hover))
                            .hover(move |d| d.bg(c.hover).text_color(c.fg))
                            .tooltip(move |window, cx| Tooltip::new(eff_tip.clone()).build(window, cx))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(cx.listener(|this, _, _, cx| {
                                if let Some(nt) = this.sidebar.new_thread.as_mut() {
                                    nt.open = if nt.open == Some(Picker::Effort) { None } else { Some(Picker::Effort) };
                                }
                                cx.notify();
                            }))
                            .child(effort_glyph(c.muted, &active_effort, 14.0))
                            .child(effort_label(&active_effort))
                            .child(Icon::new(IconName::ChevronDown).size(px(11.0)).text_color(c.subtle)),
                    )
                    .children(effort_popover),
            );
        }
        if selected_ws_info.is_some() {
            controls = controls.child(
                div().id("nt-worktree-btn").flex().items_center().gap_1p5().h(px(26.0)).px_2().rounded_md().border_1().cursor_pointer().text_size(px(11.5))
                    .when(effective_worktree, |d| d.border_color(Hsla { a: 0.35, ..c.accent }).bg(Hsla { a: 0.1, ..c.accent }).text_color(c.accent))
                    .when(!effective_worktree, |d| d.border_color(c.edge).text_color(c.subtle).hover(move |d| d.bg(c.hover).text_color(c.fg)))
                    .tooltip(tip(if effective_worktree { "Isolated git worktree (click to run in shared checkout)" } else { "Shared checkout (click to isolate in a git worktree)" }))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(nt) = this.sidebar.new_thread.as_mut() {
                            nt.use_worktree = Some(!effective_worktree);
                        }
                        cx.notify();
                    }))
                    .child(Icon::new(IconName::GitBranch).size(px(11.5)))
                    .child(if effective_worktree { "Worktree" } else { "Shared" }),
            );
        }

        let footer_hint = match (&selected_ws_info, &selected_remote) {
            (Some((_, name, _)), _) => format!("Starts a thread in {name}"),
            (_, Some(remote)) => format!("Starts a remote thread on {}/{}", remote.machine, remote.workspace_name),
            (None, None) if !is_winfer || mode == Mode::Ask => "Runs in ~ without a worktree · asks before edits & commands".to_string(),
            (None, None) => format!("Runs in ~ without a worktree · {} mode", mode.label()),
        };
        let show_local_agent_controls = selected_remote.is_none();

        Some(
            div().id("new-thread-backdrop").absolute().size_full().flex().items_center().justify_center().bg(hsla(0.0, 0.0, 0.0, 0.45)).occlude()
                .on_mouse_down(MouseButton::Left, cx.listener(|this, _, _, cx| {
                    this.sidebar.new_thread = None;
                    this.focused_view = None;
                    cx.notify();
                }))
                .child(
                    div().id("new-thread-card").w(px(560.0)).max_w(px(620.0)).rounded_2xl().border_1().border_color(c.border_strong).bg(c.raised).shadow_lg().p_4().flex().flex_col().gap_3()
                        .on_mouse_down(MouseButton::Left, cx.listener(|this, _, _, cx| {
                            cx.stop_propagation();
                            if let Some(nt) = this.sidebar.new_thread.as_mut()
                                && nt.open.take().is_some()
                            {
                                cx.notify();
                            }
                        }))
                        .child(
                            div().flex().items_center().justify_between()
                                .child(div().text_size(px(14.0)).font_weight(FontWeight::SEMIBOLD).text_color(c.fg).child("New thread"))
                                .child(
                                    div().id("nt-close").size(px(24.0)).flex().items_center().justify_center().rounded_md().text_color(c.subtle).cursor_pointer()
                                        .hover(move |d| d.bg(c.hover).text_color(c.fg))
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.sidebar.new_thread = None;
                                            this.focused_view = None;
                                            cx.notify();
                                        }))
                                        .child(Icon::new(IconName::X).size(px(14.0))),
                                ),
                        )
                        .child(
                            div().flex().flex_col().gap_1()
                                .child(div().text_size(px(11.0)).font_weight(FontWeight::MEDIUM).text_color(c.subtle).child("Workspace"))
                                .child(ws_row),
                        )
                        .child(
                            div().rounded_xl().border_1().border_color(c.edge).bg(c.app).px_3().py_2()
                                .child(Input::new(&input).appearance(false).text_size(px(13.5))),
                        )
                        .when_some(error, |d, err| {
                            d.child(div().text_size(px(11.5)).text_color(c.danger).child(err))
                        })
                        .when(show_local_agent_controls, |d| {
                            d.child(
                                div().flex().flex_col().gap_2()
                                    .child(agent_row)
                                    .child(controls),
                            )
                        })
                        .child(
                            div().flex().items_center().justify_between().pt_2().border_t_1().border_color(c.edge)
                                .child(div().text_size(px(11.5)).text_color(c.subtle).child(footer_hint))
                                .child(
                                    div().flex().items_center().gap_2()
                                        .child(
                                            div().id("nt-cancel").h(px(30.0)).px_3().flex().items_center().rounded_lg().text_size(px(12.0)).text_color(c.muted).cursor_pointer()
                                                .hover(move |d| d.bg(c.hover).text_color(c.fg))
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    this.sidebar.new_thread = None;
                                                    this.focused_view = None;
                                                    cx.notify();
                                                }))
                                                .child("Cancel"),
                                        )
                                        .child(
                                            div().id("nt-submit").h(px(30.0)).px_3p5().flex().items_center().gap_1p5().rounded_lg().bg(c.accent).text_size(px(12.0)).font_weight(FontWeight::MEDIUM).text_color(c.on_accent)
                                                .when(!has_goal, |d| d.opacity(0.45))
                                                .when(has_goal, |d| d.cursor_pointer().hover(|d| d.opacity(0.92)))
                                                .on_click(cx.listener(|this, _, window, cx| this.submit_new_thread(window, cx)))
                                                .child("Start thread"),
                                        ),
                                ),
                        ),
                )
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::{RemoteTarget, TargetChoice, default_target, resolve_target};
    use crate::model::{AddPane, AppState, NO_PROJECT_LABEL, NO_PROJECT_WORKSPACE_ID, RemoteWorkspace};

    #[test]
    fn no_project_chore_uses_home_dir_without_worktree_and_persists_without_cluttering_workspaces() {
        let mut s = AppState::new();
        s.hydrate(serde_json::json!({ "workspaces": [], "ui": null }));
        let main_ws = s.workspaces[0].id.clone();
        s.workspaces[0].name = "winfer".into();
        let before_user_count = s.workspaces.iter().filter(|w| w.is_user_workspace()).count();
        assert_eq!(before_user_count, 1);

        // Selecting NoProject resolves to hidden no-project workspace, worktree = Some(false).
        let target = resolve_target(&mut s, &TargetChoice::NoProject, Some(true));
        assert!(target.is_no_project);
        assert_eq!(target.ws_id, NO_PROJECT_WORKSPACE_ID);
        assert_eq!(target.ws_name, NO_PROJECT_LABEL);
        assert_eq!(target.worktree, Some(false));

        // Active workspace and user workspace list are completely untouched!
        assert_eq!(s.active_workspace_id, main_ws);
        assert_eq!(s.workspaces.iter().filter(|w| w.is_user_workspace()).count(), 1);
        assert!(s.workspace_named(NO_PROJECT_LABEL).is_none());

        // Spawn a headless light-task pane into the no-project workspace and verify persistence.
        let pane_id = s.add_pane("winfer", AddPane {
            workspace_id: Some(target.ws_id.clone()),
            worktree: target.worktree,
            headless: true,
            prompt: Some("Clean up ~/Downloads".into()),
            ..Default::default()
        });
        let pane = s.pane(&pane_id).unwrap();
        assert_eq!(pane.cwd, "~");
        assert!(!pane.wants_worktree);
        assert!(pane.headless);

        // Round-trip through snapshot -> hydrate (simulating restart).
        let snap = s.snapshot();
        let mut restored = AppState::new();
        restored.hydrate(snap);
        assert_eq!(restored.active_workspace_id, main_ws);
        assert_eq!(restored.workspaces.iter().filter(|w| w.is_user_workspace()).count(), 1);
        let restored_pane = restored.pane(&pane_id).expect("chore pane persists across restart");
        assert_eq!(restored_pane.cwd, "~");
        assert!(restored_pane.headless);
        assert_eq!(restored_pane.workspace_id, NO_PROJECT_WORKSPACE_ID);
    }

    #[test]
    fn default_target_prefers_explicit_choice_then_active_workspace() {
        let mut s = AppState::new();
        s.hydrate(serde_json::json!({ "workspaces": [], "ui": null }));
        let ws1 = s.workspaces[0].id.clone();
        let ws2 = s.create_workspace("MARGO", "/tmp/margo");
        s.set_active_workspace(&ws1);

        assert_eq!(default_target(&s, None, &[]), TargetChoice::Workspace(ws1.clone()));
        assert_eq!(default_target(&s, Some(&ws2), &[]), TargetChoice::Workspace(ws2.clone()));
        assert_eq!(default_target(&s, Some(NO_PROJECT_WORKSPACE_ID), &[]), TargetChoice::NoProject);
        assert_eq!(default_target(&s, Some("deleted-ws"), &[]), TargetChoice::Workspace(ws1.clone()));

        let remote = RemoteTarget {
            peer: "peer-1".into(),
            machine: "mac-studio".into(),
            workspace_id: "rws-1".into(),
            workspace_name: "api".into(),
        };
        assert_eq!(default_target(&s, Some("mac-studio/api"), std::slice::from_ref(&remote)), TargetChoice::Remote(remote.clone()));
        assert_eq!(default_target(&s, Some("rws-1"), std::slice::from_ref(&remote)), TargetChoice::Remote(remote.clone()));

        let proxy = crate::model::Workspace {
            id: "proxy-1".into(),
            name: "api · mac-studio".into(),
            remote: Some(RemoteWorkspace { peer: "peer-1".into(), workspace: "rws-1".into() }),
            ..Default::default()
        };
        s.workspaces.push(proxy);
        assert_eq!(default_target(&s, Some("proxy-1"), std::slice::from_ref(&remote)), TargetChoice::Remote(remote));
        assert_eq!(default_target(&s, None, &[]), TargetChoice::Workspace(ws1));
    }

    #[test]
    fn resolve_target_for_workspace_respects_worktree_default_and_override() {
        let mut s = AppState::new();
        s.hydrate(serde_json::json!({ "workspaces": [], "ui": null }));
        let ws1 = s.workspaces[0].id.clone();
        s.workspaces[0].name = "winfer".into();
        s.workspaces[0].use_worktrees = true;

        let t1 = resolve_target(&mut s, &TargetChoice::Workspace(ws1.clone()), None);
        assert!(!t1.is_no_project);
        assert_eq!(t1.ws_name, "winfer");
        assert_eq!(t1.worktree, Some(true));

        let t2 = resolve_target(&mut s, &TargetChoice::Workspace(ws1), Some(false));
        assert_eq!(t2.worktree, Some(false));
    }

    #[test]
    fn no_project_defaults_to_ask_mode_instead_of_inheriting_yolo() {
        use super::effective_mode;
        use crate::code::protocol::Mode;

        // Global Yolo / AutoEdit default must NOT leak into standalone `~` chores.
        assert_eq!(effective_mode(&TargetChoice::NoProject, None, Some(Mode::Yolo)), Mode::Ask);
        assert_eq!(effective_mode(&TargetChoice::NoProject, None, Some(Mode::YoloPlan)), Mode::Ask);
        assert_eq!(effective_mode(&TargetChoice::NoProject, None, Some(Mode::AutoEdit)), Mode::Ask);
        // Explicit user pick on the No-project modal still works.
        assert_eq!(effective_mode(&TargetChoice::NoProject, Some(Mode::Plan), Some(Mode::Yolo)), Mode::Plan);
        // Normal project workspaces keep inheriting the saved default mode.
        assert_eq!(effective_mode(&TargetChoice::Workspace("w1".into()), None, Some(Mode::Yolo)), Mode::Yolo);
        assert_eq!(effective_mode(&TargetChoice::Workspace("w1".into()), Some(Mode::Ask), Some(Mode::Yolo)), Mode::Ask);
    }
}
