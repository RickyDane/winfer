//! Building blocks of the settings pages (direction B of mockups/settings-overhaul/): section titles
//! above full-width rows, rows with the control on the label's line, the page's inner tabs, the
//! controls (segmented, toggle, select, stepper), object cards and their grid, tables, object rows
//! and empty / loading / disabled states. Only theme tokens: every theme, light or dark, works.
#![allow(dead_code)]

use crate::theme::{H_BTN, H_BTN_SM, ICON_SM, ICON_XS, R_MD, R_SM, SP_1, SP_2, SP_3, SP_4, SP_5, SP_6, T_MD, T_SM, T_XS};
use super::*;

/// Space between two sections.
pub(super) const SECTION_GAP: Pixels = px(28.0);
/// Space between a section's title and its rows.
pub(super) const TITLE_GAP: Pixels = px(8.0);
/// A row's minimum height (the mockup's 44–52px rows: 46 plus a hairline).
pub(super) const ROW_H: Pixels = px(46.0);
/// An object row's minimum height (installed plugins, machines, endpoints).
pub(super) const OBJECT_ROW_H: Pixels = px(50.0);
/// The widest the page column gets.
pub(super) const CONTENT_MAX_W: f32 = 880.0;
/// Space between the label column and the control.
const ROW_GAP: Pixels = px(20.0);
/// Where the "changed" dot sits, left of the row in the page's gutter.
const CHANGED_DOT_X: Pixels = px(-14.0);

/// Search-result flash (mockup `.row.flash`): how long the tint holds, and when it is gone.
pub(super) const FLASH_HOLD: std::time::Duration = std::time::Duration::from_millis(400);
pub(super) const FLASH_END: std::time::Duration = std::time::Duration::from_millis(1400);

/// A row (or section title) the settings search can jump to: the page's rows are looked up by their
/// label, lower case. [`begin_frame`] runs before each frame of the page, [`anchor`] marks the
/// rows (their bounds, and the tint of the one that flashes).
#[derive(Default)]
struct Anchors {
    /// Frames of the settings page drawn so far.
    frame: u64,
    /// Where the anchors were laid out, in page order: (key, frame, bounds).
    found: Vec<(String, u64, Bounds<Pixels>)>,
    /// The anchor that flashes now and its tint; `claimed` once a row took it this frame.
    flash: Option<(String, Hsla)>,
    claimed: bool,
}

thread_local! {
    static ANCHORS: std::cell::RefCell<Anchors> = std::cell::RefCell::new(Anchors::default());
}

/// The anchor of a row or section: its label without case or outer spaces.
pub(super) fn anchor_key(label: &str) -> String {
    label.trim().to_lowercase()
}

/// Whether the row `row` is the one a search result `hit` points at: the same label, or one is the
/// other's start up to a word (the index says "Full compact at", the row "Full compact"). Both are
/// anchor keys.
pub(super) fn anchor_matches(row: &str, hit: &str) -> bool {
    let word_prefix = |long: &str, short: &str| long.strip_prefix(short).is_some_and(|rest| rest.is_empty() || rest.starts_with(' '));
    !row.is_empty() && (word_prefix(hit, row) || word_prefix(row, hit))
}

/// Starts a frame of the page: forgets last frame's bounds, sets the tint (key, colour) to show.
pub(super) fn begin_frame(flash: Option<(String, Hsla)>) {
    ANCHORS.with(|a| {
        let mut a = a.borrow_mut();
        a.frame += 1;
        a.found.clear();
        a.flash = flash;
        a.claimed = false;
    });
}

/// Frames drawn so far (what [`take_anchor`] compares against).
pub(super) fn frame_count() -> u64 {
    ANCHORS.with(|a| a.borrow().frame)
}

/// Where the first row for the search result `hit` was laid out in the last frame, if that frame is
/// after `after`.
pub(super) fn take_anchor(hit: &str, after: u64) -> Option<Bounds<Pixels>> {
    ANCHORS.with(|a| a.borrow().found.iter().find(|f| f.1 > after && anchor_matches(&f.0, hit)).map(|f| f.2))
}

/// Records `bounds` for the row `key`.
fn record_anchor(key: &str, bounds: Bounds<Pixels>) {
    ANCHORS.with(|a| {
        let mut a = a.borrow_mut();
        let frame = a.frame;
        a.found.push((key.to_string(), frame, bounds));
    });
}

/// Puts the anchor `label` on `el` (a `relative` box): records where it is and, while it flashes,
/// tints it softly behind its content, a little wider than the box.
fn anchor(el: Div, label: &str) -> Div {
    let key = anchor_key(label);
    let tint = ANCHORS.with(|a| {
        let mut a = a.borrow_mut();
        match (&a.flash, a.claimed) {
            (Some((hit, color)), false) if anchor_matches(&key, hit) => {
                let color = *color;
                a.claimed = true;
                Some(color)
            }
            _ => None,
        }
    });
    el.child(canvas(move |bounds, _, _| record_anchor(&key, bounds), |_, _, _, _| {}).absolute().size_full())
        .children(tint.map(|color| div().absolute().top_0().bottom_0().left(px(-8.0)).right(px(-8.0)).rounded(R_MD).bg(color)))
}

/// The tint of a search-result flash `elapsed` after it started, as a share of the full tint:
/// full for [`FLASH_HOLD`], then easing out to nothing at [`FLASH_END`].
pub(super) fn flash_level(elapsed: std::time::Duration) -> f32 {
    if elapsed <= FLASH_HOLD {
        return 1.0;
    }
    if elapsed >= FLASH_END {
        return 0.0;
    }
    let t = (elapsed - FLASH_HOLD).as_secs_f32() / (FLASH_END - FLASH_HOLD).as_secs_f32();
    (1.0 - t) * (1.0 - t)
}

/// One tab of a page: its id (what [`Root::page_tab`] returns), label, icon and an optional dot or
/// count after the label.
pub(super) struct PageTab {
    pub id: &'static str,
    pub label: &'static str,
    pub icon: IconName,
    pub extra: Option<AnyElement>,
}

impl PageTab {
    pub fn new(id: &'static str, label: &'static str, icon: IconName) -> Self {
        Self { id, label, icon, extra: None }
    }

    pub fn extra(mut self, extra: Option<AnyElement>) -> Self {
        self.extra = extra;
        self
    }
}

/// A small dot after a tab's label (updates waiting, a warning…).
pub(super) fn tab_dot(color: Hsla) -> AnyElement {
    div().size(px(5.0)).rounded_full().bg(color).into_any_element()
}

