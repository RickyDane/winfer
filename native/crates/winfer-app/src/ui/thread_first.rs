//! Thread-first: every new chat session (⌘T, a split, the New pane dialog, voice, plugins, the
//! welcome screen) starts as a thread of the user's own and shows as one thread tile on the
//! Overview. Bare panes are the exception: shells and agent CLIs running in a terminal. Chat panes
//! saved bare by older versions become threads when they load (`adopt_bare_chat_panes`).

use super::commands::force_split_dir;
use super::home::{HomeTask, Stage, TaskMode};
use super::thread_overview::{is_thread_tile, thread_tile_id};
use super::*;
use crate::model::{AddPane, AgentStatus, AppState, View, Workspace};

/// Where a new session's tile goes on the Overview: next to `tile`, split in `dir`.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Beside {
    pub tile: String,
    pub dir: SplitDir,
}

/// An agent pane saved bare (not in any thread) by an older version, or made bare by any path:
/// it becomes a thread on load (a race's racers too, each its own). Shells stay panes, and so do
/// panes that belong to something else: a sub-agent whose parent is in a thread (it joins that
/// thread, see [`sub_agents_to_adopt`]), a machine's mirror, what the local-only conductor wrote
/// to (kept from Home's cloud orchestrator, which reads the thread list), a remote task's
/// orchestrator.
pub(super) fn is_bare_chat_pane(w: &Workspace, p: &crate::model::Pane, tasks: &[HomeTask], is_chat: &impl Fn(&crate::model::Pane) -> bool) -> bool {
    w.remote.is_none()
        && p.remote.is_none()
        && !p.headless
        && p.provider != "shell"
        && p.parent_pane.as_deref().is_none_or(|parent| super::home_nav::owning_task(tasks, parent, None).is_none())
        && !p.local_only
        // A remote task's orchestrator shown here, titled "Task N · …".
        && !p.custom_title.as_deref().is_some_and(crate::model::is_task_title)
        && !p.orchestrator_title.as_deref().is_some_and(crate::model::is_task_title)
        && is_chat(p)
        && super::home_nav::owning_task(tasks, &p.id, None).is_none()
}

/// The thread a bare chat pane becomes: the user's own (Home's conductor doesn't follow it), in
/// its workspace, on its agent and model, its stage from what the pane does now. Lossless: the
/// pane itself (session, worktree, title, model) stays as it is.
pub(super) fn thread_for_pane(w: &Workspace, p: &crate::model::Pane, number: u32, now: u64) -> HomeTask {
    let stage = match p.status {
        AgentStatus::NeedsInput => Stage::NeedsYou,
        AgentStatus::Error => Stage::Failed,
        AgentStatus::Done => Stage::Ready,
        AgentStatus::Working | AgentStatus::Idle => Stage::Running,
    };
    HomeTask {
        id: super::home::new_task_id(number),
        number,
        goal: p.task_goal.clone().unwrap_or_default(),
        workspace: w.name.clone(),
        workspace_id: Some(w.id.clone()),
        mode: TaskMode::Light,
        stage,
        panes: vec![p.id.clone()],
        worktrees: p.worktree.iter().map(|t| t.path.clone()).collect(),
        agent: Some(p.provider.clone()),
        model: p.model.clone(),
        effort: p.effort.clone(),
        created: now,
        updated: now,
        managed_by_home: Some(false),
        // Named like the pane was, so the sidebar row reads the same.
        custom_name: p.custom_title.is_some(),
        name: p.custom_title.clone().unwrap_or_default(),
        ..Default::default()
    }
}

/// Moves what the state keeps under a pane's tile id over to its thread's tile: its place in the
/// Overview's layout (kept where the user put it), its group and its focus.
pub(super) fn retile_as_thread(s: &mut AppState, pane: &str, tile: &str) {
    s.overview.layout = s.overview.layout.as_ref().map(|l| rename_leaf(l, pane, tile));
    if s.overview.zoomed_pane_id.as_deref() == Some(pane) {
        s.overview.zoomed_pane_id = Some(tile.to_string());
    }
    for g in &mut s.thread_groups.groups {
        for m in &mut g.members {
            if m == pane {
                *m = tile.to_string();
            }
        }
    }
    if s.focused_pane_id.as_deref() == Some(pane) {
        s.focused_pane_id = Some(tile.to_string());
    }
}

fn rename_leaf(node: &LayoutNode, from: &str, to: &str) -> LayoutNode {
    match node {
        LayoutNode::Leaf { pane_id } if pane_id == from => layout::leaf(to),
        LayoutNode::Leaf { .. } => node.clone(),
        LayoutNode::Split { dir, sizes, children } => LayoutNode::Split { dir: *dir, sizes: sizes.clone(), children: children.iter().map(|c| rename_leaf(c, from, to)).collect() },
    }
}

/// Puts `tile` next to `beside` in a layout (a new split in `dir` around the target); without a
/// usable target the layout is left to the Overview's own sync.
pub(super) fn place_tile(tree: Option<&LayoutNode>, tile: &str, beside: Option<&Beside>) -> Option<LayoutNode> {
    let tree = tree?;
    let b = beside.filter(|b| leaves(tree).contains(&b.tile))?;
    if leaves(tree).iter().any(|l| l == tile) {
        return Some(tree.clone());
    }
    let next = layout::insert_dwindle(Some(tree), tile, Some(&b.tile));
    Some(force_split_dir(&next, tile, b.dir))
}

