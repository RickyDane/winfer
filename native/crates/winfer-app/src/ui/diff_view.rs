//! The body of the worktree changes dialog: the changed files on the left, their diffs with a
//! sticky file header on the right. Both lists only build the rows on screen.

use crate::theme::T_SM;
use crate::theme::{self, Colors};
use gpui_kit::assets::IconName;
use gpui_kit::component::Icon;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use std::collections::HashSet;
use std::ops::Range;
use std::sync::Arc;
use winfer_core::diff::{self, Diff, Entry, LineKind, Row, Status};

const ROW: f32 = 20.0;
const LIST_WIDTH: f32 = 280.0;
const GUTTER: f32 = 92.0;
/// In a window narrower than this the file list starts hidden.
const NARROW: f32 = 800.0;

pub enum DiffViewEvent {
    /// The list was switched between flat (false) and folder tree.
    Tree(bool),
}

pub struct DiffView {
    diff: Arc<Diff>,
    pub colors: Colors,
    pub mono: SharedString,
    tree: bool,
    /// Files whose diff is folded away, and folders closed in the tree.
    collapsed: HashSet<String>,
    closed: HashSet<String>,
    rows: Vec<Row>,
    headers: Vec<usize>,
    entries: Vec<Entry>,
    /// A file picked by click or key, with the scroll position that gave: it stays current until
    /// the diff scrolls away (the last files can't reach the top).
    pinned: Option<(usize, Pixels)>,
    /// How far the lines are scrolled sideways, and a character's width.
    across: Pixels,
    char_width: Pixels,
    /// The file list was shown or hidden by hand.
    list_shown: Option<bool>,
    followed: Option<usize>,
    body: UniformListScrollHandle,
    list: UniformListScrollHandle,
    focus: FocusHandle,
}

impl EventEmitter<DiffViewEvent> for DiffView {}

impl Focusable for DiffView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

fn counts(c: Colors, adds: u64, dels: u64) -> Div {
    div().flex_none().flex().gap_1()
        .when(adds > 0, |d| d.child(div().text_color(c.success).child(format!("+{adds}"))))
        .when(dels > 0, |d| d.child(div().text_color(c.danger).child(format!("−{dels}"))))
}

fn badge(c: Colors, status: Status) -> Div {
    let color = match status {
        Status::Added => c.success,
        Status::Modified => c.warning,
        Status::Deleted => c.danger,
        Status::Renamed => c.accent,
    };
    div().flex_none().w(px(12.0)).text_color(color).font_weight(FontWeight::BOLD).child(status.badge())
}

/// Dimmed folder, bold name; a rename shows `old → new`. `whole`: with the folders.
fn file_name(c: Colors, file: &diff::File, whole: bool) -> Div {
    let (dir, name) = diff::split_path(&file.path);
    let name = match &file.old_path {
        Some(old) => {
            let (old_dir, old_name) = diff::split_path(old);
            let old = if old_dir == dir { old_name } else { old.as_str() };
            format!("{old} → {name}")
        }
        None => name.to_string(),
    };
    div().flex_1().min_w_0().flex().overflow_hidden().whitespace_nowrap()
        .when(whole && !dir.is_empty(), |d| d.child(div().min_w_0().truncate().text_color(c.subtle).child(dir.to_string())))
        .child(div().flex_none().max_w_full().truncate().text_color(c.fg).font_weight(FontWeight::SEMIBOLD).child(name))
}

impl DiffView {
    pub fn new(tree: bool, cx: &mut Context<Self>) -> Self {
        Self {
            diff: Default::default(),
            colors: theme::colors("dark"),
            mono: "monospace".into(),
            tree,
            collapsed: Default::default(),
            closed: Default::default(),
            rows: Vec::new(),
            headers: Vec::new(),
            entries: Vec::new(),
            pinned: None,
            across: px(0.0),
            char_width: px(7.2),
            list_shown: None,
            followed: None,
            body: Default::default(),
            list: Default::default(),
            focus: cx.focus_handle(),
        }
    }

    fn offset(&self) -> Point<Pixels> {
        self.body.0.borrow().base_handle.offset()
    }

