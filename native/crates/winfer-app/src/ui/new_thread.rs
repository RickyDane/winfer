//! Direct `+` New Thread modal: pick WHERE to open an empty, ready thread — a known workspace
//! (local or paired remote), `"No project"` (standalone chore in `~`, Ask mode, no worktree), or
//! `"Open folder…"` via the native folder picker — plus an optional Worktree toggle and a
//! collapsed `"Other harnesses ▸"` list (WinferCode is shown by default). Starting opens the
//! focused thread immediately with its composer (or terminal) focused and sends no initial turn.

use crate::theme::{ICON_SM, ICON_XS, R_LG, R_SM, SP_3, SP_4, SP_5, SP_6, T_LG, T_MD, T_SM, T_XS};
use super::home::FirstMessage;
use super::settings_kit::{seg_item, seg_track, switch};
use super::sidebar::monogram_tile;
use crate::ui::kit::{Look, Size, chip};
use super::where_picker::{OnPick, WhereList, WherePick, where_items, where_rows, where_search};
use super::*;
use crate::code::protocol::Mode;
use crate::model::{AppState, NO_PROJECT_LABEL, NO_PROJECT_WORKSPACE_ID};
use crate::ui::code_pickers::mark;
use crate::ui::code_view::tip;
use gpui_kit::component::input::{Input, InputEvent, InputState, MoveDown, MoveUp};
use std::path::Path;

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

pub(super) struct NewThreadUi {
    focus: FocusHandle,
    pub target: TargetChoice,
    /// The searchable "Where" list.
    pub where_list: WhereList,
    provider: Option<String>,
    /// Whether the secondary harness list (`Other harnesses ▸`) is expanded.
    show_other_harnesses: bool,
    /// Override for git worktree creation (`None` = follow workspace default; always `false` for No project).
    use_worktree: Option<bool>,
    /// The new worktree's branch name; empty: winfer names it from the work.
    branch: Entity<InputState>,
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
    // The project used last, else the first one.
    let recent = state.recent_where();
    let user = || state.workspaces.iter().filter(|w| w.is_user_workspace());
    if let Some(last) = recent.iter().find_map(|k| user().find(|w| w.id == *k)).or_else(|| user().next()) {
        return TargetChoice::Workspace(last.id.clone());
    }
    TargetChoice::NoProject
}

/// A target's name as the pickers show it.
pub(super) fn target_label(state: &AppState, choice: &TargetChoice) -> String {
    match choice {
        TargetChoice::Workspace(id) => state.workspaces.iter().find(|w| w.id == *id).map_or_else(|| "Workspace".to_string(), |w| w.name.clone()),
        TargetChoice::Remote(r) => format!("{}/{}", r.machine, r.workspace_name),
        TargetChoice::NoProject => NO_PROJECT_LABEL.to_string(),
    }
}

/// A target's small leading mark: a workspace's monogram, else an icon.
pub(super) fn target_mark(choice: &TargetChoice, label: &str, color: Hsla) -> AnyElement {
    match choice {
        TargetChoice::Workspace(_) => monogram_tile(label).size(px(16.0)).rounded(px(4.0)).text_size(px(8.5)).line_height(px(16.0)).into_any_element(),
        TargetChoice::Remote(_) => Icon::new(IconName::Server).size(px(12.5)).text_color(color).into_any_element(),
        TargetChoice::NoProject => Icon::new(IconName::Sparkles).size(px(12.5)).text_color(color).into_any_element(),
    }
}

