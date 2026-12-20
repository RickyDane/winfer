//! Small shared controls of the UI polish (mockup `.btn`, `.chip`, `.segc`, effort bars), built on the
//! tokens in `theme.rs`. Each returns a plain element to chain on: add `.on_click`, `.tooltip(tip(..))`,
//! `.child(..)` as usual. Tooltips: [`tip`].
#![allow(dead_code)]

use crate::theme::{Colors, H_BTN, H_BTN_SM, H_CHIP, R_MD, R_SM, SP_1, SP_3, SP_5, T_SM, alpha};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;

#[allow(unused_imports)]
pub(in crate::ui) use super::code_view::tip;

/// Square icon-only button, 28px (`small`: 24px): muted, hover fills and brightens. Add the icon as a child.
pub fn icon_button(c: Colors, id: impl Into<ElementId>, small: bool) -> Stateful<Div> {
    let size = if small { H_BTN_SM } else { H_BTN };
    div().id(id).size(size).flex_shrink_0().flex().items_center().justify_center().rounded(R_SM).text_color(c.muted).cursor_pointer().hover(move |d| d.bg(c.hover).text_color(c.fg))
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

/// A tab in a modal's frame, as Settings' page list marks the open page.
pub fn modal_tab(c: Colors, id: impl Into<ElementId>, on: bool) -> Stateful<Div> {
    let d = div().id(id).h(px(26.0)).px(px(10.0)).flex().items_center().rounded(R_MD).border_1().text_size(T_SM).cursor_pointer();
    if on { d.bg(c.raised).border_color(c.edge).text_color(c.fg).font_weight(FontWeight::MEDIUM) } else { d.border_color(transparent_black()).text_color(c.muted).hover(move |d| d.bg(c.hover).text_color(c.fg)) }
}

/// How a [`button`] looks.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Look {
    /// Text only, fills on hover.
    Ghost,
    /// Hairline outline, foreground text.
    Line,
    /// Accent fill.
    Primary,
}

/// A 28px text button (icon and label as children): `button(c, "merge", Look::Line).child("Merge")`.
pub fn button(c: Colors, id: impl Into<ElementId>, look: Look) -> Stateful<Div> {
    let d = div().id(id).h(H_BTN).flex_shrink_0().flex().items_center().justify_center().gap(SP_3).px(SP_5).rounded(R_SM).text_size(T_SM).cursor_pointer();
    match look {
        Look::Ghost => d.text_color(c.muted).hover(move |d| d.bg(c.hover).text_color(c.fg)),
        Look::Line => d.text_color(c.fg).border_1().border_color(c.border_strong).hover(move |d| d.bg(c.hover)),
        Look::Primary => d.bg(c.accent).text_color(c.on_accent).font_weight(FontWeight::MEDIUM).hover(|d| d.opacity(0.9)),
    }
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

/// One 24px segment of a [`segmented`] track; `on` is the selected one. Icon-only tabs: give a tooltip.
pub fn segment(c: Colors, id: impl Into<ElementId>, on: bool) -> Stateful<Div> {
    div().id(id).h(H_BTN_SM).flex().items_center().justify_center().gap(SP_3).px(SP_5).rounded(px(5.0)).text_size(T_SM).cursor_pointer()
        .text_color(if on { c.fg } else { c.muted })
        .when(on, |d| d.bg(c.active))
        .when(!on, move |d| d.hover(move |d| d.text_color(c.fg)))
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
