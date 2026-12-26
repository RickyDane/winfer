//! "Where" a new thread runs, as the New thread dialog and the welcome screen pick it: a search
//! field over this machine's and paired machines' projects (most recently used first), then
//! "No project", "Open folder…" and, per paired machine that's online, "Open or clone project…"
//! (its folders, or a git URL). Typing filters by name and path; arrows move, Enter picks.
//! A project whose folder isn't there (deleted, or its drive unplugged) is left out until the
//! "unavailable" row shows it, to be removed. A local project's row has a remove button.

use super::new_thread::{RemoteTarget, TargetChoice};
use super::sidebar::monogram;
use super::*;
use crate::model::{AppState, NO_PROJECT_LABEL, remote_where_key};
use crate::theme::{ICON_SM, R_SM, SP_2, SP_3, SP_4, SP_5, T_MD, T_SM, alpha};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::tooltip::Tooltip;
use std::rc::Rc;

pub(super) const OPEN_FOLDER_LABEL: &str = "Open folder…";
pub(super) const OPEN_REMOTE_LABEL: &str = "Open or clone project…";
/// The list scrolls past this height (about seven rows), so many projects don't grow the dialog.
const LIST_MAX_H: Pixels = px(272.0);
/// A row: one line, the name with its folder or machine after it.
const ROW_H: Pixels = px(32.0);
/// The leading monogram / icon slot.
const MARK: Pixels = px(20.0);

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum WherePick {
    Target(TargetChoice),
    OpenFolder,
    /// Browses a paired machine's folders (by peer id) to add a project there.
    OpenRemote(String),
    /// Shows or hides the projects whose folder isn't there.
    ToggleUnavailable,
    /// One of those (by workspace id): picking it asks to remove it.
    Unavailable(String),
}

/// Whether a local project's folder is there to start a thread in.
pub(super) fn folder_available(root_dir: &str) -> bool {
    winfer_core::folders::expand(root_dir).is_dir()
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct WhereItem {
    pub pick: WherePick,
    pub name: String,
    /// The folder (`~/…`), or the paired machine's name.
    pub detail: String,
}

/// The rows for `query`: projects most recently used first (the rest in sidebar order), then
/// "No project", "Open folder…" and a row per online machine (`machines`: peer id and name) to add
/// a project there (while searching, only if they match or nothing else does).
/// Unavailable projects sit behind a row that counts them (`show_unavailable`: listed below it).
pub(super) fn where_items(state: &AppState, remotes: &[RemoteTarget], machines: &[(String, String)], query: &str, show_unavailable: bool) -> Vec<WhereItem> {
    let recent = state.recent_where();
    let rank = |key: &str| recent.iter().position(|k| k == key).unwrap_or(usize::MAX);
    let (available, unavailable): (Vec<_>, Vec<_>) = state.workspaces.iter().filter(|w| w.is_user_workspace()).partition(|w| folder_available(&w.root_dir));
    let mut projects: Vec<(usize, WhereItem)> = available
        .into_iter()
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
    let gone: Vec<WhereItem> = unavailable
        .into_iter()
        .map(|w| {
            let detail = winfer_core::folders::display(&winfer_core::folders::expand(&w.root_dir));
            WhereItem { pick: WherePick::Unavailable(w.id.clone()), name: w.name.clone(), detail }
        })
        .filter(|i| matches(i))
        .collect();
    let none = out.is_empty() && gone.is_empty();
    if !gone.is_empty() {
        let n = gone.len();
        let name = match (show_unavailable, n) {
            (true, _) => "Hide unavailable".to_string(),
            (false, 1) => "1 unavailable project".to_string(),
            (false, _) => format!("{n} unavailable projects"),
        };
        out.push(WhereItem { pick: WherePick::ToggleUnavailable, name, detail: "Folder not found".into() });
        if show_unavailable {
            out.extend(gone);
        }
    }
    let fixed = [
        WhereItem { pick: WherePick::Target(TargetChoice::NoProject), name: NO_PROJECT_LABEL.into(), detail: "~ · no worktree, Ask mode".into() },
        WhereItem { pick: WherePick::OpenFolder, name: OPEN_FOLDER_LABEL.into(), detail: "Any folder on disk".into() },
    ];
    let adds = machines.iter().map(|(peer, name)| WhereItem { pick: WherePick::OpenRemote(peer.clone()), name: OPEN_REMOTE_LABEL.into(), detail: name.clone() });
    // The hints of the first two aren't searched: "mode" or "folder" would match nearly anything.
    // A machine's row is found by the machine's name too.
    let found = |i: &WhereItem| i.name.to_lowercase().contains(&q) || (matches!(i.pick, WherePick::OpenRemote(_)) && matches(i));
    let fixed: Vec<WhereItem> = fixed.into_iter().chain(adds).collect();
    let all = none && !fixed.iter().any(found);
    out.extend(fixed.into_iter().filter(|i| all || found(i)));
    out
}

/// What this machine is called next to paired ones.
pub(super) fn this_machine() -> &'static str {
    if cfg!(target_os = "macos") { "This Mac" } else { "This machine" }
}