/// A count after a tab's label (the mockup's `.count`): a small pill.
pub(super) fn tab_count(c: Colors, _mono: &SharedString, n: impl ToString) -> AnyElement {
    count_pill(c, n, false).into_any_element()
}

/// A 16px count pill (`.count`): quiet, or filled with the accent when it wants attention (`hot`).
pub(super) fn count_pill(c: Colors, n: impl ToString, hot: bool) -> Div {
    div().min_w(px(16.0)).h(px(16.0)).px(px(5.0)).flex_shrink_0().flex().items_center().justify_center().rounded(px(8.0))
        .text_size(T_XS).font_weight(FontWeight::MEDIUM)
        .bg(if hot { c.accent } else { alpha(c.fg, 0.08) })
        .text_color(if hot { c.on_accent } else { c.muted })
        .child(n.to_string())
}

/// The underline tab bar inside a page (the mockup's `.utabs`); add [`utab`]s.
pub(super) fn utab_bar(c: Colors) -> Div {
    div().flex_shrink_0().flex().items_end().gap(px(18.0)).mt(SP_1).mb(SP_3).border_b_1().border_color(c.border)
}

/// One tab of a [`utab_bar`]: 32px, an icon before the label (accent when `on`), the label's
/// weight constant so tabs don't shift, and an accent underline on the open one.
pub(super) fn utab(c: Colors, id: impl Into<ElementId>, icon: Option<IconName>, label: impl Into<SharedString>, on: bool, extra: Option<AnyElement>) -> Stateful<Div> {
    div().id(id).relative().h(px(32.0)).flex().items_center().gap(SP_3).text_size(T_MD).font_weight(FontWeight::MEDIUM).cursor_pointer().whitespace_nowrap()
        .text_color(if on { c.fg } else { c.muted })
        .hover(move |d| d.text_color(c.fg))
        .when_some(icon, |d, i| d.child(Icon::new(i).size(ICON_SM).text_color(if on { c.accent } else { c.subtle })))
        .child(label.into())
        .children(extra)
        .when(on, |d| d.child(div().absolute().left_0().right_0().bottom(px(-1.0)).h(px(2.0)).rounded_full().bg(c.accent)))
}

impl Root {
    /// The open tab of a tabbed page (`default` until one is picked).
    pub(super) fn page_tab(&self, page: &'static str, default: &'static str) -> &'static str {
        self.settings.as_ref().and_then(|s| s.page_tabs.get(page).copied()).unwrap_or(default)
    }

    /// Opens a tab of a page and scrolls to its top.
    pub(super) fn set_page_tab(&mut self, page: &'static str, tab: &'static str, cx: &mut Context<Self>) {
        if let Some(s) = self.settings.as_mut() {
            s.page_tabs.insert(page, tab);
        }
        self.scroll_settings_top();
        cx.notify();
    }

    /// The tab bar under a page's header.
    pub(super) fn page_tab_bar(&mut self, page: &'static str, default: &'static str, tabs: Vec<PageTab>, c: Colors, cx: &mut Context<Self>) -> Div {
        let current = self.page_tab(page, default);
        let mut bar = utab_bar(c);
        for t in tabs {
            let id = t.id;
            bar = bar.child(utab(c, SharedString::from(format!("{page}-tab-{id}")), Some(t.icon), t.label, id == current, t.extra).on_click(cx.listener(move |this, _, _, cx| this.set_page_tab(page, id, cx))));
        }
        bar
    }

    /// The tab bar of a page that has tabs (None for pages without).
    pub(super) fn settings_page_tabs(&mut self, page: &str, c: Colors, cx: &mut Context<Self>) -> Option<Div> {
        match page {
            "winfer-code" => Some(self.code_tabs(c, cx)),
            "agents" => Some(self.agents_tabs(c, cx)),
            "usage" => {
                self.swap_machine_usage();
                let tabs = self.usage_tabs(c, cx);
                self.swap_machine_usage();
                Some(tabs)
            }
            "data" => Some(self.data_tabs(c, cx)),
            "diagnostics" => Some(self.diagnostics_tabs(c, cx)),
            "plugins" => Some(self.plugins_tabs(c, cx)),
            "skills" => Some(self.skills_tabs(c, cx)),
            _ => None,
        }
    }

    /// Opens the tab of `page` that holds the search hit `label`.
    pub(super) fn open_tab_for_hit(&mut self, page: &str, label: &str) {
        let tab: Option<(&'static str, &'static str)> = match page {
            "agents" => Some(("agents", super::settings_agents::tab_for_label(label))),
            "winfer-code" => {
                self.harness_page.ui.tab = super::settings_code::tab_for_label(label);
                None
            }
            "usage" => Some(("usage", match label {
                "Spend" | "On panes" | "Show task cost on panes" => "spend",
                "Tools" => "tools",
                _ => "limits",
            })),
            "plugins" => Some(("plugins", match label {
                "Options" | "Hide names on plugin tabs" | "Your own plugins" => "options",
                "Discover plugins" => "discover",
                _ => "installed",
            })),
            "integrations" => Some(("integrations", super::settings_integrations::tab_for_label(label))),
            "skills" => Some(("skills", if label == "Discover skills" { "discover" } else { "installed" })),
            "data" => Some(("data", if label.starts_with("Import") { "import" } else { "export" })),
            "diagnostics" => Some(("diagnostics", match label {
                "Logs" | "Log folder" | "Sizes" | "Verbose logging" | "Clear logs" => "logs",
                "Latest crash" => "crashes",
                _ => "overview",
            })),
            _ => None,
        };
        if let (Some((page, tab)), Some(s)) = (tab, self.settings.as_mut()) {
            s.page_tabs.insert(page, tab);
        }
    }

    /// Two to five choices side by side (the mockup's `.segc`).
    pub(super) fn seg_control<T: Clone + PartialEq + 'static>(&self, id: &str, options: Vec<(T, &'static str)>, current: T, c: Colors, cx: &mut Context<Self>, pick: impl Fn(&mut Self, T, &mut Context<Self>) + Clone + 'static) -> Div {
        let mut seg = seg_track(c);
        for (i, (value, label)) in options.into_iter().enumerate() {
            let on = value == current;
            let pick = pick.clone();
            seg = seg.child(seg_item(c, SharedString::from(format!("{id}-{i}")), on).on_click(cx.listener(move |this, _, _, cx| pick(this, value.clone(), cx))).child(label));
        }
        seg
    }

    /// [`Self::seg_control`] with an icon before each label.
    pub(super) fn seg_control_icons<T: Clone + PartialEq + 'static>(&self, id: &str, options: Vec<(T, IconName, &'static str)>, current: T, c: Colors, cx: &mut Context<Self>, pick: impl Fn(&mut Self, T, &mut Context<Self>) + Clone + 'static) -> Div {
        let mut seg = seg_track(c);
        for (i, (value, icon, label)) in options.into_iter().enumerate() {
            let on = value == current;
            let pick = pick.clone();
            seg = seg.child(
                seg_item(c, SharedString::from(format!("{id}-{i}")), on)
                    .on_click(cx.listener(move |this, _, _, cx| pick(this, value.clone(), cx)))
                    .child(Icon::new(icon).size(ICON_XS))
                    .child(label),
            );
        }
        seg
    }

    /// A value between − and + (the mockup's `.stepper`); a side without a handler is dimmed.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn stepper(
        &self,
        id: &'static str,
        value: impl Into<SharedString>,
        c: Colors,
        cx: &mut Context<Self>,
        down: Option<impl Fn(&mut Self, &mut Context<Self>) + 'static>,
        up: Option<impl Fn(&mut Self, &mut Context<Self>) + 'static>,
    ) -> Div {
        let side = |key: &str, label: &'static str, on: bool| {
            div().id(SharedString::from(format!("{id}-{key}"))).w(H_BTN).h_full().flex().items_center().justify_center().text_size(T_MD).text_color(c.muted)
                .when(on, |d| d.cursor_pointer().hover(move |d| d.text_color(c.fg)))
                .when(!on, |d| d.opacity(0.4))
                .child(label)
        };
        let (has_down, has_up) = (down.is_some(), up.is_some());
        div().flex_shrink_0().h(H_BTN).flex().items_center().rounded(R_SM).border_1().border_color(c.border_strong)
            .child(side("down", "−", has_down).when_some(down, |d, f| d.on_click(cx.listener(move |this, _, _, cx| {
                f(this, cx);
                cx.notify();
            }))))
            .child(div().min_w(px(56.0)).text_center().text_size(T_SM).font_weight(FontWeight::MEDIUM).text_color(c.fg).child(value.into()))
            .child(side("up", "+", has_up).when_some(up, |d, f| d.on_click(cx.listener(move |this, _, _, cx| {
                f(this, cx);
                cx.notify();
            }))))
    }

    /// The Reset button of a changed setting (None when it is at its default); give it to
    /// [`SRow::reset`], which also marks the row. `id` is an entry of [`super::settings_resets::RESETS`].
    pub(super) fn reset_button(&self, id: &'static str, c: Colors, cx: &mut Context<Self>) -> Option<AnyElement> {
        let entry = super::settings_resets::find(id)?;
        let changed = (entry.changed)(self.state.read(cx));
        self.reset_button_with(id, changed, entry.label, c, cx, entry.reset)
    }

    /// [`Self::reset_button`] for a setting with its own state, e.g. one agent's model.
    pub(super) fn reset_button_with(&self, id: impl std::fmt::Display, changed: bool, label: &'static str, c: Colors, cx: &mut Context<Self>, reset: impl Fn(&mut AppState) + 'static) -> Option<AnyElement> {
        changed.then(|| {
            reset_chip(c, SharedString::from(format!("reset-{id}")))
                .tooltip(move |window, cx| gpui_kit::component::tooltip::Tooltip::new(format!("Put “{label}” back to its default")).build(window, cx))
                .on_click(cx.listener(move |this, _, _, cx| {
                    // The row around it may open something itself ([`link_row`]).
                    cx.stop_propagation();
                    this.update_state(cx, |s| reset(s));
                }))
                .into_any_element()
        })
    }
}

