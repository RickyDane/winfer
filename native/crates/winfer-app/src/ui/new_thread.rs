//! Direct `+` New Thread modal: pick WHERE to open an empty, ready thread — a known workspace
//! (local or paired remote), `"No project"` (standalone chore in `~`, Ask mode, no worktree), or
//! `"Open folder…"` via the native folder picker, or a folder / git clone on a paired machine — plus an optional Worktree toggle and a
//! collapsed `"Other harnesses ▸"` list (WinferCode is shown by default). Two columns: the projects
//! by machine, and how the thread runs in the picked one (stacked in a narrow window). Starting opens the
//! focused thread immediately with its composer (or terminal) focused and sends no initial turn.

use crate::theme::{ICON_SM, ICON_XS, R_MD, SP_3, SP_4, SP_5, SP_6, T_MD, T_SM, T_XS};
use super::connect_folder::FolderFor;
use super::home::FirstMessage;
use super::settings_kit::{seg_item, seg_track, switch};
use super::sidebar::monogram_tile;
use crate::ui::kit::{Look, Size, chip};
use super::where_picker::{OnPick, WhereList, WherePick, first_row, folder_available, group_by_machine, short_folder, this_machine, where_items, where_rows, where_search};
use super::*;
use crate::code::protocol::Mode;
use crate::model::{AppState, NO_PROJECT_LABEL, NO_PROJECT_WORKSPACE_ID, WorktreeInfo};
use crate::ui::code_pickers::mark;
use crate::ui::code_view::tip;
use gpui_kit::component::input::{Input, InputEvent, InputState, MoveDown, MoveUp};
use std::path::Path;
use winfer_backend::worktree::{self, Branch};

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
    /// The new worktree's branch name; empty: winfer names it from the work. An existing branch's
    /// name checks that branch out instead (see `BranchPlan`).
    branch: Entity<InputState>,
    /// The picked project's branches, for the Branch field's suggestions: the folder they're
    /// for, and what was read (`None` while reading; an empty list outside git).
    branches: Option<(String, Option<RepoBranches>)>,
    /// The suggestion the arrow keys are on.
    branch_cursor: Option<usize>,
    /// An existing branch is being checked out before the thread starts.
    starting: bool,
    error: Option<String>,
}

