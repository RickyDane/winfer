//! Context menus (port of `src/components/ContextMenu.tsx`): right-click menus in the sidebar,
//! the pane header's "…" menu and the worktree list. Where a menu goes is `place_menu`; one
//! taller than the window scrolls.

use crate::theme::{ICON_SM, blend, R_LG, R_SM, T_SM, T_XS};
use super::commands::Command;
use crate::ui::menu_place::{place_menu, step_row};
use super::*;
use gpui_kit::component::tooltip::Tooltip;
use std::rc::Rc;

pub(super) type MenuRun = Rc<dyn Fn(&mut Root, &mut Window, &mut Context<Root>)>;

#[derive(Clone)]
pub(super) enum MenuItem {
    Item { label: String, hint: Option<String>, danger: bool, disabled: bool, run: MenuRun, look: ItemLook },
    /// A step that asks how: clicked, it turns in place into its choices side by side (the
    /// menu stays open); a choice runs and closes the menu.
    Choice { label: String, danger: bool, choices: Vec<MenuChoice>, icon: Option<IconName> },
    Separator,
}

/// What a row may show besides its label: a leading badge, a checkmark, a tooltip.
#[derive(Clone, Default)]
pub(super) struct ItemLook {
    pub badge: Option<Badge>,
    pub checked: bool,
    pub tip: Option<String>,
}

/// The small square before a row's label.
#[derive(Clone)]
pub(super) enum Badge {
    /// A workspace's monogram on its own colour.
    Monogram(String),
    /// "No project".
    NoProject,
    /// "All projects".
    All,
    /// A paired machine, with whether it's reachable.
    Machine(bool),
    /// A plain icon, no tile.
    Icon(Icon),
}

/// One of a `MenuItem::Choice`'s buttons.
#[derive(Clone)]
pub(super) struct MenuChoice {
    pub label: String,
    pub tip: Option<String>,
    pub danger: bool,
    pub run: MenuRun,
}

impl MenuChoice {
    pub fn new(label: impl Into<String>, run: impl Fn(&mut Root, &mut Window, &mut Context<Root>) + 'static) -> Self {
        Self { label: label.into(), tip: None, danger: false, run: Rc::new(run) }
    }

    pub fn tip(mut self, tip: impl Into<String>) -> Self {
        self.tip = Some(tip.into());
        self
    }

    pub fn danger(mut self) -> Self {
        self.danger = true;
        self
    }
}

/// What a click on a menu row does.
pub(super) enum Pressed {
    /// Close the menu and run this.
    Run(MenuRun),
    /// Stay open, the row showing its choices.
    Choose,
    Nothing,
}

impl OpenMenu {
    /// A click on row `i`: an item runs; a choice turns into its buttons (a second click on it
    /// folds them back).
    pub fn press(&mut self, i: usize) -> Pressed {
        match self.items.get(i) {
            Some(MenuItem::Item { disabled: false, run, .. }) => Pressed::Run(run.clone()),
            Some(MenuItem::Choice { .. }) => {
                self.choosing = if self.choosing == Some(i) { None } else { Some(i) };
                Pressed::Choose
            }
            _ => Pressed::Nothing,
        }
    }

    fn selectable(&self, i: usize) -> bool {
        matches!(self.items.get(i), Some(MenuItem::Item { disabled: false, .. } | MenuItem::Choice { .. }))
    }

    /// Moves the selection and scrolls it into view.
    fn select(&mut self, i: Option<usize>) {
        let Some(i) = i else { return };
        self.active = Some(i);
        // The title is the list's first child.
        self.scroll.scroll_to_item(i + usize::from(self.title.is_some()));
    }