impl WhereItem {
    /// In a grouped list: a machine's heading, which carries its "add a project" button.
    fn is_heading(&self) -> bool {
        matches!(self.pick, WherePick::OpenFolder | WherePick::OpenRemote(_))
    }
}

/// `items` (from [`where_items`]) by machine, this one first: each group opens with its heading
/// (the "Open folder…" / "Open or clone project…" item, named after the machine), then its
/// projects in the order given. A remote project's detail becomes its folder there (`root_of`).
pub(super) fn group_by_machine(items: Vec<WhereItem>, machines: &[(String, String)], root_of: impl Fn(&RemoteTarget) -> Option<String>) -> Vec<WhereItem> {
    let mut local = Vec::new();
    let mut local_rest = Vec::new();
    let mut remote: Vec<(RemoteTarget, WhereItem)> = Vec::new();
    let mut adds = Vec::new();
    for item in items {
        match item.pick.clone() {
            WherePick::Target(TargetChoice::Remote(r)) => remote.push((r, item)),
            WherePick::OpenFolder | WherePick::OpenRemote(_) => adds.push(item.pick),
            // "No project" goes before the unavailable ones.
            WherePick::Target(_) => local.push(item),
            WherePick::ToggleUnavailable | WherePick::Unavailable(_) => local_rest.push(item),
        }
    }
    local.append(&mut local_rest);
    let heading = |pick: WherePick, name: &str| WhereItem { pick, name: name.to_string(), detail: String::new() };
    let mut out = Vec::new();
    if !local.is_empty() || adds.contains(&WherePick::OpenFolder) {
        out.push(heading(WherePick::OpenFolder, this_machine()));
        out.append(&mut local);
    }
    for (peer, name) in machines {
        let add = WherePick::OpenRemote(peer.clone());
        let projects: Vec<WhereItem> = remote.iter().filter(|(r, _)| r.peer == *peer).map(|(r, i)| WhereItem { detail: root_of(r).unwrap_or_default(), ..i.clone() }).collect();
        if !projects.is_empty() || adds.contains(&add) {
            out.push(heading(add, name));
            out.extend(projects);
        }
    }
    out
}

/// The row a grouped list's cursor starts on: the first that isn't a heading.
pub(super) fn first_row(items: &[WhereItem]) -> usize {
    items.iter().position(|i| !i.is_heading()).unwrap_or(0)
}