/// The Overview's tiles under the sidebar's project filter (`None`: every tile shows).
pub(super) fn filtered_tiles(threads: &super::threads::ThreadList, filter: Option<&str>) -> Option<std::collections::HashSet<String>> {
    use super::threads::ThreadId;
    let key = filter.filter(|k| !k.is_empty())?;
    Some(
        threads
            .filter("", Some(key))
            .into_iter()
            .map(|t| match &t.id {
                ThreadId::Task(id) => thread_tile_id(id),
                ThreadId::Pane(p) => p.clone(),
            })
            .collect(),
    )
}

/// `tree` showing only the tiles in `keep` (display only: the saved layout keeps them all).
pub(super) fn prune_tiles(tree: &LayoutNode, keep: &std::collections::HashSet<String>) -> Option<LayoutNode> {
    leaves(tree).iter().filter(|l| !keep.contains(*l)).fold(Some(tree.clone()), |t, id| layout::remove_leaf(t.as_ref(), id))
}

/// What [`Root::start_thread`] starts: an agent session that is a thread from its first moment.
#[derive(Clone)]
pub(super) struct NewThread {
    /// The agent (`winfer`, `claude`, …; a provider id).
    pub provider: String,
    /// The pane's options: project (`workspace_id`, default the active one), first prompt,
    /// worktree, model, effort, a pane to split (`split_from`), a title.
    pub opts: AddPane,
}

impl NewThread {
    /// A thread of the user's own (Home's conductor doesn't follow it).
    pub(super) fn user(provider: &str, opts: AddPane) -> Self {
        Self { provider: provider.to_string(), opts }
    }
}

/// Shows a thread's full page: Home's chat with `task_id` drilled into (`View::Home` with
/// `home.thread`), the single thread view (thread header, transcript, composer) with no pane
/// header and no other tiles around it. No title bar tab is lit for it. Returns the view it was
/// opened from, if not Home (⌘[ goes back there).
pub(super) fn show_thread_page(s: &mut AppState, page: &mut Option<String>, task_id: &str) -> Option<View> {
    *page = Some(task_id.to_string());
    let from = s.view();
    (from != View::Home).then(|| {
        s.set_view(View::Home);
        from
    })
}

/// Where the user is: the view, the thread page shown, the focused tile, the active project.
/// Starting threads in the background must leave all of it as it was.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Place {
    view: View,
    thread: Option<String>,
    focused: Option<String>,
    workspace: String,
}

impl Place {
    pub(super) fn of(s: &AppState, thread: Option<&str>) -> Self {
        Self { view: s.view(), thread: thread.map(str::to_string), focused: s.focused_pane_id.clone(), workspace: s.active_workspace_id.clone() }
    }

    /// Puts the user back here; whether anything had moved.
    pub(super) fn restore(&self, s: &mut AppState, thread: &mut Option<String>) -> bool {
        if Self::of(s, thread.as_deref()) == *self {
            return false;
        }
        if s.active_workspace_id != self.workspace && s.workspaces.iter().any(|w| w.id == self.workspace) {
            s.active_workspace_id = self.workspace.clone();
        }
        if s.view() != self.view {
            s.set_view(self.view.clone());
        }
        s.focused_pane_id = self.focused.clone();
        *thread = self.thread.clone();
        true
    }
}

impl Root {
    /// THE entry point for starting a thread on this machine: every path that starts an agent
    /// session goes through here (⌘T, splits, the palette and the New pane dialog via
    /// [`Self::open_session`]; races, recipes, worktrees, the phone, account handoffs and the winfer
    /// MCP tools `spawn_agent`/`spawn_panes` via [`Self::start_session`]; the start page and the New
    /// thread dialog via `start_direct_light_task`, Home's tasks via `spawn_for_task`, which build
    /// the same thread). Orchestrators that split work into parallel threads call it once per
    /// thread. It makes the agent's
    /// pane (never headless: a thread's own agent is a pane among its project's) and the thread
    /// (a Home task) that lists it, saved and in the sidebar. It doesn't change the view; callers
    /// show it with [`Self::show_new_session`]. Returns the thread and its pane.
    pub(super) fn start_thread(&mut self, new: NewThread, cx: &mut Context<Self>) -> Result<(HomeTask, String), String> {
        self.start_direct_thread_with(&new.provider, new.opts, cx)
    }

    /// Whether a new session of `provider` is a thread: every agent is (WinferCode chats and agent
    /// CLIs in a terminal alike); a shell is a plain pane (its sidebar row reads "Shell", it tiles
    /// among the project's panes and has its own Overview tile).
    pub(super) fn opens_as_thread(&self, provider: &str, _cx: &App) -> bool {
        provider != "shell"
    }

    /// Starts `provider` without changing the view (races, recipes, worktrees, the phone, an
    /// agent's `spawn_agent`): an agent as a new thread of the user's own through
    /// [`Self::start_thread`], a shell as a plain pane. Returns the thread (none for a shell) and
    /// the pane; a pane that isn't drawn starts anyway.
    pub(super) fn start_session(&mut self, provider: &str, opts: AddPane, cx: &mut Context<Self>) -> Result<(Option<HomeTask>, String), String> {
        if self.opens_as_thread(provider, cx) {
            let (task, pane) = self.keeping_focus(cx, |this, cx| this.start_thread(NewThread::user(provider, opts), cx))?;
            return Ok((Some(task), pane));
        }
        let pane = self.state.update(cx, |s, cx| {
            let id = s.add_pane(provider, opts);
            cx.notify();
            id
        });
        let s = self.state.read(cx);
        let shown = s.view() == View::Workspace && s.pane(&pane).is_some_and(|p| p.workspace_id == s.active_workspace_id);
        if !shown {
            self.start_detached(&pane, cx);
        }
        Ok((None, pane))
    }