    /// A key while the menu is open. None: not one of the menu's keys.
    pub fn key(&mut self, key: &str) -> Option<Pressed> {
        let len = self.items.len();
        let buttons = match self.choosing.and_then(|i| self.items.get(i)) {
            Some(MenuItem::Choice { choices, .. }) if self.choosing == self.active => choices.len(),
            _ => 0,
        };
        match key {
            "down" | "up" => {
                let next = step_row(len, self.active, if key == "down" { 1 } else { -1 }, |i| self.selectable(i));
                self.choosing = None;
                self.select(next);
            }
            "home" => self.select(step_row(len, None, 1, |i| self.selectable(i))),
            "end" => self.select(step_row(len, None, -1, |i| self.selectable(i))),
            "left" | "right" if buttons > 0 => {
                self.choice = if key == "right" { (self.choice + 1).min(buttons - 1) } else if self.choice == 0 {
                    self.choosing = None;
                    0
                } else {
                    self.choice - 1
                };
            }
            "left" => {}
            "right" | "enter" | "space" => {
                let Some(i) = self.active else { return Some(Pressed::Nothing) };
                if buttons > 0 {
                    return Some(self.pick(i, self.choice).map_or(Pressed::Nothing, Pressed::Run));
                }
                if key == "right" && !matches!(self.items.get(i), Some(MenuItem::Choice { .. })) {
                    return Some(Pressed::Nothing);
                }
                self.choice = 0;
                return Some(self.press(i));
            }
            _ => return None,
        }
        Some(Pressed::Choose)
    }

    /// A click on choice `k` of row `i`.
    pub fn pick(&self, i: usize, k: usize) -> Option<MenuRun> {
        match self.items.get(i) {
            Some(MenuItem::Choice { choices, .. }) if self.choosing == Some(i) => choices.get(k).map(|c| c.run.clone()),
            _ => None,
        }
    }
}

impl MenuItem {
    pub fn run(label: impl Into<String>, run: impl Fn(&mut Root, &mut Window, &mut Context<Root>) + 'static) -> Self {
        Self::Item { label: label.into(), hint: None, danger: false, disabled: false, run: Rc::new(run), look: ItemLook::default() }
    }

    pub fn command(label: impl Into<String>, command: Command) -> Self {
        Self::run(label, move |this, window, cx| this.execute(command.clone(), window, cx))
    }

    pub fn commands(label: impl Into<String>, commands: Vec<Command>) -> Self {
        Self::run(label, move |this, window, cx| {
            for c in &commands {
                this.execute(c.clone(), window, cx);
            }
        })
    }

    pub fn hint(mut self, keys: Option<String>) -> Self {
        if let Self::Item { hint, .. } = &mut self {
            *hint = keys;
        }
        self
    }

    pub fn danger(mut self) -> Self {
        if let Self::Item { danger, .. } | Self::Choice { danger, .. } = &mut self {
            *danger = true;
        }
        self
    }

    pub fn choice(label: impl Into<String>, choices: Vec<MenuChoice>) -> Self {
        Self::Choice { label: label.into(), danger: false, choices, icon: None }
    }

    pub fn badge(mut self, badge: Badge) -> Self {
        if let Self::Item { look, .. } = &mut self {
            look.badge = Some(badge);
        }
        self
    }

    /// Shows a checkmark when `on`.
    pub fn checked(mut self, on: bool) -> Self {
        if let Self::Item { look, .. } = &mut self {
            look.checked = on;
        }
        self
    }

    pub fn tip(mut self, tip: Option<String>) -> Self {
        if let Self::Item { look, .. } = &mut self {
            look.tip = tip;
        }
        self
    }

    pub fn disabled(mut self, off: bool) -> Self {
        if let Self::Item { disabled, .. } = &mut self {
            *disabled = off;
        }
        self
    }
}

pub(super) struct OpenMenu {
    pub at: Point<Pixels>,
    pub title: Option<String>,
    pub items: Vec<MenuItem>,
    /// The `Choice` row showing its buttons.
    pub choosing: Option<usize>,
    /// The row the keyboard (or the pointer) is on.
    pub active: Option<usize>,
    /// The button of the `choosing` row the keyboard is on.
    pub choice: usize,
    pub scroll: ScrollHandle,
    /// Takes the menu's keys before the focused view's bindings do, as long as it is open.
    pub _keys: Option<Subscription>,
}