    fn top_row(&self) -> usize {
        ((-f32::from(self.offset().y) / ROW).max(0.0) as usize).min(self.rows.len().saturating_sub(1))
    }

    /// The file in view, or the one just picked.
    pub fn current(&self) -> Option<usize> {
        match self.pinned {
            Some((file, y)) if y == self.offset().y => Some(file),
            _ => self.rows.get(self.top_row()).map(|r| r.file()),
        }
    }

    fn scroll_to_row(&mut self, row: usize) {
        let handle = self.body.0.borrow().base_handle.clone();
        let height = f32::from(handle.bounds().size.height);
        let mut y = row as f32 * ROW;
        if height > 0.0 {
            y = y.min((self.rows.len() as f32 * ROW - height).max(0.0));
        }
        handle.set_offset(point(px(0.0), px(-y)));
    }

    fn rebuild(&mut self) {
        (self.rows, self.headers) = diff::body_rows(&self.diff, &self.collapsed);
        self.entries = if self.tree { diff::tree(&self.diff, &self.closed) } else { (0..self.diff.files.len()).map(|file| Entry::File { file, depth: 0 }).collect() };
        self.followed = None;
    }

    /// New or refreshed changes. The place in view, the picked file and what's folded stay for
    /// the files that are still there.
    pub fn set_diff(&mut self, diff: Arc<Diff>, cx: &mut Context<Self>) {
        let path = |d: &Diff, f: usize| d.files.get(f).map(|f| f.path.clone());
        let top = self.top_row();
        let anchor = self.rows.get(top).and_then(|r| Some((path(&self.diff, r.file())?, top - self.headers[r.file()])));
        let pinned = self.current().filter(|_| self.pinned.is_some()).and_then(|f| path(&self.diff, f));
        self.diff = diff;
        self.rebuild();
        let row = match anchor.and_then(|(path, line)| Some((self.diff.index_of(&path)?, line))) {
            Some((f, line)) => {
                let end = self.headers.get(f + 1).copied().unwrap_or(self.rows.len());
                (self.headers[f] + line).min(end - 1)
            }
            None => top.min(self.rows.len().saturating_sub(1)),
        };
        self.scroll_to_row(row);
        self.pinned = pinned.and_then(|p| self.diff.index_of(&p)).map(|f| (f, self.offset().y));
        cx.notify();
    }

    /// Jumps to a file's diff and highlights it.
    pub fn select(&mut self, file: usize, cx: &mut Context<Self>) {
        let Some(path) = self.diff.files.get(file).map(|f| f.path.clone()) else { return };
        // Open the folders it's in, so the list can show it.
        let before = self.closed.len();
        self.closed.retain(|dir| !path.strip_prefix(dir.as_str()).is_some_and(|rest| rest.starts_with('/')));
        if before != self.closed.len() {
            self.rebuild();
        }
        if self.current() != Some(file) {
            // The next file starts at its lines' beginning.
            self.across = px(0.0);
        }
        self.scroll_to_row(self.headers[file]);
        self.pinned = Some((file, self.offset().y));
        cx.notify();
    }

    fn step(&mut self, delta: isize, cx: &mut Context<Self>) {
        if let Some(current) = self.current() {
            self.select(diff::step(current, delta, self.diff.files.len()), cx);
        }
    }

    fn toggle_file(&mut self, file: usize, cx: &mut Context<Self>) {
        let Some(path) = self.diff.files.get(file).map(|f| f.path.clone()) else { return };
        let top = self.top_row();
        // Folded from its sticky header: bring its real header into view.
        let above = self.headers[file] < top;
        if !self.collapsed.remove(&path) {
            self.collapsed.insert(path);
        }
        self.rebuild();
        self.scroll_to_row(if above { self.headers[file] } else { top });
        cx.notify();
    }

    fn all_collapsed(&self) -> bool {
        !self.diff.files.is_empty() && self.diff.files.iter().all(|f| self.collapsed.contains(&f.path))
    }

