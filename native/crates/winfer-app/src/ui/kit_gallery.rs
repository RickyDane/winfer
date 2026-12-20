//! Development aid (`WINFER_NATIVE_KIT=1`, debug builds): every control of the kit in each of its
//! states (rest, hover, pressed, focused, disabled, on/off) on one screen, drawn over the app, so
//! they can be checked and compared without a mouse (and in an offscreen snapshot).

use super::settings_kit::{badge, badge_icon, banner, checkbox, count_pill, kbd_key, mini_switch, radio, rows, sect, seg_item, seg_track, srow, switch, utab, utab_bar};
use super::*;
use crate::theme::{H_BTN, ICON_SM, R_SM, SP_3, SP_4, SP_5, SP_6, T_LG, T_MD, T_SM, T_XS};
use crate::ui::kit::{self, Look, Size, State};

const LOOKS: [(Look, &str, Option<IconName>, &str); 6] = [
    (Look::Primary, "Primary", Some(IconName::GitMerge), "Merge"),
    (Look::Line, "Line", Some(IconName::ExternalLink), "Open"),
    (Look::Ghost, "Ghost", None, "Cancel"),
    (Look::Danger, "Danger", Some(IconName::Trash), "Delete"),
    (Look::DangerSolid, "Danger solid", Some(IconName::Trash), "Delete all"),
    (Look::Warn, "Warn", Some(IconName::MicOff), "Muted"),
];

fn caption(c: Colors, text: &str) -> Div {
    div().text_size(T_XS).font_weight(FontWeight::MEDIUM).text_color(c.subtle).child(text.to_uppercase())
}

fn heading(c: Colors, text: &str) -> Div {
    div().text_size(T_MD).font_weight(FontWeight::SEMIBOLD).text_color(c.fg).child(text.to_string())
}

fn block(c: Colors, title: &str) -> Div {
    div().flex().flex_col().gap(SP_5).child(heading(c, title))
}

/// One button of `look` with its icon and label, held in `state` (None: disabled).
fn sample(c: Colors, id: String, look: Look, size: Size, state: Option<State>, icon: Option<IconName>, label: &str) -> Stateful<Div> {
    let b = match state {
        Some(state) => kit::btn_as(c, SharedString::from(id), look, size, state),
        None => kit::btn(c, SharedString::from(id), look, size, false),
    };
    b.when_some(icon, |d, i| d.child(Icon::new(i).size(size.icon()))).child(label.to_string())
}

fn buttons(c: Colors) -> Div {
    let states: [(&str, Option<State>); 4] = [("Rest", Some(State::Rest)), ("Hover", Some(State::Hover)), ("Pressed", Some(State::Press)), ("Disabled", None)];
    let col = |d: Div| d.w(px(118.0)).flex().items_center();
    let mut table = div().flex().flex_col().gap(SP_5)
        .child(div().flex().items_center().child(col(div()).w(px(104.0))).children(states.iter().map(|(name, _)| col(div()).child(caption(c, name)))));
    for (look, name, icon, label) in LOOKS {
        table = table.child(div().flex().items_center()
            .child(div().w(px(104.0)).text_size(T_SM).text_color(c.muted).child(name))
            .children(states.iter().map(|(sname, state)| col(div()).child(sample(c, format!("kit-{name}-{sname}"), look, Size::Md, *state, icon, label)))));
    }
    // Sizes, and the icon buttons of toolbars.
    let sizes = div().flex().items_center().gap(SP_4)
        .child(div().w(px(104.0)).text_size(T_SM).text_color(c.muted).child("Sizes"))
        .children([(Size::Sm, "Sm 24"), (Size::Md, "Md 28"), (Size::Lg, "Lg 32")].map(|(size, l)| sample(c, format!("kit-size-{l}"), Look::Primary, size, Some(State::Rest), Some(IconName::Plus), l)))
        .children([(Size::Sm, "Sm"), (Size::Md, "Md"), (Size::Lg, "Lg")].map(|(size, l)| sample(c, format!("kit-size-line-{l}"), Look::Line, size, Some(State::Rest), None, l)));
    let icon_btn = |id: &str, state: State| {
        kit::icon_button(c, SharedString::from(id.to_string()), false)
            .map(|d| match state { State::Rest => d, State::Hover => d.bg(c.hover).text_color(c.fg), State::Press => d.bg(c.active).text_color(c.fg) })
            .child(Icon::new(IconName::SquarePen).size(ICON_SM))
    };
    let icons = div().flex().items_center().gap(SP_4)
        .child(div().w(px(104.0)).text_size(T_SM).text_color(c.muted).child("Icon buttons"))
        .child(icon_btn("kit-ib-rest", State::Rest)).child(icon_btn("kit-ib-hover", State::Hover)).child(icon_btn("kit-ib-press", State::Press))
        .child(div().w(SP_5))
        .child(kit::chip(c, "kit-chip-off", false).child(Icon::new(IconName::GitBranch).size(ICON_SM)).child("main"))
        .child(kit::chip(c, "kit-chip-on", true).child(Icon::new(IconName::Sparkles).size(ICON_SM)).child("Opus 5.5"));
    block(c, "Buttons").child(table).child(sizes).child(icons)
}