    /// The Overview tile the focused pane or thread shows in (a thread's agent: its thread tile).
    pub(super) fn focused_tile(&self, cx: &App) -> Option<String> {
        let s = self.state.read(cx);
        let id = s.focused_pane_id.clone()?;
        if is_thread_tile(&id) {
            return Some(id);
        }
        let remote = s.pane(&id).and_then(|p| p.remote.as_ref()).map(|r| (r.peer.clone(), r.pane.clone()));
        match super::home_nav::owning_task(&self.home.tasks, &id, remote.as_ref().map(|(a, b)| (a.as_str(), b.as_str()))) {
            Some(task) if s.pane(&id).is_some_and(|p| p.headless || !s.popped_out_panes.contains(&p.id)) => Some(thread_tile_id(task)),
            _ => Some(id),
        }
    }

    /// The project of the focused tile (a thread's or a pane's), for a session split from it.
    pub(super) fn focused_tile_workspace(&self, cx: &App) -> Option<String> {
        let tile = self.focused_tile(cx)?;
        let s = self.state.read(cx);
        let ws = match super::thread_overview::parse_thread_tile_id(&tile) {
            Some(task) => self.task(task).and_then(|t| t.workspace_id.clone()),
            None => s.pane(&tile).map(|p| p.workspace_id.clone()),
        };
        ws.filter(|id| s.workspaces.iter().any(|w| w.id == *id))
    }

    /// Opens a new session of `provider`: a chat starts as a thread of the user's own, a shell or
    /// terminal agent as a bare pane. On the Overview it shows there, focused, next to `beside`
    /// (default: the focused tile); anywhere else it is a pane among its project's, splitting the
    /// focused pane (`beside`'s direction) while those show. Returns the new pane's id.
    pub(super) fn open_session(&mut self, provider: &str, mut opts: AddPane, beside: Option<Beside>, window: &mut Window, cx: &mut Context<Self>) -> Option<String> {
        let on_overview = self.state.read(cx).view() == View::Overview;
        let dir = beside.as_ref().map_or(SplitDir::Row, |b| b.dir);
        let beside = beside.or_else(|| self.focused_tile(cx).map(|tile| Beside { tile, dir: SplitDir::Row }));
        // A workspace mirrored from another machine: the session starts there (a thread, or a
        // terminal tile once that machine reports it).
        let remote = {
            let s = self.state.read(cx);
            let ws = opts.workspace_id.clone().unwrap_or_else(|| s.active_workspace_id.clone());
            s.workspaces.iter().find(|w| w.id == ws).and_then(|w| w.remote.clone())
        };
        if let Some(r) = remote {
            self.remote_new_pane(&r.peer, Some(r.workspace), Some(provider.to_string()), cx);
            return None;
        }
        if !on_overview && opts.split_from.is_none() {
            opts.split_from = self.split_target(opts.workspace_id.as_deref(), cx);
        }
        let split = opts.split_from.clone();
        let name = self.state.read(cx).provider_name(provider);
        let (task, pane) = if self.opens_as_thread(provider, cx) {
            match self.start_thread(NewThread::user(provider, opts), cx) {
                Ok((task, pane)) => {
                    let ws = task.workspace_id.clone().unwrap_or_default();
                    self.update_state(cx, |s| s.log_activity(&ws, format!("New thread with {name}"), Some(provider.to_string())));
                    (Some(task.id), pane)
                }
                Err(e) => {
                    self.toast(e, cx);
                    return None;
                }
            }
        } else {
            let pane = self.state.update(cx, |s, cx| {
                let id = s.add_pane(provider, opts);
                let ws = s.pane(&id).map(|p| p.workspace_id.clone()).unwrap_or_default();
                s.log_activity(&ws, format!("Opened {name}"), Some(provider.to_string()));
                cx.notify();
                id
            });
            (None, pane)
        };
        if split.is_some() {
            self.update_state(cx, |s| {
                if let Some(w) = s.workspaces.iter_mut().find(|w| w.panes.iter().any(|p| p.id == pane)) {
                    w.layout = w.layout.as_ref().map(|l| force_split_dir(l, &pane, dir));
                }
            });
        }
        let beside = beside.filter(|_| on_overview);
        self.show_new_session(task.as_deref(), &pane, provider, beside.as_ref(), window, cx);
        Some(pane)
    }

    /// The pane a new session splits in the project's panes: the focused one, while they show and
    /// the session starts in that project.
    fn split_target(&self, ws: Option<&str>, cx: &App) -> Option<String> {
        let s = self.state.read(cx);
        if s.view() != View::Workspace {
            return None;
        }
        let ws = ws.unwrap_or(&s.active_workspace_id);
        let id = s.focused_pane_id.clone()?;
        s.pane(&id).filter(|p| p.workspace_id == ws && !p.headless && !p.archived).map(|p| p.id.clone())
    }

    /// Shows a just started session (`task`: its thread) focused, with its composer (WinferCode)
    /// or terminal: on the Overview while that shows (or for No project), else among its
    /// project's panes.
    pub(super) fn show_new_session(&mut self, task: Option<&str>, pane: &str, provider: &str, beside: Option<&Beside>, window: &mut Window, cx: &mut Context<Self>) {
        let tile = task.map_or_else(|| pane.to_string(), thread_tile_id);
        if self.state.read(cx).view() == View::Overview || !self.shows_in_project(pane, cx) {
            self.show_tile_on_overview(&tile, beside, cx);
            self.update_state(cx, |s| s.focus_pane(&tile));
        } else {
            self.show_pane_in_project(pane, cx);
        }
        self.focused_view = None;
        if self.uses_code(provider, pane, cx)
            && let Some(view) = self.code_view(pane, window, cx)
        {
            view.update(cx, |v, cx| v.focus_composer(window, cx));
        }
    }

