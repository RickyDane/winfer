//! Context menus (port of `src/components/ContextMenu.tsx`): right-click menus in the sidebar,
//! the pane header's "…" menu and the worktree list. Where a menu goes is `place_menu`; one
//! taller than the window scrolls.

use crate::theme::T_XS;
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
    Choice { label: String, danger: bool, choices: Vec<MenuChoice> },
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
        Self::Choice { label: label.into(), danger: false, choices }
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

const MENU_WIDTH: f32 = 240.0;
// Every row has a fixed height, so the menu's height is known before it is laid out.
const ROW_H: f32 = 28.0;
const SEPARATOR_H: f32 = 9.0;
const TITLE_H: f32 = 26.0;
/// Padding and border, top and bottom.
const FRAME_H: f32 = 10.0;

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
        let mut list = div().id("context-menu").absolute().left(px(at.x)).top(px(at.y)).w(px(MENU_WIDTH)).max_h(px(at.max_h)).overflow_y_scroll().track_scroll(&menu.scroll).flex().flex_col().rounded_lg().border_1().border_color(c.edge).bg(c.raised).p(px(4.0))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation());
        if let Some(title) = &menu.title {
            list = list.child(div().h(px(TITLE_H)).flex_shrink_0().px_2().py_1().text_size(T_XS).text_color(c.subtle).truncate().child(title.clone()));
        }
        for (i, item) in menu.items.iter().enumerate() {
            list = match item {
                MenuItem::Separator => list.child(div().my(px((SEPARATOR_H - 1.0) / 2.0)).h(px(1.0)).flex_shrink_0().bg(c.border)),
                MenuItem::Item { label, hint, danger, disabled, look, .. } => {
                    let off = *disabled;
                    let badge = look.badge.clone().map(|b| menu_badge(c, b));
                    let tip = look.tip.clone();
                    let checked = look.checked;
                    list.child(
                        div().id(("menu-item", i)).h(px(ROW_H)).flex_shrink_0().flex().items_center().gap_2().rounded_md().px_2().text_xs()
                            .text_color(if *danger { c.danger } else { c.fg })
                            .when(off, |d| d.opacity(0.4))
                            .when(menu.active == Some(i), |d| d.bg(c.hover))
                            .when(!off, |d| d.cursor_pointer().on_mouse_move(cx.listener(move |this, _, _, cx| this.hover_menu_row(i, cx))))
                            .when_some(badge, |d, b| d.child(b))
                            .child(div().flex_1().truncate().child(label.clone()))
                            .when_some(hint.clone(), |d, h| d.child(div().text_size(T_XS).text_color(c.subtle).child(h)))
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
                MenuItem::Choice { label, danger, choices } if menu.choosing == Some(i) => {
                    // The step turned into its choices, side by side, in its own place.
                    let mut row = div().id(("menu-item", i)).h(px(ROW_H)).flex_shrink_0().flex().items_center().gap_1();
                    for (k, choice) in choices.iter().enumerate() {
                        let tip = choice.tip.clone();
                        let color = if choice.danger { c.danger } else { c.fg };
                        let on = menu.active == Some(i) && menu.choice == k;
                        row = row.child(
                            div().id(SharedString::from(format!("menu-choice-{i}-{k}"))).flex_1().min_w_0().h(px(26.0)).flex().items_center().justify_center().rounded_md().border_1()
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
                    let _ = (label, danger);
                    list.child(row)
                }
                MenuItem::Choice { label, danger, .. } => list.child(
                    div().id(("menu-item", i)).h(px(ROW_H)).flex_shrink_0().flex().items_center().gap_2().rounded_md().px_2().text_xs()
                        .text_color(if *danger { c.danger } else { c.fg })
                        .cursor_pointer()
                        .when(menu.active == Some(i), |d| d.bg(c.hover))
                        .on_mouse_move(cx.listener(move |this, _, _, cx| this.hover_menu_row(i, cx)))
                        .child(div().flex_1().truncate().child(label.clone()))
                        .child(Icon::new(IconName::ChevronRight).size(px(11.0)).text_color(c.subtle))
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