pub(super) const MENU_WIDTH: f32 = 248.0;
// Every row has a fixed height, so the menu's height is known before it is laid out.
const ROW_H: f32 = 28.0;
const SEPARATOR_H: f32 = 11.0;
const TITLE_H: f32 = 28.0;
const PAD: f32 = 5.0;
/// Padding and border, top and bottom.
const FRAME_H: f32 = 2.0 * (PAD + 1.0);

/// The parts of a thread's or pane's menu, top to bottom.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Group {
    /// Where to see it.
    View,
    /// The agent itself.
    Agent,
    /// What it changed.
    Changes,
    /// Its folder.
    Files,
    /// Putting it away, the final step last.
    Away,
}

/// The known steps: how their label starts, their icon and group. `arrange` puts a menu's steps
/// in this order. The longest match wins, so "Open" is only what no other entry names.
const STEPS: &[(&str, IconName, Group)] = &[
    ("Open", IconName::ArrowUpRight, Group::View),
    ("Focus", IconName::ArrowUpRight, Group::View),
    ("Open thread", IconName::MessageSquare, Group::View),
    ("Open full thread", IconName::MessageSquare, Group::View),
    ("Back to Main", IconName::ArrowLeft, Group::View),
    ("Open main chat", IconName::MessageSquareText, Group::View),
    ("Open pane", IconName::AppWindow, Group::View),
    ("Pop out", IconName::ExternalLink, Group::View),
    ("Show in overview", IconName::LayoutGrid, Group::View),
    ("Show in Overview", IconName::LayoutGrid, Group::View),
    ("Show in its workspace", IconName::LayoutDashboard, Group::View),
    ("Show all", IconName::LayoutDashboard, Group::View),
    ("Zoom", IconName::Maximize2, Group::View),
    ("Restore tile", IconName::Minimize2, Group::View),
    ("Split right", IconName::Columns2, Group::View),
    ("Fold back into thread", IconName::Undo2, Group::View),
    ("Remove from group", IconName::Unlink, Group::View),
    ("Approve", IconName::Check, Group::Agent),
    ("Decline", IconName::CircleX, Group::Agent),
    ("Interrupt", IconName::CircleStop, Group::Agent),
    ("Restart agent", IconName::RotateCw, Group::Agent),
    ("Change model", IconName::Cpu, Group::Agent),
    ("Convert", IconName::Bot, Group::Agent),
    ("Rename", IconName::Pencil, Group::Agent),
    ("Reset name", IconName::RotateCcw, Group::Agent),
    ("Pane note", IconName::StickyNote, Group::Agent),
    ("Show changes", IconName::Diff, Group::Changes),
    ("Open its review", IconName::GitPullRequest, Group::Changes),
    ("Merge", IconName::GitMerge, Group::Changes),
    ("Open in code editor", IconName::Code, Group::Files),
    ("Reveal", IconName::FolderOpen, Group::Files),
    ("Open worktree", IconName::FolderOpen, Group::Files),
    ("Show worktree", IconName::FolderOpen, Group::Files),
    ("Show in Explorer", IconName::FolderOpen, Group::Files),
    ("Show in file manager", IconName::FolderOpen, Group::Files),
    ("Browse files", IconName::FolderOpen, Group::Files),
    ("Copy", IconName::Copy, Group::Files),
    ("Settle", IconName::CircleCheck, Group::Away),
    ("Move out of settled", IconName::Undo2, Group::Away),
    ("Archive", IconName::Archive, Group::Away),
    ("Restore from archive", IconName::ArchiveRestore, Group::Away),
    ("Discard worktree", IconName::Trash, Group::Away),
    ("Remove", IconName::Trash, Group::Away),
    ("Delete", IconName::Trash, Group::Away),
    ("Forget", IconName::Trash, Group::Away),
    ("Close", IconName::Close, Group::Away),
    // Only in the workspace, worktree and machine menus, which keep their own order.
    ("New", IconName::Plus, Group::View),
    ("New worktree", IconName::GitBranch, Group::View),
    ("New workspace", IconName::FolderPlus, Group::View),
    ("Open a shell here", IconName::SquareTerminal, Group::View),
    ("Open terminal", IconName::SquareTerminal, Group::View),
    ("Open an agent here", IconName::Bot, Group::View),
    ("Resume", IconName::RotateCw, Group::View),
    ("Show branches", IconName::GitBranch, Group::View),
    ("Hide branches", IconName::GitBranch, Group::View),
    ("Give every new agent a worktree", IconName::FolderGit2, Group::View),
    ("Stop giving new agents a worktree", IconName::FolderGit2, Group::View),
    ("Show its browser", IconName::Globe, Group::View),
    ("Machine details", IconName::Server, Group::View),
    ("Notifications", IconName::Bell, Group::View),
    ("Update", IconName::CircleArrowUp, Group::View),
    ("Select", IconName::ListChecks, Group::View),
];