    /// Whether `pane` can show among its project's panes: a local one in a real project (No
    /// project has no pane view; a remote thread's agent runs on its machine).
    fn shows_in_project(&self, pane: &str, cx: &App) -> bool {
        let s = self.state.read(cx);
        s.pane(pane).is_some_and(|p| p.remote.is_none() && !p.archived && p.workspace_id != crate::model::NO_PROJECT_WORKSPACE_ID && s.workspaces.iter().any(|w| w.id == p.workspace_id && w.remote.is_none()))
    }

    /// The project's panes with `pane` among them, focused (a thread's headless agent is tiled
    /// first, staying part of its thread).
    pub(super) fn show_pane_in_project(&mut self, pane: &str, cx: &mut Context<Self>) {
        let pane = pane.to_string();
        self.update_state(cx, |s| {
            let Some(ws) = s.pane(&pane).map(|p| p.workspace_id.clone()) else { return };
            if s.active_workspace_id != ws {
                s.set_active_workspace(&ws);
            }
            s.active_group = None;
            s.set_view(View::Workspace);
            s.tile_thread_pane(&pane);
            if let Some(w) = s.active_mut()
                && w.zoomed_pane_id.as_deref().is_some_and(|z| z != pane)
            {
                w.zoomed_pane_id = None;
            }
            s.focus_pane(&pane);
        });
        self.focused_view = None;
        cx.notify();
    }

    /// Opens a thread full page (a sidebar row, a thread link, the start page): its single
    /// thread view, from any tab (see [`show_thread_page`]); `sub`: one of its agents, drilled
    /// into there. The project and Overview tabs lead back to the tiles.
    pub(super) fn open_thread(&mut self, task_id: &str, sub: Option<&str>, cx: &mut Context<Self>) {
        let main = self.task(task_id).and_then(|t| self.overview_main_pane_id_readonly(t, cx));
        let pick = sub.filter(|p| main.as_deref() != Some(*p)).map(str::to_string);
        // Its composer (or terminal) takes the keys once the page is drawn.
        self.thread_ui.pending_code_focus = Some(task_id.to_string());
        self.thread_ui.pending_terminal_focus = pick.clone().or(main);
        self.home_drill(task_id, Some(pick), cx);
    }

    /// An archived pane, full page: its thread's page, or by itself in the Archived view.
    pub(super) fn open_archived(&mut self, pane: &crate::model::Pane, cx: &mut Context<Self>) {
        let remote = pane.remote.as_ref().map(|r| (r.peer.as_str(), r.pane.as_str()));
        let task = super::home_nav::owning_task(&self.home.tasks, &pane.id, remote).and_then(|id| self.task(id));
        if let Some(task) = task {
            // A fork's Main is its orchestrator: each of its agents is a sub-thread.
            let own = task.mode != TaskMode::Fork && task.panes.first() == Some(&pane.id);
            let (id, sub) = (task.id.clone(), (!own).then(|| pane.id.clone()));
            self.open_thread(&id, sub.as_deref(), cx);
        } else {
            self.thread_ui.archive_open = Some(pane.id.clone());
            let id = pane.id.clone();
            self.update_state(cx, |s| {
                s.set_view(View::Archive);
                s.focus_pane(&id);
            });
        }
        self.focused_view = None;
    }

    /// Takes an archived thread's agents out of the archive, back into its project and the
    /// Overview. The user stays where they are.
    pub(super) fn restore_thread(&mut self, task_id: &str, cx: &mut Context<Self>) {
        let Some(task) = self.task(task_id) else { return };
        let panes: Vec<crate::model::Pane> = super::thread_overview::archived_thread_panes(self.state.read(cx), task).into_iter().cloned().collect();
        self.restore_panes(panes, cx);
    }

    /// Unarchives `panes` without going to them.
    pub(super) fn restore_panes(&mut self, panes: Vec<crate::model::Pane>, cx: &mut Context<Self>) {
        for pane in panes {
            if let Some(remote) = pane.remote {
                self.remote_archive(&remote.peer, &remote.pane, true, cx);
                continue;
            }
            self.update_state(cx, |s| {
                let name = s.provider_name(&pane.provider);
                s.unarchive_pane(&pane.id);
                s.log_activity(&pane.workspace_id, format!("Restored {name} from the archive"), Some(pane.provider.clone()));
            });
        }
    }

    /// Starts threads in the background (an agent splitting work off, auto orchestration, races):
    /// the user stays where they are, the new threads only appear in the sidebar and the tiles.
    pub(super) fn keeping_focus<T>(&mut self, cx: &mut Context<Self>, f: impl FnOnce(&mut Self, &mut Context<Self>) -> T) -> T {
        let before = Place::of(self.state.read(cx), self.home.thread.as_deref());
        let out = f(self, cx);
        let mut thread = self.home.thread.clone();
        let mut changed = false;
        self.state.update(cx, |s, _| changed = before.restore(s, &mut thread));
        if changed {
            self.home.thread = thread;
            cx.notify();
        }
        out
    }