/// The small "↶ Reset" before a changed setting's control.
pub(super) fn reset_chip(c: Colors, id: impl Into<ElementId>) -> Stateful<Div> {
    div().id(id).flex_shrink_0().h(H_BTN_SM).flex().items_center().gap(SP_2).px(px(7.0)).rounded(px(5.0)).text_size(T_XS).font_weight(FontWeight::NORMAL).text_color(c.subtle).cursor_pointer()
        .hover(move |d| d.bg(c.hover).text_color(c.fg))
        .child(Icon::new(IconName::Undo2).size(px(11.0)))
        .child("Reset")
}

/// The track of a segmented control: the app colour with a hairline, in every theme.
pub(super) fn seg_track(c: Colors) -> Div {
    div().flex_shrink_0().flex().items_center().gap(SP_1).p(SP_1).rounded(R_MD).bg(c.app).border_1().border_color(c.border)
}

/// One 24px choice of a [`seg_track`]: the selected one is raised (face, hairline, small shadow).
pub(super) fn seg_item(c: Colors, id: impl Into<ElementId>, on: bool) -> Stateful<Div> {
    div().id(id).h(H_BTN_SM).flex().items_center().justify_center().gap(SP_3).px(SP_5).rounded(R_SM).text_size(T_SM).font_weight(FontWeight::MEDIUM).cursor_pointer().whitespace_nowrap()
        .border_1()
        .when(on, |d| d.bg(c.raised).border_color(c.border_strong).text_color(c.fg).shadow(crate::ui::kit::shadow_xs(c)))
        .when(!on, move |d| d.border_color(gpui_kit::transparent_black()).text_color(c.muted).hover(move |d| d.text_color(c.fg)))
}

pub(super) fn alpha(color: Hsla, a: f32) -> Hsla {
    Hsla { a, ..color }
}

/// A switch (the mockup's `.switch`): 28×16, accent when on.
pub(super) fn switch(c: Colors, on: bool) -> Div {
    switch_sized(c, on, 28.0, 16.0)
}

/// The smaller switch inside lists and tables: 24×14.
pub(super) fn mini_switch(c: Colors, on: bool) -> Div {
    switch_sized(c, on, 24.0, 14.0)
}

fn switch_sized(c: Colors, on: bool, w: f32, h: f32) -> Div {
    let knob = if on { c.on_accent } else if c.light { gpui_kit::white() } else { crate::theme::blend(c.fg, c.panel, 0.18) };
    div().w(px(w)).h(px(h)).flex_shrink_0().flex().rounded_full().p(SP_1)
        .bg(if on { c.accent } else { alpha(c.fg, 0.16) })
        .when(on, |d| d.justify_end())
        .child(div().size(px(h - 4.0)).rounded_full().bg(knob).shadow(crate::ui::kit::shadow_xs(c)))
}

