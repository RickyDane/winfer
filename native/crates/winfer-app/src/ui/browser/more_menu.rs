//! The toolbar's "⋯" menu: what isn't needed on every page, so the address keeps its room. And the
//! menu of a right-clicked tab.

use gpui_kit::assets::IconName;
use gpui_kit::component::{Icon, Sizable};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;

use super::{BrowserPanel, ToggleWindow};
use crate::theme::{Colors, R_MD, R_SM, SP_2, SP_4, T_SM, T_XS};

const WIDTH: f32 = 230.0;
const TAB_MENU_WIDTH: f32 = 160.0;

/// The menu of a tab, where it was right-clicked.
pub(super) struct TabMenu {
    pub workspace: String,
    pub tab: String,
    pub at: Point<Pixels>,
}

/// What a row shows at its right end.
enum End {
    None,
    /// On right now.
    Check,
    Errors(usize),
}

impl BrowserPanel {
    pub(super) fn toggle_more_menu(&mut self, cx: &mut Context<Self>) {
        self.more_open = !self.more_open;
        // For Escape, which closes it.
        self.wants_focus |= self.more_open;
        cx.notify();
    }

    /// The menu under its button, over the page; a press beside it closes it.
    pub(super) fn render_more_menu(&self, c: Colors, window: &Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.more_open {
            return None;
        }
        let mobile = self.is_mobile();
        let sized = self.active().is_some_and(|(_, t)| self.sizes.contains_key(&t.id));
        let certs_off = self.workspace.as_ref().is_some_and(|w| self.invalid_certs.contains(w));
        let checked = |on: bool| if on { End::Check } else { End::None };
        let console = match self.console_errors() {
            0 => checked(self.console_open),
            n => End::Errors(n),
        };
        let viewport = window.viewport_size();
        let button = self.more_button.get();
        let left = (button.right() - px(WIDTH)).max(px(8.0));
        let top = button.bottom() + px(4.0);
        let line = || div().my(px(4.0)).mx(SP_4).h(px(1.0)).flex_shrink_0().bg(c.border);
        let menu = popup("browser-more-menu", point(left, top), WIDTH, viewport, c)
            .child(row("more-bookmarks", IconName::Bookmark, "Bookmarks", checked(self.bookmarks_open), c, cx, |this, _| this.bookmarks_open = !this.bookmarks_open))
            .child(row("more-console", IconName::Code, "Console", console, c, cx, |this, _| this.console_open = !this.console_open))
            .child(line())
            .child(row("more-device", IconName::Smartphone, "Mobile view", checked(mobile), c, cx, move |this, cx| this.set_device(!mobile, cx)))
            .when(sized, |d| d.child(row("more-fit", IconName::Proportions, if mobile { "Back to the phone size" } else { "Fit the page to the panel" }, End::None, c, cx, |this, cx| this.fit_page(cx))))
            .when(!mobile && self.zoom_origin().is_some(), |d| {
                d.child(
                    div().flex().items_center().h(px(30.0)).pl(SP_4).pr(SP_2).flex_shrink_0()
                        .child(div().w(px(22.0)).flex_shrink_0().text_color(c.muted).child(Icon::new(IconName::Search).size(px(13.0))))
                        .child(div().flex_1().child("Zoom"))
                        .child(self.render_zoom(c, cx)),
                )
            })
            .child(line())
            // While they're off, a line above the page says so and turns them back on.
            .when(!certs_off, |d| {
                d.child(row("more-certs", IconName::Lock, "Allow invalid certificates…", End::None, c, cx, |this, _| this.cert_prompt = true))
            })
            .child(if self.undocked {
                row("more-window", IconName::PanelRight, "Dock into the side panel", End::None, c, cx, |_, cx| cx.emit(ToggleWindow))
            } else {
                row("more-window", IconName::AppWindow, "Open in its own window", End::None, c, cx, |_, cx| cx.emit(ToggleWindow))
            });
        Some(over_page(menu, viewport, cx))
    }

    pub(super) fn open_tab_menu(&mut self, workspace: String, tab: String, at: Point<Pixels>, cx: &mut Context<Self>) {
        self.tab_menu = Some(TabMenu { workspace, tab, at });
        self.wants_focus = true;
        cx.notify();
    }