    /// Shows the Overview with `tile` in it, next to `beside`. In a group's view the tile joins the
    /// group when it has room, else the Overview of every thread shows it.
    pub(super) fn show_tile_on_overview(&mut self, tile: &str, beside: Option<&Beside>, cx: &mut Context<Self>) {
        let tile = tile.to_string();
        let beside = beside.cloned();
        let narrow = self.narrow_tiles();
        self.update_state(cx, |s| {
            let group = s.group_view().map(|g| g.id.clone());
            if s.view() != View::Overview {
                s.set_view(View::Overview);
            }
            match (group, &beside) {
                (Some(g), Some(b)) if s.thread_groups.get(&g).is_some_and(|g| g.members.contains(&b.tile)) && s.thread_groups.check(&tile, &b.tile).is_ok() => {
                    let _ = s.thread_groups.join_beside(&tile, &b.tile, b.dir, narrow);
                }
                (Some(_), _) => s.active_group = None,
                _ => {}
            }
            if let Some(next) = place_tile(s.overview.layout.as_ref(), &tile, beside.as_ref()) {
                s.overview.layout = Some(next);
            }
            s.overview.zoomed_pane_id = None;
        });
    }

    /// Tiles the own agents of open threads that older versions (or the "sub-threads as panes"
    /// setting being off) left headless, once per launch after Home's tasks load: a thread is a
    /// pane among its project's. Folding one back later is the user's and stays.
    pub(super) fn tile_own_agents_once(&mut self, cx: &mut Context<Self>) {
        if !self.home.loaded || std::mem::replace(&mut self.thread_ui.own_agents_tiled, true) {
            return;
        }
        let panes = own_agents_to_tile(self.state.read(cx), &self.home.tasks);
        if !panes.is_empty() {
            self.update_state(cx, |s| {
                for p in &panes {
                    s.tile_thread_pane(p);
                }
            });
        }
    }

    /// Turns chat panes saved bare by older versions (or made bare by any path) into threads of
    /// the user's own, once Home's tasks are loaded: each keeps its pane, its place on the
    /// Overview and its group.
    pub(super) fn adopt_bare_chat_panes(&mut self, cx: &mut Context<Self>) {
        if !self.home.loaded {
            return;
        }
        // Every agent is a thread (shells aren't: `is_bare_chat_pane` keeps them out).
        let chat = |p: &crate::model::Pane| p.provider != "shell";
        let s = self.state.read(cx);
        for (task, pane) in sub_agents_to_adopt(s, &self.home.tasks) {
            self.task_gets_pane(&task, &pane, cx);
        }
        let s = self.state.read(cx);
        if !s.workspaces.iter().any(|w| w.panes.iter().any(|p| is_bare_chat_pane(w, p, &self.home.tasks, &chat))) {
            return;
        }
        let mut next = s.clone();
        let tasks = migrate_bare_chat_panes(&mut next, &self.home.tasks, &chat, super::home::now_secs());
        self.update_state(cx, |s| *s = next);
        for t in tasks {
            self.note_direct_pane(&t.panes[0]);
            self.add_task(t, cx);
        }
    }
}

/// The headless own agents (the first live pane) of open light threads in local projects: the
/// panes [`Root::tile_own_agents_once`] tiles. Sub-agents, task orchestrators' agents, remote and
/// No project threads stay as they are.
pub(super) fn own_agents_to_tile(s: &AppState, tasks: &[HomeTask]) -> Vec<String> {
    tasks
        .iter()
        .filter(|t| t.mode == TaskMode::Light && t.stage.open() && t.machine.is_none())
        .filter_map(|t| t.panes.iter().find(|p| s.pane(p).is_some_and(|p| !p.archived)))
        .filter(|id| {
            s.workspaces.iter().any(|w| {
                w.remote.is_none() && !w.is_no_project() && w.panes.iter().any(|p| p.id == **id && p.headless && p.remote.is_none())
            })
        })
        .cloned()
        .collect()
}

/// Sub-agents (panes an agent started, `parent_pane`) not in any thread whose parent is: each
/// joins its parent's thread as a sub-thread (`(task, pane)`).
pub(super) fn sub_agents_to_adopt(s: &AppState, tasks: &[HomeTask]) -> Vec<(String, String)> {
    s.workspaces
        .iter()
        .filter(|w| w.remote.is_none())
        .flat_map(|w| w.panes.iter())
        .filter(|p| p.remote.is_none() && p.provider != "shell" && !p.archived && super::home_nav::owning_task(tasks, &p.id, None).is_none())
        .filter_map(|p| Some((super::home_nav::owning_task(tasks, p.parent_pane.as_deref()?, None)?.to_string(), p.id.clone())))
        .collect()
}

/// Makes each bare chat pane in `s` a thread (see [`is_bare_chat_pane`]): returns the new tasks
/// (numbered after `tasks`) and moves the panes' Overview tiles, groups and focus over to them;
/// each pane keeps its place among its project's panes.
pub(super) fn migrate_bare_chat_panes(s: &mut AppState, tasks: &[HomeTask], is_chat: &impl Fn(&crate::model::Pane) -> bool, now: u64) -> Vec<HomeTask> {
    let mut made: Vec<HomeTask> = Vec::new();
    for w in &s.workspaces {
        for p in &w.panes {
            if is_bare_chat_pane(w, p, tasks, is_chat) {
                let all: Vec<HomeTask> = tasks.iter().chain(made.iter()).cloned().collect();
                made.push(thread_for_pane(w, p, super::home::free_number(&all), now));
            }
        }
    }
    // The panes stay where they are among their project's: a thread's own agent is a pane there.
    for t in &made {
        retile_as_thread(s, &t.panes[0], &thread_tile_id(&t.id));
    }
    made
}

#[cfg(test)]
mod routing_tests {
    use super::super::workspace_tab::{TitleTab, lit_tab};
    use super::{Place, show_thread_page};
    use crate::model::{AddPane, AppState, View};