/// A radio button (16px): a quiet edge, accent with a dot when chosen.
pub(super) fn radio(c: Colors, on: bool) -> Div {
    let d = div().size(px(16.0)).flex_shrink_0().rounded_full().flex().items_center().justify_center().border_1();
    if on { d.bg(c.accent).border_color(c.accent).child(div().size(px(6.0)).rounded_full().bg(c.on_accent)) } else { d.bg(c.raised).border_color(alpha(c.fg, 0.26)) }
}

/// A checkbox (16px): a quiet edge, accent with a tick when checked.
pub(super) fn checkbox(c: Colors, on: bool) -> Div {
    let d = div().size(px(16.0)).flex_shrink_0().rounded(px(4.0)).flex().items_center().justify_center().border_1();
    if on { d.bg(c.accent).border_color(c.accent).child(Icon::new(IconName::Check).size(px(12.0)).text_color(c.on_accent)) } else { d.bg(c.raised).border_color(alpha(c.fg, 0.26)) }
}

/// Rows of a section (the mockup's `.rows`): a hairline above and between them, no box. Add rows
/// as direct children and don't draw your own top border.
pub(super) fn panel(c: Colors) -> Panel {
    Panel { base: div().flex().flex_col().border_t_1().border_color(c.border), line: c.border, children: Vec::new() }
}

/// [`panel`] by its new name.
pub(super) fn rows(c: Colors) -> Panel {
    panel(c)
}

/// The column [`panel`] builds: puts a divider between its children.
pub(super) struct Panel {
    base: Div,
    line: Hsla,
    children: Vec<AnyElement>,
}

impl Styled for Panel {
    fn style(&mut self) -> &mut StyleRefinement {
        self.base.style()
    }
}

impl ParentElement for Panel {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.children.extend(elements);
    }
}

impl IntoElement for Panel {
    type Element = Div;

    fn into_element(self) -> Div {
        let Panel { mut base, line, children } = self;
        // Rows laid out side by side, or spaced with a gap, have no lines between them.
        let style = base.style();
        let column = !matches!(style.flex_direction, Some(FlexDirection::Row | FlexDirection::RowReverse)) && style.gap.height.is_none();
        for (i, child) in children.into_iter().enumerate() {
            base = base.child(if i > 0 && column {
                div().relative().flex().flex_col().child(child).child(div().absolute().top_0().left_0().right_0().h(px(1.0)).bg(line)).into_any_element()
            } else {
                child
            });
        }
        base
    }
}

/// A card for a thing that is an object (an agent, a model, a store item, an endpoint, an
/// account): a hairline box, no fill; [`card_hover`] for clickable ones.
pub(super) fn card(c: Colors) -> Div {
    div().flex().flex_col().min_w_0().rounded(px(10.0)).border_1().border_color(c.border)
}

/// [`card`] that lights up under the mouse.
pub(super) fn card_hover(c: Colors, id: impl Into<ElementId>) -> Stateful<Div> {
    card(c).id(id).cursor_pointer().hover(move |d| d.bg(c.hover).border_color(c.border_strong))
}

/// The selected look of a picked card: a neutral fill and a thin accent edge.
pub(super) fn picked(c: Colors, d: Div) -> Div {
    d.bg(if c.light { alpha(c.accent, 0.03) } else { c.hover }).border_color(alpha(c.accent, 0.55))
}

/// A grid of `cols` equal columns for cards (see [`grid_cols`]).
pub(super) fn card_grid(cols: usize, gap: Pixels) -> Div {
    div().grid().grid_cols(cols.max(1) as u16).gap(gap)
}

/// How many columns of at least `min` px (with `gap` between) fit in `width`.
pub(super) fn grid_cols(width: f32, min: f32, gap: f32) -> usize {
    (((width + gap) / (min + gap)).floor() as usize).max(1)
}

pub(super) fn kbd(c: Colors, _mono: &SharedString, text: &str) -> Div {
    kbd_key(c, text)
}

/// A key cap (the mockup's `kbd`).
pub(super) fn kbd_key(c: Colors, text: &str) -> Div {
    crate::ui::kit::kbd_key(c, text)
}

/// A line above a tab's content, with shortcuts or a control on the right.
pub(super) fn intro(c: Colors, text: &str, right: Option<AnyElement>) -> Div {
    div().flex().items_center().gap_2p5().text_size(T_SM).text_color(c.muted).child(text.to_string()).child(div().flex_1()).children(right)
}

/// A section's title above its rows, for a page column with `gap_4` between children: 28px above,
/// 8px to the rows (the column's 16 plus the margins).
pub(super) fn section(c: Colors, title: &str, right: Option<String>) -> Div {
    section_with(c, title, Vec::new(), right.map(|r| div().child(r).into_any_element()))
}

/// [`section`] for a column with its own small gap.
pub(super) fn section_tight(c: Colors, title: &str, right: Option<String>) -> Div {
    section(c, title, right).mb_0().mt_0()
}

/// [`section`] with marks (a reset mark, a badge) after the title and any element on the right.
pub(super) fn section_with(c: Colors, title: &str, marks: Vec<AnyElement>, right: Option<AnyElement>) -> Div {
    section_head(c, title, None, marks, right).mt(SECTION_GAP - px(16.0)).mb(TITLE_GAP - px(16.0))
}

/// The title line of a section: title (13/600), a short hint after it or a longer one below, marks
/// after the title and meta or actions on the right.
pub(super) fn section_head(c: Colors, title: &str, hint: Option<&str>, marks: Vec<AnyElement>, right: Option<AnyElement>) -> Div {
    section_head_lead(c, None, title, hint, marks, right)
}

/// [`section_head`] with a mark before the title (an agent's logo).
fn section_head_lead(c: Colors, lead: Option<AnyElement>, title: &str, hint: Option<&str>, marks: Vec<AnyElement>, right: Option<AnyElement>) -> Div {
    let short = hint.is_some_and(|h| h.chars().count() <= 60);
    div().flex().flex_col()
        .child(div().flex().items_center().gap(SP_4).min_h(px(24.0))
            .children(lead)
            .child(div().flex_shrink_0().text_size(T_MD).font_weight(FontWeight::SEMIBOLD).text_color(c.fg).child(title.to_string()))
            .when(short, |d| d.child(div().min_w_0().truncate().text_size(T_SM).text_color(c.subtle).child(hint.unwrap_or_default().to_string())))
            .children(marks)
            .child(div().flex_1())
            .children(right.map(|r| div().flex().flex_shrink_0().items_center().gap(SP_3).text_size(T_XS).text_color(c.subtle).child(r))))
        .when(!short && hint.is_some(), |d| d.child(div().mt(SP_1).max_w(px(640.0)).text_size(T_SM).text_color(c.muted).child(hint.unwrap_or_default().to_string())))
}