    /// "Pin tab" and "Close tab" for a right-clicked tab, while it's open.
    pub(super) fn render_tab_menu(&self, c: Colors, window: &Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let TabMenu { workspace, tab, at } = self.tab_menu.as_ref()?;
        self.tabs.get(workspace)?.iter().find(|t| t.id == *tab)?;
        let viewport = window.viewport_size();
        let left = at.x.min(viewport.width - px(TAB_MENU_WIDTH + 8.0)).max(px(8.0));
        let pinned = self.pins.contains(tab);
        let (pin, pin_ws, close, close_ws) = (tab.clone(), workspace.clone(), tab.clone(), workspace.clone());
        let menu = popup("browser-tab-menu", point(left, at.y), TAB_MENU_WIDTH, viewport, c)
            .child(row("tab-pin", if pinned { IconName::PinOff } else { IconName::Pin }, if pinned { "Unpin tab" } else { "Pin tab" }, End::None, c, cx, move |this, cx| this.pin_tab(&pin_ws, &pin, !pinned, cx)))
            .child(row("tab-close", IconName::X, "Close tab", End::None, c, cx, move |this, _| this.close_tab(close_ws.clone(), close.clone())));
        Some(over_page(menu, viewport, cx))
    }

    pub(super) fn close_menus(&mut self) {
        self.more_open = false;
        self.tab_menu = None;
    }
}

/// A menu's frame at `at`, no taller than the window has room below.
fn popup(id: &'static str, at: Point<Pixels>, width: f32, viewport: Size<Pixels>, c: Colors) -> Stateful<Div> {
    div()
        .id(id)
        .absolute()
        .left(at.x)
        .top(at.y)
        .w(px(width))
        .max_h((viewport.height - at.y - px(8.0)).max(px(80.0)))
        .overflow_y_scroll()
        .p(SP_2)
        .flex()
        .flex_col()
        .rounded(R_MD)
        .border_1()
        .border_color(c.border_strong)
        .bg(c.raised)
        .text_size(T_SM)
        .text_color(c.fg)
        .shadow_lg()
        .occlude()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
}

/// `menu` over everything; a press beside it closes it.
fn over_page(menu: Stateful<Div>, viewport: Size<Pixels>, cx: &mut Context<BrowserPanel>) -> AnyElement {
    let dismiss = |this: &mut BrowserPanel, _: &MouseDownEvent, _: &mut Window, cx: &mut Context<BrowserPanel>| {
        cx.stop_propagation();
        this.close_menus();
        cx.notify();
    };
    let backdrop = div()
        .relative()
        .w(viewport.width)
        .h(viewport.height)
        .occlude()
        .on_mouse_down(MouseButton::Left, cx.listener(dismiss))
        .on_mouse_down(MouseButton::Right, cx.listener(dismiss))
        .child(menu);
    deferred(anchored().position(point(px(0.0), px(0.0))).child(backdrop)).with_priority(2).into_any_element()
}

/// A row that does `run` and closes the menu.
fn row(
    id: &'static str,
    icon: IconName,
    label: &'static str,
    end: End,
    c: Colors,
    cx: &mut Context<BrowserPanel>,
    run: impl Fn(&mut BrowserPanel, &mut Context<BrowserPanel>) + 'static,
) -> AnyElement {
    div()
        .id(id)
        .flex()
        .items_center()
        .h(px(30.0))
        .px(SP_4)
        .flex_shrink_0()
        .rounded(R_SM)
        .cursor_pointer()
        .hover(move |d| d.bg(c.active))
        .on_click(cx.listener(move |this, _, _, cx| {
            this.close_menus();
            run(this, cx);
            cx.notify();
        }))
        .child(div().w(px(22.0)).flex_shrink_0().text_color(c.muted).child(Icon::new(icon).size(px(13.0))))
        .child(div().flex_1().min_w_0().truncate().child(label))
        .child(match end {
            End::None => div().into_any_element(),
            End::Check => Icon::new(IconName::Check).xsmall().text_color(c.accent).into_any_element(),
            End::Errors(n) => div().text_size(T_XS).text_color(c.danger).child(if n == 1 { "1 error".to_string() } else { format!("{n} errors") }).into_any_element(),
        })
        .into_any_element()
}