/// Picks the initial target workspace when opening the New Thread modal.
pub fn default_target(state: &AppState, preferred: Option<&str>, remotes: &[RemoteTarget]) -> TargetChoice {
    if let Some(pref) = preferred.filter(|p| !p.is_empty()) {
        if pref == NO_PROJECT_WORKSPACE_ID {
            return TargetChoice::NoProject;
        }
        if state.workspaces.iter().any(|w| w.id == pref && w.is_user_workspace() && folder_available(&w.root_dir)) {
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
    let user = || state.workspaces.iter().filter(|w| w.is_user_workspace() && folder_available(&w.root_dir));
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

/// A branch suggestion's height.
const BRANCH_ROW_H: f32 = 28.0;

/// A local project's branches, for the Branch field's suggestions.
#[derive(Clone, Debug, Default)]
pub(super) struct RepoBranches {
    /// Local branches (newest first), then remote ones with no local twin.
    pub list: Vec<Branch>,
    /// The project's own checkout, and the branch it's on (what a new branch starts from).
    pub main: String,
    pub base: String,
    /// The linked worktrees: a thread for a branch that has one opens there.
    pub worktrees: Vec<WorktreeInfo>,
}

/// Reads a project's branches and worktrees (git: off the UI thread). `None`: not a git repository.
/// A few quick git calls, so a name typed and started at once is already known.
fn read_repo_branches(dir: &Path) -> Option<RepoBranches> {
    let list = worktree::branches(dir).ok()?;
    let git = |at: &Path, args: &[&str]| worktree::git_with_timeout(at, args, std::time::Duration::from_secs(10)).ok();
    // The main checkout is listed first, even from inside a linked worktree.
    let porcelain = git(dir, &["worktree", "list", "--porcelain"]).unwrap_or_default();
    let main = porcelain.lines().next().and_then(|l| l.strip_prefix("worktree ")).unwrap_or_default().to_string();
    let base = git(Path::new(&main), &["symbolic-ref", "--quiet", "--short", "HEAD"]).or_else(|| git(Path::new(&main), &["rev-parse", "--short", "HEAD"])).unwrap_or_default();
    // A branch's worktree, as the sidebar's list has it (its base: the main checkout's branch);
    // not one whose folder is gone.
    let worktrees = list
        .iter()
        .filter_map(|b| Some((b, b.checked_out_at.as_deref()?)))
        .filter(|(_, at)| !same_folder(at, &main) && Path::new(at).is_dir())
        .map(|(b, at)| WorktreeInfo { repo: main.clone(), path: at.to_string(), branch: b.name.clone(), base: base.clone() })
        .collect();
    Some(RepoBranches { list, main, base, worktrees })
}

/// What starting does with the Branch field's text.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum BranchPlan {
    /// A new branch with this name; `None`: winfer names it.
    New(Option<String>),
    /// An existing branch, checked out in a new worktree; a remote one ("origin/x") gets a local
    /// branch that tracks it.
    Existing(Branch),
    /// A branch that already has a worktree: the thread works in it.
    Reuse(WorktreeInfo),
    /// A branch checked out in the project's own folder, which can't get a second checkout.
    InProjectFolder(String),
}

/// What `name` (normalized, see `normalize_branch_name`) means in `repo`: an existing branch by
/// its name ("origin/x" for a remote one, or just "x" when one remote alone has it), else a new one.
pub(super) fn branch_plan(name: Option<&str>, repo: Option<&RepoBranches>) -> BranchPlan {
    let (Some(name), Some(repo)) = (name, repo) else { return BranchPlan::New(name.map(str::to_string)) };
    let found = repo.list.iter().find(|b| b.name == name).or_else(|| {
        let mut remote = repo.list.iter().filter(|b| b.remote && b.name.split_once('/').is_some_and(|(_, short)| short == name));
        match (remote.next(), remote.next()) {
            (Some(b), None) => Some(b),
            _ => None,
        }
    });
    let Some(b) = found else { return BranchPlan::New(Some(name.to_string())) };
    match b.checked_out_at.as_deref() {
        None => BranchPlan::Existing(b.clone()),
        Some(at) if same_folder(at, &repo.main) => BranchPlan::InProjectFolder(b.name.clone()),
        // Checked out in a folder git knows but the list doesn't (being removed): git says why.
        Some(at) => repo.worktrees.iter().find(|w| same_folder(&w.path, at)).cloned().map_or_else(|| BranchPlan::Existing(b.clone()), BranchPlan::Reuse),
    }
}

/// The branches the Branch field suggests for what's typed: every word in the name, any case.
pub(super) fn branch_matches<'a>(list: &'a [Branch], typed: &str) -> Vec<&'a Branch> {
    let typed = typed.to_lowercase();
    let words: Vec<&str> = typed.split_whitespace().collect();
    list.iter().filter(|b| words.iter().all(|w| b.name.to_lowercase().contains(w))).collect()
}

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
    /// The paired machines that are online, as `(peer id, name)`.
    pub(super) fn online_remote_machines(&self) -> Vec<(String, String)> {
        let peers = crate::connect::get().map(|c| c.status().peers).unwrap_or_default();
        peers.into_iter().filter(|p| p.link.via.is_some()).map(|p| (p.peer_id, p.name)).collect()
    }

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
        self.sidebar.new_thread = None;
        let items = self.new_thread_where_items(cx);
        where_list.set_cursor(items.iter().position(|i| i.pick == WherePick::Target(target.clone())).unwrap_or_else(|| first_row(&items)), items.len());
        where_list.scroll.scroll_to_item(where_list.cursor);
        // A search starts on the first project found, not on its machine's heading.
        cx.subscribe_in(&where_list.search, window, |this, _, event: &InputEvent, _, cx| {
            if let InputEvent::Change = event {
                let at = first_row(&this.new_thread_where_items(cx));
                if let Some(nt) = this.sidebar.new_thread.as_mut() {
                    nt.where_list.cursor = at;
                }
                cx.notify();
            }
        })
        .detach();
        // Typing searches the projects at once; the dialog's keys work from there.
        where_list.focus(window, cx);
        let branch = cx.new(|cx| InputState::new(window, cx).placeholder("Branch name (optional)"));
        cx.subscribe_in(&branch, window, |this, _, event: &InputEvent, window, cx| match event {
            InputEvent::Change => {
                if let Some(nt) = this.sidebar.new_thread.as_mut() {
                    nt.error = None;
                    nt.branch_cursor = None;
                }
                cx.notify();
            }
            InputEvent::PressEnter { .. } => this.branch_enter(window, cx),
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
            branches: None,
            branch_cursor: None,
            starting: false,
            error: None,
        });
        self.focused_view = None;
        cx.notify();
    }

    /// The New thread dialog for `workspace_id`, in a worktree on `branch` (an existing one: it's
    /// checked out, or its worktree used; see `BranchPlan`).
    pub(super) fn open_new_thread_on_branch(&mut self, workspace_id: String, branch: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.open_new_thread(Some(workspace_id), window, cx);
        if let Some(nt) = self.sidebar.new_thread.as_mut() {
            nt.use_worktree = Some(true);
        }
        self.fill_branch(branch, window, cx);
    }

    /// The "Where" rows the dialog shows for its current search, by machine.
    fn new_thread_where_items(&self, cx: &App) -> Vec<super::where_picker::WhereItem> {
        let nt = self.sidebar.new_thread.as_ref();
        let query = nt.map(|nt| nt.where_list.query(cx)).unwrap_or_default();
        let machines = self.online_remote_machines();
        let items = where_items(self.state.read(cx), &self.online_remote_targets(), &machines, &query, nt.is_some_and(|nt| nt.where_list.show_unavailable));
        group_by_machine(items, &machines, |r| self.remote_root(r))
    }

    /// A remote project's folder, as its machine writes it.
    fn remote_root(&self, r: &RemoteTarget) -> Option<String> {
        self.connect.mirrors.get(&r.peer)?.workspace_roots.get(&r.workspace_id).cloned()
    }

    /// Picks "Where" row `index`: a target is selected (a double click starts it); "Open folder…"
    /// asks for a folder (a machine's row: a folder or git URL there) and selects its project.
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
            WherePick::OpenRemote(peer) => self.open_remote_folder(&peer, FolderFor::NewThread, window, cx),
            WherePick::ToggleUnavailable => {
                if let Some(nt) = self.sidebar.new_thread.as_mut() {
                    nt.where_list.show_unavailable = !nt.where_list.show_unavailable;
                    nt.where_list.cursor = index;
                }
                cx.notify();
            }
            WherePick::Unavailable(id) => self.execute(Command::WorkspaceRemove(id), window, cx),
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
    /// harnesses open, no worktree, the keyboard in the Branch field (`branch=feature/x`: with
    /// that typed in it).
    #[cfg(debug_assertions)]
    pub(super) fn new_thread_dev_flags(&mut self, flags: &[&str], window: &mut Window, cx: &mut Context<Self>) {
        let Some(nt) = self.sidebar.new_thread.as_mut() else { return };
        nt.show_other_harnesses |= flags.contains(&"others");
        if flags.contains(&"shared") {
            nt.use_worktree = Some(false);
        }
        let typed = flags.iter().find_map(|f| f.strip_prefix("branch=")).map(str::to_string);
        if flags.contains(&"branch") || typed.is_some() {
            let input = nt.branch.clone();
            input.update(cx, |st, cx| {
                st.set_value(typed.unwrap_or_default(), window, cx);
                st.focus(window, cx);
            });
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
        existing_worktree: Option<WorktreeInfo>,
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
            match self.start_direct_remote_task(&remote.peer, &remote.machine, &remote.workspace_id, &provider, "", Some(use_worktree.unwrap_or(true)), None, None, FirstMessage { worktree_branch, ..Default::default() }, cx) {
                Ok(task) => {
                    self.sidebar.new_thread = None;
                    self.show_new_remote_thread(&task.id, cx);
                }
                Err(err) => {
                    if let Some(nt) = self.sidebar.new_thread.as_mut() {
                        nt.error = Some(err);
                        nt.starting = false;
                    } else {
                        self.toast(err, cx);
                    }
                    cx.notify();
                }
            }
            return;
        }

        let mode = (provider == "winfer").then(|| effective_mode(&target_choice, None, self.welcome.default_mode).id().to_string());
        let first = FirstMessage { attachments: Vec::new(), mode, worktree_branch, existing_worktree };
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
                    nt.starting = false;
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
        if nt.starting {
            return;
        }
        let target_choice = nt.target.clone();
        let use_worktree = nt.use_worktree;
        let typed = nt.branch.read(cx).value().to_string();
        let provider = self.new_thread_provider(cx);
        // The name is only asked for, and only used, when the thread gets a worktree of its own.
        if !self.new_thread_worktree(cx) {
            self.launch_new_thread(target_choice, provider, use_worktree, None, None, window, cx);
            return;
        }
        let name = match worktree::normalize_branch_name(&typed) {
            Ok(b) => b,
            Err(e) => return self.new_thread_error(e, cx),
        };
        match branch_plan(name.as_deref(), self.new_thread_repo(cx)) {
            BranchPlan::New(name) => self.launch_new_thread(target_choice, provider, use_worktree, name, None, window, cx),
            BranchPlan::Reuse(info) => self.launch_new_thread(target_choice, provider, use_worktree, None, Some(info), window, cx),
            BranchPlan::InProjectFolder(name) => self.new_thread_error(format!("“{name}” is checked out in the project folder. Turn off Own worktree to work there."), cx),
            BranchPlan::Existing(branch) => {
                // Checked out first (a second or so), then the thread starts in its worktree.
                let Some((dir, _)) = self.sidebar.new_thread.as_ref().and_then(|nt| nt.branches.clone()) else { return };
                if let Some(nt) = self.sidebar.new_thread.as_mut() {
                    nt.starting = true;
                    nt.error = None;
                }
                cx.notify();
                cx.spawn_in(window, async move |this, cx| {
                    let made = tauri::async_runtime::spawn(worktree::worktree_from_branch(backend::app().clone(), dir, branch.name, None, Some(false)))
                        .await
                        .map_err(|e| e.to_string())
                        .and_then(|r| r);
                    let _ = this.update_in(cx, |this, window, cx| match made {
                        // Closed meanwhile: the worktree stays, listed under the project's branches.
                        Ok(_) if this.sidebar.new_thread.is_none() => {}
                        Ok(i) => {
                            let info = WorktreeInfo { repo: i.repo, path: i.path, branch: i.branch, base: i.base };
                            this.launch_new_thread(target_choice, provider, use_worktree, None, Some(info), window, cx);
                        }
                        Err(e) => {
                            if let Some(nt) = this.sidebar.new_thread.as_mut() {
                                nt.starting = false;
                            }
                            this.new_thread_error(e, cx);
                        }
                    });
                })
                .detach();
            }
        }
    }

    fn new_thread_error(&mut self, error: String, cx: &mut Context<Self>) {
        if let Some(nt) = self.sidebar.new_thread.as_mut() {
            nt.error = Some(error);
        }
        cx.notify();
    }

    /// The picked local project's folder, when the thread gets a worktree there.
    fn new_thread_repo_dir(&self, cx: &App) -> Option<String> {
        let TargetChoice::Workspace(id) = &self.sidebar.new_thread.as_ref()?.target else { return None };
        if !self.new_thread_worktree(cx) {
            return None;
        }
        self.state.read(cx).workspaces.iter().find(|w| &w.id == id).map(|w| w.root_dir.clone())
    }

    /// The branches read for the picked project, once read.
    fn new_thread_repo(&self, cx: &App) -> Option<&RepoBranches> {
        let dir = self.new_thread_repo_dir(cx)?;
        match self.sidebar.new_thread.as_ref()?.branches.as_ref()? {
            (read_for, Some(repo)) if *read_for == dir => Some(repo),
            _ => None,
        }
    }

    /// Reads the picked project's branches unless they're read (or being read) already.
    fn load_new_thread_branches(&mut self, cx: &mut Context<Self>) {
        let Some(dir) = self.new_thread_repo_dir(cx) else { return };
        let Some(nt) = self.sidebar.new_thread.as_mut() else { return };
        if nt.branches.as_ref().is_some_and(|(read_for, _)| *read_for == dir) {
            return;
        }
        nt.branches = Some((dir.clone(), None));
        nt.branch_cursor = None;
        cx.spawn(async move |this, cx| {
            let path = dir.clone();
            let repo = tauri::async_runtime::spawn_blocking(move || read_repo_branches(Path::new(&path))).await.ok().flatten();
            let _ = this.update(cx, |this, cx| {
                if let Some(nt) = this.sidebar.new_thread.as_mut()
                    && let Some((read_for, slot)) = nt.branches.as_mut()
                    && *read_for == dir
                {
                    *slot = Some(repo.unwrap_or_default());
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// The suggestions under the Branch field for what's typed in it.
    fn new_thread_branch_matches(&self, cx: &App) -> Vec<Branch> {
        let Some(repo) = self.new_thread_repo(cx) else { return Vec::new() };
        let typed = self.sidebar.new_thread.as_ref().map(|nt| nt.branch.read(cx).value().to_string()).unwrap_or_default();
        branch_matches(&repo.list, &typed).into_iter().cloned().collect()
    }

    /// Enter in the Branch field: takes the suggestion the arrows are on, else starts the thread.
    fn branch_enter(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let at = self.sidebar.new_thread.as_ref().and_then(|nt| nt.branch_cursor);
        match at.and_then(|i| self.new_thread_branch_matches(cx).into_iter().nth(i)) {
            Some(b) => self.fill_branch(&b.name, window, cx),
            None => self.submit_new_thread(window, cx),
        }
    }

    fn step_branch_cursor(&mut self, down: bool, cx: &mut Context<Self>) {
        let len = self.new_thread_branch_matches(cx).len();
        let Some(nt) = self.sidebar.new_thread.as_mut() else { return };
        nt.branch_cursor = match (nt.branch_cursor, down) {
            _ if len == 0 => None,
            (None, true) => Some(0),
            (None, false) => Some(len - 1),
            (Some(i), true) => Some((i + 1).min(len - 1)),
            (Some(0), false) => None,
            (Some(i), false) => Some(i - 1),
        };
        cx.notify();
    }

    /// Puts an existing branch's name in the Branch field (the keyboard stays there).
    fn fill_branch(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(nt) = self.sidebar.new_thread.as_mut() else { return };
        let input = nt.branch.clone();
        input.update(cx, |st, cx| {
            st.set_value(name.to_string(), window, cx);
            st.focus(window, cx);
        });
        if let Some(nt) = self.sidebar.new_thread.as_mut() {
            nt.branch_cursor = None;
            nt.error = None;
        }
        cx.notify();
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
            this.select_new_thread_target(TargetChoice::Workspace(id), window, cx);
        });
    }

    /// Selects a project just added from the dialog, its search cleared and its row in view.
    pub(super) fn select_new_thread_target(&mut self, target: TargetChoice, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(nt) = self.sidebar.new_thread.as_mut() {
            nt.target = target.clone();
            nt.use_worktree = None;
            nt.error = None;
            let search = nt.where_list.search.clone();
            search.update(cx, |st, cx| st.set_value("", window, cx));
            nt.where_list.focus(window, cx);
        }
        let items = self.new_thread_where_items(cx);
        if let Some(nt) = self.sidebar.new_thread.as_mut() {
            nt.where_list.set_cursor(items.iter().position(|i| i.pick == WherePick::Target(target.clone())).unwrap_or(0), items.len());
            nt.where_list.scroll.scroll_to_item(nt.where_list.cursor);
        }
        cx.notify();
    }

    pub(super) fn render_new_thread(&mut self, c: &Colors, window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        // The picked project was removed while the dialog is open: pick another.
        if let Some(TargetChoice::Workspace(id)) = self.sidebar.new_thread.as_ref().map(|nt| &nt.target)
            && !self.state.read(cx).workspaces.iter().any(|w| w.id == *id)
        {
            let target = default_target(self.state.read(cx), None, &self.online_remote_targets());
            if let Some(nt) = self.sidebar.new_thread.as_mut() {
                nt.target = target;
                nt.use_worktree = None;
            }
        }
        self.load_new_thread_branches(cx);
        let (focus, target, show_other_harnesses, use_worktree, branch, branch_cursor, starting, error) = {
            let nt = self.sidebar.new_thread.as_ref()?;
            (nt.focus.clone(), nt.target.clone(), nt.show_other_harnesses, nt.use_worktree, nt.branch.clone(), nt.branch_cursor, nt.starting, nt.error.clone())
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
            let rows = where_rows(c, "nt-where", &where_items, true, &nt.where_list, Some(&target), on_pick, cx);
            div()
                .size_full()
                .min_h_0()
                .flex()
                .flex_col()
                .gap(SP_4)
                .on_action(cx.listener(|this, _: &MoveUp, _, cx| this.step_new_thread_row(false, cx)))
                .on_action(cx.listener(|this, _: &MoveDown, _, cx| this.step_new_thread_row(true, cx)))
                .child(search)
                .child(rows.flex_1().min_h_0())
        };

        // ---- The picked project, over its options ----
        let summary = {
            let (name, folder) = match &target {
                TargetChoice::Workspace(id) => {
                    let root = self.state.read(cx).workspaces.iter().find(|w| w.id == *id).map(|w| w.root_dir.clone()).unwrap_or_default();
                    (target_label(self.state.read(cx), &target), winfer_core::folders::display(&winfer_core::folders::expand(&root)))
                }
                TargetChoice::Remote(r) => (r.workspace_name.clone(), self.remote_root(r).unwrap_or_default()),
                TargetChoice::NoProject => (NO_PROJECT_LABEL.to_string(), "~".to_string()),
            };
            let machine = match &target {
                TargetChoice::Remote(r) => super::machines::machine_line(c, &r.machine, 12.0),
                _ => div().child(this_machine()),
            };
            let tile = match &target {
                TargetChoice::NoProject => div().size(px(32.0)).flex().items_center().justify_center().rounded(R_MD).bg(c.hover).child(Icon::new(IconName::House).size(ICON_SM).text_color(c.muted)).into_any_element(),
                _ => monogram_tile(&name).size(px(32.0)).rounded(R_MD).text_size(T_MD).line_height(px(32.0)).into_any_element(),
            };
            let folder = short_folder("", &folder);
            div().flex().flex_shrink_0().items_center().gap(SP_5).h(px(32.0)).mb(SP_6)
                .child(div().flex_shrink_0().child(tile))
                .child(div().flex_1().min_w_0().flex().flex_col()
                    .child(div().truncate().text_size(T_MD).font_weight(FontWeight::SEMIBOLD).text_color(c.fg).child(name))
                    .child(div().flex().items_center().gap(SP_3).min_w_0().text_size(T_SM).text_color(c.muted)
                        .child(machine.flex_shrink_0())
                        .when(!folder.is_empty(), |d| d.child(div().min_w_0().truncate().text_color(c.subtle).child(folder)))))
        };

        // ---- Options, as settings rows: Harness (local projects), Worktree, Branch (with a worktree) ----
        let opt_row = |icon: IconName, label: &str, desc: String, desc_color: Hsla, control: AnyElement| {
            div().flex().items_center().gap(SP_6).min_h(px(48.0)).py(SP_3).border_t_1().border_color(c.border)
                .child(div().flex_1().min_w_0().flex().items_start().gap(SP_5)
                    .child(div().mt(px(1.0)).flex_shrink_0().text_color(c.subtle).child(Icon::new(icon).size(ICON_SM)))
                    .child(div().min_w_0().flex().flex_col()
                        .child(div().text_size(T_MD).font_weight(FontWeight::MEDIUM).text_color(c.fg).child(label.to_string()))
                        .child(div().text_size(T_SM).text_color(desc_color).truncate().child(desc))))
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
            let row = opt_row(IconName::Bot, "Harness", if is_winfer { "winfer's own agent.".to_string() } else { format!("{selected_provider_name} in a terminal.") }, c.muted, track.into_any_element());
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
            opt_row(IconName::GitBranch, "Own worktree", if effective_worktree { "A branch and folder of its own.".into() } else { "Works in the shared checkout.".into() }, c.muted, toggle.into_any_element())
        });
        // The worktree's branch: only asked for when the thread gets one. A new branch's name, or an
        // existing branch's (suggested under the field while it has the keyboard).
        let branch_row = (has_git_target && effective_worktree).then(|| {
            let focused = branch.read(cx).focus_handle(cx).is_focused(window);
            let typed = branch.read(cx).value().to_string();
            let repo = self.new_thread_repo(cx).cloned();
            let reading = show_local_options && repo.is_none();
            let plan = match worktree::normalize_branch_name(&typed) {
                Ok(name) => Some(branch_plan(name.as_deref(), repo.as_ref())),
                Err(_) => None,
            };
            let base = repo.as_ref().map(|r| r.base.clone()).filter(|b| !b.is_empty());
            let folder = |p: &str| p.rsplit(['/', '\\']).find(|s| !s.is_empty()).unwrap_or(p).to_string();
            let (desc, desc_color, mark) = match &plan {
                None => ("Not a name git takes.".to_string(), c.danger, None),
                Some(BranchPlan::New(None)) if repo.as_ref().is_some_and(|r| !r.list.is_empty()) => ("Empty: winfer names it. Or pick a branch.".to_string(), c.muted, None),
                Some(BranchPlan::New(None)) => ("Empty: winfer names it.".to_string(), c.muted, None),
                Some(BranchPlan::New(Some(_))) => (base.map_or_else(|| "A new branch.".to_string(), |b| format!("A new branch from {b}.")), c.muted, Some((IconName::Plus, c.subtle))),
                Some(BranchPlan::Existing(b)) if b.remote => (format!("Tracks {}.", b.name), c.muted, Some((IconName::Check, c.accent))),
                Some(BranchPlan::Existing(_)) => ("Checks out the existing branch.".to_string(), c.muted, Some((IconName::Check, c.accent))),
                Some(BranchPlan::Reuse(info)) => (format!("Works in its worktree, {}.", folder(&info.path)), c.muted, Some((IconName::Check, c.accent))),
                Some(BranchPlan::InProjectFolder(_)) => ("Checked out in the project folder.".to_string(), c.warning, Some((IconName::CircleAlert, c.warning))),
            };
            // Existing branches, in a popover under the field while it has the keyboard; not when it
            // would only repeat the branch already named, or say nothing matches (the line says so).
            let matches = repo.as_ref().map(|r| branch_matches(&r.list, &typed)).unwrap_or_default();
            let picked = match &plan {
                Some(BranchPlan::Existing(b)) => Some(b.name.clone()),
                Some(BranchPlan::Reuse(info)) => Some(info.branch.clone()),
                Some(BranchPlan::InProjectFolder(n)) => Some(n.clone()),
                _ => None,
            };
            let only_the_pick = matches.len() == 1 && picked.as_deref() == Some(matches[0].name.as_str());
            let worth_showing = if typed.trim().is_empty() { true } else { !matches.is_empty() && !only_the_pick };
            let suggestions = (focused && show_local_options && worth_showing).then(|| {
                let mono = crate::fonts::mono(cx);
                let main = repo.as_ref().map(|r| r.main.clone()).unwrap_or_default();
                let mut list = div().id("nt-branches").flex().flex_col().max_h(px(BRANCH_ROW_H * 5.5 + 6.0)).overflow_y_scroll().p(px(3.0));
                let note = |text: &'static str| div().h(px(BRANCH_ROW_H)).flex().items_center().px(SP_4).text_size(T_SM).text_color(c.subtle).child(text);
                if reading {
                    list = list.child(note("Reading branches…"));
                } else if repo.as_ref().is_some_and(|r| r.list.is_empty()) {
                    list = list.child(note("No branches yet: not a git repository, or nothing committed."));
                }
                for (i, b) in matches.iter().enumerate() {
                    let on = picked.as_deref() == Some(b.name.as_str());
                    let in_main = b.checked_out_at.as_deref().is_some_and(|at| same_folder(at, &main));
                    let detail = match (&b.checked_out_at, b.remote) {
                        _ if in_main => "project folder".to_string(),
                        (Some(at), _) => folder(at),
                        (None, true) => "remote".to_string(),
                        (None, false) => String::new(),
                    };
                    let name = b.name.clone();
                    list = list.child(
                        div()
                            .id(("nt-branch", i))
                            .h(px(BRANCH_ROW_H))
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .gap(SP_4)
                            .px(SP_4)
                            .rounded(px(5.0))
                            .cursor_pointer()
                            .when(branch_cursor == Some(i), |d| d.bg(c.hover))
                            .hover(|d| d.bg(c.hover))
                            .on_mouse_down(MouseButton::Left, cx.listener(move |this, _, window, cx| {
                                cx.stop_propagation();
                                this.fill_branch(&name, window, cx);
                            }))
                            .child(div().flex_shrink_0().text_color(c.subtle).child(Icon::new(if b.remote { IconName::Cloud } else if b.checked_out_at.is_some() { IconName::FolderGit2 } else { IconName::GitBranch }).size(ICON_XS)))
                            .child(div().min_w_0().flex_1().truncate().font_family(mono.clone()).text_size(T_SM).text_color(if in_main { c.subtle } else { c.fg }).child(b.name.clone()))
                            .when(!detail.is_empty(), |d| d.child(div().flex_shrink_0().max_w(px(150.0)).truncate().text_size(T_XS).text_color(if in_main { c.warning } else { c.subtle }).child(detail)))
                            .when_some(b.last_commit_at, |d, at| d.child(div().flex_shrink_0().w(px(28.0)).text_right().text_size(T_XS).text_color(c.subtle).child(super::dialogs::relative_time(at as f64))))
                            .child(div().flex_shrink_0().w(ICON_XS).text_color(c.accent).when(on, |d| d.child(Icon::new(IconName::Check).size(ICON_XS)))),
                    );
                }
                div()
                    .id("nt-branch-pop")
                    .w(px(340.0))
                    .occlude()
                    .rounded(R_MD)
                    .border_1()
                    .border_color(c.edge)
                    .bg(c.raised)
                    .shadow_lg()
                    .overflow_hidden()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(list)
            });
            let field = crate::ui::kit::focused(
                crate::ui::kit::field_box(c, false)
                    .w(px(232.0))
                    .child(div().flex_1().min_w_0().child(Input::new(&branch).appearance(false).text_size(T_MD)))
                    .when_some(mark, |d, (icon, color)| d.child(div().flex_shrink_0().text_color(color).child(Icon::new(icon).size(ICON_XS)))),
                c,
                focused,
            );
            // The popover hangs from the field's bottom right, over the dialog: nothing below moves.
            let control = div().relative().child(field).when_some(suggestions, |d, pop| {
                d.child(div().absolute().bottom_0().right_0().child(deferred(anchored().anchor(Anchor::TopRight).snap_to_window_with_margin(px(8.0)).child(div().pt(SP_3).child(pop))).with_priority(10)))
            });
            opt_row(IconName::Tag, "Branch", desc, desc_color, control.into_any_element())
        });

        let no_project_row = (!has_git_target).then(|| opt_row(IconName::Info, "Ask mode, no worktree", "Works in your home folder and asks before it acts.".into(), c.muted, div().into_any_element()));

        // Side by side, at one height whatever is picked; stacked when the window is narrow.
        let view = window.viewport_size();
        let wide = view.width >= px(900.0);
        let width = (view.width - px(48.0)).min(px(if wide { 1156.0 } else { 578.0 }));
        let height = (view.height - px(170.0)).min(px(if wide { 440.0 } else { 600.0 })).max(px(160.0));
        let options = div().id("nt-options").flex_1().min_w_0().min_h_0().overflow_y_scroll().flex().flex_col().p(px(18.0))
            .child(summary)
            .children(harness_row)
            .children(worktree_row)
            .children(branch_row)
            .children(no_project_row)
            .when_some(error, |d, err| {
                d.child(div().flex().items_center().gap(SP_3).pt(SP_3).text_size(T_SM).text_color(c.danger).child(Icon::new(IconName::CircleAlert).size(ICON_SM)).child(err))
            });
        let body = div().flex().h(height).min_h_0()
            .when(!wide, |d| d.flex_col())
            .child(div().flex_1().min_w_0().min_h_0().p(px(18.0)).border_color(c.border).map(|d| if wide { d.border_r_1() } else { d.border_b_1() }).child(where_block))
            .child(options);

        let footer_hint = match (&selected_ws_info, &selected_remote) {
            (Some((_, name, _)), _) if is_winfer => format!("An empty WinferCode thread in {name}"),
            (Some((_, name, _)), _) => format!("An empty {selected_provider_name} session in {name}"),
            (_, Some(remote)) => format!("An empty thread on {} in {}", remote.machine, remote.workspace_name),
            (None, None) => "Runs in ~ without a worktree, in Ask mode".to_string(),
        };
        let enter_hint = if cfg!(target_os = "macos") { "⌘↵" } else { "Ctrl↵" };

        Some(
            crate::ui::kit::modal_backdrop(c, "new-thread-backdrop")
                .track_focus(&focus)
                .on_key_down(cx.listener(|this, e: &KeyDownEvent, window, cx| {
                    // Enter picks the highlighted row; ⌘Enter (Ctrl+Enter) starts the thread.
                    // In the Branch field Enter starts it and the arrows stay in the field.
                    let k = e.keystroke.key.as_str();
                    let m = e.keystroke.modifiers;
                    let primary = if cfg!(target_os = "macos") { m.platform && !m.control } else { m.control && !m.platform };
                    let in_branch = this.sidebar.new_thread.as_ref().is_some_and(|nt| nt.branch.read(cx).focus_handle(cx).is_focused(window));
                    let on_suggestion = this.sidebar.new_thread.as_ref().is_some_and(|nt| nt.branch_cursor.is_some());
                    if in_branch && k == "enter" && !m.modified() {
                        cx.stop_propagation();
                        this.branch_enter(window, cx);
                    } else if in_branch && matches!(k, "up" | "down") && !m.modified() {
                        // The arrows walk the branch suggestions.
                        cx.stop_propagation();
                        this.step_branch_cursor(k == "down", cx);
                    } else if in_branch && on_suggestion && k == "escape" {
                        cx.stop_propagation();
                        if let Some(nt) = this.sidebar.new_thread.as_mut() {
                            nt.branch_cursor = None;
                        }
                        cx.notify();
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
                    crate::ui::kit::modal_frame(c, "new-thread-card")
                        .w(width)
                        // Header: what this is, and the way out.
                        .child(
                            crate::ui::kit::modal_head(c, Some(IconName::Plus), "New thread")
                                .child(crate::ui::kit::kbd_key(c, "esc"))
                                .child(crate::ui::kit::modal_close(c, "nt-close").on_click(cx.listener(|this, _, _, cx| {
                                    this.close_new_thread(cx);
                                }))),
                        )
                        // Body: where, then the options.
                        .child(crate::ui::kit::modal_inset(c).child(body))
                        // Footer: what starting does, Cancel and Start.
                        .child(
                            crate::ui::kit::modal_foot()
                                .pl(SP_3)
                                .child(div().flex_1().min_w_0().truncate().text_size(T_SM).text_color(c.subtle).child(footer_hint))
                                .child(
                                    crate::ui::kit::btn(c, "nt-cancel", Look::Ghost, Size::Md, true)
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.close_new_thread(cx);
                                        }))
                                        .child("Cancel"),
                                )
                                .child(
                                    crate::ui::kit::btn(c, "nt-submit", Look::Primary, Size::Md, !starting)
                                        .on_click(cx.listener(|this, _, window, cx| this.submit_new_thread(window, cx)))
                                        .child(if starting { "Checking out…" } else { "Start thread" })
                                        .when(!starting, |d| d.child(div().text_size(T_XS).font_weight(FontWeight::NORMAL).opacity(0.6).child(enter_hint))),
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
        for dir in ["/tmp/margo"] {
            std::fs::create_dir_all(winfer_core::folders::expand(dir)).unwrap();
        }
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

    fn branch(name: &str, remote: bool, at: Option<&str>) -> winfer_backend::worktree::Branch {
        winfer_backend::worktree::Branch { name: name.into(), remote, last_commit_at: None, checked_out_at: at.map(String::from), upstream: None }
    }

    fn repo() -> super::RepoBranches {
        let tree = crate::model::WorktreeInfo { repo: "/r".into(), path: "/wt/fix".into(), branch: "fix".into(), base: "main".into() };
        super::RepoBranches {
            list: vec![branch("main", false, Some("/r")), branch("fix", false, Some("/wt/fix")), branch("feature/login", false, None), branch("origin/release", true, None), branch("up/x", true, None), branch("origin/x", true, None)],
            main: "/r".into(),
            base: "main".into(),
            worktrees: vec![tree],
        }
    }

    #[test]
    fn branch_plan_checks_out_existing_branches_and_names_new_ones() {
        use super::{BranchPlan, branch_plan};
        let r = repo();
        assert_eq!(branch_plan(None, Some(&r)), BranchPlan::New(None));
        assert_eq!(branch_plan(Some("feature/new"), Some(&r)), BranchPlan::New(Some("feature/new".into())));
        assert_eq!(branch_plan(Some("feature/login"), Some(&r)), BranchPlan::Existing(branch("feature/login", false, None)));
        // A remote branch by its full name, or by its short one when only one remote has it.
        assert_eq!(branch_plan(Some("origin/release"), Some(&r)), BranchPlan::Existing(branch("origin/release", true, None)));
        assert_eq!(branch_plan(Some("release"), Some(&r)), BranchPlan::Existing(branch("origin/release", true, None)));
        assert_eq!(branch_plan(Some("x"), Some(&r)), BranchPlan::New(Some("x".into())));
        // A branch with a worktree is worked on there; the project folder's can't get a second one.
        assert!(matches!(branch_plan(Some("fix"), Some(&r)), BranchPlan::Reuse(t) if t.path == "/wt/fix"));
        assert_eq!(branch_plan(Some("main"), Some(&r)), BranchPlan::InProjectFolder("main".into()));
        // Branches not read (yet, or on another machine): the name is a new branch's.
        assert_eq!(branch_plan(Some("main"), None), BranchPlan::New(Some("main".into())));
    }

    #[test]
    fn branch_matches_every_word_in_any_case() {
        let r = repo();
        let names = |typed: &str| super::branch_matches(&r.list, typed).into_iter().map(|b| b.name.clone()).collect::<Vec<_>>();
        assert_eq!(names("").len(), r.list.len());
        assert_eq!(names("LOG"), vec!["feature/login"]);
        assert_eq!(names("origin x"), vec!["origin/x"]);
        assert!(names("nothing").is_empty());
    }

    #[test]
    fn reads_a_repos_branches_and_worktrees() {
        let dir = std::env::temp_dir().join(format!("winfer-nt-branches-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let repo = dir.join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        let git = |args: &[&str]| {
            let out = std::process::Command::new("git").arg("-C").arg(&repo).args(["-c", "user.name=t", "-c", "user.email=t@t", "-c", "commit.gpgsign=false"]).args(args).output().unwrap();
            assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
        };
        git(&["init", "-q", "-b", "main"]);
        git(&["commit", "-q", "--allow-empty", "-m", "one"]);
        git(&["branch", "feature/login"]);
        git(&["branch", "fix"]);
        let tree = dir.join("fix");
        git(&["worktree", "add", "-q", tree.to_str().unwrap(), "fix"]);

        let read = super::read_repo_branches(&repo).expect("a git repository");
        assert_eq!(read.base, "main");
        let mut names: Vec<&str> = read.list.iter().map(|b| b.name.as_str()).collect();
        names.sort();
        assert_eq!(names, ["feature/login", "fix", "main"]);
        assert_eq!(super::branch_plan(Some("main"), Some(&read)), super::BranchPlan::InProjectFolder("main".into()));
        assert!(matches!(super::branch_plan(Some("fix"), Some(&read)), super::BranchPlan::Reuse(t) if super::same_folder(&t.path, tree.to_str().unwrap())));
        assert!(matches!(super::branch_plan(Some("feature/login"), Some(&read)), super::BranchPlan::Existing(_)));
        assert!(super::read_repo_branches(&dir).is_none(), "not a git repository");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