fn fields(c: Colors) -> Div {
    let field = |text: &str, value: bool, lg: bool| {
        kit::field_box(c, lg).w(px(220.0))
            .child(Icon::new(IconName::Search).size(ICON_SM).text_color(c.subtle))
            .child(div().flex_1().text_color(if value { c.fg } else { c.subtle }).child(text.to_string()))
    };
    let labelled = |label: &str, el: Div| div().flex().flex_col().gap(SP_3).child(caption(c, label)).child(el);
    block(c, "Fields")
        .child(div().flex().flex_wrap().gap(SP_6)
            .child(labelled("Rest · 28", field("Search threads…", false, false)))
            .child(labelled("Focused", kit::focused(field("deploy", true, false), c, true)))
            .child(labelled("Disabled", field("Search threads…", false, false).opacity(0.4)))
            .child(labelled("Large form · 32", field("Invite by email", false, true))))
}

fn selection(c: Colors) -> Div {
    let seg = seg_track(c)
        .child(seg_item(c, "kit-seg-light", true).child(Icon::new(IconName::Sun).size(ICON_SM)).child("Light"))
        .child(seg_item(c, "kit-seg-dark", false).child(Icon::new(IconName::Moon).size(ICON_SM)).child("Dark"))
        .child(seg_item(c, "kit-seg-system", false).child(Icon::new(IconName::Monitor).size(ICON_SM)).child("System"));
    let tabs = utab_bar(c)
        .child(utab(c, "kit-tab-1", Some(IconName::Bot), "Your agents", true, Some(count_pill(c, 6, false).into_any_element())))
        .child(utab(c, "kit-tab-2", Some(IconName::LayoutList), "New panes", false, None))
        .child(utab(c, "kit-tab-3", Some(IconName::Wrench), "Tools", false, Some(count_pill(c, "0/4", false).into_any_element())))
        .child(utab(c, "kit-tab-4", Some(IconName::Activity), "Review", false, Some(count_pill(c, 2, true).into_any_element())));
    block(c, "Selection")
        .child(div().flex().items_center().gap(SP_6).child(seg).child(kit::segmented(c).child(kit::segment(c, "kit-s-a", false).child("Lifecycle")).child(kit::segment(c, "kit-s-b", true).child("Workspace"))))
        .child(tabs)
}

fn toggles(c: Colors) -> Div {
    let pair = |label: &str, off: Div, on: Div| div().flex().flex_col().gap(SP_3).child(caption(c, label)).child(div().flex().items_center().gap(SP_5).child(off).child(on));
    block(c, "Toggles")
        .child(div().flex().items_center().gap(px(28.0))
            .child(pair("Switch", switch(c, false), switch(c, true)))
            .child(pair("In lists", mini_switch(c, false), mini_switch(c, true)))
            .child(pair("Checkbox", checkbox(c, false), checkbox(c, true)))
            .child(pair("Radio", radio(c, false), radio(c, true))))
}

fn badges(c: Colors) -> Div {
    block(c, "Badges and counts")
        .child(div().flex().flex_wrap().items_center().gap(SP_4)
            .child(badge(c.accent, "preview"))
            .child(badge(c.muted, "built in"))
            .child(badge_icon(c.success, IconName::CircleCheck, "Connected"))
            .child(badge_icon(c.warning, IconName::Clock, "Pending"))
            .child(badge_icon(c.danger, IconName::CircleAlert, "Error"))
            .child(badge_icon(c.accent, IconName::CircleArrowUp, "update available"))
            .child(div().w(SP_4))
            .child(count_pill(c, 3, false))
            .child(count_pill(c, 12, true))
            .child(kbd_key(c, "⌘K")))
}

fn settings_rows(c: Colors) -> Div {
    div().flex().flex_col().gap(SP_5)
        .child(banner(c.warning, IconName::TriangleAlert, "Connect is off: paired machines can't reach this one."))
        .child(sect(c, "Settings rows").hint("Icon, name, description, control.").child(rows(c)
            .child(srow(c, "Settle idle threads").desc("Untouched threads move to Settled.").control(switch(c, true)))
            .child(srow(c, "Auto-approve in panes").badge(badge_icon(c.success, IconName::CircleCheck, "Allowed")).desc("Skips permission prompts in sandboxes.").control(switch(c, false)))
            .child(srow(c, "Export report…").desc("A zip with the summary and both logs.").control(kit::button(c, "kit-export", Look::Line).child("Export…")))))
}

pub(super) fn gallery(c: Colors) -> Div {
    div().absolute().top_0().left_0().size_full().bg(c.app).overflow_hidden()
        .flex().flex_col().gap(SP_6).px(px(32.0)).py(px(24.0))
        .child(div().flex().items_center().gap(SP_5)
            .child(div().size(px(32.0)).flex().items_center().justify_center().rounded(R_SM).bg(c.raised).border_1().border_color(c.border_strong).child(Icon::new(IconName::Shapes).size(px(17.0)).text_color(c.fg)))
            .child(div().text_size(T_LG).font_weight(FontWeight::SEMIBOLD).text_color(c.fg).child("Controls"))
            .child(div().text_size(T_MD).text_color(c.muted).child("Every state held, as hover and press would show it.")))
        .child(div().flex().gap(px(40.0))
            .child(div().w(px(600.0)).flex_shrink_0().flex().flex_col().gap(px(26.0)).child(buttons(c)).child(fields(c)))
            .child(div().flex_1().min_w_0().flex().flex_col().gap(px(26.0)).child(selection(c)).child(toggles(c)).child(badges(c)).child(settings_rows(c))))
        .child(div().h(H_BTN))
}