/// The search field, the keyboard cursor and the list's scroll.
pub(super) struct WhereList {
    pub search: Entity<InputState>,
    pub cursor: usize,
    pub scroll: ScrollHandle,
    /// The unavailable projects are listed too.
    pub show_unavailable: bool,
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
        Self { search, cursor: 0, scroll: ScrollHandle::new(), show_unavailable: false }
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

/// The search field (kit field, 32px): raised, a hairline, the focus ring while it has the keyboard.
pub(super) fn where_search(c: Colors, list: &WhereList, window: &Window, cx: &App) -> Div {
    let focused = list.search.read(cx).focus_handle(cx).is_focused(window);
    crate::ui::kit::focused(
        crate::ui::kit::field_box(c, true)
            .gap(SP_4)
            .child(Icon::new(IconName::Search).size(ICON_SM).text_color(c.subtle))
            .child(div().flex_1().min_w_0().child(Input::new(&list.search).appearance(false).text_size(T_MD))),
        c,
        focused,
    )
}

/// What a click on row `index` does (`clicks`: 2 for a double click).
pub(super) type OnPick = Rc<dyn Fn(&mut Root, usize, usize, &mut Window, &mut Context<Root>)>;

/// A project's letter on a quiet tile: every project alike, so the names carry the list.
fn letter_tile(c: Colors, name: &str) -> Div {
    div().size(MARK).flex_shrink_0().flex().items_center().justify_center().rounded(px(5.0)).bg(alpha(c.fg, 0.07))
        .text_size(px(10.0)).font_weight(FontWeight::SEMIBOLD).text_color(c.muted).child(monogram(name))
}

/// A project's folder as its row shows it: the folder it sits in when the project is named after
/// its own folder (the name says the rest), and long paths cut in the middle (`/Volumes/…/Coding`).
pub(super) fn short_folder(name: &str, folder: &str) -> String {
    let trimmed = folder.trim_end_matches('/');
    let (parent, last) = trimmed.rsplit_once('/').unwrap_or(("", trimmed));
    let shown = if last.eq_ignore_ascii_case(name.trim()) && !parent.is_empty() { parent } else { trimmed };
    let parts: Vec<&str> = shown.split('/').collect();
    if parts.len() > 4 { format!("{}/{}/…/{}", parts[0], parts[1], parts[parts.len() - 1]) } else { shown.to_string() }
}

/// The rows: a letter tile, the name, its folder or machine dimmed after it, a check on the picked
/// one; the keyboard cursor is highlighted. "No project" and "Open folder…" follow a hairline.
/// Scrolls past [`LIST_MAX_H`]. `grouped` (items from [`group_by_machine`]): machine headings
/// instead of the hairline, and no height of its own.
pub(super) fn where_rows(c: Colors, id: &'static str, items: &[WhereItem], grouped: bool, list: &WhereList, picked: Option<&TargetChoice>, on_pick: OnPick, cx: &mut Context<Root>) -> Stateful<Div> {
    let slot = |icon: IconName| div().size(MARK).flex_shrink_0().flex().items_center().justify_center().child(Icon::new(icon).size(ICON_SM).text_color(c.muted));
    let mut rows = div().id(id).flex().flex_col().gap(px(1.0)).when(!grouped, |d| d.max_h(LIST_MAX_H)).overflow_y_scroll().track_scroll(&list.scroll);
    let mut projects = 0;
    for (i, item) in items.iter().enumerate() {
        if grouped && item.is_heading() {
            rows = rows.child(machine_heading(c, id, i, item, i == list.cursor, on_pick.clone(), cx));
            continue;
        }
        let on = matches!((&item.pick, picked), (WherePick::Target(t), Some(p)) if t == p);
        let project = matches!(item.pick, WherePick::Target(TargetChoice::Workspace(_) | TargetChoice::Remote(_)));
        if project {
            projects += 1;
        } else if !grouped && projects > 0 && matches!(item.pick, WherePick::Target(TargetChoice::NoProject)) {
            rows = rows.child(div().flex_shrink_0().h(px(9.0)).flex().items_center().px(SP_4).child(div().w_full().h(px(1.0)).bg(c.border)));
        }
        let mark = match &item.pick {
            WherePick::Target(TargetChoice::Workspace(_) | TargetChoice::Remote(_)) => letter_tile(c, &item.name).into_any_element(),
            WherePick::Target(TargetChoice::NoProject) => slot(IconName::House).into_any_element(),
            WherePick::OpenFolder | WherePick::OpenRemote(_) => slot(IconName::FolderOpen).into_any_element(),
            WherePick::ToggleUnavailable => slot(if list.show_unavailable { IconName::ChevronDown } else { IconName::ChevronRight }).into_any_element(),
            WherePick::Unavailable(_) => letter_tile(c, &item.name).opacity(0.5).into_any_element(),
        };
        let removable = match &item.pick {
            WherePick::Target(TargetChoice::Workspace(id)) | WherePick::Unavailable(id) => Some(id.clone()),
            _ => None,
        };
        let unavailable = matches!(item.pick, WherePick::Unavailable(_));
        let group = SharedString::from(format!("{id}-row-{i}"));
        // Shown while the row is hovered or has the keyboard cursor.
        let remove = removable.map(|ws| {
            div()
                .id(SharedString::from(format!("{id}-remove-{i}")))
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(4.0))
                .text_color(c.subtle)
                .when(i != list.cursor, |d| d.invisible().group_hover(group.clone(), |d| d.visible()))
                .hover(move |d| d.bg(c.hover).text_color(c.fg))
                .tooltip(|window, cx| Tooltip::new("Remove project from winfer…").build(window, cx))
                .on_click(cx.listener(move |this, _, window, cx| {
                    cx.stop_propagation();
                    this.execute(Command::WorkspaceRemove(ws.clone()), window, cx);
                }))
                .child(Icon::new(IconName::Close).size(ICON_SM))
        });
        let detail = div().flex_shrink_1().min_w_0().max_w(px(240.0)).flex().justify_end().text_size(T_SM).text_color(c.subtle).overflow_hidden()
            .map(|d| match &item.pick {
                WherePick::Target(TargetChoice::Remote(_)) if grouped => d.child(div().min_w_0().truncate().child(short_folder(&item.name, &item.detail))),
                WherePick::Target(TargetChoice::Remote(_)) | WherePick::OpenRemote(_) => d.child(super::machines::machine_line(c, &item.detail, 12.0)),
                WherePick::Target(TargetChoice::Workspace(_)) | WherePick::Unavailable(_) => d.child(div().min_w_0().truncate().child(short_folder(&item.name, &item.detail))),
                _ => d.child(div().min_w_0().truncate().child(item.detail.clone())),
            });
        let pick = on_pick.clone();
        rows = rows.child(
            div()
                .id((id, i))
                .group(group)
                .flex()
                .flex_shrink_0()
                .items_center()
                .gap(SP_5)
                .h(ROW_H)
                .pl(SP_4)
                .pr(SP_5)
                .rounded(R_SM)
                .cursor_pointer()
                .when(i == list.cursor, |d| d.bg(c.hover))
                .hover(move |d| d.bg(c.hover))
                .on_click(cx.listener(move |this, e: &ClickEvent, window, cx| pick(this, i, e.click_count(), window, cx)))
                .child(mark)
                .child(div().flex_shrink_0().max_w(px(220.0)).truncate().text_size(T_MD).text_color(if unavailable { c.muted } else { c.fg }).when(on, |d| d.font_weight(FontWeight::MEDIUM)).child(item.name.clone()))
                .child(div().flex_1().min_w(SP_4))
                .child(detail)
                .child(div().size(ICON_SM).flex_shrink_0().when(on, |d| d.child(Icon::new(IconName::Check).size(ICON_SM).text_color(c.accent))))
                .child(div().size(MARK).flex_shrink_0().children(remove)),
        );
    }
    rows
}