/// The entry of `STEPS` for a label, matched by whole words.
fn step_of(label: &str) -> Option<usize> {
    let starts = |key: &str| label.strip_prefix(key).is_some_and(|rest| !rest.starts_with(char::is_alphanumeric));
    (0..STEPS.len()).filter(|&i| starts(STEPS[i].0)).max_by_key(|&i| STEPS[i].0.len())
}

/// Gives the known steps their icons (one set by hand stays). For menus of actions, not for
/// pickers whose labels are names.
pub(super) fn with_icons(mut items: Vec<MenuItem>) -> Vec<MenuItem> {
    for item in &mut items {
        match item {
            MenuItem::Item { label, look, .. } if look.badge.is_none() => {
                look.badge = step_of(label).map(|i| Badge::Icon(Icon::new(STEPS[i].1)));
            }
            MenuItem::Choice { label, icon, .. } if icon.is_none() => *icon = step_of(label).map(|i| STEPS[i].1),
            _ => {}
        }
    }
    items
}

/// A thread's or pane's menu in its one layout, wherever it opens and whatever added the steps:
/// the groups in order with a line between them, every step with its icon.
pub(super) fn arrange(items: Vec<MenuItem>) -> Vec<MenuItem> {
    // A step not listed goes at the end of the agent's own.
    let unknown = STEPS.iter().rposition(|s| s.2 == Group::Agent).unwrap_or(0);
    let mut steps: Vec<(usize, MenuItem)> = items
        .into_iter()
        .filter_map(|item| match &item {
            MenuItem::Item { label, .. } | MenuItem::Choice { label, .. } => Some((step_of(label).unwrap_or(unknown), item)),
            MenuItem::Separator => None,
        })
        .collect();
    steps.sort_by_key(|(at, _)| (STEPS[*at].2 as usize, *at));
    let mut out = Vec::new();
    let mut last = None;
    for (at, item) in steps {
        let group = STEPS[at].2;
        if last.is_some_and(|l| l != group) {
            out.push(MenuItem::Separator);
        }
        last = Some(group);
        out.push(item);
    }
    with_icons(out)
}

/// Separators only between groups: none first, last or twice in a row.
pub(super) fn tidy(items: Vec<MenuItem>) -> Vec<MenuItem> {
    let mut out: Vec<MenuItem> = Vec::new();
    for item in items {
        if matches!(item, MenuItem::Separator) && (out.is_empty() || matches!(out.last(), Some(MenuItem::Separator))) {
            continue;
        }
        out.push(item);
    }
    while matches!(out.last(), Some(MenuItem::Separator)) {
        out.pop();
    }
    out
}