    fn state() -> (AppState, String) {
        let mut s = AppState::new();
        s.seed_home_workspace();
        let ws = s.workspaces[0].id.clone();
        (s, ws)
    }

    #[test]
    fn a_sidebar_click_opens_the_thread_full_page_from_every_tab() {
        let from = [View::Start, View::Workspace, View::Overview, View::Archive, View::Page("p/x".into())];
        for view in from {
            let (mut s, _) = state();
            s.set_view(view.clone());
            let mut page = None;
            let back = show_thread_page(&mut s, &mut page, "t1");
            assert_eq!((s.view(), page.as_deref()), (View::Home, Some("t1")), "from {view:?}");
            // No title bar tab is lit on a thread's page; ⌘[ goes back where it came from.
            assert_eq!(lit_tab(&s.view(), false), None);
            assert_eq!(back, Some(view));
        }
        // From Home's own chat, and from another thread's page: that thread, back stays Home's.
        let (mut s, _) = state();
        s.set_view(View::Home);
        let mut page = None;
        assert_eq!(show_thread_page(&mut s, &mut page, "t1"), None);
        assert_eq!(show_thread_page(&mut s, &mut page, "t2"), None);
        assert_eq!((s.view(), page.as_deref()), (View::Home, Some("t2")));
    }

    #[test]
    fn the_project_and_overview_tabs_go_back_to_the_tiles() {
        let (mut s, _) = state();
        let mut page = None;
        show_thread_page(&mut s, &mut page, "t1");
        s.set_view(View::Workspace);
        assert_eq!(lit_tab(&s.view(), false), Some(TitleTab::Project));
        show_thread_page(&mut s, &mut page, "t1");
        s.set_view(View::Overview);
        assert_eq!(lit_tab(&s.view(), false), Some(TitleTab::Overview));
        // A group's view lights its own segment, not the Overview tab.
        assert_eq!(lit_tab(&View::Overview, true), None);
        assert_eq!(lit_tab(&View::Start, false), Some(TitleTab::Start));
    }

    #[test]
    fn a_thread_started_on_the_start_page_opens_full_page() {
        let (mut s, ws) = state();
        s.set_view(View::Start);
        // The start page makes the thread's own agent (a pane among its project's) ...
        let own = s.add_pane("winfer", AddPane { workspace_id: Some(ws), ..Default::default() });
        assert_eq!(s.focused_pane_id.as_deref(), Some(own.as_str()));
        // ... and shows the new thread full page.
        let mut page = None;
        assert_eq!(show_thread_page(&mut s, &mut page, "t-new"), Some(View::Start));
        assert_eq!((s.view(), page.as_deref()), (View::Home, Some("t-new")));
    }

    #[test]
    fn a_split_off_thread_leaves_the_user_on_the_parent_thread() {
        let (mut s, ws) = state();
        let parent = s.add_pane("winfer", AddPane { workspace_id: Some(ws.clone()), ..Default::default() });
        let mut page = None;
        show_thread_page(&mut s, &mut page, "t-parent");
        let here = Place::of(&s, page.as_deref());
        // Starting a split-off thread adds its agent among the project's panes, which focuses it
        // (and a start may move the view); the user stays on the parent's page.
        let child = s.add_pane("winfer", AddPane { workspace_id: Some(ws.clone()), ..Default::default() });
        assert_eq!(s.focused_pane_id.as_deref(), Some(child.as_str()));
        s.set_view(View::Workspace);
        let mut thread = Some("t-child".to_string());
        assert!(here.restore(&mut s, &mut thread));
        assert_eq!((s.view(), thread.as_deref(), s.focused_pane_id.as_deref()), (View::Home, Some("t-parent"), Some(parent.as_str())));
        assert_eq!(Place::of(&s, thread.as_deref()), here);
        // The split-off thread is there all the same (sidebar, tiles); nothing moved: no-op.
        assert!(s.pane(&child).is_some());
        assert!(!here.restore(&mut s, &mut thread));

        // In the project tab the focused tile stays focused too.
        s.set_view(View::Workspace);
        s.focus_pane(&parent);
        let here = Place::of(&s, None);
        s.add_pane("winfer", AddPane { workspace_id: Some(ws), ..Default::default() });
        let mut thread = None;
        here.restore(&mut s, &mut thread);
        assert_eq!((s.view(), s.focused_pane_id.as_deref()), (View::Workspace, Some(parent.as_str())));
    }
}

#[cfg(test)]
mod tests {
    use super::{AgentStatus, AppState, Beside, HomeTask, LayoutNode, SplitDir, Stage, TaskMode, Workspace, is_bare_chat_pane, layout, leaves, migrate_bare_chat_panes, place_tile, prune_tiles, retile_as_thread, thread_for_pane, thread_tile_id};
    use crate::model::Pane;

    fn ws(panes: Vec<Pane>) -> Workspace {
        Workspace { id: "ws-a".into(), name: "api".into(), root_dir: "/r".into(), panes, ..Default::default() }
    }

    fn pane(id: &str, provider: &str) -> Pane {
        Pane { id: id.into(), provider: provider.into(), workspace_id: "ws-a".into(), ..Default::default() }
    }