/// A machine's heading in a grouped list: its icon, name and link, and the button that adds a
/// project there (lit while the keyboard cursor is on the heading; Enter presses it).
fn machine_heading(c: Colors, id: &'static str, i: usize, item: &WhereItem, at_cursor: bool, on_pick: OnPick, cx: &mut Context<Root>) -> Div {
    let here = item.pick == WherePick::OpenFolder;
    let name = if here {
        div().flex().items_center().gap(SP_2).child(Icon::new(IconName::Laptop).size(px(12.0))).child(item.name.clone())
    } else {
        super::machines::machine_line(c, &item.name, 12.0)
    };
    let line = div().flex().items_center().justify_between().gap(SP_5).h(ROW_H).pl(SP_4).pr(SP_2)
        .child(name.flex_1().min_w_0().text_size(T_SM).font_weight(FontWeight::MEDIUM).text_color(c.muted))
        .child(
            crate::ui::kit::btn(c, SharedString::from(format!("{id}-add-{i}")), crate::ui::kit::Look::Ghost, crate::ui::kit::Size::Sm, true)
                .when(at_cursor, |d| d.bg(c.hover).text_color(c.fg))
                .on_click(cx.listener(move |this, _, window, cx| on_pick(this, i, 1, window, cx)))
                .child(Icon::new(IconName::Plus).size(px(12.0)))
                .child(if here { "Open folder" } else { "Open or clone" }),
        );
    // A hairline between the machines.
    div().flex_shrink_0().when(i > 0, |d| d.mt(SP_3).pt(SP_3).border_t_1().border_color(c.border)).child(line)
}