impl Root {
    pub(super) fn open_menu(&mut self, at: Point<Pixels>, title: Option<String>, items: Vec<MenuItem>, cx: &mut Context<Self>) {
        let root = cx.weak_entity();
        let keys = cx.intercept_keystrokes(move |event, window, cx| {
            if event.keystroke.modifiers.modified() {
                return;
            }
            let handled = root.update(cx, |this, cx| this.menu_keystroke(&event.keystroke.key, window, cx));
            if handled.unwrap_or(false) {
                cx.stop_propagation();
            }
        });
        self.menu = Some(OpenMenu { at, title, items: tidy(items), choosing: None, active: None, choice: 0, scroll: ScrollHandle::new(), _keys: Some(keys) });
        cx.notify();
    }

    pub(super) fn close_menu(&mut self, cx: &mut Context<Self>) -> bool {
        let open = self.menu.take().is_some();
        cx.notify();
        open
    }

    fn menu_keystroke(&mut self, key: &str, window: &mut Window, cx: &mut Context<Self>) -> bool {
        // The menu is in the main window, not the browser's own.
        if self.menu.is_none() || self.panel_windows.values().any(|w| *w == window.window_handle()) {
            return false;
        }
        if key == "escape" {
            return self.close_menu(cx);
        }
        let Some(pressed) = self.menu.as_mut().and_then(|m| m.key(key)) else { return false };
        if let Pressed::Run(run) = pressed {
            self.menu = None;
            run(self, window, cx);
        }
        cx.notify();
        true
    }

    pub(super) fn copy_with_toast(&mut self, text: String, cx: &mut Context<Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        self.toast("Copied to the clipboard", cx);
    }

    fn hover_menu_row(&mut self, i: usize, cx: &mut Context<Self>) {
        if let Some(m) = self.menu.as_mut().filter(|m| m.active != Some(i)) {
            m.active = Some(i);
            cx.notify();
        }
    }

