//! The Files panel's file tree beside the viewer (mockup `.ftree`): the folder of the open file's
//! project, folders read when they open, the open file highlighted, git marks and the branch.
//! It follows the open file unless another folder was picked in its header. In a narrow panel it
//! hides and opens over the viewer instead (closing again once a file is picked).
//! The full folder browser (filter, path, sort, downloads) stays one click away in its header.

use super::remote_browser::{Source, online_machines};
use super::tree::{Git, Mark, Row, RowKind, Tree};
use super::{ViewerPanel, extension, file_list, viewer_projects};
use crate::theme::{self, Colors, H_BTN_SM, H_CHIP, H_NAV, ICON_SM, ICON_XS, R_LG, R_SM, SP_1, SP_2, SP_3, SP_4, SP_5, SP_7, T_SM, T_XS};
use crate::ui::kit::{self, tip};
use gpui_kit::assets::IconName;
use gpui_kit::component::Icon;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use serde_json::json;
use std::ops::Range;
use winfer_core::connect_files;

/// How narrow and wide the tree column can be dragged, and the room it leaves the viewer.
const TREE_MIN_W: f32 = 160.0;
const TREE_MAX_W: f32 = 520.0;
const VIEWER_MIN_W: f32 = 240.0;
/// Below this panel width the tree hides, so the viewer keeps its room.
const TREE_AUTO_W: Pixels = px(600.0);
/// Height of the tree's header, level with the viewer's tab strip.
pub(super) const STRIP_H: Pixels = px(40.0);

/// Dragging the tree column's right edge.
#[derive(Clone)]
struct TreeResize;

/// Where the tree is rooted: whose files, which folder, and the name its header shows.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Target {
    source: Source,
    root: String,
    name: String,
}

pub(super) struct TreeState {
    target: Target,
    tree: Tree,
    git: Option<Git>,
    /// The file revealed last (the open one when it was).
    revealed: Option<String>,
    /// Scroll to the open file once its row is there.
    scroll_to_open: bool,
}

#[derive(Default)]
pub(super) struct TreeUi {
    state: Option<TreeState>,
    /// A folder picked in the header, kept while the open file is in it.
    pick: Option<Target>,
    /// Shown or hidden by the user; None: by the panel's width.
    shown: Option<bool>,
    pub(super) width: Pixels,
    pub(super) menu: bool,
    /// When a click outside closed the menu, so that the same click doesn't open it again.
    menu_closed: Option<std::time::Instant>,
    rows: Vec<Row>,
    scroll: UniformListScrollHandle,
}

impl TreeUi {
    /// Development aid: `WINFER_NATIVE_FILE_TREE=1` starts with the tree shown (over the viewer in
    /// a narrow panel), `0` hidden.
    pub(super) fn new() -> Self {
        let shown = cfg!(debug_assertions).then(|| std::env::var("WINFER_NATIVE_FILE_TREE").ok()).flatten().map(|v| v != "0");
        Self { shown, ..Default::default() }
    }
}

/// The source and path of a doc (`remote:<peer>:<path>` or a local path).
fn doc_source(doc: &str) -> (Source, String) {
    match connect_files::split_doc(doc) {
        (Some(peer), path) => (Source::Remote(peer.to_string()), path.to_string()),
        (None, path) => (Source::Local, path.to_string()),
    }
}

fn inside(path: &str, root: &str) -> bool {
    let (p, r) = (super::normalized(path), super::normalized(root));
    p.starts_with(&format!("{r}/"))
}

fn folder_name(path: &str) -> String {
    let n = super::normalized(path);
    n.rsplit('/').next().filter(|s| !s.is_empty()).unwrap_or(&n).to_string()
}