/// A page's sections, in a column that spaces them itself ([`sect`]).
pub(super) fn page_col() -> Div {
    // The first section's 28px less this leaves 12px under the header (plus its 6).
    div().flex().flex_col().mt(px(-16.0))
}

/// A whole section: its [`section_head`] and its body (rows, cards, a table). Put sections in a
/// [`page_col`].
pub(super) fn sect(c: Colors, title: &str) -> Sect {
    Sect { c, lead: None, title: title.to_string(), hint: None, marks: Vec::new(), right: None, body: Vec::new() }
}

pub(super) struct Sect {
    c: Colors,
    lead: Option<AnyElement>,
    title: String,
    hint: Option<String>,
    marks: Vec<AnyElement>,
    right: Option<AnyElement>,
    body: Vec<AnyElement>,
}

impl Sect {
    /// One line on why the section is there (after the title when short, else below).
    pub fn hint(mut self, hint: impl Into<String>) -> Self {
        self.hint = Some(hint.into());
        self
    }

    /// A mark before the title (an agent's logo).
    pub fn lead(mut self, lead: impl IntoElement) -> Self {
        self.lead = Some(lead.into_any_element());
        self
    }

    /// A mark after the title (a badge).
    pub fn mark(mut self, mark: Option<AnyElement>) -> Self {
        self.marks.extend(mark);
        self
    }

    /// Meta or actions on the right of the title.
    pub fn right(mut self, right: impl IntoElement) -> Self {
        self.right = Some(right.into_any_element());
        self
    }
}

impl ParentElement for Sect {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.body.extend(elements);
    }
}

impl IntoElement for Sect {
    type Element = Div;

    fn into_element(self) -> Div {
        let Sect { c, lead, title, hint, marks, right, body } = self;
        div().flex().flex_col().mt(SECTION_GAP).min_w_0()
            .child(anchor(div().relative(), &title).child(section_head_lead(c, lead, &title, hint.as_deref(), marks, right)))
            .child(div().mt(TITLE_GAP).flex().flex_col().gap(px(12.0)).min_w_0().children(body))
    }
}

/// A setting's row: label (and description under it) on the left, its control on the same line on
/// the right. Build with [`srow`].
pub(super) struct SRow {
    c: Colors,
    icon: Option<IconName>,
    label: SharedString,
    badges: Vec<AnyElement>,
    desc: Option<AnyElement>,
    hint: Option<SharedString>,
    control: Option<AnyElement>,
    reset: Option<AnyElement>,
    why: Option<SharedString>,
    disabled: bool,
    full: Option<AnyElement>,
}

/// A row for the setting `label`.
pub(super) fn srow(c: Colors, label: impl Into<SharedString>) -> SRow {
    let label = label.into();
    SRow { c, icon: row_icon(&label), label, badges: Vec::new(), desc: None, hint: None, control: None, reset: None, why: None, disabled: false, full: None }
}

/// The icon a settings row shows left of its name, picked by that name so every page's rows get
/// one without each call naming it ([`SRow::icon`] overrides it). Unknown names get none.
fn row_icon(label: &str) -> Option<IconName> {
    use IconName as I;
    Some(match label {
        // General, Browser, Appearance
        "Text size" => I::ALargeSmall,
        "Open projects and worktrees in" => I::FolderOpen,
        "Keyboard shortcuts" => I::Keyboard,
        "Restart required" => I::RotateCw,
        "Frame rate" => I::Gauge,
        "Image quality" => I::Image,
        "Resolution" => I::Monitor,
        "Remote quality" => I::Wifi,
        "Hardware acceleration" => I::Cpu,
        "Light or dark" => I::SunMoon,
        "Ring style" => I::CircleDashed,
        "Ring size" => I::Ruler,
        "Ring fill" => I::Gauge,
        "Icon set" => I::Shapes,
        "Group threads by" => I::LayoutList,
        "Thread rows" => I::Rows3,
        "Open sub-agents as panes" => I::Columns2,
        "Settle idle threads" => I::Moon,
        "Settle after" | "Check every" => I::Timer,
        // Agents
        "When the default agent isn't installed" => I::Bot,
        "Always open new agents in their own worktree" => I::GitBranch,
        "Auto-clean merged worktrees" => I::Eraser,
        "Prompt" => I::MessageSquare,
        "Run tests when an agent finishes" => I::TestTube,
        "Screenshot the dev server" => I::Camera,
        "Estimate how far working agents are" => I::Activity,
        // WinferCode
        "View width" => I::MoveHorizontal,
        "Plan sidebar" => I::PanelRight,
        "Model" | "Home's model" => I::Sparkles,
        "Reasoning effort" | "Send level to chat template" => I::Brain,
        "Auto-approve in panes" => I::ShieldCheck,
        "Always-allowed commands" => I::SquareTerminal,
        "Resume after usage limits" => I::Repeat,
        "Name" => I::Tag,
        "Enabled" => I::Power,
        "Endpoint URL" => I::Link,
        "API key" => I::KeyRound,
        "API format" => I::Braces,
        "Context window" => I::Ruler,
        "Web search" => I::Globe,
        "Allow fallbacks" => I::Repeat,
        "Data collection" => I::Database,
        "Ignore providers" => I::EyeOff,
        "Only providers" => I::ListChecks,
        "Provider order" => I::ListOrdered,
        "Quantizations" => I::Cpu,
        "Require parameters" => I::SlidersHorizontal,
        "Sort by" => I::ArrowDownUp,
        "Zero Data Retention (ZDR)" => I::ShieldCheck,
        // Connect, Mobile
        "Notifications" => I::Bell,
        "Sync Jarvis's memory" => I::Brain,
        "Sync secrets" => I::KeyRound,
        "Unpair" => I::Unlink,
        "Connect" => I::Network,
        "Discoverable on this network" => I::Radar,
        "Relay URL" => I::RadioTower,
        // Home, Jarvis
        "Task orchestrators' model" => I::Workflow,
        "Conversation" => I::MessageSquare,
        "Memory files" => I::FileText,
        "Brief when I'm back" => I::Inbox,
        "Act without asking" => I::Zap,
        "Agents with their own shell" => I::Terminal,
        "Desktop helper" => I::MonitorCog,
        "Home's own shell" => I::SquareTerminal,
        "Pause when I use mouse or keyboard" => I::MousePointer,
        "Remote desktops and VMs" => I::Monitor,
        // Plugins, Backup, Diagnostics
        "Plugins folder" | "Log folder" => I::Folder,
        "Hide names on plugin tabs" => I::EyeOff,
        "Include secrets" => I::KeyRound,
        "Passphrase" | "Passphrase for the secrets" => I::Lock,
        "Replace this machine's data" => I::HardDrive,
        "Copy summary" => I::Copy,
        "Export report…" => I::FileDown,
        "Share anonymous usage data" => I::ChartBar,
        "Verbose logging" => I::ScrollText,
        "Clear logs" => I::Eraser,
        _ => return None,
    })
}