    pub fn toggle_all(&mut self, cx: &mut Context<Self>) {
        let current = self.current();
        if self.all_collapsed() {
            self.collapsed.clear();
        } else {
            self.collapsed.extend(self.diff.files.iter().map(|f| f.path.clone()));
        }
        self.rebuild();
        if let Some(f) = current {
            self.select(f, cx);
        }
        cx.notify();
    }

    fn set_tree(&mut self, tree: bool, cx: &mut Context<Self>) {
        self.tree = tree;
        self.rebuild();
        cx.emit(DiffViewEvent::Tree(tree));
        cx.notify();
    }

    fn toggle_folder(&mut self, path: String, cx: &mut Context<Self>) {
        if !self.closed.remove(&path) {
            self.closed.insert(path);
        }
        self.rebuild();
        cx.notify();
    }

    fn list_visible(&self, window: &Window) -> bool {
        self.list_shown.unwrap_or(window.viewport_size().width >= px(NARROW))
    }

    pub fn toggle_list(&mut self, window: &Window, cx: &mut Context<Self>) {
        self.list_shown = Some(!self.list_visible(window));
        cx.notify();
    }

    fn max_across(&self) -> Pixels {
        let width = self.body.0.borrow().base_handle.bounds().size.width - px(GUTTER);
        (self.char_width * (self.diff.width + 2) as f32 - width).max(px(0.0))
    }

    fn scroll_across(&mut self, by: Pixels, cx: &mut Context<Self>) {
        let across = (self.across + by).max(px(0.0)).min(self.max_across());
        if across != self.across {
            self.across = across;
            cx.notify();
        }
    }

    fn on_key(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let key = &event.keystroke;
        if key.modifiers.platform || key.modifiers.control || key.modifiers.alt {
            return;
        }
        match key.key.as_str() {
            "up" | "k" => self.step(-1, cx),
            "down" | "j" => self.step(1, cx),
            "left" => self.scroll_across(-self.char_width * 8.0, cx),
            "right" => self.scroll_across(self.char_width * 8.0, cx),
            _ => return,
        }
        cx.stop_propagation();
    }

    fn header(&self, f: usize, current: bool, id: ElementId, cx: &mut Context<Self>) -> Stateful<Div> {
        let c = self.colors;
        let file = &self.diff.files[f];
        let folded = self.collapsed.contains(&file.path);
        div().id(id).h(px(ROW)).w_full().flex().items_center().gap_2().px_2().bg(c.raised).border_l_2()
            .border_color(if current { c.accent } else { c.raised })
            .cursor_pointer()
            .on_click(cx.listener(move |this, _, _, cx| this.toggle_file(f, cx)))
            .child(Icon::new(if folded { IconName::ChevronRight } else { IconName::ChevronDown }).size(px(12.0)).text_color(c.subtle))
            .child(badge(c, file.status))
            .child(file_name(c, file, true))
            .child(counts(c, file.adds, file.dels))
    }

    fn body_row(&mut self, ix: usize, current: Option<usize>, cx: &mut Context<Self>) -> AnyElement {
        let c = self.colors;
        let row = match self.rows[ix] {
            Row::Header(f) => self.header(f, current == Some(f), ("diff-file", f).into(), cx).into_any_element(),
            Row::Line(f, l) => {
                let line = &self.diff.files[f].lines[l];
                let number = |n: Option<u32>| div().flex_none().w(px(40.0)).flex().justify_end().text_color(c.subtle).child(n.map(|n| n.to_string()).unwrap_or_default());
                let (color, bg) = match line.kind {
                    LineKind::Added => (c.success, Some(Hsla { a: 0.1, ..c.success })),
                    LineKind::Removed => (c.danger, Some(Hsla { a: 0.1, ..c.danger })),
                    LineKind::Hunk => (c.accent, None),
                    LineKind::Note => (c.warning, None),
                    LineKind::Context => (c.muted, None),
                };
                let across = if line.kind == LineKind::Note { px(0.0) } else { self.across };
                div().h(px(ROW)).w_full().flex().items_center().when_some(bg, |d, bg| d.bg(bg))
                    .child(div().flex_none().w(px(GUTTER)).flex().gap_1().pr_2().child(number(line.old)).child(number(line.new)))
                    .child(div().flex_1().min_w_0().overflow_hidden().flex().child(div().flex_none().relative().left(-across).whitespace_nowrap().text_color(color).child(SharedString::from(line.text.clone()))))
                    .into_any_element()
            }
        };
        // On the rows, so a sideways swipe never also scrolls the list down.
        div().w_full().h(px(ROW))
            .on_scroll(cx.listener(|this, event: &ScrollEvent, _, cx| {
                let delta = event.delta.pixel_delta(px(ROW));
                let sideways = if event.modifiers.shift && delta.x == px(0.0) { delta.y } else { delta.x };
                if event.modifiers.shift || delta.x.abs() > delta.y.abs() {
                    this.scroll_across(-sideways, cx);
                    cx.stop_propagation();
                }
            }))
            .child(row)
            .into_any_element()
    }