/// A file's type badge (mockup `.fic`): its extension and a colour for the usual families.
fn badge(name: &str, c: Colors) -> (String, Hsla) {
    let ext = extension(name);
    let color = match ext.as_str() {
        "rs" | "swift" | "kt" | "java" | "c" | "h" | "cc" | "cpp" | "go" | "rb" => theme::hex(theme::brand::CLAUDE),
        "md" | "mdx" | "markdown" | "txt" | "ts" | "tsx" | "py" => theme::hex(theme::brand::GEMINI),
        "json" | "js" | "jsx" | "mjs" | "yaml" | "yml" => theme::hex(theme::brand::OPENCODE),
        "html" | "css" | "scss" | "svelte" | "vue" => theme::hex(theme::brand::MINIMAX),
        _ => c.subtle,
    };
    let label: String = if ext.is_empty() { "·".into() } else { ext.chars().take(4).collect::<String>().to_uppercase() };
    (label, color)
}

fn mark_color(mark: Mark, c: Colors) -> Hsla {
    match mark {
        Mark::Modified | Mark::Renamed => c.warning,
        Mark::Added | Mark::Untracked => c.success,
        Mark::Deleted | Mark::Conflict => c.danger,
    }
}

/// The repository around `root` (its branch and changed files), with paths as `root` spells them.
fn read_git(root: &str) -> Option<Git> {
    let git = |dir: &str, args: &[&str]| {
        let out = winfer_backend::env::no_window(std::process::Command::new("git").arg("-C").arg(dir).args(args)).output().ok()?;
        out.status.success().then(|| String::from_utf8_lossy(&out.stdout).into_owned())
    };
    let top = git(root, &["rev-parse", "--show-toplevel"])?.trim().to_string();
    let status = git(&top, &["status", "--porcelain=v1", "-z", "-b"])?;
    // git names the top folder by its real path; the tree by the root's (symlinks, /tmp).
    let real = std::fs::canonicalize(root).map(|p| p.display().to_string()).unwrap_or_else(|_| root.to_string());
    let under = real.strip_prefix(&top).unwrap_or("");
    let root_n = super::normalized(root);
    let top_as_root = root_n.strip_suffix(under).filter(|_| !under.is_empty()).map(str::to_string).unwrap_or(if under.is_empty() { root_n } else { top });
    Some(Git::parse(&top_as_root, &status))
}

impl ViewerPanel {
    /// Where the tree should be rooted now.
    fn tree_target(&self, cx: &App) -> Option<Target> {
        let s = self.state.read(cx);
        let active = s.viewer.active.clone();
        if let Some(pick) = &self.tree.pick {
            let keep = active.as_deref().is_none_or(|doc| {
                let (source, path) = doc_source(doc);
                source == pick.source && inside(&path, &pick.root)
            });
            if keep {
                return Some(pick.clone());
            }
        }
        let Some(doc) = active else {
            return self.local_roots(cx).into_iter().next().map(|(name, root)| Target { source: Source::Local, root: super::expand(&root), name });
        };
        let (source, path) = doc_source(&doc);
        let group = viewer_projects(&s.viewer.docs, &s.workspaces).into_iter().find(|g| g.docs.contains(&doc));
        let root = match &source {
            Source::Local => group.as_ref().and_then(|g| g.root.clone()).map(|r| super::expand(&r)),
            Source::Remote(_) => group.as_ref().and_then(|g| g.root.clone()),
        }
        .filter(|r| inside(&path, r));
        match root {
            Some(root) => {
                let name = match &source {
                    Source::Local => group.map_or_else(|| folder_name(&root), |g| g.name),
                    Source::Remote(_) => folder_name(&root),
                };
                Some(Target { source, root, name })
            }
            None => {
                let parent = connect_files::remote_parent(&path)?;
                Some(Target { source, name: folder_name(&parent), root: parent })
            }
        }
    }

    /// Re-roots the tree when its folder changed, and reveals a newly opened file.
    pub(super) fn sync_tree(&mut self, cx: &mut Context<Self>) {
        let Some(target) = self.tree_target(cx) else {
            self.tree.state = None;
            return;
        };
        if self.tree.state.as_ref().is_none_or(|t| t.target != target) {
            self.tree.state = Some(TreeState { tree: Tree::new(&target.root), target, git: None, revealed: None, scroll_to_open: true });
            self.tree_load_open(cx);
            self.tree_read_git(cx);
        }
        let active = self.state.read(cx).viewer.active.clone();
        let Some(t) = self.tree.state.as_mut() else { return };
        if t.revealed == active {
            return;
        }
        t.revealed = active.clone();
        let Some(doc) = active else { return };
        let (source, path) = doc_source(&doc);
        if source != t.target.source {
            return;
        }
        let dirs = t.tree.reveal(&path);
        t.scroll_to_open = true;
        for dir in dirs {
            self.tree_list(dir, cx);
        }
        // Files change while they're worked on: the marks follow whenever another one opens.
        self.tree_read_git(cx);
    }