impl SRow {
    /// An icon before the label (what the setting is about, at a glance).
    pub fn icon(mut self, icon: IconName) -> Self {
        self.icon = Some(icon);
        self
    }

    /// What the setting does, wrapping under the label.
    pub fn desc(mut self, desc: impl Into<SharedString>) -> Self {
        self.desc = Some(div().child(desc.into()).into_any_element());
        self
    }

    /// [`Self::desc`] as any element (with a link in it).
    pub fn desc_el(mut self, desc: impl IntoElement) -> Self {
        self.desc = Some(desc.into_any_element());
        self
    }

    /// A smaller note under the description (another place to change it).
    pub fn hint(mut self, hint: impl Into<SharedString>) -> Self {
        self.hint = Some(hint.into());
        self
    }

    /// A badge after the label.
    pub fn badge(mut self, badge: impl IntoElement) -> Self {
        self.badges.push(badge.into_any_element());
        self
    }

    /// The control on the right.
    pub fn control(mut self, control: impl IntoElement) -> Self {
        self.control = Some(control.into_any_element());
        self
    }

    /// The Reset button of a changed setting ([`Root::reset_button`]); Some also marks the row.
    pub fn reset(mut self, reset: Option<AnyElement>) -> Self {
        self.reset = reset;
        self
    }

    /// Dims the row when `off`, saying why under it.
    pub fn disabled(mut self, off: bool, why: impl Into<SharedString>) -> Self {
        if off {
            self.disabled = true;
            self.why = Some(why.into());
        }
        self
    }

    /// Something under the label, full width (a theme grid, a text box).
    pub fn full(mut self, full: impl IntoElement) -> Self {
        self.full = Some(full.into_any_element());
        self
    }
}

impl IntoElement for SRow {
    type Element = Div;

    fn into_element(self) -> Div {
        let SRow { c, icon, label, badges, desc, hint, control, reset, why, disabled, full } = self;
        let anchor_label = label.clone();
        let changed = reset.is_some();
        let dim = |d: Div| if disabled { d.opacity(0.42) } else { d };
        let text = div().flex_1().min_w_0().flex().flex_col()
            .child(dim(div().flex().items_center().gap(SP_3).min_w_0().text_size(T_MD).font_weight(FontWeight::MEDIUM).text_color(c.fg).child(div().min_w_0().child(label)).children(badges)))
            .children(desc.map(|d| dim(div().text_size(T_SM).line_height(px(17.0)).text_color(c.muted).child(d))))
            .children(hint.map(|h| div().mt(SP_3).text_size(T_XS).text_color(c.subtle).child(h)))
            .children(why.map(|w| div().mt(SP_3).flex().items_center().gap(px(5.0)).text_size(T_XS).text_color(c.subtle).child(Icon::new(IconName::Lock).size(px(11.0))).child(w)));
        let ctl = (control.is_some() || reset.is_some()).then(|| {
            dim(div().flex_shrink_0().flex().items_center().justify_end().gap(SP_4).children(reset).children(control)).when(disabled, |d| d.occlude())
        });
        anchor(div().relative().flex().flex_col().justify_center().min_h(ROW_H).py(px(7.0)), &anchor_label)
            .child(div().flex().items_center().gap(ROW_GAP)
                .child(div().flex_1().min_w_0().flex().items_start().gap(SP_6)
                    .children(icon.map(|i| dim(div().mt(px(1.0)).flex_shrink_0().text_color(c.subtle).child(Icon::new(i).size(px(16.0))))))
                    .child(text))
                .children(ctl))
            .children(full.map(|f| div().mt(SP_6).child(f)))
            .when(changed, |d| d.child(div().absolute().left(CHANGED_DOT_X).top(px(20.0)).size(px(6.0)).rounded_full().bg(c.accent)))
    }
}

/// A row for an object (an installed plugin, a machine, an endpoint): plain icon, name with badges,
/// a line under it, meta and controls on the right.
pub(super) fn orow(c: Colors, icon: Option<AnyElement>, name: impl Into<SharedString>, sub: Option<SharedString>) -> ORow {
    ORow { c, icon, name: name.into(), badges: Vec::new(), sub, sub_el: None, extra: Vec::new(), meta: None, right: Vec::new(), dim: false }
}

pub(super) struct ORow {
    c: Colors,
    icon: Option<AnyElement>,
    name: SharedString,
    badges: Vec<AnyElement>,
    sub: Option<SharedString>,
    sub_el: Option<AnyElement>,
    extra: Vec<AnyElement>,
    meta: Option<SharedString>,
    right: Vec<AnyElement>,
    dim: bool,
}

impl ORow {
    pub fn badge(mut self, badge: impl IntoElement) -> Self {
        self.badges.push(badge.into_any_element());
        self
    }

    /// The line under the name as an element (a mono command, a coloured status).
    pub fn sub_el(mut self, sub: impl IntoElement) -> Self {
        self.sub_el = Some(sub.into_any_element());
        self
    }

    /// More under the line (chips, an error), wrapping, with a little space above.
    pub fn extra(mut self, extra: impl IntoElement) -> Self {
        self.extra.push(extra.into_any_element());
        self
    }

    pub fn meta(mut self, meta: impl Into<SharedString>) -> Self {
        self.meta = Some(meta.into());
        self
    }

    pub fn right(mut self, right: impl IntoElement) -> Self {
        self.right.push(right.into_any_element());
        self
    }

    pub fn dim(mut self, dim: bool) -> Self {
        self.dim = dim;
        self
    }
}

impl IntoElement for ORow {
    type Element = Div;