    pub(super) fn render_menu(&self, c: &Colors, window: &Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let menu = self.menu.as_ref()?;
        let c = *c;
        let viewport = window.viewport_size();
        let height = menu.items.iter().map(|i| if matches!(i, MenuItem::Separator) { SEPARATOR_H } else { ROW_H }).sum::<f32>() + if menu.title.is_some() { TITLE_H } else { 0.0 } + FRAME_H;
        let at = place_menu((menu.at.x / px(1.0), menu.at.y / px(1.0)), (MENU_WIDTH, height), (viewport.width / px(1.0), viewport.height / px(1.0)));
        let mut list = div().id("context-menu").absolute().left(px(at.x)).top(px(at.y)).w(px(MENU_WIDTH)).max_h(px(at.max_h)).overflow_y_scroll().track_scroll(&menu.scroll).flex().flex_col().rounded(R_LG).border_1().border_color(c.edge).bg(c.raised).p(px(PAD)).shadow_lg()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation());
        if let Some(title) = &menu.title {
            list = list.child(div().h(px(TITLE_H)).flex_shrink_0().flex().items_center().px_2().text_size(T_XS).font_weight(FontWeight::MEDIUM).text_color(c.muted).child(div().min_w_0().truncate().child(title.clone())));
        }
        // With icons in the menu, the labels line up: a row without one keeps its place free.
        let column = menu.items.iter().any(|i| matches!(i, MenuItem::Item { look: ItemLook { badge: Some(_), .. }, .. } | MenuItem::Choice { icon: Some(_), .. }));
        for (i, item) in menu.items.iter().enumerate() {
            let active = menu.active == Some(i);
            list = match item {
                MenuItem::Separator => list.child(div().my(px((SEPARATOR_H - 1.0) / 2.0)).mx_2().h(px(1.0)).flex_shrink_0().bg(c.border)),
                MenuItem::Item { label, hint, danger, disabled, look, .. } => {
                    let off = *disabled;
                    let badge = look.badge.clone().map(|b| match b {
                        Badge::Icon(icon) => row_icon(c, icon, *danger, active),
                        b => menu_badge(c, b),
                    });
                    let badge = badge.or_else(|| column.then(|| div().size(px(16.0)).flex_shrink_0()));
                    let tip = look.tip.clone();
                    let checked = look.checked;
                    list.child(
                        div().id(("menu-item", i)).h(px(ROW_H)).flex_shrink_0().flex().items_center().gap_2().rounded(R_SM).px_2().text_size(T_SM)
                            .text_color(if *danger { c.danger } else { c.fg })
                            .when(off, |d| d.opacity(0.4))
                            .when(active, |d| d.bg(row_fill(c, *danger)))
                            .when(!off, |d| d.cursor_pointer().on_mouse_move(cx.listener(move |this, _, _, cx| this.hover_menu_row(i, cx))))
                            .when_some(badge, |d, b| d.child(b))
                            .child(div().flex_1().min_w_0().truncate().child(label.clone()))
                            .when_some(hint.clone(), |d, h| d.child(div().flex_shrink_0().text_size(T_XS).text_color(c.subtle).child(h)))
                            .when(checked, |d| d.child(Icon::new(IconName::Check).size(px(12.0)).flex_shrink_0().text_color(c.accent)))
                            .when_some(tip, |d, tip| d.tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx)))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                let Some(Pressed::Run(run)) = this.menu.as_mut().map(|m| m.press(i)) else { return };
                                this.menu = None;
                                run(this, window, cx);
                                cx.notify();
                            })),
                    )
                }
                MenuItem::Choice { choices, .. } if menu.choosing == Some(i) => {
                    // The step turned into its choices, side by side, in its own place.
                    let mut row = div().id(("menu-item", i)).h(px(ROW_H)).flex_shrink_0().flex().items_center().gap_1();
                    for (k, choice) in choices.iter().enumerate() {
                        let tip = choice.tip.clone();
                        let color = if choice.danger { c.danger } else { c.fg };
                        let on = menu.active == Some(i) && menu.choice == k;
                        row = row.child(
                            div().id(SharedString::from(format!("menu-choice-{i}-{k}"))).flex_1().min_w_0().h(px(26.0)).flex().items_center().justify_center().rounded(R_SM).border_1()
                                .border_color(if choice.danger { Hsla { a: 0.4, ..c.danger } } else { c.edge })
                                .bg(if choice.danger { Hsla { a: 0.08, ..c.danger } } else { c.panel })
                                .when(on, |d| d.border_color(color))
                                .text_xs().font_weight(FontWeight::MEDIUM).text_color(color).cursor_pointer()
                                .hover(move |d| d.bg(if color == c.danger { Hsla { a: 0.16, ..c.danger } } else { c.hover }))
                                .when_some(tip, |d, tip| d.tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx)))
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    let Some(run) = this.menu.as_ref().and_then(|m| m.pick(i, k)) else { return };
                                    this.menu = None;
                                    run(this, window, cx);
                                    cx.notify();
                                }))
                                .child(div().truncate().child(choice.label.clone())),
                        );
                    }
                    list.child(row)
                }
                MenuItem::Choice { label, danger, icon, .. } => list.child(
                    div().id(("menu-item", i)).h(px(ROW_H)).flex_shrink_0().flex().items_center().gap_2().rounded(R_SM).px_2().text_size(T_SM)
                        .text_color(if *danger { c.danger } else { c.fg })
                        .cursor_pointer()
                        .when(active, |d| d.bg(row_fill(c, *danger)))
                        .on_mouse_move(cx.listener(move |this, _, _, cx| this.hover_menu_row(i, cx)))
                        .when(column, |d| d.child(match icon {
                            Some(icon) => row_icon(c, Icon::new(*icon), *danger, active),
                            None => div().size(px(16.0)).flex_shrink_0(),
                        }))
                        .child(div().flex_1().min_w_0().truncate().child(label.clone()))
                        .child(Icon::new(IconName::ChevronRight).size(px(12.0)).flex_shrink_0().text_color(c.subtle))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(m) = this.menu.as_mut() {
                                m.press(i);
                            }
                            cx.notify();
                        })),
                ),
            };
        }
        Some(
            div().id("menu-backdrop").absolute().size_full().occlude()
                .on_mouse_down(MouseButton::Left, cx.listener(|this, _, _, cx| {
                    this.close_menu(cx);
                }))
                .on_mouse_down(MouseButton::Right, cx.listener(|this, _, _, cx| {
                    this.close_menu(cx);
                }))
                .child(list)
                .into_any_element(),
        )
    }
}

