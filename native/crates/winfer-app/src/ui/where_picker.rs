//! "Where" a new thread runs, as the New thread dialog and the welcome screen pick it: a search
//! field over this machine's and paired machines' projects (most recently used first), then
//! "No project" and "Open folder…". Typing filters by name and path; arrows move, Enter picks.

use super::new_thread::{RemoteTarget, TargetChoice};
use super::sidebar::monogram_tile;
use super::*;
use crate::model::{AppState, NO_PROJECT_LABEL, remote_where_key};
use crate::theme::{H_INPUT, ICON_SM, R_MD, SP_1, SP_2, SP_3, SP_4, SP_5, T_SM, T_XS};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use std::rc::Rc;

pub(super) const OPEN_FOLDER_LABEL: &str = "Open folder…";
/// The list scrolls past this height (about seven rows), so many projects don't grow the dialog.
const LIST_MAX_H: Pixels = px(272.0);
/// A row: name over its path or machine.
const ROW_H: Pixels = px(38.0);
/// The leading monogram / icon slot.
const MARK: Pixels = px(22.0);

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum WherePick {
    Target(TargetChoice),
    OpenFolder,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct WhereItem {
    pub pick: WherePick,
    pub name: String,
    /// The folder (`~/…`), or the paired machine's name.
    pub detail: String,
}

/// The rows for `query`: projects most recently used first (the rest in sidebar order), then
/// "No project" and "Open folder…" (while searching, only if they match or nothing else does).
pub(super) fn where_items(state: &AppState, remotes: &[RemoteTarget], query: &str) -> Vec<WhereItem> {
    let recent = state.recent_where();
    let rank = |key: &str| recent.iter().position(|k| k == key).unwrap_or(usize::MAX);
    let mut projects: Vec<(usize, WhereItem)> = state
        .workspaces
        .iter()
        .filter(|w| w.is_user_workspace())
        .map(|w| {
            let detail = winfer_core::folders::display(&winfer_core::folders::expand(&w.root_dir));
            (rank(&w.id), WhereItem { pick: WherePick::Target(TargetChoice::Workspace(w.id.clone())), name: w.name.clone(), detail })
        })
        .collect();
    projects.extend(remotes.iter().map(|r| {
        let item = WhereItem { pick: WherePick::Target(TargetChoice::Remote(r.clone())), name: r.workspace_name.clone(), detail: r.machine.clone() };
        (rank(&remote_where_key(&r.peer, &r.workspace_id)), item)
    }));
    projects.sort_by_key(|(rank, _)| *rank);
    let q = query.trim().to_lowercase();
    let matches = |i: &WhereItem| q.is_empty() || i.name.to_lowercase().contains(&q) || i.detail.to_lowercase().contains(&q);
    let mut out: Vec<WhereItem> = projects.into_iter().map(|(_, i)| i).filter(|i| matches(i)).collect();
    let none = out.is_empty();
    let fixed = [
        WhereItem { pick: WherePick::Target(TargetChoice::NoProject), name: NO_PROJECT_LABEL.into(), detail: "~ · no worktree, Ask mode".into() },
        WhereItem { pick: WherePick::OpenFolder, name: OPEN_FOLDER_LABEL.into(), detail: "Any folder on disk".into() },
    ];
    // Their hints aren't searched: "mode" or "folder" would match nearly anything.
    out.extend(fixed.into_iter().filter(|i| none || i.name.to_lowercase().contains(&q)));
    out
}

/// The search field, the keyboard cursor and the list's scroll.
pub(super) struct WhereList {
    pub search: Entity<InputState>,
    pub cursor: usize,
    pub scroll: ScrollHandle,
}

impl WhereList {
    /// A list with its search field; `of` finds it again in `Root` when the search changes.
    pub fn new(window: &mut Window, cx: &mut Context<Root>, of: fn(&mut Root) -> Option<&mut WhereList>) -> Self {
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Search projects"));
        cx.subscribe_in(&search, window, move |this, _, event: &InputEvent, _, cx| {
            if let InputEvent::Change = event
                && let Some(list) = of(this)
            {
                list.cursor = 0;
                list.scroll.set_offset(point(px(0.0), px(0.0)));
                cx.notify();
            }
        })
        .detach();
        Self { search, cursor: 0, scroll: ScrollHandle::new() }
    }

    pub fn query(&self, cx: &App) -> String {
        self.search.read(cx).value().to_string()
    }

    /// Puts the cursor on `at` (clamped to `len` rows). Not scrolled: before the list's first
    /// layout there's nothing to scroll by (the picked row is the most recent, near the top).
    pub fn set_cursor(&mut self, at: usize, len: usize) {
        self.cursor = at.min(len.saturating_sub(1));
    }

    /// Moves the cursor one row, wrapping around, and scrolls it into view.
    pub fn step(&mut self, down: bool, len: usize) {
        let len = len.max(1);
        let at = if down { (self.cursor + 1) % len } else { (self.cursor + len - 1) % len };
        self.set_cursor(at, len);
        self.scroll.scroll_to_item(self.cursor);
    }

    pub fn focus(&self, window: &mut Window, cx: &mut App) {
        self.search.read(cx).focus_handle(cx).focus(window, cx);
    }
}

/// Mockup `.msearch`: a hairline field with a search icon.
pub(super) fn where_search(c: Colors, list: &WhereList) -> Div {
    div()
        .flex()
        .flex_shrink_0()
        .items_center()
        .gap(SP_3)
        .h(H_INPUT)
        .pl(SP_5)
        .pr(SP_4)
        .rounded(R_MD)
        .border_1()
        .border_color(c.border_strong)
        .text_size(T_SM)
        .child(Icon::new(IconName::Search).size(ICON_SM).text_color(c.subtle))
        .child(div().flex_1().min_w_0().child(Input::new(&list.search).appearance(false)))
}

/// What a click on row `index` does (`clicks`: 2 for a double click).
pub(super) type OnPick = Rc<dyn Fn(&mut Root, usize, usize, &mut Window, &mut Context<Root>)>;

/// The rows (mockup `.cpop .pi`): monogram, name over a dim path or machine, a check on the
/// picked one; the keyboard cursor is highlighted. Scrolls past [`LIST_MAX_H`].
pub(super) fn where_rows(c: Colors, id: &'static str, items: &[WhereItem], list: &WhereList, picked: Option<&TargetChoice>, on_pick: OnPick, cx: &mut Context<Root>) -> Stateful<Div> {
    let slot = |icon: IconName| div().size(MARK).flex_shrink_0().flex().items_center().justify_center().child(Icon::new(icon).size(ICON_SM).text_color(c.muted));
    let mut rows = div().id(id).flex().flex_col().gap(SP_1).max_h(LIST_MAX_H).overflow_y_scroll().track_scroll(&list.scroll);
    for (i, item) in items.iter().enumerate() {
        let on = matches!((&item.pick, picked), (WherePick::Target(t), Some(p)) if t == p);
        let mark = match &item.pick {
            WherePick::Target(TargetChoice::Workspace(_) | TargetChoice::Remote(_)) => monogram_tile(&item.name).size(MARK).into_any_element(),
            WherePick::Target(TargetChoice::NoProject) => slot(IconName::Sparkles).into_any_element(),
            WherePick::OpenFolder => slot(IconName::FolderOpen).into_any_element(),
        };
        let remote = matches!(item.pick, WherePick::Target(TargetChoice::Remote(_)));
        let detail = div()
            .flex()
            .items_center()
            .gap(SP_2)
            .min_w_0()
            .text_size(T_XS)
            .text_color(c.subtle)
            .when(remote, |d| d.child(super::machines::machine_line(c, &item.detail, 11.0)))
            .when(!remote, |d| d.child(div().min_w_0().truncate().child(item.detail.clone())));
        let pick = on_pick.clone();
        rows = rows.child(
            div()
                .id((id, i))
                .flex()
                .flex_shrink_0()
                .items_center()
                .gap(SP_5)
                .h(ROW_H)
                .px(SP_4)
                .rounded(R_MD)
                .cursor_pointer()
                .when(i == list.cursor, |d| d.bg(c.hover))
                .hover(move |d| d.bg(c.hover))
                .on_click(cx.listener(move |this, e: &ClickEvent, window, cx| pick(this, i, e.click_count(), window, cx)))
                .child(mark)
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_w_0()
                        .child(div().truncate().text_size(T_SM).text_color(c.fg).when(on, |d| d.font_weight(FontWeight::MEDIUM)).child(item.name.clone()))
                        .child(detail),
                )
                .when(on, |d| d.child(Icon::new(IconName::Check).size(ICON_SM).text_color(c.fg))),
        );
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::{OPEN_FOLDER_LABEL, RemoteTarget, TargetChoice, WhereItem, WherePick, where_items};
    use crate::model::{AppState, NO_PROJECT_LABEL, RECENT_WHERE_KEY, remote_where_key};

    fn names(items: &[WhereItem]) -> Vec<&str> {
        items.iter().map(|i| i.name.as_str()).collect()
    }

    #[test]
    fn most_recent_first_then_no_project_and_open_folder() {
        let mut s = AppState::new();
        let home = s.create_workspace("home", "/tmp/where/home");
        let quizzy = s.create_workspace("quizzy", "/tmp/where/quizzy");
        s.create_workspace("api", "/tmp/where/api");
        s.rest.insert(RECENT_WHERE_KEY.into(), serde_json::json!([]));
        s.touch_recent_where(&home);
        s.touch_recent_where(&quizzy);
        let far = RemoteTarget { peer: "p1".into(), machine: "dane-server".into(), workspace_id: "r1".into(), workspace_name: "home".into() };
        s.touch_recent_where(&remote_where_key("p1", "r1"));
        let items = where_items(&s, std::slice::from_ref(&far), "");
        assert_eq!(names(&items), ["home", "quizzy", "home", "api", NO_PROJECT_LABEL, OPEN_FOLDER_LABEL]);
        assert_eq!(items[0].detail, "dane-server");
        assert_eq!(items[0].pick, WherePick::Target(TargetChoice::Remote(far.clone())));
        // Its folder as shown (Windows puts a drive in front).
        assert!(items[1].detail.ends_with("/tmp/where/quizzy"), "{}", items[1].detail);

        // Searching filters by name, path or machine; the fixed rows only when they match or nothing does.
        assert_eq!(names(&where_items(&s, std::slice::from_ref(&far), "QUIZ")), ["quizzy"]);
        assert_eq!(names(&where_items(&s, std::slice::from_ref(&far), "dane")), ["home"]);
        assert_eq!(names(&where_items(&s, std::slice::from_ref(&far), "where/api")), ["api"]);
        assert_eq!(names(&where_items(&s, &[], "zzz")), [NO_PROJECT_LABEL, OPEN_FOLDER_LABEL]);
        assert_eq!(names(&where_items(&s, &[], "ho")), ["home"]);
        // The fixed rows' hints ("Ask mode") aren't searched.
        s.create_workspace("mode-lab", "/tmp/where/mode-lab");
        assert_eq!(names(&where_items(&s, &[], "mode")), ["mode-lab"]);
    }

    #[test]
    fn switching_workspaces_counts_as_use() {
        let mut s = AppState::new();
        let a = s.create_workspace("a", "/tmp/where/a");
        let b = s.create_workspace("b", "/tmp/where/b");
        s.set_active_workspace(&a);
        s.set_active_workspace(&b);
        s.set_active_workspace(&a);
        assert_eq!(s.recent_where(), [a, b]);
    }
}
