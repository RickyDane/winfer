//! Small shared controls of the UI polish (mockup `.btn`, `.chip`, `.segc`, effort bars), built on the
//! tokens in `theme.rs`. Each returns a plain element to chain on: add `.on_click`, `.tooltip(tip(..))`,
//! `.child(..)` as usual. Tooltips: [`tip`].
#![allow(dead_code)]

use crate::theme::{Colors, H_BTN, H_BTN_LG, H_BTN_SM, H_CHIP, H_INPUT, ICON_SM, ICON_XS, R_MD, R_SM, SP_1, SP_3, SP_4, SP_5, SP_6, T_MD, T_SM, alpha, blend};
use gpui_kit::assets::IconName;
use gpui_kit::component::Icon;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;

#[allow(unused_imports)]
pub(in crate::ui) use super::code_view::tip;

/// Square icon-only button, 28px (`small`: 24px): muted, hover fills and brightens. Add the icon as a child.
pub fn icon_button(c: Colors, id: impl Into<ElementId>, small: bool) -> Stateful<Div> {
    let size = if small { H_BTN_SM } else { H_BTN };
    div().id(id).size(size).flex_shrink_0().flex().items_center().justify_center().rounded(if small { px(5.0) } else { R_SM }).text_color(c.muted).cursor_pointer()
        .hover(move |d| d.bg(c.hover).text_color(c.fg))
        .active(move |d| d.bg(c.active).text_color(c.fg))
}

/// A key cap, such as the `esc` beside a modal's close button.
pub fn kbd_key(c: Colors, text: &str) -> Div {
    div().flex_shrink_0().h(px(17.0)).min_w(px(18.0)).px(px(5.0)).flex().items_center().justify_center().rounded(px(4.0)).bg(c.hover).border_1().border_color(c.border)
        .text_size(px(10.0)).font_weight(FontWeight::MEDIUM).text_color(c.subtle).child(text.to_string())
}

/// The frame of a modal window round its content, as in Settings.
pub const MODAL_FRAME: f32 = 8.0;

/// What lies behind a modal window: the pane under the theme's scrim, the window centred on it.
/// Closing on a click here is the caller's (`on_mouse_down`); the window stops its own clicks.
pub fn modal_backdrop(c: Colors, id: impl Into<ElementId>) -> Stateful<Div> {
    div().id(id).absolute().top_0().left_0().size_full().flex().items_center().justify_center().bg(c.scrim).occlude()
}

/// A modal window as Settings draws it: the app's color as a frame round its content, which sits
/// in a [`modal_inset`]. A header can go in the frame above the inset.
pub fn modal_frame(c: Colors, id: impl Into<ElementId>) -> Stateful<Div> {
    div().id(id).flex().flex_col().p(px(MODAL_FRAME)).rounded(px(14.0)).border_1().border_color(c.border_strong).bg(c.app).shadow_2xl()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
}

/// A modal window's content, inset in its [`modal_frame`] on the panel color.
pub fn modal_inset(c: Colors) -> Div {
    div().flex_1().min_w_0().min_h_0().flex().flex_col().rounded(px(10.0)).border_1().border_color(c.edge).bg(c.panel).overflow_hidden()
}

/// A modal's title bar in its frame, above the inset: an icon and the title. End it with the `esc`
/// key ([`kbd_key`]) and a [`modal_close`]; tabs or a meta line go between with `.child`.
pub fn modal_head(c: Colors, icon: Option<IconName>, title: impl Into<SharedString>) -> Div {
    modal_head_tinted(c, icon.map(|i| (i, c.accent)), title)
}

/// A [`modal_head`] whose icon takes its own color, such as a warning's.
pub fn modal_head_tinted(c: Colors, icon: Option<(IconName, Hsla)>, title: impl Into<SharedString>) -> Div {
    div().h(px(34.0)).mb(px(6.0)).flex_shrink_0().flex().items_center().gap(SP_4).pl(px(10.0)).pr(SP_1)
        .when_some(icon, |d, (icon, color)| d.child(Icon::new(icon).size(ICON_SM).text_color(color)))
        .child(div().flex_1().min_w_0().truncate().text_size(T_MD).font_weight(FontWeight::MEDIUM).text_color(c.fg).child(title.into()))
}

/// The `esc` key and the close button that end a [`modal_head`]. Wire the button's click.
pub fn modal_close(c: Colors, id: impl Into<ElementId>) -> Stateful<Div> {
    icon_button(c, id, true).tooltip(tip("Close")).child(Icon::new(IconName::X).size(ICON_SM))
}

/// A modal's actions in its frame, below the inset: a hint on the left (`.child(div().flex_1()..)`),
/// then its buttons.
pub fn modal_foot() -> Div {
    div().flex_shrink_0().flex().items_center().justify_end().gap(SP_4).pt(px(MODAL_FRAME)).px(SP_1)
}