#[cfg(test)]
mod tests {
    use super::{OPEN_FOLDER_LABEL, OPEN_REMOTE_LABEL, RemoteTarget, TargetChoice, WhereItem, WherePick, where_items};
    use crate::model::{AppState, NO_PROJECT_LABEL, RECENT_WHERE_KEY, remote_where_key};

    #[test]
    fn short_folder_drops_the_projects_own_folder_and_cuts_long_paths() {
        use super::short_folder;
        assert_eq!(short_folder("poe2-overlay", "~/Coding/poe2-overlay"), "~/Coding");
        assert_eq!(short_folder("winfer", "/Volumes/(DGD) Dane Game Drive/Coding/winfer"), "/Volumes/(DGD) Dane Game Drive/Coding");
        assert_eq!(short_folder("app", "/Volumes/Disk/a/b/Coding/app/"), "/Volumes/…/Coding");
        assert_eq!(short_folder("Docs", "~/Work/notes"), "~/Work/notes");
        assert_eq!(short_folder("home", "~"), "~");
    }

    fn names(items: &[WhereItem]) -> Vec<&str> {
        items.iter().map(|i| i.name.as_str()).collect()
    }

    #[test]
    fn most_recent_first_then_no_project_and_open_folder() {
        let mut s = AppState::new();
        for dir in ["/tmp/where/home", "/tmp/where/quizzy", "/tmp/where/api", "/tmp/where/mode-lab"] {
            std::fs::create_dir_all(winfer_core::folders::expand(dir)).unwrap();
        }
        let home = s.create_workspace("home", "/tmp/where/home");
        let quizzy = s.create_workspace("quizzy", "/tmp/where/quizzy");
        s.create_workspace("api", "/tmp/where/api");
        s.rest.insert(RECENT_WHERE_KEY.into(), serde_json::json!([]));
        s.touch_recent_where(&home);
        s.touch_recent_where(&quizzy);
        let far = RemoteTarget { peer: "p1".into(), machine: "dane-server".into(), workspace_id: "r1".into(), workspace_name: "home".into() };
        s.touch_recent_where(&remote_where_key("p1", "r1"));
        let items = where_items(&s, std::slice::from_ref(&far), &[], "", false);
        assert_eq!(names(&items), ["home", "quizzy", "home", "api", NO_PROJECT_LABEL, OPEN_FOLDER_LABEL]);
        assert_eq!(items[0].detail, "dane-server");
        assert_eq!(items[0].pick, WherePick::Target(TargetChoice::Remote(far.clone())));
        // Its folder as shown (Windows puts a drive in front).
        assert!(items[1].detail.ends_with("/tmp/where/quizzy"), "{}", items[1].detail);

        // Searching filters by name, path or machine; the fixed rows only when they match or nothing does.
        assert_eq!(names(&where_items(&s, std::slice::from_ref(&far), &[], "QUIZ", false)), ["quizzy"]);
        assert_eq!(names(&where_items(&s, std::slice::from_ref(&far), &[], "dane", false)), ["home"]);
        assert_eq!(names(&where_items(&s, std::slice::from_ref(&far), &[], "where/api", false)), ["api"]);
        assert_eq!(names(&where_items(&s, &[], &[], "zzz", false)), [NO_PROJECT_LABEL, OPEN_FOLDER_LABEL]);
        assert_eq!(names(&where_items(&s, &[], &[], "ho", false)), ["home"]);
        // The fixed rows' hints ("Ask mode") aren't searched.
        s.create_workspace("mode-lab", "/tmp/where/mode-lab");
        assert_eq!(names(&where_items(&s, &[], &[], "mode", false)), ["mode-lab"]);
    }