    fn into_element(self) -> Div {
        let ORow { c, icon, name, badges, sub, sub_el, extra, meta, right, dim } = self;
        div().flex().items_center().gap(SP_6).min_h(OBJECT_ROW_H).py(px(9.0)).when(dim, |d| d.opacity(0.55))
            .children(icon.map(|i| div().size(px(20.0)).flex_shrink_0().flex().items_center().justify_center().text_color(c.muted).child(i)))
            .child(div().flex_1().min_w_0().flex().flex_col()
                .child(div().flex().items_center().gap(SP_3).min_w_0().font_weight(FontWeight::MEDIUM).text_size(T_MD).text_color(c.fg).child(div().min_w_0().truncate().child(name)).children(badges))
                .children(sub.map(|s| div().text_size(T_SM).text_color(c.muted).child(s)))
                .children(sub_el.map(|s| div().min_w_0().truncate().text_size(T_SM).text_color(c.muted).child(s)))
                .children(extra.into_iter().map(|e| div().mt(SP_3).min_w_0().child(e))))
            .children(meta.map(|m| div().flex_shrink_0().text_size(T_XS).text_color(c.subtle).whitespace_nowrap().child(m)))
            .when(!right.is_empty(), |d| d.child(div().flex_shrink_0().flex().items_center().gap(SP_4).children(right)))
    }
}

/// Makes a whole row ([`srow`], [`orow`]) the click target of the one thing it opens: add the
/// `on_click`, and end the row with [`row_chevron`] (or another [`row_mark`]) instead of a button.
/// Its highlight reaches a little past the text on both sides, so don't clip the list around it.
/// Anything else clickable in the row must call `cx.stop_propagation()`.
pub(super) fn link_row(c: Colors, id: impl Into<ElementId>, row: impl IntoElement) -> Stateful<Div> {
    div().id(id).mx(px(-10.0)).px(px(10.0)).rounded(px(9.0)).cursor_pointer().hover(move |d| d.bg(c.hover)).child(row)
}

/// The end of a [`link_row`] that opens something in winfer.
pub(super) fn row_chevron(c: Colors) -> Icon {
    row_mark(c, IconName::ChevronRight)
}

/// A quiet icon at the end of a [`link_row`], for one that leads elsewhere (a folder in Finder).
pub(super) fn row_mark(c: Colors, icon: IconName) -> Icon {
    Icon::new(icon).size(ICON_SM).text_color(c.subtle)
}

/// The box of a text field in a row (28px, raised, hairline): add an `Input` with `appearance(false)`.
pub(super) fn field(c: Colors, width: f32) -> Div {
    div().w(px(width)).h(H_BTN).flex_shrink_0().flex().items_center().px(SP_1).rounded(R_SM).bg(c.raised).border_1().border_color(c.border_strong).text_size(T_MD).text_color(c.fg).overflow_hidden()
}

/// The last row of an object list that adds one: a plus, the label and what it needs.
pub(super) fn add_row(c: Colors, id: impl Into<ElementId>, label: impl Into<SharedString>, sub: impl Into<SharedString>) -> Stateful<Div> {
    div().id(id).flex().items_center().gap(SP_6).min_h(OBJECT_ROW_H).py(px(9.0)).px(SP_5).mx(px(-10.0)).rounded(px(9.0)).cursor_pointer()
        .hover(move |d| d.bg(c.hover))
        .child(div().size(px(20.0)).flex_shrink_0().flex().items_center().justify_center().text_color(c.muted).child(Icon::new(IconName::Plus).size(ICON_SM)))
        .child(div().flex_1().min_w_0().flex().flex_col()
            .child(div().text_size(T_MD).font_weight(FontWeight::MEDIUM).text_color(c.fg).child(label.into()))
            .child(div().text_size(T_SM).text_color(c.muted).child(sub.into())))
}

/// A plain icon where a tile used to be (no background): 20px box, 18px glyph.
pub(super) fn plain_icon(color: Hsla, icon: IconName) -> Div {
    div().size(px(20.0)).flex_shrink_0().flex().items_center().justify_center().text_color(color).child(Icon::new(icon).size(px(18.0)))
}

/// A column of a [`table`]: its header, a fixed width (None: takes the rest) and alignment.
#[derive(Clone, Copy)]
pub(super) struct Col {
    pub label: &'static str,
    pub width: Option<f32>,
    pub right: bool,
}

impl Col {
    pub const fn flex(label: &'static str) -> Self {
        Self { label, width: None, right: false }
    }

    pub const fn fixed(label: &'static str, width: f32) -> Self {
        Self { label, width: Some(width), right: false }
    }

    pub const fn right(mut self) -> Self {
        self.right = true;
        self
    }
}

/// A hairline table (the mockup's `.tbl`): small header, a line under each row but the last.
pub(super) fn table(c: Colors, cols: &[Col], rows: Vec<Vec<AnyElement>>) -> Div {
    let cell = |col: &Col, d: Div| {
        let d = match col.width {
            Some(w) => d.w(px(w)).flex_shrink_0(),
            None => d.flex_1().min_w_0(),
        };
        if col.right { d.flex().justify_end() } else { d }
    };
    let n = rows.len();
    let mut t = div().flex().flex_col().text_size(T_SM)
        .child(div().flex().items_center().gap(SP_6).pb(SP_4).border_b_1().border_color(c.border)
            .children(cols.iter().map(|col| cell(col, div().text_size(T_XS).font_weight(FontWeight::MEDIUM).text_color(c.subtle).whitespace_nowrap().child(col.label)))));
    for (i, row) in rows.into_iter().enumerate() {
        let mut r = div().flex().items_center().gap(SP_6).py(px(11.0)).text_color(c.muted).when(i + 1 < n, |d| d.border_b_1().border_color(c.border));
        for (col, el) in cols.iter().zip(row) {
            r = r.child(cell(col, div().flex().items_center().child(el)));
        }
        t = t.child(r);
    }
    t
}

/// A small tag (the mockup's `.badge`) in a colour: 18px, radius 5, 11px medium on a faint tint.
pub(super) fn badge(color: Hsla, text: impl Into<SharedString>) -> Div {
    div().h(px(18.0)).flex().flex_shrink_0().items_center().gap(SP_2).px(SP_3).rounded(px(5.0)).bg(alpha(color, 0.13)).text_size(T_XS).font_weight(FontWeight::MEDIUM).text_color(color).whitespace_nowrap().child(text.into())
}

/// A [`badge`] with an icon before its text.
pub(super) fn badge_icon(color: Hsla, icon: IconName, text: impl Into<SharedString>) -> Div {
    div().h(px(18.0)).flex().flex_shrink_0().items_center().gap(SP_2).pl(px(5.0)).pr(SP_3).rounded(px(5.0)).bg(alpha(color, 0.13)).text_size(T_XS).font_weight(FontWeight::MEDIUM).text_color(color).whitespace_nowrap()
        .child(Icon::new(icon).size(px(11.0)))
        .child(text.into())
}

pub(super) fn small_label(c: Colors, title: impl Into<SharedString>, sub: impl Into<SharedString>) -> Div {
    div().flex_1().min_w_0().flex().flex_col().child(div().text_size(T_MD).font_weight(FontWeight::MEDIUM).text_color(c.fg).child(title.into())).child(div().text_size(T_SM).text_color(c.muted).child(sub.into()))
}