/// A tab in a modal's frame, as Settings' page list marks the open page.
pub fn modal_tab(c: Colors, id: impl Into<ElementId>, on: bool) -> Stateful<Div> {
    let d = div().id(id).h(px(26.0)).px(px(10.0)).flex().items_center().rounded(R_MD).border_1().text_size(T_SM).cursor_pointer();
    if on { d.bg(c.raised).border_color(c.edge).text_color(c.fg).font_weight(FontWeight::MEDIUM) } else { d.border_color(transparent_black()).text_color(c.muted).hover(move |d| d.bg(c.hover).text_color(c.fg)) }
}

/// How a [`button`] looks (mockup "Quiet" + "Ink").
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Look {
    /// Text only (muted), fills on hover: toolbars, Cancel, quiet actions.
    Ghost,
    /// The secondary button: a raised face with a hairline and a small shadow.
    Line,
    /// The one main action of a view: "ink" (the foreground colour) with the panel colour on it.
    Primary,
    /// Danger-coloured text (clears, unpairs, deletes); a faint tint on hover.
    Danger,
    /// Filled with the danger colour: the step that destroys or replaces data.
    DangerSolid,
    /// Warning-coloured text (a state to undo, e.g. "Muted").
    Warn,
}

/// A button's height: 24, 28 (the default) or 32px (large forms, dialogs' main action).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Size {
    Sm,
    Md,
    Lg,
}

impl Size {
    /// The icon size that goes with this button size.
    pub fn icon(self) -> Pixels {
        if self == Size::Sm { ICON_XS } else { ICON_SM }
    }
}

/// The 3px accent ring around a focused control.
pub fn ring(c: Colors) -> Vec<BoxShadow> {
    vec![BoxShadow { color: c.ring, offset: point(px(0.0), px(0.0)), blur_radius: px(0.0), spread_radius: px(3.0), inset: false }]
}

/// The small drop shadow under raised controls (secondary buttons, the selected segment).
pub fn shadow_xs(c: Colors) -> Vec<BoxShadow> {
    let a = if c.light { 0.07 } else { 0.35 };
    vec![BoxShadow { color: alpha(c.shadow, a / c.shadow.a.max(0.01)), offset: point(px(0.0), px(1.0)), blur_radius: px(1.0), spread_radius: px(0.0), inset: false }]
}

/// A button of any [`Look`] and [`Size`]; add the icon and label as children (or use [`labeled`]).
/// A disabled one is dimmed and doesn't react to the pointer.
pub fn btn(c: Colors, id: impl Into<ElementId>, look: Look, size: Size, enabled: bool) -> Stateful<Div> {
    let (h, pad, gap, radius, text) = match size {
        Size::Sm => (H_BTN_SM, SP_4, px(5.0), px(5.0), T_SM),
        Size::Md => (H_BTN, SP_5, SP_3, R_SM, T_MD),
        Size::Lg => (H_BTN_LG, SP_6, SP_3, R_SM, T_MD),
    };
    let d = div().id(id).h(h).flex_shrink_0().flex().items_center().justify_center().gap(gap).px(pad).rounded(radius)
        .text_size(text).font_weight(FontWeight::MEDIUM).whitespace_nowrap();
    let d = match look {
        Look::Line => d.border_1().border_color(c.border_strong).shadow(shadow_xs(c)),
        Look::Primary => d.shadow(primary_shadow(c)),
        _ => d,
    };
    let d = paint(d, c, look, State::Rest)
        .when(enabled, |d| d.hover(move |d| paint(d, c, look, State::Hover)).active(move |d| paint(d, c, look, State::Press)));
    d.when(enabled, |d| d.cursor_pointer()).when(!enabled, |d| d.opacity(0.4))
}

/// A button's state, for [`fill`]; [`btn_as`] draws one held, for the kit gallery.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum State {
    Rest,
    Hover,
    Press,
}

/// A look's face and text colour in a state (`None`: no face, the surface shows through).
pub fn fill(c: Colors, look: Look, state: State) -> (Option<Hsla>, Hsla) {
    use State::*;
    let tint = |color: Hsla| match state {
        Rest => (None, color),
        Hover => (Some(alpha(color, 0.12)), color),
        Press => (Some(alpha(color, 0.18)), color),
    };
    match look {
        Look::Ghost => match state {
            Rest => (None, c.muted),
            Hover => (Some(c.hover), c.fg),
            Press => (Some(c.active), c.fg),
        },
        Look::Line => (Some(match state { Rest => c.raised, Hover => c.active, Press => blend(c.active, c.border_strong, 0.4) }), c.fg),
        Look::Primary => (Some(match state { Rest => c.primary, Hover => c.primary_hover, Press => c.primary_press }), c.on_primary),
        Look::Danger => tint(c.danger),
        Look::DangerSolid => (Some(match state { Rest => c.danger, Hover => blend(c.danger, white(), 0.12), Press => blend(c.danger, black(), 0.12) }), white()),
        Look::Warn => tint(c.warning),
    }
}