    fn entry(&mut self, ix: usize, current: Option<usize>, cx: &mut Context<Self>) -> AnyElement {
        let c = self.colors;
        let row = |depth: usize| div().h(px(22.0)).w_full().flex().items_center().gap_1p5().pr_2().pl(px(8.0 + 12.0 * depth as f32)).cursor_pointer().hover(move |d| d.bg(c.hover));
        match &self.entries[ix] {
            Entry::Folder { path, name, depth } => {
                let (path, closed) = (path.clone(), self.closed.contains(path));
                row(*depth).id(("diff-folder", ix))
                    .on_click(cx.listener(move |this, _, _, cx| this.toggle_folder(path.clone(), cx)))
                    .child(Icon::new(if closed { IconName::ChevronRight } else { IconName::ChevronDown }).size(px(12.0)).text_color(c.subtle))
                    .child(div().min_w_0().truncate().text_color(c.muted).child(name.clone()))
                    .into_any_element()
            }
            Entry::File { file: f, depth } => {
                let (f, file) = (*f, &self.diff.files[*f]);
                let tip: SharedString = match &file.old_path {
                    Some(old) => format!("{old} → {}", file.path).into(),
                    None => file.path.clone().into(),
                };
                row(*depth).id(("diff-entry", f))
                    .when(current == Some(f), |d| d.bg(c.hover))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.focus.focus(window, cx);
                        this.select(f, cx);
                    }))
                    .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                    .child(badge(c, file.status))
                    .child(file_name(c, file, !self.tree))
                    .child(counts(c, file.adds, file.dels))
                    .into_any_element()
            }
        }
    }

    fn file_list(&mut self, current: Option<usize>, cx: &mut Context<Self>) -> Div {
        let c = self.colors;
        let (adds, dels) = self.diff.totals();
        let n = self.diff.files.len();
        let button = move |id: &'static str, icon: IconName, tip: &'static str| {
            div().id(id).flex_none().rounded_sm().p_1().text_color(c.subtle).cursor_pointer().hover(move |d| d.bg(c.hover).text_color(c.fg))
                .tooltip(move |window, cx| Tooltip::new(tip).build(window, cx))
                .child(Icon::new(icon).size(px(13.0)))
        };
        let (tree, folded) = (self.tree, self.all_collapsed());
        div().w(px(LIST_WIDTH)).max_w(relative(0.45)).flex_none().h_full().flex().flex_col().border_r_1().border_color(c.edge)
            .child(
                div().flex().items_center().gap_1p5().px_2().py_1().border_b_1().border_color(c.edge)
                    .child(div().text_color(c.muted).child(if n == 1 { "1 file".to_string() } else { format!("{n} files") }))
                    .child(counts(c, adds, dels))
                    .child(div().flex_1())
                    .child(button("diff-tree", if tree { IconName::List } else { IconName::ListTree }, if tree { "Show as a flat list" } else { "Show as folders" })
                        .on_click(cx.listener(move |this, _, _, cx| this.set_tree(!tree, cx))))
                    .child(button("diff-collapse-all", if folded { IconName::ChevronsUpDown } else { IconName::ChevronsDownUp }, if folded { "Expand all files" } else { "Collapse all files" })
                        .on_click(cx.listener(|this, _, _, cx| this.toggle_all(cx)))),
            )
            .child(
                uniform_list("diff-files", self.entries.len(), cx.processor(move |this, range: Range<usize>, _, cx| range.map(|i| this.entry(i, current, cx)).collect::<Vec<_>>()))
                    .track_scroll(&self.list)
                    .flex_1(),
            )
    }
}