    fn tree_load_open(&mut self, cx: &mut Context<Self>) {
        let dirs = self.tree.state.as_ref().map(|t| t.tree.to_load()).unwrap_or_default();
        for dir in dirs {
            self.tree_list(dir, cx);
        }
    }

    /// Reads folder `dir` of the tree's source into the tree.
    fn tree_list(&mut self, dir: String, cx: &mut Context<Self>) {
        let Some(t) = self.tree.state.as_mut() else { return };
        t.tree.loading(&dir);
        let target = t.target.clone();
        cx.spawn(async move |this, cx| {
            let listing = match &target.source {
                Source::Local => {
                    let p = dir.clone();
                    cx.background_executor().spawn(async move { file_list::list_local(&p) }).await
                }
                Source::Remote(peer) => connect_files::call(peer, "list", json!({ "path": dir })).await.map(|v| file_list::parse_remote_listing(&v, &dir)),
            };
            let _ = this.update(cx, |this, cx| {
                let Some(t) = this.tree.state.as_mut().filter(|t| t.target == target) else { return };
                t.tree.loaded(&dir, listing);
                cx.notify();
            });
        })
        .detach();
    }

    /// Reads the git branch and marks of a local tree (a paired machine's files have none here).
    fn tree_read_git(&mut self, cx: &mut Context<Self>) {
        let Some(target) = self.tree.state.as_ref().map(|t| t.target.clone()).filter(|t| t.source == Source::Local) else { return };
        cx.spawn(async move |this, cx| {
            let root = target.root.clone();
            let git = cx.background_executor().spawn(async move { read_git(&root) }).await;
            let _ = this.update(cx, |this, cx| {
                if let Some(t) = this.tree.state.as_mut().filter(|t| t.target == target) {
                    t.git = git;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn tree_toggle(&mut self, dir: String, cx: &mut Context<Self>) {
        let Some(t) = self.tree.state.as_mut() else { return };
        // Opening reads the folder again (it may have changed), showing what it had meanwhile.
        if t.tree.toggle(&dir) {
            self.tree_list(dir, cx);
        }
        cx.notify();
    }

    fn tree_open(&mut self, path: String, cx: &mut Context<Self>) {
        let Some(source) = self.tree.state.as_ref().map(|t| t.target.source.clone()) else { return };
        if self.tree.width < TREE_AUTO_W {
            self.tree.shown = None;
        }
        match source {
            Source::Local => self.open(path, None, false, cx),
            Source::Remote(peer) => self.open_remote(&peer, path, None, false, cx),
        }
    }

    fn tree_pick(&mut self, target: Target, cx: &mut Context<Self>) {
        self.tree.menu = false;
        self.tree.pick = Some(target);
        self.sync_tree(cx);
        cx.notify();
    }

    /// Whether the panel is wide enough for the tree beside the viewer.
    pub(super) fn tree_wide(&self) -> bool {
        self.tree.width >= TREE_AUTO_W
    }

    pub(super) fn tree_shown(&self) -> bool {
        self.tree.state.is_some() && self.tree.shown.unwrap_or(self.tree_wide())
    }

    /// The tree column's width: the dragged one, as far as this panel has room for it.
    pub(super) fn tree_col_width(&self, cx: &App) -> Pixels {
        let max = (self.tree.width / px(1.0) - VIEWER_MIN_W).clamp(TREE_MIN_W, TREE_MAX_W);
        px((self.state.read(cx).viewer_tree_width as f32).clamp(TREE_MIN_W, max))
    }

    fn resize_tree(&mut self, width: Pixels, cx: &mut Context<Self>) {
        let width = (width / px(1.0)).clamp(TREE_MIN_W, TREE_MAX_W).round() as f64;
        self.state.update(cx, |s, cx| {
            if s.viewer_tree_width != width {
                s.viewer_tree_width = width;
                cx.notify();
            }
        });
        cx.notify();
    }

    pub(super) fn toggle_tree(&mut self, cx: &mut Context<Self>) {
        let shown = !self.tree_shown();
        self.tree.shown = Some(shown);
        cx.notify();
    }

    /// The panel with the tree beside (or over) `main`, measuring the width it has.
    pub(super) fn with_tree(&mut self, main: AnyElement, c: Colors, cx: &mut Context<Self>) -> AnyElement {
        self.sync_tree(cx);
        let entity = cx.entity();
        let measure = canvas(move |bounds, _, cx| entity.update(cx, |this, cx| if this.tree.width != bounds.size.width {
            this.tree.width = bounds.size.width;
            cx.notify();
        }), |_, _, _, _| {}).absolute().size_full();
        let (shown, wide) = (self.tree_shown(), self.tree_wide());
        let tree = shown.then(|| self.render_tree(c, !wide, cx));
        let mut out = div().relative().size_full().flex().overflow_hidden().child(measure)
            .on_drag_move(cx.listener(|this, e: &DragMoveEvent<TreeResize>, _, cx| this.resize_tree(e.event.position.x - e.bounds.left(), cx)));
        match tree {
            Some(tree) if wide => out = out.child(tree).child(div().flex_1().min_w_0().h_full().child(main)),
            Some(tree) => {
                out = out.child(div().flex_1().min_w_0().h_full().child(main))
                    // Over the viewer: a click beside it closes it.
                    .child(div().id("tree-scrim").absolute().inset_0().bg(c.scrim).on_click(cx.listener(|this, _, _, cx| {
                        this.tree.shown = None;
                        cx.notify();
                    })))
                    .child(div().absolute().top_0().bottom_0().left_0().child(tree));
            }
            None => out = out.child(div().flex_1().min_w_0().h_full().child(main)),
        }
        out.into_any_element()
    }

    fn render_tree(&mut self, c: Colors, over: bool, cx: &mut Context<Self>) -> AnyElement {
        let active = self.state.read(cx).viewer.active.clone().map(|d| doc_source(&d));
        let Some(t) = self.tree.state.as_mut() else { return div().into_any_element() };
        let target = t.target.clone();
        let open_path = active.filter(|(s, _)| *s == target.source).map(|(_, p)| p);
        self.tree.rows = t.tree.rows(&self.browser_opts);
        if t.scroll_to_open {
            if let Some(i) = open_path.as_ref().and_then(|p| self.tree.rows.iter().position(|r| super::normalized(&r.path) == super::normalized(p) && matches!(r.kind, RowKind::Entry { .. }))) {
                self.tree.scroll.scroll_to_item(i, ScrollStrategy::Center);
                t.scroll_to_open = false;
            } else if open_path.is_none() || t.tree.to_load().is_empty() {
                t.scroll_to_open = false;
            }
        }
        let git = t.git.clone();
        let small = |id: &'static str, icon: IconName, text: &'static str| kit::icon_button(c, id, true).tooltip(tip(text)).child(Icon::new(icon).size(ICON_SM));
        let browse_target = target.clone();
        let header = div().flex().flex_shrink_0().items_center().gap(SP_3).h(STRIP_H).pl(SP_5).pr(SP_2).text_size(T_SM).bg(c.panel).border_b_1().border_color(c.border)
            .children(self.tree_root_button(true, true, c, cx))
            .child(small("tree-search", IconName::Search, "Find files…").on_click(cx.listener(move |this, _, window, cx| {
                // The browser opens on the open file's folder when it's in this tree, else on the root.
                let t = browse_target.clone();
                let start = this.shown.as_deref().map(doc_source).filter(|(s, _)| *s == t.source).and_then(|(_, p)| connect_files::remote_parent(&p)).filter(|p| *p == t.root || inside(p, &t.root)).unwrap_or(t.root);
                this.start_browser(t.source, Some(start), window, cx);
            })))
            .child(small("tree-open-local", IconName::Plus, "Open local file").on_click(cx.listener(|this, _, _, cx| this.pick_files(cx))));
        let open_n = open_path.map(|p| super::normalized(&p));
        let count = self.tree.rows.len();
        let list = uniform_list("file-tree", count, cx.processor(move |this, range: Range<usize>, _, cx| {
            range.map(|i| this.render_tree_row(i, open_n.as_deref(), git.as_ref(), c, cx)).collect::<Vec<_>>()
        }))
        .track_scroll(&self.tree.scroll)
        .flex_1()
        .px(SP_3)
        .py(SP_2);
        let footer = {
            let foot = div().flex().flex_shrink_0().items_center().gap(SP_3).h(H_NAV).px(SP_5).border_t_1().border_color(c.border).text_size(T_XS).text_color(c.subtle);
            match (&target.source, &self.tree.state.as_ref().and_then(|t| t.git.clone())) {
                (Source::Remote(peer), _) => foot.child(Icon::new(IconName::Server).size(ICON_XS).flex_shrink_0())
                    .child(div().min_w_0().truncate().child(crate::connect::peer_name(peer).unwrap_or_else(|| "Paired machine".into()))),
                (Source::Local, Some(g)) => {
                    let (changed, new) = g.counts();
                    foot.child(Icon::new(IconName::GitBranch).size(ICON_XS).flex_shrink_0())
                        .child(div().flex_1().min_w_0().truncate().child(g.branch.clone()))
                        .when(changed > 0, |d| d.child(div().flex_shrink_0().font_weight(FontWeight::SEMIBOLD).text_color(c.warning).child(changed.to_string())))
                        .when(new > 0, |d| d.child(div().flex_shrink_0().font_weight(FontWeight::SEMIBOLD).text_color(c.success).child(new.to_string())))
                }
                (Source::Local, None) => foot.child(Icon::new(IconName::Folder).size(ICON_XS).flex_shrink_0())
                    .child(div().min_w_0().truncate().child(winfer_core::folders::display(std::path::Path::new(&target.root)))),
            }
        };
        let handle = div().id("tree-resize").absolute().top_0().bottom_0().right_0().w(px(6.0)).cursor(CursorStyle::ResizeLeftRight).occlude()
            .hover(move |d| d.bg(c.border_strong))
            .on_drag(TreeResize, |_, _, _, cx| cx.new(|_| Empty));
        div().id("file-tree-col").relative().w(self.tree_col_width(cx)).h_full().flex_shrink_0().flex().flex_col().bg(c.app).border_r_1().border_color(c.border)
            .when(over, |d| d.shadow_lg().occlude())
            .child(header)
            .child(list)
            .child(footer)
            .child(handle)
            .into_any_element()
    }

    fn render_tree_row(&self, i: usize, open: Option<&str>, git: Option<&Git>, c: Colors, cx: &mut Context<Self>) -> AnyElement {
        let Some(row) = self.tree.rows.get(i).cloned() else { return div().into_any_element() };
        let indent = SP_4 + SP_7 * row.depth as f32;
        let base = div().id(("tree-row", i)).w_full().flex().items_center().gap(SP_3).h(H_CHIP).pl(indent).pr(SP_4).rounded(R_SM).text_size(T_SM).whitespace_nowrap();
        let note = |base: Stateful<Div>, text: String, color: Hsla| base.child(div().w(ICON_XS).flex_shrink_0()).child(div().min_w_0().truncate().text_size(T_XS).text_color(color).child(text)).into_any_element();
        match row.kind {
            RowKind::Loading => note(base, "Loading…".into(), c.subtle),
            RowKind::Failed(e) => note(base, e, c.danger),
            RowKind::Truncated => note(base, format!("Only the first {} are shown", file_list::MAX_ENTRIES), c.subtle),
            RowKind::Entry { dir, open: expanded } => {
                let selected = !dir && open == Some(super::normalized(&row.path).as_str());
                let path = row.path.clone();
                let lead = if dir {
                    div().flex().items_center().gap(SP_3).flex_shrink_0()
                        .child(Icon::new(if expanded { IconName::ChevronDown } else { IconName::ChevronRight }).size(ICON_XS).text_color(c.subtle))
                        .child(Icon::new(if expanded { IconName::FolderOpen } else { IconName::Folder }).size(ICON_SM).text_color(c.subtle))
                } else {
                    let (label, color) = badge(&row.name, c);
                    div().flex().items_center().gap(SP_3).flex_shrink_0()
                        .child(div().w(ICON_XS))
                        .child(div().w(H_BTN_SM).font_family(crate::fonts::mono(cx)).text_size(px(8.5)).font_weight(FontWeight::BOLD).text_color(color).child(label))
                };
                let mark = git.and_then(|g| if dir { None } else { g.mark(&row.path) });
                let dirty = dir && git.is_some_and(|g| g.is_dirty(&row.path));
                base.cursor_pointer()
                    .text_color(if selected { c.fg } else { c.muted })
                    .when(selected, |d| d.bg(c.active))
                    .when(!selected, |d| d.hover(move |d| d.bg(c.hover).text_color(c.fg)))
                    .on_click(cx.listener(move |this, _, _, cx| if dir { this.tree_toggle(path.clone(), cx) } else { this.tree_open(path.clone(), cx) }))
                    .child(lead)
                    .child(div().flex_1().min_w_0().truncate().child(row.name))
                    .when_some(mark, |d, m| d.child(div().flex_shrink_0().text_size(T_XS).font_weight(FontWeight::SEMIBOLD).text_color(mark_color(m, c)).child(m.letter())))
                    .when(dirty, |d| d.child(div().size(SP_3).flex_shrink_0().rounded_full().bg(c.warning)))
                    .into_any_element()
            }
        }
    }

    /// The folder the tree is rooted in, opening the folder menu. `label` shows its name.
    pub(super) fn tree_root_button(&self, label: bool, grow: bool, c: Colors, cx: &mut Context<Self>) -> Option<AnyElement> {
        let target = self.tree.state.as_ref()?.target.clone();
        let initial = target.name.chars().next().map(|ch| ch.to_uppercase().to_string()).unwrap_or_default();
        let menu = self.tree.menu.then(|| self.render_tree_menu(&target, c, cx));
        Some(div().id("tree-root").relative().min_w_0().flex().items_center().gap(SP_3).h(H_BTN_SM).px(SP_2).rounded(R_SM).text_size(T_SM).cursor_pointer().hover(move |d| d.bg(c.hover))
            .when(grow, |d| d.flex_1())
            .when(!grow, |d| d.flex_shrink_0().max_w(px(160.0)))
            .when(menu.is_none(), |d| d.tooltip(tip("Choose a folder")))
            .on_click(cx.listener(|this, _, _, cx| {
                if this.tree.menu_closed.take().is_some_and(|at| at.elapsed().as_millis() < 300) {
                    return;
                }
                this.tree.menu = !this.tree.menu;
                cx.notify();
            }))
            .child(div().size(px(16.0)).flex_shrink_0().flex().items_center().justify_center().rounded(px(5.0)).bg(c.active).text_size(px(9.0)).font_weight(FontWeight::SEMIBOLD).text_color(c.muted).child(initial))
            .when(label, |d| d.child(div().min_w_0().truncate().font_weight(FontWeight::SEMIBOLD).text_color(c.fg).child(target.name.clone())))
            .child(Icon::new(IconName::ChevronDown).size(ICON_XS).flex_shrink_0().text_color(c.subtle))
            .children(menu)
            .into_any_element())
    }

    /// The header's folder menu: this machine's workspaces and home, then each paired machine's.
    fn render_tree_menu(&self, current: &Target, c: Colors, cx: &mut Context<Self>) -> AnyElement {
        let mut groups: Vec<(String, Vec<Target>)> = Vec::new();
        let mut here: Vec<Target> = self.local_roots(cx).into_iter().map(|(name, root)| Target { source: Source::Local, root: super::expand(&root), name }).collect();
        here.push(Target { source: Source::Local, root: super::expand("~"), name: "Home".into() });
        groups.push(("This machine".into(), here));
        for (peer, machine, _) in online_machines() {
            let roots: Vec<Target> = Self::remote_roots(&peer).into_iter().map(|(name, root)| Target { source: Source::Remote(peer.clone()), root, name }).collect();
            if !roots.is_empty() {
                groups.push((machine, roots));
            }
        }
        let mut list = div().id("tree-menu-list").max_h(px(320.0)).overflow_y_scroll().flex().flex_col().gap(SP_1).p(SP_2);
        let mut n = 0usize;
        // Open files are grouped by project; the tabs show one group at a time.
        let (projects, active) = {
            let s = self.state.read(cx);
            (super::viewer_projects(&s.viewer.docs, &s.workspaces), s.viewer.active.clone())
        };
        if projects.len() > 1 {
            list = list.child(div().px(SP_4).pt(SP_3).pb(SP_1).text_size(T_XS).text_color(c.subtle).child("Open files"));
            for (i, g) in projects.into_iter().enumerate() {
                let on = active.as_ref().is_some_and(|a| g.docs.contains(a));
                let id = g.id.clone();
                let icon = if g.peer.is_some() { IconName::Server } else { IconName::FileText };
                list = list.child(div().id(("tree-menu-project", i)).flex().items_center().gap(SP_4).px(SP_4).py(SP_2).rounded(R_SM).cursor_pointer().hover(move |d| d.bg(c.hover))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.tree.menu = false;
                        this.tree.pick = None;
                        this.remote_browser = None;
                        this.select_project(&id, cx);
                        cx.notify();
                    }))
                    .child(Icon::new(icon).size(ICON_SM).flex_shrink_0().text_color(if on { c.accent } else { c.subtle }))
                    .child(div().flex_1().min_w_0().truncate().text_size(T_SM).text_color(c.fg).child(g.name.clone()))
                    .child(div().flex_shrink_0().text_size(T_XS).text_color(c.subtle).child(g.docs.len().to_string()))
                    .when(on, |d| d.child(Icon::new(IconName::Check).size(ICON_SM).flex_shrink_0().text_color(c.accent))));
            }
        }
        for (title, targets) in groups {
            list = list.child(div().px(SP_4).pt(SP_3).pb(SP_1).text_size(T_XS).text_color(c.subtle).child(title));
            for target in targets {
                let on = target == *current;
                let (name, root) = (target.name.clone(), winfer_core::folders::display(std::path::Path::new(&target.root)));
                let icon = if matches!(target.source, Source::Remote(_)) { IconName::Server } else { IconName::Folder };
                list = list.child(div().id(("tree-menu-item", n)).flex().items_center().gap(SP_4).px(SP_4).py(SP_2).rounded(R_SM).cursor_pointer().hover(move |d| d.bg(c.hover))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.tree_pick(target.clone(), cx)
                    }))
                    .child(Icon::new(icon).size(ICON_SM).flex_shrink_0().text_color(if on { c.accent } else { c.subtle }))
                    .child(div().flex_1().min_w_0().flex().flex_col()
                        .child(div().truncate().text_size(T_SM).text_color(c.fg).child(name))
                        .child(div().truncate().text_size(T_XS).text_color(c.subtle).child(root)))
                    .when(on, |d| d.child(Icon::new(IconName::Check).size(ICON_SM).flex_shrink_0().text_color(c.accent))));
                n += 1;
            }
        }
        let panel = div().w(px(260.0)).rounded(R_LG).border_1().border_color(c.border_strong).bg(c.float).shadow_lg().occlude()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                this.tree.menu = false;
                this.tree.menu_closed = Some(std::time::Instant::now());
                cx.notify();
            }))
            .child(list);
        div().absolute().top_full().left_0().child(deferred(anchored().snap_to_window_with_margin(px(8.0)).child(div().pt(SP_2).child(panel))).with_priority(10)).into_any_element()
    }
}
