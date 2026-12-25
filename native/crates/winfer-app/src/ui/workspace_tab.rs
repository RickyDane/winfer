//! The title bar's project tab, a split button between the Start tab and the Overview: its main
//! part shows the focused project's panes (its threads' agents, tiled), its chevron opens a
//! popover of the open projects to switch to.

use super::commands::Command;
use super::menu::{Badge, MenuItem};
use super::*;
use crate::model::{AppState, View};

/// One workspace in the tab's popover.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct TabEntry {
    pub id: String,
    /// Its name; `machine/name` for a workspace of another machine.
    pub label: String,
}

/// The open workspaces the tab can switch to, in sidebar order. The hidden No project one is not
/// among them; a remote one names its machine so it never reads as a local namesake.
pub(super) fn workspace_tab_entries(s: &AppState) -> Vec<TabEntry> {
    s.workspaces
        .iter()
        .filter(|w| !w.is_no_project())
        .map(|w| {
            let label = match &w.remote {
                Some(r) => {
                    let machine = w.panes.iter().find_map(|p| p.remote.as_ref().map(|p| p.machine.clone())).filter(|m| !m.is_empty()).unwrap_or_else(|| r.peer.clone());
                    format!("{machine}/{}", w.name)
                }
                None => w.name.clone(),
            };
            TabEntry { id: w.id.clone(), label }
        })
        .collect()
}

/// The tab's label: the focused workspace, else a plain "Workspace" (nothing open: just the
/// welcome screen).
pub(super) fn tab_label(s: &AppState) -> String {
    let active = s.active_workspace_id.as_str();
    workspace_tab_entries(s).into_iter().find(|e| e.id == active).map_or_else(|| "Workspace".to_string(), |e| e.label)
}

/// The tab is lit while the project's panes show (the Start tab is the start page's).
pub(super) fn tab_active(view: &View) -> bool {
    lit_tab(view, false) == Some(TitleTab::Project)
}

/// The title bar's tabs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum TitleTab {
    Start,
    Project,
    Overview,
    Archive,
    Branches,
    Transcripts,
}

/// The title bar tab lit for `view`: none for Home's chat and a thread's full page (and for a
/// group's view, which has its own segment); the project and Overview tabs lead back to the tiles.
pub(super) fn lit_tab(view: &View, in_group: bool) -> Option<TitleTab> {
    match view {
        View::Start => Some(TitleTab::Start),
        View::Workspace => Some(TitleTab::Project),
        View::Overview if !in_group => Some(TitleTab::Overview),
        View::Archive => Some(TitleTab::Archive),
        View::Branches => Some(TitleTab::Branches),
        View::Transcripts => Some(TitleTab::Transcripts),
        _ => None,
    }
}

impl Root {
    /// The tab's main part (and its shortcut): the panes of the project in view.
    pub(super) fn workspace_tab(&mut self, cx: &mut Context<Self>) {
        self.open_workspace_panes(cx);
    }

    /// The title bar's Start tab: the start page of the project in view ("What should agents do
    /// in …?"), its composer starting a thread.
    pub(super) fn show_start_page(&mut self, cx: &mut Context<Self>) {
        let ws = self.state.read(cx).active().map(|w| w.id.clone());
        self.show_welcome_after(ws, cx);
    }

    /// The focused workspace's pane view, from wherever (Home, Overview, the start page).
    pub(super) fn open_workspace_panes(&mut self, cx: &mut Context<Self>) {
        self.update_state(cx, |s| {
            s.set_view(View::Workspace);
            // Coming back from the welcome screen nothing is focused: take the first pane.
            if s.focused_pane_id.is_none() {
                let id = s.active_workspace_id.clone();
                if s.workspaces.iter().any(|w| w.id == id) {
                    s.set_active_workspace(&id);
                }
            }
        });
        self.focused_view = None;
        cx.notify();
    }

    /// The popover of open workspaces at `at`: monogram, name, a checkmark on the focused one.
    pub(super) fn open_workspace_tab_menu(&mut self, at: Point<Pixels>, cx: &mut Context<Self>) {
        let (entries, active) = {
            let s = self.state.read(cx);
            (workspace_tab_entries(s), s.active_workspace_id.clone())
        };
        let items: Vec<MenuItem> = if entries.is_empty() {
            vec![MenuItem::run("No workspace open", |_, _, _| {}).disabled(true)]
        } else {
            entries
                .into_iter()
                .map(|e| {
                    let id = e.id.clone();
                    MenuItem::run(e.label.clone(), move |this, window, cx| {
                        // It may have closed while the menu was open.
                        if this.state.read(cx).workspaces.iter().any(|w| w.id == id) {
                            this.execute(Command::WorkspaceSwitch(id.clone()), window, cx);
                        }
                    })
                    .badge(Badge::Monogram(e.label))
                    .checked(e.id == active)
                })
                .collect()
        };
        self.open_menu(at, None, items, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{RemoteWorkspace, Workspace};

    fn state() -> (AppState, String, String) {
        let mut s = AppState::new();
        let a = s.create_workspace("quizzy", "/tmp/quizzy");
        let b = s.create_workspace("margo", "/tmp/margo");
        s.set_active_workspace(&a);
        (s, a, b)
    }

    #[::core::prelude::v1::test]
    fn the_popover_lists_open_workspaces_without_no_project_and_names_remote_machines() {
        let (mut s, a, b) = state();
        s.ensure_no_project_workspace();
        let labels = |s: &AppState| workspace_tab_entries(s).into_iter().map(|e| e.label).collect::<Vec<_>>();
        assert_eq!(labels(&s), ["quizzy", "margo"]);
        let mut remote = Workspace { remote: Some(RemoteWorkspace { peer: "peer-9".into(), workspace: "w1".into() }), ..s.workspaces.iter().find(|w| w.id == a).unwrap().clone() };
        remote.id = "remote-quizzy".into();
        s.workspaces.push(remote);
        assert_eq!(labels(&s), ["quizzy", "margo", "peer-9/quizzy"], "a remote namesake of a local workspace is told apart");
        let ids: Vec<String> = workspace_tab_entries(&s).into_iter().map(|e| e.id).collect();
        assert_eq!(ids[..2], [a, b]);
    }

    #[::core::prelude::v1::test]
    fn the_tab_is_labelled_by_the_focused_workspace_and_a_plain_one_when_none_is_open() {
        let (mut s, _a, b) = state();
        assert_eq!(tab_label(&s), "quizzy");
        s.set_active_workspace(&b);
        assert_eq!(tab_label(&s), "margo", "picking a workspace relabels the tab");
        assert_eq!(tab_label(&AppState::new()), "Workspace");
        let mut none = AppState::new();
        none.ensure_no_project_workspace();
        assert_eq!(tab_label(&none), "Workspace", "the hidden No project workspace is never the label");
        assert!(workspace_tab_entries(&none).is_empty());
    }

    #[::core::prelude::v1::test]
    fn the_tab_is_lit_while_the_projects_panes_show() {
        assert!(tab_active(&View::Workspace));
        for v in [View::Start, View::Home, View::Overview, View::Archive, View::Page("p".into())] {
            assert!(!tab_active(&v));
        }
    }

    #[::core::prelude::v1::test]
    fn the_shortcut_does_what_a_click_on_the_tab_does() {
        let keys = super::super::commands::keys_for(&Command::WorkspaceTab, &AppState::new()).expect("the tab has a shortcut");
        assert!(keys.ends_with('P'), "{keys}");
        // No other command shares it.
        let same = super::super::commands::BINDINGS.iter().filter(|b| b.title == "Panes of this project").count();
        assert_eq!(same, 1);
    }
}
