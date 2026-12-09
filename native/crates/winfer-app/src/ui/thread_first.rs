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

/// A chat pane saved bare (not in any thread) by an older version: it becomes a thread on load.
/// Shells and terminal agents stay panes, and so do panes that belong to something else: a race,
/// an agent that started them (a sub-agent), a machine's mirror, a local-only conductor's agent,
/// a remote task's orchestrator.
pub(super) fn is_bare_chat_pane(w: &Workspace, p: &crate::model::Pane, tasks: &[HomeTask], is_chat: &impl Fn(&crate::model::Pane) -> bool) -> bool {
    w.remote.is_none()
        && p.remote.is_none()
        && !p.headless
        && p.provider != "shell"
        && p.race_id.is_none()
        && p.parent_pane.is_none()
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

impl Root {
    /// Whether a new session of `provider` is a chat (a thread) rather than a terminal (a pane).
    pub(super) fn opens_as_thread(&self, provider: &str, cx: &App) -> bool {
        provider == "winfer" && self.code_on(cx)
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

    /// Opens a new session of `provider`:a chat starts as a thread of the user's own, a shell or
    /// terminal agent as a bare pane. Either shows on the Overview, focused, next to `beside`
    /// (default: the focused tile). Returns the new pane's id.
    pub(super) fn open_session(&mut self, provider: &str, opts: AddPane, beside: Option<Beside>, window: &mut Window, cx: &mut Context<Self>) -> Option<String> {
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
        if self.opens_as_thread(provider, cx) {
            let name = self.state.read(cx).provider_name(provider);
            return match self.start_direct_thread_with(provider, opts, cx) {
                Ok((task, pane)) => {
                    let ws = task.workspace_id.clone().unwrap_or_default();
                    self.update_state(cx, |s| s.log_activity(&ws, format!("New thread with {name}"), Some(provider.to_string())));
                    self.show_tile_on_overview(&thread_tile_id(&task.id), beside.as_ref(), cx);
                    self.focus_new_thread_tile(&task.id, &pane, provider, window, cx);
                    Some(pane)
                }
                Err(e) => {
                    self.toast(e, cx);
                    None
                }
            };
        }
        let name = self.state.read(cx).provider_name(provider);
        let pane = self.state.update(cx, |s, cx| {
            let id = s.add_pane(provider, opts);
            let ws = s.pane(&id).map(|p| p.workspace_id.clone()).unwrap_or_default();
            s.log_activity(&ws, format!("Opened {name}"), Some(provider.to_string()));
            cx.notify();
            id
        });
        self.show_tile_on_overview(&pane, beside.as_ref(), cx);
        self.update_state(cx, |s| s.focus_pane(&pane));
        self.focused_view = None;
        Some(pane)
    }

    /// Shows a thread on the Overview, its tile focused (`sub`: one of its agents, drilled into in
    /// the tile). A thread the Overview doesn't show (settled, or a closed task) opens in Home's
    /// chat instead.
    pub(super) fn open_thread_on_overview(&mut self, task_id: &str, sub: Option<&str>, cx: &mut Context<Self>) {
        let tile = thread_tile_id(task_id);
        let threads = self.threads(cx);
        if !super::thread_overview::overview_tile_ids(self.state.read(cx), &self.home.tasks, &threads).contains(&tile) {
            self.home_drill(task_id, Some(sub.map(str::to_string)), cx);
            return;
        }
        self.update_state(cx, |s| {
            if s.group_view().is_some_and(|g| !g.members.contains(&tile)) {
                s.active_group = None;
            }
            if s.view() != View::Overview {
                s.set_view(View::Overview);
            }
            s.overview.zoomed_pane_id = s.overview.zoomed_pane_id.take().filter(|z| *z == tile);
            s.focus_pane(&tile);
        });
        let main = self.task(task_id).cloned().and_then(|t| self.overview_main_pane_id_readonly(&t, cx));
        match sub.filter(|p| main.as_deref() != Some(*p)) {
            Some(p) => self.drill_overview_sub_thread(task_id, p, cx),
            None => self.exit_overview_sub_thread(task_id, cx),
        }
        self.focused_view = None;
        cx.notify();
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

    /// Focuses a new thread's tile on the Overview and its composer (a terminal agent: its terminal).
    pub(super) fn focus_new_thread_tile(&mut self, task_id: &str, pane: &str, provider: &str, window: &mut Window, cx: &mut Context<Self>) {
        let tile = thread_tile_id(task_id);
        self.update_state(cx, |s| s.focus_pane(&tile));
        self.focused_view = None;
        if self.uses_code(provider, pane, cx)
            && let Some(view) = self.code_view(pane, window, cx)
        {
            view.update(cx, |v, cx| v.focus_composer(window, cx));
        }
    }

    /// Turns chat panes saved bare by older versions (or made bare by any path) into threads of
    /// the user's own, once Home's tasks are loaded: each keeps its pane, its place on the
    /// Overview and its group.
    pub(super) fn adopt_bare_chat_panes(&mut self, cx: &mut Context<Self>) {
        if !self.home.loaded {
            return;
        }
        let code_on = self.code_on(cx);
        let chat = |p: &crate::model::Pane| self.code_models.contains_key(&p.id) || (p.provider == "winfer" && self.code_choice.get(&p.id).copied().unwrap_or(code_on));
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

/// Makes each bare chat pane in `s` a thread (see [`is_bare_chat_pane`]): returns the new tasks
/// (numbered after `tasks`) and moves the panes' tiles, groups and focus over to them; the panes
/// run on headless inside their threads unless sub-threads open as panes.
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
    let as_panes = s.open_sub_threads_as_panes();
    for t in &made {
        let pane = &t.panes[0];
        retile_as_thread(s, pane, &thread_tile_id(&t.id));
        if !as_panes {
            s.fold_back(pane);
        }
    }
    made
}

#[cfg(test)]
mod tests {
    use super::{AgentStatus, AppState, Beside, HomeTask, LayoutNode, SplitDir, Stage, Workspace, is_bare_chat_pane, layout, leaves, migrate_bare_chat_panes, place_tile, prune_tiles, retile_as_thread, thread_for_pane, thread_tile_id};
    use crate::model::Pane;

    fn ws(panes: Vec<Pane>) -> Workspace {
        Workspace { id: "ws-a".into(), name: "api".into(), root_dir: "/r".into(), panes, ..Default::default() }
    }

    fn pane(id: &str, provider: &str) -> Pane {
        Pane { id: id.into(), provider: provider.into(), workspace_id: "ws-a".into(), ..Default::default() }
    }

    #[test]
    fn only_free_chat_panes_become_threads() {
        let chat = |p: &Pane| p.provider == "winfer";
        let tasks = vec![HomeTask { id: "t1".into(), panes: vec!["owned".into()], ..Default::default() }];
        let w = ws(vec![]);
        assert!(is_bare_chat_pane(&w, &pane("p", "winfer"), &tasks, &chat));
        assert!(!is_bare_chat_pane(&w, &pane("p", "shell"), &tasks, &chat), "a shell stays a pane");
        assert!(!is_bare_chat_pane(&w, &pane("p", "claude"), &tasks, &chat), "a terminal agent stays a pane");
        assert!(!is_bare_chat_pane(&w, &pane("owned", "winfer"), &tasks, &chat), "already a thread's");
        assert!(!is_bare_chat_pane(&w, &Pane { headless: true, ..pane("p", "winfer") }, &tasks, &chat));
        assert!(!is_bare_chat_pane(&w, &Pane { race_id: Some("r".into()), ..pane("p", "winfer") }, &tasks, &chat));
        assert!(!is_bare_chat_pane(&w, &Pane { parent_pane: Some("x".into()), ..pane("p", "winfer") }, &tasks, &chat));
        let mirror = Workspace { remote: Some(crate::model::RemoteWorkspace { peer: "m".into(), workspace: "w".into() }), ..ws(vec![]) };
        assert!(!is_bare_chat_pane(&mirror, &pane("p", "winfer"), &tasks, &chat), "another machine's tile");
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
        // The pane is kept as it was, now inside its thread.
        let p = s.pane("p-chat").unwrap();
        assert!(p.headless);
        assert_eq!((p.session_id.as_deref(), p.custom_title.as_deref()), (Some("sess-1"), Some("Fix login")));
        assert_eq!(p.worktree.as_ref().map(|w| w.branch.as_str()), Some("fix-login"));
        // Its Overview tile is the thread's now, in the same place and size.
        let LayoutNode::Split { dir, sizes, children } = s.overview.layout.clone().unwrap() else { panic!() };
        assert_eq!((dir, sizes), (SplitDir::Col, vec![0.3, 0.7]));
        assert_eq!(children, [layout::leaf("p-sh"), layout::leaf(&tile)]);
        // Saved and loaded again: nothing to migrate twice, the state reads back the same.
        let mut again = AppState::new();
        again.hydrate(s.snapshot());
        assert!(again.pane("p-chat").is_some_and(|p| p.headless && p.session_id.as_deref() == Some("sess-1")));
        assert!(migrate_bare_chat_panes(&mut again, &tasks, &chat, 2).is_empty());
        assert_eq!(again.overview.layout, s.overview.layout);
    }
}