/// The active row's fill, mixed from the menu's own surface: `c.hover` hardly differs from it in
/// the dark themes.
fn row_fill(c: Colors, danger: bool) -> Hsla {
    if danger { c.soft(c.danger) } else { blend(c.raised, c.fg, if c.light { 0.07 } else { 0.1 }) }
}

/// A row's plain icon: quiet until the row is active, red for a step that removes something.
fn row_icon(c: Colors, icon: Icon, danger: bool, active: bool) -> Div {
    let color = if danger { c.danger } else if active { c.fg } else { c.muted };
    div().size(px(16.0)).flex_shrink_0().flex().items_center().justify_center().child(icon.size(ICON_SM).text_color(color))
}

/// The 16px badge before a row: a monogram tile in the workspace's colour, like the sidebar's cards.
fn menu_badge(c: Colors, badge: Badge) -> Div {
    let tile = div().size(px(16.0)).flex_shrink_0().flex().items_center().justify_center().rounded(px(4.0));
    match badge {
        Badge::Monogram(name) => {
            let color = hsla(super::sidebar::name_hue(&name) / 360.0, 0.65, 0.62, 1.0);
            tile.bg(Hsla { a: 0.18, ..color }).text_size(px(9.0)).font_weight(FontWeight::BOLD).text_color(color).child(super::sidebar::monogram(&name))
        }
        Badge::NoProject => tile.bg(c.hover).child(Icon::new(IconName::Sparkles).size(px(10.0)).text_color(c.muted)),
        Badge::All => tile.bg(c.hover).child(Icon::new(IconName::Layers).size(px(10.0)).text_color(c.muted)),
        Badge::Icon(icon) => tile.text_color(c.muted).child(icon.size(px(14.0))),
        Badge::Machine(up) => tile.relative().bg(c.hover)
            .child(Icon::new(IconName::Server).size(px(10.0)).text_color(if up { c.fg } else { c.subtle }))
            .child(div().absolute().right(px(-2.0)).bottom(px(-2.0)).size(px(6.0)).rounded_full().bg(if up { c.success } else { c.subtle })),
    }
}

#[cfg(test)]
mod tests {
    use super::{MenuChoice, MenuItem, OpenMenu, Pressed, tidy};
    use gpui_kit::{ScrollHandle, point, px};

    fn menu() -> OpenMenu {
        let items = vec![
            MenuItem::run("Open", |_, _, _| {}),
            MenuItem::run("Off", |_, _, _| {}).disabled(true),
            MenuItem::Separator,
            MenuItem::choice("Close task", vec![MenuChoice::new("Remove agents", |_, _, _| {}).danger(), MenuChoice::new("Keep agents", |_, _, _| {})]).danger(),
        ];
        OpenMenu { at: point(px(0.0), px(0.0)), title: None, items: tidy(items), choosing: None, active: None, choice: 0, scroll: ScrollHandle::new(), _keys: None }
    }

    #[test]
    fn keys_move_over_what_can_be_pressed_and_reach_the_choices() {
        let mut m = menu();
        m.key("down");
        assert_eq!(m.active, Some(0));
        // Past the disabled row and the separator.
        m.key("down");
        assert_eq!(m.active, Some(3));
        m.key("down");
        assert_eq!(m.active, Some(0));
        m.key("up");
        assert!(matches!(m.key("enter"), Some(Pressed::Choose)));
        assert_eq!(m.choosing, Some(3));
        m.key("right");
        assert_eq!(m.choice, 1);
        assert!(matches!(m.key("enter"), Some(Pressed::Run(_))));
        m.key("left");
        m.key("left");
        assert_eq!(m.choosing, None);
        assert!(m.key("a").is_none());
    }