fn paint<S: Styled>(d: S, c: Colors, look: Look, state: State) -> S {
    let (face, text) = fill(c, look, state);
    let d = d.text_color(text);
    match face {
        Some(face) => d.bg(face),
        None => d,
    }
}

/// A [`btn`] held in `state` (no hover of its own): what hovering or pressing it looks like.
#[cfg(debug_assertions)]
pub fn btn_as(c: Colors, id: impl Into<ElementId>, look: Look, size: Size, state: State) -> Stateful<Div> {
    paint(btn(c, id, look, size, false).opacity(1.0), c, look, state)
}

/// The ink button's shadow: a soft drop, plus a faint light edge on dark themes.
fn primary_shadow(c: Colors) -> Vec<BoxShadow> {
    let drop = BoxShadow { color: alpha(black(), if c.light { 0.25 } else { 0.5 }), offset: point(px(0.0), px(1.0)), blur_radius: px(2.0), spread_radius: px(0.0), inset: false };
    if c.light { vec![drop] } else { vec![drop, BoxShadow { color: alpha(white(), 0.04), offset: point(px(0.0), px(0.0)), blur_radius: px(0.0), spread_radius: px(1.0), inset: false }] }
}

/// A [`btn`] with an optional leading icon and a label: the common case.
pub fn labeled(c: Colors, id: impl Into<ElementId>, icon: Option<IconName>, label: impl Into<SharedString>, look: Look, size: Size, enabled: bool) -> Stateful<Div> {
    btn(c, id, look, size, enabled).when_some(icon, |d, i| d.child(Icon::new(i).size(size.icon()))).child(label.into())
}

/// A 28px button (icon and label as children): `button(c, "merge", Look::Line).child("Merge")`.
pub fn button(c: Colors, id: impl Into<ElementId>, look: Look) -> Stateful<Div> {
    btn(c, id, look, Size::Md, true)
}

/// The box of a text field (28px; `lg`: 32px): raised, hairline, 13px. Add an `Input` with
/// `appearance(false)` and mark it [`focused`] while it has the keyboard.
pub fn field_box(c: Colors, lg: bool) -> Div {
    div().h(if lg { H_INPUT } else { H_BTN }).flex_shrink_0().flex().items_center().gap(px(7.0)).px(px(9.0)).rounded(R_SM)
        .bg(c.raised).border_1().border_color(c.border_strong).text_size(T_MD).text_color(c.fg).overflow_hidden()
}

/// The focus look of a field: accent edge and ring.
pub fn focused<E: Styled>(el: E, c: Colors, on: bool) -> E {
    if on { el.border_color(c.accent).shadow(ring(c)) } else { el }
}

/// A 26px chip (composer mode/model/branch, filters): muted, `on` shows it open/selected.
pub fn chip(c: Colors, id: impl Into<ElementId>, on: bool) -> Stateful<Div> {
    div().id(id).h(H_CHIP).flex_shrink_0().flex().items_center().gap(SP_3).px(px(9.0)).rounded(R_SM).text_size(T_SM).cursor_pointer()
        .text_color(if on { c.fg } else { c.muted })
        .when(on, |d| d.bg(c.active))
        .hover(move |d| d.bg(c.hover).text_color(c.fg))
}

/// The track of a segmented control / tab bar (mockup `.segc`); add [`segment`]s as children.
pub fn segmented(c: Colors) -> Div {
    div().flex().flex_shrink_0().items_center().gap(SP_1).p(SP_1).rounded(R_MD).bg(c.app).border_1().border_color(c.border)
}

/// One 24px segment of a [`segmented`] track; `on` is the selected one, raised (face, hairline,
/// small shadow). Icon-only tabs: give a tooltip.
pub fn segment(c: Colors, id: impl Into<ElementId>, on: bool) -> Stateful<Div> {
    div().id(id).h(H_BTN_SM).flex().items_center().justify_center().gap(SP_3).px(SP_5).rounded(R_SM).text_size(T_SM).font_weight(FontWeight::MEDIUM).cursor_pointer().border_1()
        .text_color(if on { c.fg } else { c.muted })
        .when(on, |d| d.bg(c.raised).border_color(c.border_strong).shadow(shadow_xs(c)))
        .when(!on, move |d| d.border_color(transparent_black()).hover(move |d| d.text_color(c.fg)))
}

/// Rising signal bars (effort levels): `filled` of `bars` lit in `on`, the rest in `c.border_strong`.
/// `height` is the tallest bar; the mockup uses 5 bars at 13px in pickers, 4 at 10–12px in chips.
pub fn signal_bars(c: Colors, filled: usize, bars: usize, height: Pixels, on: Hsla) -> Div {
    let h = f32::from(height);
    let step = h / bars.max(1) as f32;
    let off = if c.light { alpha(c.fg, 0.18) } else { c.border_strong };
    div().flex().flex_shrink_0().items_end().gap(px(1.5)).h(height).children((1..=bars).map(|b| {
        div().w(px(2.0)).h(px((step * b as f32).max(3.0))).rounded(px(1.0)).bg(if b <= filled { on } else { off })
    }))
}