impl Render for DiffView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let c = self.colors;
        let text = window.text_system();
        if let Ok(width) = text.ch_advance(text.resolve_font(&font(self.mono.clone())), px(12.0)) {
            self.char_width = width;
        }
        self.across = self.across.min(self.max_across());
        let current = self.current();
        if current != self.followed {
            self.followed = current;
            if let Some(row) = self.entries.iter().position(|e| matches!(e, Entry::File { file, .. } if current == Some(*file))) {
                self.list.scroll_to_item(row, ScrollStrategy::Center);
            }
        }
        // The header of the file at the top, pushed up by the next one's.
        let sticky = self.rows.get(self.top_row()).map(|r| {
            let (top, f) = (self.top_row(), r.file());
            let push = match self.rows.get(top + 1) {
                Some(Row::Header(_)) => (-f32::from(self.offset().y) - top as f32 * ROW).clamp(0.0, ROW),
                _ => 0.0,
            };
            div().absolute().left_0().right_0().top(px(-push)).block_mouse_except_scroll().child(self.header(f, current == Some(f), "diff-sticky".into(), cx))
        });
        let list = self.list_visible(window).then(|| self.file_list(current, cx));
        let mut lines = uniform_list("diff-lines", self.rows.len(), cx.processor(move |this, range: Range<usize>, _, cx| range.map(|i| this.body_row(i, current, cx)).collect::<Vec<_>>()))
            .track_scroll(&self.body)
            .size_full();
        // Sideways swipes are ours (see `body_row`), not more scrolling down.
        lines.interactivity().base_style.restrict_scroll_to_axis = Some(true);
        div().size_full().flex().track_focus(&self.focus).on_key_down(cx.listener(Self::on_key)).font_family(self.mono.clone()).text_size(T_SM)
            .children(list)
            .child(
                div().flex_1().min_w_0().h_full().flex().flex_col()
                    .when_some(self.diff.truncated_mb, |d, mb| d.child(div().px_3().py_1().text_color(c.warning).child(format!("This diff is {mb} MB — showing only its first part. Very large diffs are not sent in full."))))
                    .child(div().flex_1().min_h_0().relative().overflow_hidden().child(lines).children(sticky)),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::{DiffView, Row};
    // Not `use super::*`: gpui's `test` attribute would shadow Rust's.
    use gpui_kit::{Entity, TestAppContext, VisualTestContext, px, size};
    use std::sync::Arc;
    use winfer_core::diff::Diff;

    /// `files` changed files of `lines` added lines each.
    fn changes(files: &[&str], lines: usize) -> Arc<Diff> {
        let text: String = files.iter().map(|f| format!("diff --git a/{f} b/{f}\n--- a/{f}\n+++ b/{f}\n@@ -0,0 +1,{lines} @@\n{}", "+x\n".repeat(lines))).collect();
        Arc::new(Diff::parse(&text, &[], &[], None))
    }

    fn open(cx: &mut TestAppContext, diff: Arc<Diff>) -> (Entity<DiffView>, &mut VisualTestContext) {
        cx.update(gpui_kit::init);
        let (view, vcx) = cx.add_window_view(|_, cx| DiffView::new(false, cx));
        vcx.simulate_resize(size(px(1000.0), px(400.0)));
        view.update(vcx, |v, cx| v.set_diff(diff, cx));
        vcx.run_until_parked();
        view.update_in(vcx, |v, window, cx| v.focus.focus(window, cx));
        (view, vcx)
    }

    fn current(view: &Entity<DiffView>, vcx: &mut VisualTestContext) -> usize {
        vcx.run_until_parked();
        view.read_with(vcx, |v, _| v.current().expect("a file"))
    }

    #[gpui_kit::test]
    fn the_list_follows_the_scroll_and_keys_move_between_files(cx: &mut TestAppContext) {
        let (view, vcx) = open(cx, changes(&["a", "b", "c", "d"], 30));
        assert_eq!(current(&view, vcx), 0);
        // 32 rows per file: a header, the hunk line and 30 lines.
        view.update(vcx, |v, cx| {
            v.scroll_to_row(40);
            cx.notify();
        });
        assert_eq!(current(&view, vcx), 1);
        vcx.simulate_keystrokes("j");
        assert_eq!(current(&view, vcx), 2);
        vcx.simulate_keystrokes("down down down");
        assert_eq!(current(&view, vcx), 3, "stops at the last file");
        vcx.simulate_keystrokes("k up");
        assert_eq!(current(&view, vcx), 1);
        view.read_with(vcx, |v, _| assert_eq!(v.top_row(), 32));
        // A modified key is someone's shortcut.
        vcx.simulate_keystrokes("cmd-j");
        assert_eq!(current(&view, vcx), 1);
    }

    #[gpui_kit::test]
    fn a_picked_file_near_the_end_stays_current_until_scrolled(cx: &mut TestAppContext) {
        let (view, vcx) = open(cx, changes(&["a", "b", "c"], 12));
        view.update(vcx, |v, cx| v.select(2, cx));
        assert_eq!(current(&view, vcx), 2);
        view.read_with(vcx, |v, _| assert!(v.top_row() < v.headers[2], "it can't reach the top"));
        view.update(vcx, |v, cx| {
            v.scroll_to_row(0);
            cx.notify();
        });
        assert_eq!(current(&view, vcx), 0);
    }

    #[gpui_kit::test]
    fn a_refresh_keeps_place_selection_and_folded_files(cx: &mut TestAppContext) {
        let (view, vcx) = open(cx, changes(&["b", "c", "d"], 30));
        view.update(vcx, |v, cx| {
            v.toggle_file(0, cx);
            v.select(1, cx);
        });
        // A file appears before them: the same files stay picked, folded and in view.
        view.update(vcx, |v, cx| v.set_diff(changes(&["a", "b", "c", "d"], 30), cx));
        assert_eq!(current(&view, vcx), 2);
        view.read_with(vcx, |v, _| {
            assert_eq!(v.top_row(), v.headers[2]);
            assert_eq!(v.headers[2] - v.headers[1], 1, "b is still folded");
        });
        // The picked file went away: no panic, something else is current.
        view.update(vcx, |v, cx| v.set_diff(changes(&["a"], 2), cx));
        assert_eq!(current(&view, vcx), 0);
    }

    #[gpui_kit::test]
    fn a_narrow_window_hides_the_list_until_asked(cx: &mut TestAppContext) {
        let (view, vcx) = open(cx, changes(&["a"], 3));
        view.update_in(vcx, |v, window, _| assert!(v.list_visible(window)));
        vcx.simulate_resize(size(px(600.0), px(400.0)));
        view.update_in(vcx, |v, window, cx| {
            assert!(!v.list_visible(window));
            v.toggle_list(window, cx);
            assert!(v.list_visible(window));
        });
    }

    #[gpui_kit::test]
    fn collapse_all_and_the_folder_tree(cx: &mut TestAppContext) {
        let (view, vcx) = open(cx, changes(&["src/a", "src/b"], 5));
        view.update(vcx, |v, cx| v.toggle_all(cx));
        view.read_with(vcx, |v, _| assert_eq!(v.rows, [Row::Header(0), Row::Header(1)]));
        view.update(vcx, |v, cx| {
            v.toggle_all(cx);
            v.set_tree(true, cx);
            v.toggle_folder("src".into(), cx);
        });
        view.read_with(vcx, |v, _| assert_eq!((v.rows.len(), v.entries.len()), (14, 1)));
        // Moving to a file opens its folder.
        vcx.simulate_keystrokes("j");
        view.read_with(vcx, |v, _| assert_eq!(v.entries.len(), 3));
    }
}