    #[test]
    fn a_threads_menu_has_one_order_whatever_added_its_steps() {
        let step = |l: &str| MenuItem::run(l, |_, _, _| {});
        let items = super::arrange(vec![
            step("Open thread"), step("Archive"), step("Convert to WinferCode"), step("Rename…"), MenuItem::Separator, step("Something new"), step("Interrupt"), step("Merge into main…"), step("Show changes"),
            MenuItem::choice("Copy", Vec::new()), step("Open in code editor"), step("Close").danger(), MenuItem::Separator, step("Settle"), step("Open api's pane"),
        ]);
        let labels: Vec<&str> = items
            .iter()
            .map(|i| match i {
                MenuItem::Item { label, .. } | MenuItem::Choice { label, .. } => label.as_str(),
                MenuItem::Separator => "-",
            })
            .collect();
        assert_eq!(labels, [
            "Open api's pane", "Open thread", "-", "Interrupt", "Convert to WinferCode", "Rename…", "Something new", "-", "Show changes", "Merge into main…", "-", "Open in code editor", "Copy", "-", "Settle", "Archive", "Close",
        ]);
        // Whole words only, and the most specific entry.
        assert!(super::step_of("Openrouter").is_none());
        assert_eq!(super::step_of("Open worktree in Finder").map(|i| super::STEPS[i].0), Some("Open worktree"));
    }

    #[test]
    fn a_filter_row_carries_its_badge_check_and_tip_and_the_keyboard_runs_it() {
        use super::{Badge, ItemLook};
        let row = MenuItem::run("MARGO", |_, _, _| {}).badge(Badge::Monogram("MARGO".into())).checked(true).tip(Some("git: main".into()));
        let MenuItem::Item { look: ItemLook { badge, checked, tip }, .. } = &row else { panic!("an item") };
        assert!(matches!(badge, Some(Badge::Monogram(n)) if n == "MARGO") && *checked && tip.as_deref() == Some("git: main"));
        let plain = MenuItem::run("All projects", |_, _, _| {});
        assert!(matches!(&plain, MenuItem::Item { look, .. } if look.badge.is_none() && !look.checked && look.tip.is_none()));
        let mut m = OpenMenu { at: point(px(0.0), px(0.0)), title: None, items: tidy(vec![plain, row]), choosing: None, active: None, choice: 0, scroll: ScrollHandle::new(), _keys: None };
        m.key("down");
        m.key("down");
        assert_eq!(m.active, Some(1));
        assert!(matches!(m.key("enter"), Some(Pressed::Run(_))));
    }

    #[test]
    fn a_choice_turns_into_its_buttons_before_anything_runs() {
        let mut m = menu();
        // Its buttons aren't there until the step is clicked.
        assert!(m.pick(3, 0).is_none());
        assert!(matches!(m.press(3), Pressed::Choose));
        assert_eq!(m.choosing, Some(3));
        assert!(m.pick(3, 0).is_some() && m.pick(3, 1).is_some());
        assert!(m.pick(3, 2).is_none());
        // Clicked again, it folds back.
        assert!(matches!(m.press(3), Pressed::Choose));
        assert_eq!(m.choosing, None);
        assert!(m.pick(3, 1).is_none());
    }

    #[test]
    fn items_run_at_once_and_disabled_ones_and_separators_do_nothing() {
        let mut m = menu();
        assert!(matches!(m.press(0), Pressed::Run(_)));
        assert!(matches!(m.press(1), Pressed::Nothing));
        assert!(matches!(m.press(2), Pressed::Nothing));
        assert!(matches!(m.press(9), Pressed::Nothing));
        assert_eq!(m.choosing, None);
        match &m.items[3] {
            MenuItem::Choice { danger, choices, .. } => {
                assert!(*danger);
                assert_eq!(choices.iter().map(|c| (c.label.as_str(), c.danger)).collect::<Vec<_>>(), vec![("Remove agents", true), ("Keep agents", false)]);
            }
            _ => panic!("the close step is a choice"),
        }
    }
}