/// Resolves the WinferCode permission mode for a new thread.
/// `"No project"` chores run directly in `~` without a git worktree, so they never silently
/// inherit a global `default_mode` (e.g. `Autopilot` or `AutoEdit`) and default safely to `Mode::Ask`.
/// A thread on another machine doesn't take this machine's default either: it starts in what
/// is shown (the picked mode, else `Ask`).
pub fn effective_mode(target: &TargetChoice, picked: Option<Mode>, default_mode: Option<Mode>) -> Mode {
    if matches!(target, TargetChoice::NoProject | TargetChoice::Remote(_)) {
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

/// Default harness for a new thread: prefers WinferCode (`"winfer"`) when installed, else falls
/// back to the user's default or first installed non-shell provider.
pub fn default_provider(state: &AppState) -> String {
    if state.providers.iter().any(|p| p.id == "winfer" && p.installed) {
        return "winfer".to_string();
    }
    let def = state.default_provider_id();
    if def != "shell" && state.providers.iter().any(|p| p.id == def && p.installed) {
        return def;
    }
    state
        .providers
        .iter()
        .find(|p| p.id != "shell" && p.installed)
        .map(|p| p.id.clone())
        .unwrap_or_else(|| "winfer".to_string())
}

/// Splits installed non-shell harnesses into the primary WinferCode entry (if installed) and all
/// other harnesses shown under `"Other harnesses ▸"`.
pub fn split_harnesses(state: &AppState) -> (Option<(String, String)>, Vec<(String, String)>) {
    let mut winfer = None;
    let mut others = Vec::new();
    for p in state.providers.iter().filter(|p| p.id != "shell" && p.installed) {
        if p.id == "winfer" {
            winfer = Some((p.id.clone(), p.name.clone()));
        } else {
            others.push((p.id.clone(), p.name.clone()));
        }
    }
    (winfer, others)
}

/// The toggle's label: a collapsed list names the harness picked in it, so nothing is started on a
/// hidden choice.
pub(super) fn other_harnesses_label(expanded: bool, picked: Option<&str>) -> String {
    match picked.filter(|_| !expanded) {
        Some(name) => format!("Other harnesses · {name}"),
        None => "Other harnesses".to_string(),
    }
}

pub use winfer_core::folders::same_folder;

/// Reuses an existing local user workspace pointing at `path`, or creates a new workspace via the
/// standard add-workspace flow. Returns `(workspace_id, workspace_name)`.
pub fn find_or_create_workspace_for_folder(state: &mut AppState, path: &str) -> (String, String) {
    if let Some(ws) = state.workspaces.iter().find(|w| w.is_user_workspace() && same_folder(&w.root_dir, path)) {
        return (ws.id.clone(), ws.name.clone());
    }
    let clean = path.trim();
    let name = Path::new(clean)
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| clean.to_string());
    let id = state.create_workspace(&name, clean);
    (id, name)
}

impl Root {
    pub(super) fn online_remote_targets(&self) -> Vec<RemoteTarget> {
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

    /// Opens the direct New Thread modal (pre-selecting `workspace_id`, the selected project filter, or
    /// the active workspace) and focuses the modal so `Enter`, `Esc`, and arrow keys work at once.
    pub(super) fn open_new_thread(&mut self, workspace_id: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        let preferred = workspace_id.or_else(|| self.sidebar.filter_workspace.clone());
        let remotes = self.online_remote_targets();
        let (target, provider) = {
            let s = self.state.read(cx);
            (default_target(s, preferred.as_deref(), &remotes), default_provider(s))
        };
        let show_other_harnesses = provider != "winfer";
        let focus = cx.focus_handle();
        let mut where_list = WhereList::new(window, cx, |this| this.sidebar.new_thread.as_mut().map(|nt| &mut nt.where_list));
        let items = where_items(self.state.read(cx), &remotes, "");
        where_list.set_cursor(items.iter().position(|i| i.pick == WherePick::Target(target.clone())).unwrap_or(0), items.len());
        // Typing searches the projects at once; the dialog's keys work from there.
        where_list.focus(window, cx);
        let branch = cx.new(|cx| InputState::new(window, cx).placeholder("Branch name (optional)"));
        cx.subscribe_in(&branch, window, |this, _, event: &InputEvent, window, cx| match event {
            InputEvent::Change => {
                if let Some(nt) = this.sidebar.new_thread.as_mut() {
                    nt.error = None;
                }
                cx.notify();
            }
            InputEvent::PressEnter { .. } => this.submit_new_thread(window, cx),
            _ => {}
        })
        .detach();
        self.sidebar.new_thread = Some(NewThreadUi {
            focus,
            target,
            where_list,
            provider: Some(provider),
            show_other_harnesses,
            use_worktree: None,
            branch,
            error: None,
        });
        self.focused_view = None;
        cx.notify();
    }

    /// The "Where" rows the dialog shows for its current search.
    fn new_thread_where_items(&self, cx: &App) -> Vec<super::where_picker::WhereItem> {
        let query = self.sidebar.new_thread.as_ref().map(|nt| nt.where_list.query(cx)).unwrap_or_default();
        where_items(self.state.read(cx), &self.online_remote_targets(), &query)
    }

    /// Picks "Where" row `index`: a target is selected (a double click starts it); "Open folder…"
    /// asks for a folder and selects its project.
    fn pick_new_thread_row(&mut self, index: usize, clicks: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(item) = self.new_thread_where_items(cx).into_iter().nth(index) else { return };
        let len = self.new_thread_where_items(cx).len();
        match item.pick {
            WherePick::Target(target) => {
                if let Some(nt) = self.sidebar.new_thread.as_mut() {
                    nt.target = target;
                    nt.use_worktree = None;
                    nt.error = None;
                    nt.where_list.set_cursor(index, len);
                }
                if clicks >= 2 {
                    self.submit_new_thread(window, cx);
                } else {
                    cx.notify();
                }
            }
            WherePick::OpenFolder => self.open_folder_for_new_thread(window, cx),
        }
    }

    fn step_new_thread_row(&mut self, down: bool, cx: &mut Context<Self>) {
        let len = self.new_thread_where_items(cx).len();
        if let Some(nt) = self.sidebar.new_thread.as_mut() {
            nt.where_list.step(down, len);
        }
        cx.notify();
    }

    /// Development aid (`WINFER_NATIVE_LAYER=new-thread+others+shared+branch`): the other
    /// harnesses open, no worktree, the keyboard in the Branch field.
    #[cfg(debug_assertions)]
    pub(super) fn new_thread_dev_flags(&mut self, flags: &[&str], window: &mut Window, cx: &mut Context<Self>) {
        let Some(nt) = self.sidebar.new_thread.as_mut() else { return };
        nt.show_other_harnesses |= flags.contains(&"others");
        if flags.contains(&"shared") {
            nt.use_worktree = Some(false);
        }
        if flags.contains(&"branch") {
            nt.branch.read(cx).focus_handle(cx).focus(window, cx);
        }
    }

    /// Closes the New Thread modal.
    pub(super) fn close_new_thread(&mut self, cx: &mut Context<Self>) -> bool {
        if self.sidebar.new_thread.take().is_none() {
            return false;
        }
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
        default_provider(s)
    }

    /// Launches an empty, ready thread for `target_choice` and immediately focuses its composer
    /// (WinferCode) or terminal session (other harnesses).
    fn launch_new_thread(
        &mut self,
        target_choice: TargetChoice,
        provider: String,
        use_worktree: Option<bool>,
        worktree_branch: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Where threads start is what the "Where" list shows first next time.
        if let Some(key) = match &target_choice {
            TargetChoice::Workspace(id) => Some(id.clone()),
            TargetChoice::Remote(r) => Some(crate::model::remote_where_key(&r.peer, &r.workspace_id)),
            TargetChoice::NoProject => None,
        } {
            self.update_state(cx, |s| s.touch_recent_where(&key));
        }
        if let TargetChoice::Remote(remote) = target_choice {
            match self.start_direct_remote_task(&remote.peer, &remote.machine, &remote.workspace_name, &provider, "", Some(use_worktree.unwrap_or(true)), None, None, FirstMessage { worktree_branch, ..Default::default() }, cx) {
                Ok(task) => {
                    self.sidebar.new_thread = None;
                    self.show_new_remote_thread(&task.id, cx);
                }
                Err(err) => {
                    if let Some(nt) = self.sidebar.new_thread.as_mut() {
                        nt.error = Some(err);
                    } else {
                        self.toast(err, cx);
                    }
                    cx.notify();
                }
            }
            return;
        }

        let mode = (provider == "winfer").then(|| effective_mode(&target_choice, None, self.welcome.default_mode).id().to_string());
        let first = FirstMessage { attachments: Vec::new(), mode, worktree_branch };
        let mut resolved: Option<ResolvedTarget> = None;
        self.update_state(cx, |s| {
            resolved = Some(resolve_target(s, &target_choice, use_worktree));
        });
        let Some(target) = resolved else { return };

        match self.start_direct_light_task(&target.ws_id, &target.ws_name, &provider, "", target.worktree, None, None, first, cx) {
            Ok((task, pane)) => {
                self.sidebar.new_thread = None;
                self.focus_new_thread(&task.id, &pane, &provider, window, cx);
            }
            Err(err) => {
                if let Some(nt) = self.sidebar.new_thread.as_mut() {
                    nt.error = Some(err);
                } else {
                    self.toast(err, cx);
                }
                cx.notify();
            }
        }
    }

    /// Shows a thread the user just started (the start page, the New thread dialog) full page,
    /// its composer (WinferCode) or terminal focused.
    pub(super) fn focus_new_thread(&mut self, task_id: &str, _pane: &str, _provider: &str, _window: &mut Window, cx: &mut Context<Self>) {
        self.open_thread(task_id, None, cx);
    }

    /// Shows a just asked-for thread on another machine full page.
    pub(super) fn show_new_remote_thread(&mut self, task_id: &str, cx: &mut Context<Self>) {
        self.open_thread(task_id, None, cx);
    }

    fn submit_new_thread(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(nt) = self.sidebar.new_thread.as_ref() else { return };
        let target_choice = nt.target.clone();
        let use_worktree = nt.use_worktree;
        let typed = nt.branch.read(cx).value().to_string();
        // The name is only asked for, and only used, when the thread gets a worktree of its own.
        let worktree_branch = match self.new_thread_worktree(cx) {
            true => match winfer_backend::worktree::normalize_branch_name(&typed) {
                Ok(b) => b,
                Err(e) => {
                    if let Some(nt) = self.sidebar.new_thread.as_mut() {
                        nt.error = Some(e);
                    }
                    cx.notify();
                    return;
                }
            },
            false => None,
        };
        let provider = self.new_thread_provider(cx);
        self.launch_new_thread(target_choice, provider, use_worktree, worktree_branch, window, cx);
    }

    /// Whether the thread the dialog starts gets its own git worktree: a local project's
    /// default, or what the Worktree toggle says.
    fn new_thread_worktree(&self, cx: &App) -> bool {
        let Some(nt) = self.sidebar.new_thread.as_ref() else { return false };
        let id = match &nt.target {
            TargetChoice::Workspace(id) => id,
            TargetChoice::Remote(_) => return nt.use_worktree.unwrap_or(true),
            TargetChoice::NoProject => return false,
        };
        let s = self.state.read(cx);
        s.workspaces.iter().find(|w| &w.id == id && w.is_user_workspace()).is_some_and(|w| nt.use_worktree.unwrap_or(w.use_worktrees))
    }

    /// The native folder picker; `then` gets the chosen folder. Cancelling does nothing.
    pub(super) fn pick_folder(&mut self, window: &mut Window, cx: &mut Context<Self>, then: impl FnOnce(&mut Self, String, &mut Window, &mut Context<Self>) + 'static) {
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Open folder".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = paths.await else { return };
            let Some(dir) = paths.first() else { return };
            let path = dir.display().to_string();
            let _ = this.update_in(cx, |this, window, cx| then(this, path, window, cx));
        })
        .detach();
    }

    /// Adds (or reuses) a workspace for a chosen folder and selects it in the dialog (without
    /// switching the window to it), its search cleared so the row shows.
    fn open_folder_for_new_thread(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.pick_folder(window, cx, move |this, path, window, cx| {
            let mut ws_id = None;
            this.update_state(cx, |s| ws_id = Some(super::welcome::add_folder_keeping_view(s, &path)));
            let Some(id) = ws_id else { return };
            let target = TargetChoice::Workspace(id);
            if let Some(nt) = this.sidebar.new_thread.as_mut() {
                nt.target = target.clone();
                nt.use_worktree = None;
                nt.error = None;
                let search = nt.where_list.search.clone();
                search.update(cx, |st, cx| st.set_value("", window, cx));
                nt.where_list.focus(window, cx);
            }
            let items = this.new_thread_where_items(cx);
            if let Some(nt) = this.sidebar.new_thread.as_mut() {
                nt.where_list.set_cursor(items.iter().position(|i| i.pick == WherePick::Target(target.clone())).unwrap_or(0), items.len());
            }
            cx.notify();
        });
    }

    pub(super) fn render_new_thread(&mut self, c: &Colors, window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (focus, target, show_other_harnesses, use_worktree, branch, error) = {
            let nt = self.sidebar.new_thread.as_ref()?;
            (nt.focus.clone(), nt.target.clone(), nt.show_other_harnesses, nt.use_worktree, nt.branch.clone(), nt.error.clone())
        };
        let c = *c;
        let selected_provider = self.new_thread_provider(cx);

        let (workspaces, winfer_harness, other_harnesses, selected_provider_name) = {
            let s = self.state.read(cx);
            let workspaces: Vec<(String, String, bool)> = s
                .workspaces
                .iter()
                .filter(|w| w.is_user_workspace())
                .map(|w| (w.id.clone(), w.name.clone(), w.use_worktrees))
                .collect();
            let (winfer_harness, other_harnesses) = split_harnesses(s);
            let selected_provider_name = s.provider_name(&selected_provider);
            (workspaces, winfer_harness, other_harnesses, selected_provider_name)
        };

        let selected_ws_info = match &target {
            TargetChoice::Workspace(id) => workspaces.iter().find(|(wid, _, _)| wid == id).cloned(),
            TargetChoice::Remote(_) | TargetChoice::NoProject => None,
        };
        let selected_remote = match &target {
            TargetChoice::Remote(r) => Some(r.clone()),
            _ => None,
        };
        // A thread on another machine starts in its own worktree unless told otherwise: its project's
        // setting isn't known here.
        let effective_worktree = match (&selected_ws_info, &selected_remote) {
            (Some((_, _, def)), _) => use_worktree.unwrap_or(*def),
            (None, Some(_)) => use_worktree.unwrap_or(true),
            (None, None) => false,
        };
        let has_git_target = selected_ws_info.is_some() || selected_remote.is_some();
        let is_winfer = selected_provider == "winfer";
        let show_local_options = selected_remote.is_none();

        // ---- Where: a search over the projects (most recent first), No project, Open folder… ----
        let where_items = self.new_thread_where_items(cx);
        let on_pick: OnPick = std::rc::Rc::new(|this: &mut Self, i, clicks, window, cx| this.pick_new_thread_row(i, clicks, window, cx));
        let where_block = {
            let nt = self.sidebar.new_thread.as_ref()?;
            let search = where_search(c, &nt.where_list, window, cx);
            let rows = where_rows(c, "nt-where", &where_items, &nt.where_list, Some(&target), on_pick, cx);
            div()
                .flex()
                .flex_col()
                .gap(SP_4)
                .on_action(cx.listener(|this, _: &MoveUp, _, cx| this.step_new_thread_row(false, cx)))
                .on_action(cx.listener(|this, _: &MoveDown, _, cx| this.step_new_thread_row(true, cx)))
                .child(search)
                .child(rows)
        };

        // ---- Options, as settings rows: Harness (local projects), Worktree, Branch (with a worktree) ----
        let opt_row = |icon: IconName, label: &str, desc: String, control: AnyElement| {
            div().flex().items_center().gap(SP_6).min_h(px(48.0)).py(SP_3).border_t_1().border_color(c.border)
                .child(div().flex_1().min_w_0().flex().items_start().gap(SP_5)
                    .child(div().mt(px(1.0)).flex_shrink_0().text_color(c.subtle).child(Icon::new(icon).size(ICON_SM)))
                    .child(div().min_w_0().flex().flex_col()
                        .child(div().text_size(T_MD).font_weight(FontWeight::MEDIUM).text_color(c.fg).child(label.to_string()))
                        .child(div().text_size(T_SM).text_color(c.muted).child(desc))))
                .child(div().flex_shrink_0().flex().items_center().child(control))
        };
        fn pick_provider(pid: &str, cx: &mut Context<Root>) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
            let pick = pid.to_string();
            cx.listener(move |this, _: &ClickEvent, _, cx| {
                if let Some(nt) = this.sidebar.new_thread.as_mut() {
                    nt.provider = Some(pick.clone());
                    nt.error = None;
                }
                cx.notify();
            })
        }
        let harness_row = show_local_options.then(|| {
            let mut track = seg_track(c);
            if let Some((pid, pname)) = &winfer_harness {
                track = track.child(seg_item(c, "nt-agent-primary", *pid == selected_provider).on_click(pick_provider(pid, cx)).child(mark(c, pid, 13.0, 1.0)).child(pname.clone()));
            }
            if !other_harnesses.is_empty() {
                // Raised when one of them is the pick; open or closed shows in its chevron.
                let other_on = !is_winfer;
                let label = other_harnesses_label(show_other_harnesses, (!is_winfer).then_some(selected_provider_name.as_str()));
                track = track.child(
                    seg_item(c, "nt-other-harnesses", other_on)
                        .on_click(cx.listener(|this, _, _, cx| {
                            if let Some(nt) = this.sidebar.new_thread.as_mut() {
                                nt.show_other_harnesses = !nt.show_other_harnesses;
                            }
                            cx.notify();
                        }))
                        .when(!is_winfer, |d| d.child(mark(c, &selected_provider, 13.0, 1.0)))
                        .child(label)
                        .child(Icon::new(if show_other_harnesses { IconName::ChevronUp } else { IconName::ChevronDown }).size(ICON_XS)),
                );
            }
            let row = opt_row(IconName::Bot, "Harness", if is_winfer { "winfer's own agent.".to_string() } else { format!("{selected_provider_name} in a terminal.") }, track.into_any_element());
            // The other harnesses, open under the row: chips, the picked one raised.
            let others = (show_other_harnesses && !other_harnesses.is_empty()).then(|| {
                let mut chips = div().flex().flex_wrap().gap(SP_3).pb(SP_4).pl(px(26.0));
                for (i, (pid, pname)) in other_harnesses.iter().enumerate() {
                    chips = chips.child(chip(c, ("nt-agent-other", i), *pid == selected_provider).on_click(pick_provider(pid, cx)).child(mark(c, pid, 13.0, 1.0)).child(pname.clone()));
                }
                chips
            });
            div().flex().flex_col().child(row).children(others)
        });
        let worktree_row = has_git_target.then(|| {
            let toggle = div().id("nt-worktree-btn").cursor_pointer()
                .tooltip(tip(if effective_worktree { "Its own git worktree: a branch and folder of its own" } else { "The project's checkout, shared with other threads" }))
                .on_click(cx.listener(move |this, _, _, cx| {
                    if let Some(nt) = this.sidebar.new_thread.as_mut() {
                        nt.use_worktree = Some(!effective_worktree);
                    }
                    cx.notify();
                }))
                .child(switch(c, effective_worktree));
            opt_row(IconName::GitBranch, "Own worktree", if effective_worktree { "A branch and folder of its own.".into() } else { "Works in the shared checkout.".into() }, toggle.into_any_element())
        });
        // The worktree's branch: only asked for when the thread gets one.
        let branch_row = (has_git_target && effective_worktree).then(|| {
            let focused = branch.read(cx).focus_handle(cx).is_focused(window);
            let field = crate::ui::kit::focused(crate::ui::kit::field_box(c, false).w(px(210.0)).child(div().flex_1().min_w_0().child(Input::new(&branch).appearance(false).text_size(T_MD))), c, focused);
            opt_row(IconName::Tag, "Branch", "Empty: winfer names it.".into(), field.into_any_element())
        });

        let footer_hint = match (&selected_ws_info, &selected_remote) {
            (Some((_, name, _)), _) if is_winfer => format!("An empty WinferCode thread in {name}"),
            (Some((_, name, _)), _) => format!("An empty {selected_provider_name} session in {name}"),
            (_, Some(remote)) => format!("An empty thread on {} in {}", remote.machine, remote.workspace_name),
            (None, None) => "Runs in ~ without a worktree, in Ask mode".to_string(),
        };
        let enter_hint = if cfg!(target_os = "macos") { "⌘↵" } else { "Ctrl↵" };

        Some(
            div()
                .id("new-thread-backdrop")
                .absolute()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .bg(c.scrim)
                .occlude()
                .track_focus(&focus)
                .on_key_down(cx.listener(|this, e: &KeyDownEvent, window, cx| {
                    // Enter picks the highlighted row; ⌘Enter (Ctrl+Enter) starts the thread.
                    // In the Branch field Enter starts it and the arrows stay in the field.
                    let k = e.keystroke.key.as_str();
                    let m = e.keystroke.modifiers;
                    let primary = if cfg!(target_os = "macos") { m.platform && !m.control } else { m.control && !m.platform };
                    let in_branch = this.sidebar.new_thread.as_ref().is_some_and(|nt| nt.branch.read(cx).focus_handle(cx).is_focused(window));
                    if in_branch && k == "enter" && !m.modified() {
                        cx.stop_propagation();
                        this.submit_new_thread(window, cx);
                    } else if in_branch && matches!(k, "up" | "down") {
                        // The field moves its own cursor.
                    } else if k == "enter" && primary && !m.alt && !m.shift {
                        cx.stop_propagation();
                        this.submit_new_thread(window, cx);
                    } else if k == "enter" && !m.modified() {
                        cx.stop_propagation();
                        let at = this.sidebar.new_thread.as_ref().map_or(0, |nt| nt.where_list.cursor);
                        this.pick_new_thread_row(at, 1, window, cx);
                    } else if k == "escape" && !m.modified() {
                        cx.stop_propagation();
                        this.close_new_thread(cx);
                    } else if matches!(k, "up" | "down") && !m.modified() {
                        cx.stop_propagation();
                        this.step_new_thread_row(k == "down", cx);
                    }
                }))
                .on_mouse_down(MouseButton::Left, cx.listener(|this, _, _, cx| {
                    this.close_new_thread(cx);
                }))
                .child(
                    div()
                        .id("new-thread-card")
                        .w(px(560.0))
                        .rounded(R_LG)
                        .border_1()
                        .border_color(c.border_strong)
                        .bg(c.float)
                        .shadow_lg()
                        .flex()
                        .flex_col()
                        .overflow_hidden()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        // Header: what this is, and the way out.
                        .child(
                            div().flex().items_center().gap(SP_5).px(px(18.0)).pt(px(16.0)).pb(SP_6)
                                .child(div().size(px(30.0)).flex_shrink_0().flex().items_center().justify_center().rounded(R_SM).bg(c.raised).border_1().border_color(c.border_strong).shadow(crate::ui::kit::shadow_xs(c))
                                    .child(Icon::new(IconName::SquarePen).size(ICON_SM).text_color(c.fg)))
                                .child(div().flex_1().min_w_0().flex().flex_col()
                                    .child(div().text_size(T_LG).font_weight(FontWeight::SEMIBOLD).text_color(c.fg).child("New thread"))
                                    .child(div().text_size(T_SM).text_color(c.muted).child("Pick where it runs and who runs it.")))
                                .child(
                                    crate::ui::kit::icon_button(c, "nt-close", false)
                                        .tooltip(tip("Close (Esc)"))
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.close_new_thread(cx);
                                        }))
                                        .child(Icon::new(IconName::X).size(ICON_SM)),
                                ),
                        )
                        // Body: where, then the options.
                        .child(
                            div().flex().flex_col().px(px(18.0)).pb(SP_4)
                                .child(div().pb(SP_5).child(where_block))
                                .children(harness_row)
                                .children(worktree_row)
                                .children(branch_row)
                                .when_some(error, |d, err| {
                                    d.child(div().flex().items_center().gap(SP_3).pt(SP_3).text_size(T_SM).text_color(c.danger).child(Icon::new(IconName::CircleAlert).size(ICON_SM)).child(err))
                                }),
                        )
                        // Footer: what starting does, Cancel and Start.
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(SP_5)
                                .px(px(18.0))
                                .py(SP_6)
                                .border_t_1()
                                .border_color(c.border)
                                .bg(c.panel)
                                .child(div().flex_1().min_w_0().truncate().text_size(T_SM).text_color(c.subtle).child(footer_hint))
                                .child(
                                    crate::ui::kit::btn(c, "nt-cancel", Look::Ghost, Size::Md, true)
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.close_new_thread(cx);
                                        }))
                                        .child("Cancel"),
                                )
                                .child(
                                    crate::ui::kit::btn(c, "nt-submit", Look::Primary, Size::Md, true)
                                        .on_click(cx.listener(|this, _, window, cx| this.submit_new_thread(window, cx)))
                                        .child("Start thread")
                                        .child(div().text_size(T_XS).font_weight(FontWeight::NORMAL).opacity(0.6).child(enter_hint)),
                                ),
                        ),
                )
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::{
        RemoteTarget, TargetChoice, default_provider, default_target, effective_mode,
        find_or_create_workspace_for_folder, resolve_target, same_folder, split_harnesses,
    };
    use crate::code::protocol::Mode;
    use crate::model::{AddPane, AgentProvider, AppState, NO_PROJECT_LABEL, NO_PROJECT_WORKSPACE_ID, RemoteWorkspace};

    fn provider(id: &str, name: &str, installed: bool) -> AgentProvider {
        let info: winfer_backend::providers::Provider = serde_json::from_value(serde_json::json!({
            "id": id,
            "name": name,
            "command": id,
            "args": [],
        }))
        .unwrap();
        AgentProvider { info, installed }
    }

    #[test]
    fn no_project_empty_chore_uses_home_dir_without_worktree_or_prompt_and_persists() {
        let mut s = AppState::new();
        s.seed_home_workspace();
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

        // Empty new thread spawns with prompt: None (no initial model turn or usage spent) and Mode::Ask.
        let pane_id = s.add_pane("winfer", AddPane {
            workspace_id: Some(target.ws_id.clone()),
            worktree: target.worktree,
            headless: true,
            prompt: None,
            mode: Some(effective_mode(&TargetChoice::NoProject, None, Some(Mode::Autopilot)).id().to_string()),
            ..Default::default()
        });
        let pane = s.pane(&pane_id).unwrap();
        assert_eq!(pane.cwd, "~");
        assert!(!pane.wants_worktree);
        assert!(pane.headless);
        assert!(pane.prompt.is_none());
        assert_eq!(pane.mode.as_deref(), Some("ask"));

        // Round-trip through snapshot -> hydrate (simulating restart).
        let snap = s.snapshot();
        let mut restored = AppState::new();
        restored.hydrate(snap);
        assert_eq!(restored.active_workspace_id, main_ws);
        assert_eq!(restored.workspaces.iter().filter(|w| w.is_user_workspace()).count(), 1);
        let restored_pane = restored.pane(&pane_id).expect("empty chore pane persists across restart");
        assert_eq!(restored_pane.cwd, "~");
        assert!(restored_pane.headless);
        assert!(restored_pane.prompt.is_none());
        assert_eq!(restored_pane.workspace_id, NO_PROJECT_WORKSPACE_ID);
    }

    #[test]
    fn default_target_prefers_explicit_choice_then_active_workspace() {
        let mut s = AppState::new();
        s.seed_home_workspace();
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
        s.seed_home_workspace();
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
    fn no_project_defaults_to_ask_mode_instead_of_inheriting_autopilot() {
        // Global Autopilot / AutoEdit default must NOT leak into standalone `~` chores.
        assert_eq!(effective_mode(&TargetChoice::NoProject, None, Some(Mode::Autopilot)), Mode::Ask);
        assert_eq!(effective_mode(&TargetChoice::NoProject, None, Some(Mode::AutopilotPlan)), Mode::Ask);
        assert_eq!(effective_mode(&TargetChoice::NoProject, None, Some(Mode::AutoEdit)), Mode::Ask);
        // Normal project workspaces keep inheriting the saved default mode.
        assert_eq!(effective_mode(&TargetChoice::Workspace("w1".into()), None, Some(Mode::Autopilot)), Mode::Autopilot);
        // Another machine's thread never inherits this machine's default; a pick goes through.
        let far = RemoteTarget { peer: "p".into(), machine: "mac".into(), workspace_id: "w".into(), workspace_name: "core".into() };
        assert_eq!(effective_mode(&TargetChoice::Remote(far.clone()), None, Some(Mode::Autopilot)), Mode::Ask);
        assert_eq!(effective_mode(&TargetChoice::Remote(far), Some(Mode::Plan), Some(Mode::Autopilot)), Mode::Plan);
    }

    #[test]
    fn open_folder_reuses_existing_workspace_and_creates_only_when_new() {
        let mut s = AppState::new();
        s.seed_home_workspace();
        let before = s.workspaces.iter().filter(|w| w.is_user_workspace()).count();

        let (id1, name1) = find_or_create_workspace_for_folder(&mut s, "/tmp/demo-project");
        assert_eq!(name1, "demo-project");
        assert_eq!(s.workspaces.iter().filter(|w| w.is_user_workspace()).count(), before + 1);

        // Picking the same folder again (even with a trailing slash) reuses the existing workspace.
        let (id2, name2) = find_or_create_workspace_for_folder(&mut s, "/tmp/demo-project/");
        assert_eq!(id2, id1);
        assert_eq!(name2, "demo-project");
        assert_eq!(s.workspaces.iter().filter(|w| w.is_user_workspace()).count(), before + 1);
        assert!(same_folder("/tmp/demo-project", "/tmp/demo-project/"));
    }

    #[test]
    fn harnesses_default_to_winfer_with_others_collapsed_and_fallback_when_uninstalled() {
        let mut s = AppState::new();
        s.providers = vec![
            provider("winfer", "WinferCode", true),
            provider("claude", "Claude Code", true),
            provider("codex", "Codex", true),
            provider("shell", "Shell", true),
            provider("opencode", "OpenCode", false),
        ];

        assert_eq!(default_provider(&s), "winfer");
        let (primary, others) = split_harnesses(&s);
        assert_eq!(primary, Some(("winfer".into(), "WinferCode".into())));
        assert_eq!(others, vec![("claude".into(), "Claude Code".into()), ("codex".into(), "Codex".into())]);

        // Without WinferCode installed, falls back to an installed non-shell harness.
        s.providers[0].installed = false;
        assert_eq!(default_provider(&s), "claude");
        let (primary2, others2) = split_harnesses(&s);
        assert_eq!(primary2, None);
        assert_eq!(others2.len(), 2);
    }
}