/// An icon where a tinted tile used to be: plain, no background (`size` keeps the layout's box).
pub(super) fn icon_tile(color: Hsla, icon: IconName, size: f32) -> Div {
    let glyph = (size * 0.62).clamp(14.0, 20.0);
    div().size(px(size.min(24.0))).flex_shrink_0().flex().items_center().justify_center().text_color(color).child(Icon::new(icon).size(px(glyph)))
}

/// A note with an icon: info (accent), a warning or an error. A faint tint of its colour.
pub(super) fn banner(color: Hsla, icon: IconName, text: impl Into<SharedString>) -> Div {
    div().flex().items_start().gap_2p5().px(SP_6).py(SP_5).rounded(R_MD).bg(alpha(color, 0.08)).text_size(T_SM).text_color(color)
        .child(div().mt(px(1.0)).child(Icon::new(icon).size(ICON_SM).flex_shrink_0()))
        .child(div().flex_1().min_w_0().child(text.into()))
}

/// A quiet note (the mockup's `.note`): neutral fill, muted text.
pub(super) fn note(c: Colors, icon: IconName, text: impl IntoElement) -> Div {
    div().flex().items_start().gap_2p5().px(SP_6).py(SP_5).rounded(R_MD).bg(c.hover).text_size(T_SM).text_color(c.muted)
        .child(div().mt(px(1.0)).text_color(c.subtle).child(Icon::new(icon).size(ICON_SM)))
        .child(div().flex_1().min_w_0().child(text))
}

/// A thin meter: `share` of the bar (0–1) in `color`.
pub(super) fn meter(c: Colors, share: f32, color: Hsla, height: f32) -> Div {
    div().relative().h(px(height)).rounded_full().bg(c.active).overflow_hidden()
        .child(div().absolute().top_0().bottom_0().left_0().w(relative(share.clamp(0.0, 1.0))).rounded_full().bg(color))
}

/// A centered icon and text for an empty list (a spinner for [`IconName::LoaderCircle`]).
pub(super) fn empty_state(c: Colors, icon: IconName, text: impl Into<SharedString>) -> Div {
    empty_full(c, icon, None, text, None)
}

/// The empty state with a title and an action (the mockup's `.empty`).
pub(super) fn empty_full(c: Colors, icon: IconName, title: Option<SharedString>, text: impl Into<SharedString>, action: Option<AnyElement>) -> Div {
    let text: SharedString = text.into();
    let glyph: AnyElement = if matches!(icon, IconName::LoaderCircle) {
        crate::ui::code_view::spinner(c.subtle, 22.0, text.clone()).into_any_element()
    } else {
        Icon::new(icon).size(px(22.0)).text_color(c.subtle).into_any_element()
    };
    empty_with(c, glyph, title, text, action)
}

/// [`empty_full`] with any picture on top (a service's logo).
pub(super) fn empty_with(c: Colors, glyph: AnyElement, title: Option<SharedString>, text: impl Into<SharedString>, action: Option<AnyElement>) -> Div {
    let text: SharedString = text.into();
    div().flex().flex_col().items_center().justify_center().gap(SP_3).px(px(20.0)).py(px(36.0)).text_size(T_SM).text_color(c.muted)
        .child(div().mb(SP_1).child(glyph))
        .children(title.map(|t| div().text_size(T_MD).font_weight(FontWeight::MEDIUM).text_color(c.fg).child(t)))
        .child(div().text_center().max_w(px(420.0)).child(text))
        .children(action.map(|a| div().mt(SP_4).child(a)))
}

/// A loading line: spinner and what is being fetched.
pub(super) fn loading(c: Colors, text: impl Into<SharedString>) -> Div {
    let text: SharedString = text.into();
    div().flex().items_center().gap(SP_4).py(SP_6).text_size(T_SM).text_color(c.muted).child(crate::ui::code_view::spinner(c.subtle, 12.0, text.clone())).child(text)
}

#[cfg(test)]
mod tests {
    use super::{grid_cols, link_row, row_chevron, srow};
    use gpui_kit::{InteractiveElement, IntoElement, Modifiers, ParentElement, StatefulInteractiveElement, Styled, div, point, px};

    /// A clickable row with a small button of its own, counting the clicks on each.
    struct Clicks {
        row: usize,
        inner: usize,
    }

    impl gpui_kit::Render for Clicks {
        fn render(&mut self, _: &mut gpui_kit::Window, cx: &mut gpui_kit::Context<Self>) -> impl IntoElement {
            let c = crate::theme::colors("dark");
            let inner = div().id("inner").debug_selector(|| "inner".into()).size(px(20.0)).on_click(cx.listener(|this, _, _, cx| {
                cx.stop_propagation();
                this.inner += 1;
            }));
            let row = srow(c, "Row").reset(Some(inner.into_any_element())).control(row_chevron(c));
            div().size_full().p(px(40.0)).child(link_row(c, "row", row).debug_selector(|| "row".into()).on_click(cx.listener(|this, _, _, _| this.row += 1)))
        }
    }

    #[gpui_kit::test]
    fn a_link_row_opens_from_anywhere_but_its_own_buttons(cx: &mut gpui_kit::TestAppContext) {
        cx.update(gpui_kit::component::init);
        let (view, vcx) = cx.add_window_view(|_, _| Clicks { row: 0, inner: 0 });
        vcx.run_until_parked();
        let row = vcx.debug_bounds("row").expect("row drawn");
        let inner = vcx.debug_bounds("inner").expect("button drawn");
        vcx.simulate_click(point(row.left() + px(3.0), row.center().y), Modifiers::none());
        vcx.simulate_click(point(row.right() - px(3.0), row.center().y), Modifiers::none());
        assert_eq!(view.read_with(vcx, |v, _| (v.row, v.inner)), (2, 0), "both ends of the row open it");
        vcx.simulate_click(inner.center(), Modifiers::none());
        assert_eq!(view.read_with(vcx, |v, _| (v.row, v.inner)), (2, 1), "its button acts alone");
    }

    #[test]
    fn grid_fits_columns_of_a_minimum_width() {
        assert_eq!(grid_cols(816.0, 230.0, 10.0), 3);
        assert_eq!(grid_cols(600.0, 230.0, 10.0), 2);
        assert_eq!(grid_cols(100.0, 230.0, 10.0), 1);
        assert_eq!(grid_cols(816.0, 128.0, 12.0), 5);
    }
}
