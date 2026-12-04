//! Context menus (port of `src/components/ContextMenu.tsx`): right-click menus in the sidebar,
//! the pane header's "…" menu and the worktree list.

use super::commands::Command;
use super::*;
use gpui_kit::component::tooltip::Tooltip;
use std::rc::Rc;

pub(super) type MenuRun = Rc<dyn Fn(&mut Root, &mut Window, &mut Context<Root>)>;

#[derive(Clone)]
pub(super) enum MenuItem {
    Item { label: String, hint: Option<String>, danger: bool, disabled: bool, run: MenuRun },
    /// A step that asks how: clicked, it turns in place into its choices side by side (the
    /// menu stays open); a choice runs and closes the menu.
    Choice { label: String, danger: bool, choices: Vec<MenuChoice> },
    Separator,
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
        Self::Item { label: label.into(), hint: None, danger: false, disabled: false, run: Rc::new(run) }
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
}

const MENU_WIDTH: f32 = 240.0;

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
        self.menu = Some(OpenMenu { at, title, items: tidy(items), choosing: None });
        cx.notify();
    }

    pub(super) fn close_menu(&mut self, cx: &mut Context<Self>) -> bool {
        let open = self.menu.take().is_some();
        cx.notify();
        open
    }

    pub(super) fn copy_with_toast(&mut self, text: String, cx: &mut Context<Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        self.toast("Copied to the clipboard", cx);
    }

    pub(super) fn render_menu(&self, c: &Colors, window: &Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let menu = self.menu.as_ref()?;
        let c = *c;
        let viewport = window.viewport_size();
        let height = menu.items.iter().map(|i| if matches!(i, MenuItem::Separator) { 9.0 } else { 28.0 }).sum::<f32>() + if menu.title.is_some() { 30.0 } else { 8.0 };
        // Kept on screen: flipped left or up when it would run off an edge.
        let x = (menu.at.x / px(1.0)).min(viewport.width / px(1.0) - MENU_WIDTH - 8.0).max(8.0);
        let y = (menu.at.y / px(1.0)).min(viewport.height / px(1.0) - height - 8.0).max(8.0);
        let mut list = div().id("context-menu").absolute().left(px(x)).top(px(y)).w(px(MENU_WIDTH)).flex().flex_col().rounded_lg().border_1().border_color(c.edge).bg(c.raised).p_1()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation());
        if let Some(title) = &menu.title {
            list = list.child(div().px_2().py_1().text_size(px(11.0)).text_color(c.subtle).truncate().child(title.clone()));
        }
        for (i, item) in menu.items.iter().enumerate() {
            list = match item {
                MenuItem::Separator => list.child(div().my_1().h(px(1.0)).bg(c.border)),
                MenuItem::Item { label, hint, danger, disabled, .. } => {
                    let off = *disabled;
                    list.child(
                        div().id(("menu-item", i)).flex().items_center().gap_2().rounded_md().px_2().py_1p5().text_xs()
                            .text_color(if *danger { c.danger } else { c.fg })
                            .when(off, |d| d.opacity(0.4))
                            .when(!off, |d| d.cursor_pointer().hover(move |d| d.bg(c.hover)))
                            .child(div().flex_1().truncate().child(label.clone()))
                            .when_some(hint.clone(), |d, h| d.child(div().text_size(px(11.0)).text_color(c.subtle).child(h)))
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
                    let mut row = div().id(("menu-item", i)).flex().items_center().gap_1().py_0p5();
                    for (k, choice) in choices.iter().enumerate() {
                        let tip = choice.tip.clone();
                        let color = if choice.danger { c.danger } else { c.fg };
                        row = row.child(
                            div().id(SharedString::from(format!("menu-choice-{i}-{k}"))).flex_1().min_w_0().h(px(26.0)).flex().items_center().justify_center().rounded_md().border_1()
                                .border_color(if choice.danger { Hsla { a: 0.4, ..c.danger } } else { c.edge })
                                .bg(if choice.danger { Hsla { a: 0.08, ..c.danger } } else { c.panel })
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
                    div().id(("menu-item", i)).flex().items_center().gap_2().rounded_md().px_2().py_1p5().text_xs()
                        .text_color(if *danger { c.danger } else { c.fg })
                        .cursor_pointer().hover(move |d| d.bg(c.hover))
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

#[cfg(test)]
mod tests {
    use super::{MenuChoice, MenuItem, OpenMenu, Pressed, tidy};
    use gpui_kit::{point, px};

    fn menu() -> OpenMenu {
        let items = vec![
            MenuItem::run("Open", |_, _, _| {}),
            MenuItem::run("Off", |_, _, _| {}).disabled(true),
            MenuItem::Separator,
            MenuItem::choice("Close task", vec![MenuChoice::new("Remove agents", |_, _, _| {}).danger(), MenuChoice::new("Keep agents", |_, _, _| {})]).danger(),
        ];
        OpenMenu { at: point(px(0.0), px(0.0)), title: None, items: tidy(items), choosing: None }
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