    #[test]
    fn every_free_agent_pane_becomes_a_thread_and_shells_stay_panes() {
        // What adopt_bare_chat_panes passes: every agent.
        let agent = |p: &Pane| p.provider != "shell";
        let tasks = vec![HomeTask { id: "t1".into(), panes: vec!["owned".into()], ..Default::default() }];
        let w = ws(vec![]);
        assert!(is_bare_chat_pane(&w, &pane("p", "winfer"), &tasks, &agent));
        assert!(is_bare_chat_pane(&w, &pane("p", "claude"), &tasks, &agent), "a terminal agent is a thread too");
        assert!(!is_bare_chat_pane(&w, &pane("p", "shell"), &tasks, &agent), "a shell stays a pane");
        assert!(!is_bare_chat_pane(&w, &pane("owned", "winfer"), &tasks, &agent), "already a thread's");
        assert!(!is_bare_chat_pane(&w, &Pane { headless: true, ..pane("p", "winfer") }, &tasks, &agent));
        assert!(is_bare_chat_pane(&w, &Pane { race_id: Some("r".into()), ..pane("p", "winfer") }, &tasks, &agent), "each racer is its own thread");
        // A sub-agent of a thread's agent joins that thread; one whose parent isn't in a thread is its own.
        assert!(!is_bare_chat_pane(&w, &Pane { parent_pane: Some("owned".into()), ..pane("p", "winfer") }, &tasks, &agent));
        assert!(is_bare_chat_pane(&w, &Pane { parent_pane: Some("x".into()), ..pane("p", "winfer") }, &tasks, &agent));
        let mut s = AppState::new();
        s.workspaces.push(ws(vec![pane("owned", "winfer"), Pane { parent_pane: Some("owned".into()), ..pane("sub", "claude") }, Pane { parent_pane: Some("owned".into()), ..pane("sh", "shell") }]));
        assert_eq!(super::sub_agents_to_adopt(&s, &tasks), [("t1".to_string(), "sub".to_string())]);
        let mirror = Workspace { remote: Some(crate::model::RemoteWorkspace { peer: "m".into(), workspace: "w".into() }), ..ws(vec![]) };
        assert!(!is_bare_chat_pane(&mirror, &pane("p", "winfer"), &tasks, &agent), "another machine's tile");
    }

    #[test]
    fn a_migrated_pane_keeps_everything_and_its_place() {
        let p = Pane {
            custom_title: Some("Fix login".into()),
            model: Some("claude/opus".into()),
            effort: Some("high".into()),
            session_id: Some("sess".into()),
            worktree: Some(crate::model::WorktreeInfo { path: "/r/.wt/x".into(), branch: "x".into(), ..Default::default() }),
            status: AgentStatus::NeedsInput,
            ..pane("p1", "winfer")
        };
        let w = ws(vec![p.clone()]);
        let t = thread_for_pane(&w, &p, 7, 100);
        assert_eq!(t.panes, ["p1"]);
        assert_eq!(t.workspace_id.as_deref(), Some("ws-a"));
        assert_eq!((t.model.as_deref(), t.effort.as_deref()), (Some("claude/opus"), Some("high")));
        assert_eq!(t.stage, Stage::NeedsYou);
        assert_eq!(t.managed_by_home, Some(false), "the user's own: Home doesn't follow it");
        assert_eq!(t.worktrees, ["/r/.wt/x"]);
        assert!(t.custom_name && t.name == "Fix login");

        // Its Overview tile, group and focus move over to the thread tile in place.
        let mut s = AppState::new();
        s.overview.layout = Some(layout::split(SplitDir::Row, vec![layout::leaf("sh"), layout::leaf("p1")], Some(vec![0.3, 0.7])));
        s.thread_groups.join("p1", "sh").unwrap();
        s.focused_pane_id = Some("p1".into());
        let tile = thread_tile_id(&t.id);
        retile_as_thread(&mut s, "p1", &tile);
        assert_eq!(s.overview.layout, Some(layout::split(SplitDir::Row, vec![layout::leaf("sh"), layout::leaf(&tile)], Some(vec![0.3, 0.7]))));
        assert!(s.thread_groups.group_of(&tile).is_some() && s.thread_groups.group_of("p1").is_none());
        assert_eq!(s.focused_pane_id.as_deref(), Some(tile.as_str()));

        // Saved and loaded again, the task reads back the same.
        let back: HomeTask = serde_json::from_value(serde_json::to_value(&t).unwrap()).unwrap();
        assert_eq!(back, t);
    }

    #[test]
    fn the_project_filter_narrows_the_overview_without_touching_its_layout() {
        let tree = layout::split(SplitDir::Row, vec![layout::leaf("thread:a"), layout::split(SplitDir::Col, vec![layout::leaf("sh"), layout::leaf("thread:b")], None)], None);
        let keep: std::collections::HashSet<String> = ["thread:b".to_string(), "sh".to_string()].into();
        let shown = prune_tiles(&tree, &keep).unwrap();
        assert_eq!(leaves(&shown), ["sh", "thread:b"]);
        assert_eq!(leaves(&tree).len(), 3, "the saved layout is untouched");
        assert_eq!(prune_tiles(&tree, &Default::default()), None, "nothing in the project: the start page shows");
    }

    #[test]
    fn a_new_tile_goes_beside_the_focused_one() {
        let tree = layout::split(SplitDir::Row, vec![layout::leaf("a"), layout::leaf("b")], None);
        let below = place_tile(Some(&tree), "n", Some(&Beside { tile: "a".into(), dir: SplitDir::Col })).unwrap();
        assert_eq!(leaves(&below), ["a", "n", "b"]);
        let LayoutNode::Split { children, .. } = &below else { panic!() };
        assert!(matches!(&children[0], LayoutNode::Split { dir: SplitDir::Col, .. }));
        // No target in the layout: left to the Overview's sync.
        assert_eq!(place_tile(Some(&tree), "n", Some(&Beside { tile: "zz".into(), dir: SplitDir::Row })), None);
        assert_eq!(place_tile(None, "n", None), None);
    }