    #[test]
    fn every_online_machine_can_get_a_project() {
        let s = AppState::new();
        let far = RemoteTarget { peer: "p1".into(), machine: "dane-server".into(), workspace_id: "r1".into(), workspace_name: "home".into() };
        let machines = [("p1".to_string(), "dane-server".to_string()), ("p2".to_string(), "MacBook".to_string())];
        let find = |q: &str| where_items(&s, std::slice::from_ref(&far), &machines, q, false);
        let all = find("");
        assert_eq!(names(&all), ["home", NO_PROJECT_LABEL, OPEN_FOLDER_LABEL, OPEN_REMOTE_LABEL, OPEN_REMOTE_LABEL]);
        assert_eq!((&all[4].pick, all[4].detail.as_str()), (&WherePick::OpenRemote("p2".into()), "MacBook"));
        // By the machine's name, by what it does, and when nothing matches.
        assert_eq!(names(&find("dane")), ["home", OPEN_REMOTE_LABEL]);
        assert_eq!(names(&find("clone")), [OPEN_REMOTE_LABEL, OPEN_REMOTE_LABEL]);
        assert_eq!(find("zzz").len(), 4);
    }

    #[test]
    fn groups_by_machine_under_headings() {
        use super::{first_row, group_by_machine, this_machine};
        let mut s = AppState::new();
        s.create_workspace("gone", "/tmp/where/not-there");
        std::fs::create_dir_all(winfer_core::folders::expand("/tmp/where/api")).unwrap();
        s.create_workspace("api", "/tmp/where/api");
        let far = RemoteTarget { peer: "p1".into(), machine: "dane-server".into(), workspace_id: "r1".into(), workspace_name: "home".into() };
        s.touch_recent_where(&remote_where_key("p1", "r1"));
        let machines = [("p1".to_string(), "dane-server".to_string()), ("p2".to_string(), "MacBook".to_string())];
        let find = |q: &str| group_by_machine(where_items(&s, std::slice::from_ref(&far), &machines, q, false), &machines, |r| (r.workspace_id == "r1").then(|| "~/home".to_string()));
        let all = find("");
        assert_eq!(names(&all), [this_machine(), "api", NO_PROJECT_LABEL, "1 unavailable project", "dane-server", "home", "MacBook"]);
        assert_eq!(all[5].detail, "~/home");
        assert_eq!(first_row(&all), 1);
        // Only the machines with a match keep their heading.
        assert_eq!(names(&find("home")), ["dane-server", "home"]);
        assert_eq!(names(&find("where/api")), [this_machine(), "api"]);
        assert_eq!(names(&find("macbook")), ["MacBook"]);
        assert_eq!(first_row(&find("macbook")), 0);
    }

    #[test]
    fn a_project_whose_folder_is_gone_is_listed_only_on_request() {
        let mut s = AppState::new();
        let gone = s.create_workspace("gone", "/tmp/where/not-there");
        assert_eq!(names(&where_items(&s, &[], &[], "", false)), ["1 unavailable project", NO_PROJECT_LABEL, OPEN_FOLDER_LABEL]);
        let shown = where_items(&s, &[], &[], "", true);
        assert_eq!(names(&shown), ["Hide unavailable", "gone", NO_PROJECT_LABEL, OPEN_FOLDER_LABEL]);
        assert_eq!(shown[1].pick, WherePick::Unavailable(gone));
        assert_eq!(names(&where_items(&s, &[], &[], "zzz", false)), [NO_PROJECT_LABEL, OPEN_FOLDER_LABEL]);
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