    #[test]
    fn open_threads_saved_with_a_headless_own_agent_tile_it_in_their_project() {
        use super::own_agents_to_tile;
        let mut s = AppState::new();
        let headless = |id: &str| Pane { headless: true, ..pane(id, "winfer") };
        s.workspaces.push(ws(vec![headless("own"), headless("sub"), headless("done"), pane("tiled", "winfer")]));
        let task = |id: &str, panes: &[&str], stage: Stage, mode: TaskMode| HomeTask { id: id.into(), panes: panes.iter().map(|p| p.to_string()).collect(), stage, mode, ..Default::default() };
        let tasks = vec![
            // Its own agent first, a sub-agent after it.
            task("t1", &["own", "sub"], Stage::Running, TaskMode::Light),
            // Settled: stays as it is.
            task("t2", &["done"], Stage::Merged, TaskMode::Light),
            // Already a pane.
            task("t3", &["tiled"], Stage::Running, TaskMode::Light),
        ];
        assert_eq!(own_agents_to_tile(&s, &tasks), ["own"]);
        assert!(s.tile_thread_pane("own"));
        let w = &s.workspaces[0];
        assert!(w.layout.as_ref().is_some_and(|l| leaves(l).contains(&"own".to_string())));
        assert!(s.pane("own").is_some_and(|p| !p.headless));
        assert!(s.pane("sub").is_some_and(|p| p.headless), "sub-agents stay sub-threads");
        assert!(s.popped_out_panes.is_empty(), "still its thread's: no extra Overview tile");
        assert!(own_agents_to_tile(&s, &tasks).is_empty());
        // A Fork task's agents are its orchestrator's sub-threads.
        assert!(own_agents_to_tile(&s, &[task("t4", &["sub"], Stage::Running, TaskMode::Fork)]).is_empty());
    }

    #[test]
    fn an_older_save_with_bare_chat_panes_loads_as_threads_without_losing_anything() {
        // A save from before thread-first: a chat pane and a shell tiled in one project, the
        // overview with the chat pane on the right, a resumable session and a worktree.
        let fixture = serde_json::json!({
            "workspaces": [{ "id": "ws-1", "name": "api", "rootDir": "/r/api", "presetIndex": 0, "useWorktrees": true, "zoomedPaneId": null,
                "layout": { "kind": "split", "dir": "row", "sizes": [0.4, 0.6], "children": [{ "kind": "leaf", "paneId": "p-sh" }, { "kind": "leaf", "paneId": "p-chat" }] },
                "panes": [
                    { "id": "p-sh", "provider": "shell", "title": "api", "cwd": "/r/api" },
                    { "id": "p-chat", "provider": "winfer", "title": "api", "cwd": "/r/api/.wt/fix", "sessionId": "sess-1", "customTitle": "Fix login",
                      "worktree": { "repo": "/r/api", "path": "/r/api/.wt/fix", "branch": "fix-login", "base": "main" } },
                    { "id": "p-cli", "provider": "claude", "title": "api", "cwd": "/r/api" }
                ] }],
            "ui": { "view": "workspace", "activeWorkspaceId": "ws-1",
                "overviewLayout": { "kind": "split", "dir": "col", "sizes": [0.3, 0.7], "children": [{ "kind": "leaf", "paneId": "p-sh" }, { "kind": "leaf", "paneId": "p-chat" }] } }
        });
        let mut s = AppState::new();
        s.hydrate(fixture);
        let chat = |p: &Pane| p.provider == "winfer";
        let tasks = migrate_bare_chat_panes(&mut s, &[], &chat, 1);
        assert_eq!(tasks.len(), 1, "only the chat pane: the shell and the terminal agent stay panes");
        let t = &tasks[0];
        let tile = thread_tile_id(&t.id);
        assert_eq!(t.panes, ["p-chat"]);
        assert_eq!(t.worktrees, ["/r/api/.wt/fix"]);
        // The pane is kept as it was, now inside its thread, and stays where it was among the
        // project's panes (a thread's own agent is a pane there).
        let p = s.pane("p-chat").unwrap();
        assert!(!p.headless);
        let w = s.workspaces.iter().find(|w| w.id == "ws-1").unwrap();
        assert_eq!(w.layout, Some(layout::split(SplitDir::Row, vec![layout::leaf("p-sh"), layout::leaf("p-chat")], Some(vec![0.4, 0.6]))));
        assert_eq!((p.session_id.as_deref(), p.custom_title.as_deref()), (Some("sess-1"), Some("Fix login")));
        assert_eq!(p.worktree.as_ref().map(|w| w.branch.as_str()), Some("fix-login"));
        // Its Overview tile is the thread's now, in the same place and size.
        let LayoutNode::Split { dir, sizes, children } = s.overview.layout.clone().unwrap() else { panic!() };
        assert_eq!((dir, sizes), (SplitDir::Col, vec![0.3, 0.7]));
        assert_eq!(children, [layout::leaf("p-sh"), layout::leaf(&tile)]);
        // Saved and loaded again: nothing to migrate twice, the state reads back the same.
        let mut again = AppState::new();
        again.hydrate(s.snapshot());
        assert!(again.pane("p-chat").is_some_and(|p| !p.headless && p.session_id.as_deref() == Some("sess-1")));
        assert!(migrate_bare_chat_panes(&mut again, &tasks, &chat, 2).is_empty());
        assert_eq!(again.overview.layout, s.overview.layout);
    }
}
