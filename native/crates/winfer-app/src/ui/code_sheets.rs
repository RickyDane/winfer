//! Panels that open over the chat: model, effort, mode, sessions, usage, tasks and the rest
//! (port of `features/code/Sheets.tsx`).

use crate::theme::{T_MD, T_SM, T_XS};
use super::code_view::{CodeView, ease_out, elapsed, rise, spinner, tip};
use crate::code::names::{BACKENDS, ModelTier, backend_of, base_spec, fast_spec, is_fast, model_name, model_tier};
use crate::code::protocol::*;
use crate::code::state::{Sheet, now_ms};
use crate::theme::Colors;
use gpui_kit::assets::IconName;
use gpui_kit::component::Icon;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;

/// Distance from the bottom (px) within which the task log stays pinned to the tail.
const TASK_LOG_BOTTOM_EPS: f32 = 4.0;
/// Maximum width (px) of wide modal sheets including `Sheet::TaskLog`.
const TASK_LOG_SHEET_W: f32 = 560.0;
/// Vertical padding (px) of the modal scrim (`p_4()` = 16px top + 16px bottom).
const TASK_LOG_SCRIM_PAD_Y: f32 = 32.0;
/// Approximate height (px) of the compact `Sheet::TaskLog` title bar ("Task output" + close button).
const TASK_LOG_TITLE_BAR_H: f32 = 32.0;
/// Minimum available sheet height (px) required to pin the task log header at the top.
const TASK_LOG_MIN_FIXED_SHEET_H: f32 = 300.0;
/// Maximum share of the sheet's height the fixed top chrome (title bar + task header) may occupy.
const TASK_LOG_MAX_HEADER_SHARE: f32 = 1.0 / 3.0;

fn task_log_at_bottom(offset_y: f32, max_y: f32) -> bool {
    max_y <= TASK_LOG_BOTTOM_EPS || (max_y + offset_y) <= TASK_LOG_BOTTOM_EPS
}

/// Estimates the rendered height (px) of the compact task log metadata header (status, meta, path).
pub(super) fn estimate_task_log_header_h(has_task: bool, file: Option<&str>, sheet_w: f32) -> f32 {
    if !has_task && file.is_none() {
        return 0.0;
    }
    // Top and bottom padding (`py_2p5()` = 10px each) + bottom divider (1px) when pinned.
    let mut h = 21.0;
    if has_task {
        // Status row (15.5px) + `gap_1()` (4px) + meta row (14.5px).
        h += 34.0;
    }
    if let Some(path) = file {
        let inner_w = (sheet_w - 24.0).max(160.0);
        let chars_per_line = (inner_w / 6.2).floor().max(16.0);
        let lines = (path.chars().count().max(1) as f32 / chars_per_line).ceil();
        // `gap_0p5()` (2px) under the meta row.
        h += lines * 14.0 + if has_task { 2.0 } else { 0.0 };
    }
    h
}

/// Returns `true` when the TaskLog sheet has enough vertical space to keep its metadata header
/// fixed at the top while only the log scrolls beneath it.
pub(super) fn should_fix_task_log_header(available_sheet_h: f32, header_h: f32) -> bool {
    if !available_sheet_h.is_finite()
        || !header_h.is_finite()
        || header_h <= 0.0
        || available_sheet_h < TASK_LOG_MIN_FIXED_SHEET_H
    {
        return false;
    }
    TASK_LOG_TITLE_BAR_H + header_h <= available_sheet_h * TASK_LOG_MAX_HEADER_SHARE
}

struct TaskLogParts {
    header: Option<AnyElement>,
    header_est_h: f32,
    content: AnyElement,
}

/// Tail-following scroll state for the background task/shell output modal (`Sheet::TaskLog`).
pub(super) struct TaskLogScroll {
    pub(super) handle: ScrollHandle,
    /// Task id currently shown in `Sheet::TaskLog` (`None` while closed).
    active_task: Option<String>,
    /// True while auto-following new output at the bottom.
    follow: bool,
    /// True for the single frame after clicking the jump button, before prepaint updates `offset`.
    snap_pending: bool,
}

impl Default for TaskLogScroll {
    fn default() -> Self {
        Self { handle: ScrollHandle::new(), active_task: None, follow: true, snap_pending: false }
    }
}

impl TaskLogScroll {
    pub(super) fn reset(&mut self) {
        if self.active_task.is_some() || !self.follow || self.snap_pending {
            self.active_task = None;
            self.follow = true;
            self.snap_pending = false;
        }
    }

    pub(super) fn snap_to_bottom(&mut self) {
        self.follow = true;
        self.snap_pending = true;
        let max_y = self.handle.max_offset().y;
        self.handle.set_offset(point(px(0.0), -max_y));
        self.handle.scroll_to_bottom();
    }

    /// Synchronizes tail-following state before rendering `Sheet::TaskLog`.
    /// Returns `true` when the user has scrolled away from the bottom and the jump button should show.
    pub(super) fn sync_for_render(&mut self, task_id: Option<&str>) -> bool {
        if self.active_task.as_deref() != task_id {
            self.active_task = task_id.map(str::to_string);
            self.follow = true;
            self.snap_pending = false;
            self.handle.set_offset(point(px(0.0), px(0.0)));
            self.handle.scroll_to_bottom();
            return false;
        }
        if std::mem::take(&mut self.snap_pending) {
            self.follow = true;
            self.handle.scroll_to_bottom();
            return false;
        }
        let max_y = self.handle.max_offset().y / px(1.0);
        let offset_y = self.handle.offset().y / px(1.0);
        let at_bottom = task_log_at_bottom(offset_y, max_y);
        self.follow = at_bottom;
        if self.follow {
            self.handle.scroll_to_bottom();
        }
        !at_bottom
    }
}

const EFFORTS: [&str; 6] = ["minimal", "low", "medium", "high", "xhigh", "max"];

fn effort_label(level: &str) -> String {
    match level {
        "default" => "Default".into(),
        "xhigh" => "Extra high".into(),
        l => l.chars().next().map_or(String::new(), |c| c.to_uppercase().chain(l.chars().skip(1)).collect()),
    }
}

fn effort_hint(level: &str) -> &'static str {
    match level {
        "default" => "The model's own default",
        "minimal" => "Barely any reasoning, fastest",
        "low" => "Quick answers, light reasoning",
        "medium" => "Balanced",
        "high" => "Thorough reasoning",
        "xhigh" => "Very thorough, slower",
        "max" => "As much reasoning as the model can do",
        _ => "",
    }
}

fn title_of(sheet: Sheet) -> (&'static str, IconName) {
    match sheet {
        Sheet::TaskLog => ("Task output", IconName::SquareTerminal),
        Sheet::Usage => ("Context & usage", IconName::Gauge),
        Sheet::Status => ("Status", IconName::Info),
        Sheet::Help => ("Keys & commands", IconName::CircleQuestionMark),
        Sheet::Mcp => ("MCP servers", IconName::Plug),
        Sheet::Login => ("Sign in", IconName::KeyRound),
        Sheet::Agents => ("Sub-agents & tasks", IconName::Bot),
        Sheet::Sessions => ("Resume a session", IconName::Clock),
        Sheet::Btw => ("By the way", IconName::MessageCircleQuestionMark),
        Sheet::Compaction => ("Context compaction", IconName::Shrink),
        Sheet::Model => ("Model", IconName::Cpu),
        Sheet::Effort => ("Reasoning effort", IconName::Zap),
        Sheet::Mode => ("Permission mode", IconName::Shield),
        Sheet::SubagentModel => ("Sub-agent model", IconName::Workflow),
    }
}

fn list_item(c: Colors, id: impl Into<ElementId>, selected: bool) -> Stateful<Div> {
    div().id(id).w_full().flex().items_center().gap_2p5().px_3().py_2().rounded_xl().border_1().cursor_pointer().text_size(px(12.5)).text_color(c.fg)
        .when(selected, |d| d.bg(Hsla { a: 0.12, ..c.accent }))
        .when(!selected, |d| d.hover(move |d| d.bg(c.hover)))
}

fn dim(c: Colors, text: impl Into<SharedString>) -> Div {
    div().text_size(px(11.5)).text_color(c.subtle).child(text.into())
}

/// A task's status icon; a running one spins.
fn status_glyph(running: bool, icon: IconName, color: Hsla, id: SharedString) -> AnyElement {
    if running { spinner(color, 13.0, id).into_any_element() } else { Icon::new(icon).size(px(13.0)).text_color(color).into_any_element() }
}

impl CodeView {
    pub(super) fn render_sheet(&mut self, sheet: Sheet, c: Colors, mono: SharedString, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        if matches!(sheet, Sheet::Usage | Sheet::Compaction) {
            return self.render_usage_sheet(c, mono, cx);
        }
        let (title, icon) = title_of(sheet);
        if matches!(sheet, Sheet::Model | Sheet::SubagentModel | Sheet::Effort | Sheet::Mode) {
            let body = match sheet {
                Sheet::Model => self.sheet_models(false, c, cx),
                Sheet::SubagentModel => self.sheet_models(true, c, cx),
                Sheet::Effort => self.sheet_effort(c, cx),
                Sheet::Mode => self.sheet_mode(c, cx),
                _ => unreachable!(),
            };
            let st = &self.model.read(cx).state;
            let subtitle = match sheet {
                Sheet::Effort => effort_label(if st.effort.is_empty() { "default" } else { &st.effort }),
                Sheet::Mode => st.mode.label().to_string(),
                Sheet::SubagentModel => st.sub_model.clone().unwrap_or_else(|| "same as main".into()),
                _ => if st.model.is_empty() { String::new() } else { model_name(&st.model, st.actual_model.as_deref()) },
            };
            return self.bottom_sheet(title, icon, subtitle, body, c, cx);
        }
        let wide = matches!(sheet, Sheet::Help | Sheet::Usage | Sheet::TaskLog | Sheet::Model | Sheet::SubagentModel);
        let is_task_log = sheet == Sheet::TaskLog;
        let (fixed_header, body_area): (Option<AnyElement>, AnyElement) = if is_task_log {
            let id = self.model.read(cx).state.log_task.clone();
            let task_log_away = self.task_log_scroll.sync_for_render(id.as_deref());
            let pane_w = {
                let w = self.pane_size.width / px(1.0);
                if w > 1.0 { w } else { window.viewport_size().width / px(1.0) }
            };
            let pane_h = {
                let h = self.pane_size.height / px(1.0);
                if h > 1.0 { h } else { window.viewport_size().height / px(1.0) }
            };
            let sheet_w = (pane_w - TASK_LOG_SCRIM_PAD_Y).clamp(240.0, TASK_LOG_SHEET_W);
            let available_sheet_h = (pane_h - TASK_LOG_SCRIM_PAD_Y).max(0.0);
            let parts = self.sheet_task_log_parts(c, mono.clone(), sheet_w, cx);
            let pin_header = parts.header.is_some()
                && should_fix_task_log_header(available_sheet_h, parts.header_est_h);
            let (fixed_header, scroll_content): (Option<AnyElement>, AnyElement) = if pin_header {
                let hdr = parts.header.map(|h| {
                    div()
                        .flex_shrink_0()
                        .px_3()
                        .py_2p5()
                        .border_b_1()
                        .border_color(c.border)
                        .debug_selector(|| "cw-task-log-header-fixed".into())
                        .child(h)
                        .into_any_element()
                });
                (hdr, parts.content)
            } else {
                let combined = match parts.header {
                    Some(h) => div()
                        .flex()
                        .flex_col()
                        .gap_1p5()
                        .child(div().debug_selector(|| "cw-task-log-header-scroll".into()).child(h))
                        .child(parts.content)
                        .into_any_element(),
                    None => parts.content,
                };
                (None, combined)
            };
            let scroll_body = div()
                .id("cw-sheet-body")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .px_3()
                .pt_2p5()
                .pb_3()
                .track_scroll(&self.task_log_scroll.handle)
                .child(scroll_content);
            let jump = task_log_away.then(|| {
                div().absolute().bottom(px(12.0)).left_0().right_0().flex().justify_center().child(
                    div()
                        .id("cw-task-log-jump")
                        .debug_selector(|| "cw-task-log-jump".into())
                        .size(px(32.0))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded_full()
                        .cursor_pointer()
                        .bg(c.raised)
                        .border_1()
                        .border_color(c.border)
                        .shadow(vec![BoxShadow { color: c.shadow, offset: point(px(0.0), px(6.0)), blur_radius: px(18.0), spread_radius: px(0.0), inset: false }])
                        .hover(move |d| d.bg(c.hover))
                        .tooltip(tip("Jump to latest"))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.task_log_scroll.snap_to_bottom();
                            cx.notify();
                        }))
                        .child(Icon::new(IconName::ArrowDown).size(px(16.0)).text_color(c.fg))
                        .with_animation("cw-task-log-jump-in", Animation::new(std::time::Duration::from_millis(180)), |d, t| d.opacity(ease_out(t)).mt(px(6.0 * (1.0 - ease_out(t))))),
                )
            });
            let area = div()
                .relative()
                .flex_1()
                .min_h_0()
                .flex()
                .flex_col()
                .debug_selector(|| "cw-task-log-body".into())
                .child(scroll_body)
                .children(jump)
                .into_any_element();
            (fixed_header, area)
        } else {
            let body = match sheet {
                Sheet::Sessions => self.sheet_sessions(c, cx),
                Sheet::Status => self.sheet_status(c, mono.clone(), cx),
                Sheet::Help => self.sheet_help(c, mono.clone(), cx),
                Sheet::Mcp => self.sheet_mcp(c, cx),
                Sheet::Login => self.sheet_login(c),
                Sheet::Agents => self.sheet_agents(c, cx),
                Sheet::Btw => self.sheet_btw(c, cx),
                Sheet::Model | Sheet::SubagentModel | Sheet::Effort | Sheet::Mode | Sheet::Usage | Sheet::Compaction | Sheet::TaskLog => unreachable!(),
            };
            (None, div().id("cw-sheet-body").flex_1().min_h_0().overflow_y_scroll().p_3().child(body).into_any_element())
        };
        // In the frame above the content, as Settings' chrome: what the sheet is, Esc and close.
        let title_bar = div()
            .h(px(34.0))
            .mb(px(6.0))
            .flex_shrink_0()
            .flex()
            .items_center()
            .gap_2()
            .pl(px(10.0))
            .child(Icon::new(icon).size(px(14.0)).text_color(c.accent))
            .child(div().flex_1().min_w_0().truncate().text_size(T_MD).font_weight(FontWeight::MEDIUM).text_color(c.fg).child(title))
            .child(super::kit::kbd_key(c, "esc"))
            .child(
                super::kit::icon_button(c, "cw-sheet-x", true)
                    .tooltip(super::kit::tip("Close"))
                    .on_click(cx.listener(|this, _, _, cx| this.set_sheet(None, cx)))
                    .child(Icon::new(IconName::X).size(px(14.0))),
            );
        // The frame adds its border and padding round the content, which keeps the sheet's width.
        let frame_w = if wide { TASK_LOG_SHEET_W } else { 440.0 } + 2.0 * (super::kit::MODAL_FRAME + 1.0);
        let scrim = super::kit::modal_backdrop(c, "cw-sheet-scrim").p_4()
            .on_mouse_down(MouseButton::Left, cx.listener(|this, _, _, cx| this.set_sheet(None, cx)))
            .child(
                rise(super::kit::modal_frame(c, "cw-sheet").w(px(frame_w)).max_w_full().max_h_full()
                    .child(title_bar)
                    .child(super::kit::modal_inset(c).children(fixed_header).child(body_area)), SharedString::from(format!("sheet-in-{title}")), 0, 12.0),
            );
        scrim.with_animation(SharedString::from(format!("sheet-scrim-{title}")), Animation::new(std::time::Duration::from_millis(180)), |d, t| d.opacity(t)).into_any_element()
    }

    /// A picker that slides up from the bottom of the pane, over the composer.
    fn bottom_sheet(&mut self, title: &'static str, icon: IconName, subtitle: String, body: AnyElement, c: Colors, cx: &mut Context<Self>) -> AnyElement {
        let panel = div().id("cw-sheet").w_full().max_w(px(super::code_view::COLUMN)).max_h(relative(0.78)).flex().flex_col().rounded_t_2xl().border_1().border_b_0().border_color(c.edge).bg(c.raised).shadow_lg()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(div().w_full().flex().justify_center().pt_2().child(div().w(px(36.0)).h(px(4.0)).rounded_full().bg(c.border_strong)))
            .child(div().flex().items_center().gap_2p5().px_5().pt_2().pb_3()
                .child(div().size(px(26.0)).flex().items_center().justify_center().rounded_lg().bg(Hsla { a: 0.14, ..c.accent }).child(Icon::new(icon).size(px(14.0)).text_color(c.accent)))
                .child(div().flex_1().flex().flex_col().child(div().text_size(px(14.0)).text_color(c.fg).child(title)).when(!subtitle.is_empty(), |d| d.child(div().text_size(px(11.5)).text_color(c.subtle).child(format!("Now: {subtitle}")))))
                .child(div().id("cw-sheet-x").size(px(26.0)).flex().items_center().justify_center().rounded_lg().cursor_pointer().text_color(c.subtle).hover(move |d| d.bg(c.hover).text_color(c.fg)).on_click(cx.listener(|this, _, _, cx| this.set_sheet(None, cx))).child(Icon::new(IconName::X).size(px(14.0)))))
            .child(div().id("cw-sheet-body").flex_1().min_h_0().overflow_y_scroll().px_4().pb_4().child(body));
        let scrim = div().id("cw-sheet-scrim").absolute().top_0().left_0().size_full().flex().flex_col().justify_end().items_center().px_2().bg(Hsla { a: 0.45, ..black() }).occlude()
            .on_mouse_down(MouseButton::Left, cx.listener(|this, _, _, cx| this.set_sheet(None, cx)))
            .child(rise(panel, SharedString::from(format!("drawer-{title}")), 0, 36.0));
        scrim.with_animation(SharedString::from(format!("drawer-scrim-{title}")), Animation::new(std::time::Duration::from_millis(200)), |d, t| d.opacity(t)).into_any_element()
    }

    fn sheet_models(&mut self, sub: bool, c: Colors, cx: &mut Context<Self>) -> AnyElement {
        let m = self.model.read(cx);
        let st = &m.state;
        let current = if sub { st.sub_model.clone().unwrap_or_default() } else { st.model.clone() };
        let models = st.models.clone();
        let mut out = div().flex().flex_col().gap_3();
        if sub {
            let main = st.sub_model.is_none();
            out = out.child(list_item(c, "sub-main", main).on_click(cx.listener(|this, _, _, cx| {
                this.send(Cmd::SetSubagent { model: None, effort: None }, cx);
                this.set_sheet(None, cx);
            })).child(div().flex_1().child("Same as the main model")).when(main, |d| d.child(Icon::new(IconName::Check).size(px(13.0)).text_color(c.accent))));
        }
        if st.models_loading() {
            return out.child(crate::ui::model_skeleton::model_skeleton(c, "sheet-skeleton", 6, 34.0)).into_any_element();
        }
        if models.is_empty() {
            return out.child(dim(c, "No models available.")).into_any_element();
        }
        for (backend, label) in BACKENDS {
            let list: Vec<&ModelInfo> = models.iter().filter(|m| backend_of(&m.spec).map(|b| b.0) == Some(backend) && !is_fast(&m.spec)).collect();
            if list.is_empty() {
                continue;
            }
            let mut group = div().flex().flex_col().gap_1().child(div().px_1().pt_1().text_size(px(10.5)).text_color(c.subtle).child(label.to_uppercase()));
            for info in list {
                let spec = info.spec.clone();
                let tail = spec.split_once('/').map_or(spec.clone(), |(_, t)| t.to_string());
                let selected = if sub { current == tail } else { base_spec(&current) == spec };
                let tier = model_tier(&spec, &info.detail);
                let tier_label = match tier { ModelTier::Fast => "fast", ModelTier::Frontier => "frontier", ModelTier::Balanced => "" };
                let twin = fast_spec(&spec, &models);
                let on_fast = !sub && twin.as_deref() == Some(current.as_str());
                let spec_pick = spec.clone();
                let name = if info.label.is_empty() { model_name(&spec, None) } else { info.label.clone() };
                let mut row = list_item(c, SharedString::from(format!("m-{spec}")), selected || on_fast)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if sub {
                            let tail = spec_pick.split_once('/').map_or(spec_pick.clone(), |(_, t)| t.to_string());
                            this.send(Cmd::SetSubagent { model: Some(tail), effort: None }, cx);
                        } else {
                            this.send(Cmd::SetModel(spec_pick.clone()), cx);
                        }
                        this.set_sheet(None, cx);
                    }))
                    .child(div().size(px(28.0)).flex_shrink_0().flex().items_center().justify_center().rounded_lg().bg(if selected || on_fast { Hsla { a: 0.18, ..c.accent } } else { c.hover })
                        .child(Icon::new(match tier { ModelTier::Fast => IconName::Zap, ModelTier::Frontier => IconName::Sparkles, ModelTier::Balanced => IconName::Cpu }).size(px(14.0)).text_color(if selected || on_fast { c.accent } else { c.muted })))
                    .child(div().flex().flex_col().flex_1().min_w_0().child(div().truncate().text_color(c.fg).child(name)).child(div().truncate().text_size(T_XS).text_color(c.subtle).child(info.detail.clone())));
                if !tier_label.is_empty() {
                    let tint = if matches!(tier, ModelTier::Frontier) { c.accent } else { c.warning };
                    row = row.child(div().text_size(px(10.0)).px_1p5().py_0p5().rounded_full().bg(Hsla { a: 0.14, ..tint }).text_color(tint).child(tier_label));
                }
                if let (Some(fast), false) = (twin, sub) {
                    let spec_fast = if on_fast { spec.clone() } else { fast.clone() };
                    row = row.child(div().id(SharedString::from(format!("fast-{spec}"))).px_1p5().h(px(20.0)).flex().items_center().gap_0p5().rounded_md().border_1().text_size(px(10.5))
                        .text_color(if on_fast { c.warning } else { c.subtle })
                        .on_click(cx.listener(move |this, _, _, cx| { cx.stop_propagation(); this.send(Cmd::SetModel(spec_fast.clone()), cx); this.set_sheet(None, cx); }))
                        .child(Icon::new(IconName::Zap).size(px(10.0))).child("Fast"));
                }
                if selected || on_fast {
                    row = row.child(Icon::new(IconName::Check).size(px(13.0)).text_color(c.accent));
                }
                group = group.child(row);
            }
            out = out.child(group);
        }
        if sub {
            let effort = st.sub_effort.clone().unwrap_or_default();
            if st.sub_model.is_some() {
                let mut row = div().flex().flex_wrap().gap_1().px_2().pt_1().child(dim(c, "Effort"));
                for level in std::iter::once("default").chain(EFFORTS) {
                    let on = (level == "default" && effort.is_empty()) || effort == level;
                    let (model, level_s) = (st.sub_model.clone(), level.to_string());
                    row = row.child(div().id(SharedString::from(format!("se-{level}"))).px_2().h(px(22.0)).flex().items_center().rounded_md().border_1().text_size(T_XS).cursor_pointer()
                        .text_color(if on { c.fg } else { c.muted })
                        .on_click(cx.listener(move |this, _, _, cx| this.send(Cmd::SetSubagent { model: model.clone(), effort: if level_s == "default" { None } else { Some(level_s.clone()) } }, cx)))
                        .child(effort_label(level)));
                }
                out = out.child(row);
            }
        }
        out.into_any_element()
    }

    fn sheet_effort(&mut self, c: Colors, cx: &mut Context<Self>) -> AnyElement {
        let (offered, current, ultra_backend, ultra_on) = {
            let m = self.model.read(cx);
            let st = &m.state;
            let offered = super::code_pickers::match_model(&st.models, &st.model).and_then(|i| i.efforts.clone());
            let current = if st.effort.is_empty() { "default".to_string() } else { st.effort.clone() };
            let ultra_backend = crate::code::names::supports_ultracode(&st.model).then(|| crate::code::names::backend_of(&st.model).map(|b| b.0)).flatten();
            (offered, current, ultra_backend, st.ultracode)
        };
        let levels: Vec<String> = match offered {
            Some(l) if !l.is_empty() => std::iter::once("default".to_string()).chain(l).collect(),
            Some(_) => vec!["default".to_string()],
            None => std::iter::once("default").chain(EFFORTS).map(String::from).collect(),
        };
        let mut strip = div().flex().flex_wrap().gap_2();
        for level in &levels {
            let on = current == *level;
            let rank = EFFORTS.iter().position(|e| e == level).map(|p| p + 1);
            let pick = level.clone();
            let bars = div().flex().items_end().gap(px(2.5)).h(px(18.0)).children((1..=EFFORTS.len()).map(|b| {
                let filled = rank.is_some_and(|r| b <= r);
                div().w(px(3.5)).h(px(5.0 + b as f32 * 2.2)).rounded_full().bg(if filled { if on { c.accent } else { c.muted } } else { c.border_strong })
            }));
            let glyph: AnyElement = if rank.is_some() { bars.into_any_element() } else { div().h(px(18.0)).flex().items_center().child(Icon::new(IconName::Sparkles).size(px(15.0)).text_color(if on { c.accent } else { c.muted })).into_any_element() };
            strip = strip.child(div().id(SharedString::from(format!("e-{level}"))).flex_1().min_w(px(88.0)).flex().flex_col().items_center().gap_2().py_3().rounded_xl().border_1().cursor_pointer().text_size(T_SM)
                .when(on, |d| d.bg(Hsla { a: 0.12, ..c.accent }).text_color(c.fg))
                .when(!on, |d| d.text_color(c.muted).hover(move |d| d.bg(c.hover).text_color(c.fg)))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.send(Cmd::SetEffort(if pick == "default" { None } else { Some(pick.clone()) }), cx);
                    this.set_sheet(None, cx);
                }))
                .child(glyph)
                .child(effort_label(level)));
        }
        let ultra = ultra_backend.map(|b| self.ultracode_toggle(c, b, ultra_on, false, "sheet", cx));
        div().flex().flex_col().gap_3().child(strip).children(ultra).child(div().flex().items_center().gap_2().px_1().text_size(T_SM).text_color(c.muted).child(Icon::new(IconName::Info).size(px(13.0)).text_color(c.subtle)).child(effort_hint(&current))).into_any_element()
    }

    fn sheet_mode(&mut self, c: Colors, cx: &mut Context<Self>) -> AnyElement {
        let current = self.model.read(cx).state.mode;
        let mut out = div().flex().flex_col().gap_1();
        for mode in Mode::ALL {
            out = out.child(list_item(c, SharedString::from(format!("mode-{}", mode.id())), mode == current)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.send(Cmd::SetMode(mode), cx);
                    this.set_sheet(None, cx);
                }))
                // The mode's line icon, no tile (mockup mode picker); the selected row shows by its fill.
                .child(super::code_pickers::mode_glyph(if mode == current { c.fg } else { c.muted }, mode, 15.0))
                .child(div().flex().flex_col().flex_1().child(mode.label()).child(dim(c, mode.hint()))));
        }
        out.child(dim(c, "Shift+Tab cycles the mode.")).into_any_element()
    }

    fn sheet_sessions(&mut self, c: Colors, cx: &mut Context<Self>) -> AnyElement {
        let sessions = self.model.read(cx).state.sessions.clone();
        let Some(list) = sessions else { return dim(c, "Loading…").into_any_element() };
        if list.is_empty() {
            return dim(c, "No past sessions in this folder.").into_any_element();
        }
        let now = now_ms() as f64 / 1000.0;
        let mut out = div().flex().flex_col().gap_0p5();
        for s in list {
            let id = s.id.clone();
            let age = elapsed(((now - s.updated).max(0.0) * 1000.0) as u64);
            out = out.child(list_item(c, SharedString::from(format!("s-{}", s.id)), false)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.send(Cmd::Resume(id.clone()), cx);
                    this.set_sheet(None, cx);
                }))
                .child(div().flex().flex_col().flex_1().min_w_0().child(div().truncate().child(if s.title.is_empty() { "Untitled".to_string() } else { s.title.clone() }))
                    .child(dim(c, format!("{} · {} messages · {age} ago", model_name(&s.model, None), s.messages)))));
        }
        out.into_any_element()
    }

    fn sheet_status(&mut self, c: Colors, mono: SharedString, cx: &mut Context<Self>) -> AnyElement {
        let m = self.model.read(cx);
        let st = &m.state;
        let rows = [
            ("Session", st.session.clone().unwrap_or_else(|| "—".into())),
            ("Model", if st.model.is_empty() { "—".into() } else { format!("{} ({})", model_name(&st.model, st.actual_model.as_deref()), st.model) }),
            ("Mode", st.mode.label().to_string()),
            ("Effort", if st.effort.is_empty() { "default".into() } else { st.effort.clone() }),
            ("Directory", st.cwd.clone().unwrap_or_else(|| "—".into())),
            ("Branch", st.branch.clone().unwrap_or_else(|| "—".into())),
            ("Sub-agents", st.sub_model.clone().map_or("Same as the main model".to_string(), |m| m)),
        ];
        let mut out = div().flex().flex_col().gap_1p5();
        for (k, v) in rows {
            out = out.child(div().flex().gap_3().text_size(px(12.5)).child(div().w(px(84.0)).flex_shrink_0().text_color(c.subtle).child(k)).child(div().flex_1().min_w_0().font_family(mono.clone()).text_color(c.fg).whitespace_normal().child(v)));
        }
        out.into_any_element()
    }

    fn sheet_help(&mut self, c: Colors, mono: SharedString, cx: &mut Context<Self>) -> AnyElement {
        let keys = [("enter", "send (steers the running turn)"), ("shift+enter", "new line"), ("esc", "interrupt / close a panel"), ("shift+tab", "cycle permission mode"), ("y · a · n", "allow · always allow · deny an approval (empty composer)"), ("/", "commands")];
        let mut out = div().flex().flex_col().gap_3();
        let mut k = div().flex().flex_col().gap_1();
        for (key, d) in keys {
            k = k.child(div().flex().gap_3().text_size(T_SM).child(div().w(px(90.0)).flex_shrink_0().font_family(mono.clone()).text_color(c.fg).child(key)).child(div().text_color(c.muted).child(d)));
        }
        out = out.child(k);
        let mut cmds = div().flex().flex_col();
        for (cmd, d) in COMMANDS {
            cmds = cmds.child(list_item(c, SharedString::from(format!("h-{cmd}")), false)
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.set_sheet(None, cx);
                    this.run_from_sheet(cmd, window, cx);
                }))
                .child(div().w(px(130.0)).flex_shrink_0().font_family(mono.clone()).child(cmd)).child(div().flex_1().min_w_0().text_size(px(11.5)).text_color(c.subtle).child(d)));
        }
        out.child(cmds).into_any_element()
    }

    fn sheet_mcp(&mut self, c: Colors, cx: &mut Context<Self>) -> AnyElement {
        let mcp = self.model.read(cx).state.mcp.clone();
        if mcp.is_empty() {
            return dim(c, "No MCP servers. Add them under \"mcpServers\" in WinferCode's config.json (inside winfer, its own server is added automatically).").into_any_element();
        }
        div().flex().flex_col().gap_1().children(mcp.into_iter().map(|m| div().flex().items_center().gap_1p5().px_2().py_1().text_size(px(12.5)).text_color(c.fg).child(Icon::new(IconName::Activity).size(px(12.0)).text_color(c.success)).child(m))).into_any_element()
    }

    fn sheet_login(&mut self, c: Colors) -> AnyElement {
        let mut out = div().flex().flex_col().gap_2();
        for (k, v) in [("ChatGPT", "winfer → Settings → AI → Sign in with ChatGPT"), ("Claude Code", "run `claude` once and `/login`"), ("Codex", "run `codex login`")] {
            out = out.child(div().flex().gap_3().text_size(px(12.5)).child(div().w(px(96.0)).flex_shrink_0().text_color(c.fg).child(k)).child(div().text_color(c.muted).child(v)));
        }
        out.into_any_element()
    }

    fn sheet_agents(&mut self, c: Colors, cx: &mut Context<Self>) -> AnyElement {
        let tasks = self.model.read(cx).state.tasks.clone();
        if tasks.is_empty() {
            return dim(c, "No sub-agents or background shells in this session.").into_any_element();
        }
        let now = now_ms();
        let mut out = div().flex().flex_col().gap_1p5();
        for t in tasks.into_iter().rev() {
            let running = t.ev.status.as_deref().is_none_or(|s| s == "running");
            let is_board = t.is_swarm_board();
            let (icon, color) = match t.ev.status.as_deref() {
                Some("done" | "completed") => (IconName::CircleCheck, c.success),
                Some("waiting") => (IconName::Clock, c.subtle),
                Some("failed") => (IconName::CircleX, c.danger),
                Some("stopped") => (IconName::CircleSlash, c.subtle),
                _ => (IconName::LoaderCircle, c.accent),
            };
            let title = if is_board {
                match t.ev.title.as_deref().filter(|s| !s.is_empty() && *s != "Swarm") {
                    Some(name) => format!("Swarm board · {name}"),
                    None => "Swarm board".to_string(),
                }
            } else {
                t.ev.title.clone().or(t.ev.description.clone()).unwrap_or_else(|| t.ev.id.clone())
            };
            let id = t.ev.id.clone();
            let glyph = status_glyph(running, icon, color, SharedString::from(format!("agents-sp-{id}")));
            let (id_stop, id_log) = (id.clone(), id.clone());
            let has_log = t.ev.output_file.is_some() || !t.recent_lines.is_empty();
            let mut meta = vec![if is_board { "swarm board".to_string() } else if t.ev.agent.is_some() { "sub-agent".to_string() } else { "shell".to_string() }];
            if !is_board {
                if let Some(a) = &t.ev.agent { meta.push(a.clone()); }
            }
            if let Some(m) = &t.ev.model { meta.push(model_name(m, None)); }
            if let Some(n) = t.ev.tools {
                meta.push(if is_board { format!("{n} post{}", if n == 1 { "" } else { "s" }) } else { format!("{n} tools") });
            }
            if t.waiting() { meta.push("waiting".into()); }
            meta.push(elapsed(now.saturating_sub(t.started_at)));
            out = out.child(div().flex().flex_col().gap_0p5().rounded_md().border_1().border_color(c.edge).px_2().py_1p5()
                .child(div().flex().items_center().gap_1p5().child(glyph).child(div().flex_1().min_w_0().truncate().text_size(px(12.5)).text_color(c.fg).child(title))
                    .when(has_log, |d| d.child(div().id(SharedString::from(format!("log-{id_log}"))).px_1p5().rounded_md().cursor_pointer().text_size(T_XS).text_color(c.muted).hover(move |d| d.bg(c.hover)).on_click(cx.listener(move |this, _, _, cx| {
                        let id = id_log.clone();
                        this.model.update(cx, |m, cx| { m.state.open_task_log(&id); m.flush(cx); cx.notify(); });
                    })).child("Output")))
                    .when(running, |d| d.child(div().id(SharedString::from(format!("stop-{id_stop}"))).px_1p5().rounded_md().cursor_pointer().text_size(T_XS).text_color(c.danger).hover(move |d| d.bg(c.hover)).on_click(cx.listener(move |this, _, _, cx| this.send(Cmd::StopTask(id_stop.clone()), cx))).child("Stop"))))
                .child(dim(c, meta.join(" · ")))
                .when_some(t.recent_lines.last().cloned(), |d, l| d.child(div().truncate().text_size(T_XS).text_color(c.subtle).child(l))));
        }
        out.into_any_element()
    }

    /// A task's output: its compact metadata header (status, meta, path) separated from its
    /// scrollable content (for subagents the recent steps, then its log or result).
    fn sheet_task_log_parts(&mut self, c: Colors, mono: SharedString, sheet_w: f32, cx: &mut Context<Self>) -> TaskLogParts {
        let st = &self.model.read(cx).state;
        let Some(id) = st.log_task.clone() else {
            return TaskLogParts {
                header: None,
                header_est_h: 0.0,
                content: dim(c, "No task selected.").into_any_element(),
            };
        };
        let task = st.tasks.iter().find(|t| t.ev.id == id);
        let output = st.task_output(&id);
        let file = st.task_log.as_ref().filter(|(i, ..)| *i == id).and_then(|(_, _, f)| f.clone());
        let asked = st.task_log.as_ref().is_some_and(|(i, ..)| *i == id);

        let header_est_h = estimate_task_log_header_h(task.is_some(), file.as_deref(), sheet_w);
        let header = (task.is_some() || file.is_some()).then(|| {
            let mut hdr = div()
                .flex()
                .flex_col()
                .gap_1()
                .debug_selector(|| "cw-task-log-header".into());
            let mut details = div().flex().flex_col().gap_0p5();
            if let Some(t) = task {
                let is_board = t.is_swarm_board();
                let (icon, color, label) = match t.ev.status.as_deref() {
                    Some("done" | "completed") => (IconName::CircleCheck, c.success, "done"),
                    Some("waiting") => (IconName::Clock, c.subtle, "waiting"),
                    Some("failed") => (IconName::CircleX, c.danger, "failed"),
                    Some("stopped") => (IconName::CircleSlash, c.subtle, "stopped"),
                    _ => (IconName::LoaderCircle, c.accent, "running"),
                };
                let title = if is_board {
                    match t.ev.title.as_deref().filter(|s| !s.is_empty() && *s != "Swarm") {
                        Some(name) => format!("Swarm board · {name}"),
                        None => "Swarm board".to_string(),
                    }
                } else {
                    t.ev.description.clone().or(t.ev.title.clone()).unwrap_or_else(|| id.clone())
                };
                let mut meta = vec![label.to_string()];
                if is_board {
                    let posts = t.ev.tools.unwrap_or(0);
                    meta.push(format!("{posts} post{}", if posts == 1 { "" } else { "s" }));
                } else {
                    match &t.ev.agent {
                        Some(a) => meta.push(format!("{a} · {} tools", t.ev.tools.unwrap_or(0))),
                        None => meta.push("background shell".into()),
                    }
                }
                if let Some(m) = &t.ev.model { meta.push(model_name(m, None)); }
                meta.push(elapsed(t.elapsed_ms(now_ms())));
                if let (Some(code), false) = (t.ev.exit_code, t.running()) { meta.push(format!("exit {code}")); }
                let glyph = status_glyph(label == "running", icon, color, "task-log-sp".into());
                hdr = hdr.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1p5()
                        .line_height(px(15.5))
                        .child(glyph)
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_size(px(12.5))
                                .line_height(px(15.5))
                                .text_color(c.fg)
                                .child(title),
                        ),
                );
                details = details.child(
                    div()
                        .text_size(px(11.5))
                        .line_height(px(14.5))
                        .text_color(c.subtle)
                        .child(meta.join(" · ")),
                );
            }
            if let Some(f) = file.as_ref() {
                details = details.child(
                    div()
                        .min_w_0()
                        .text_size(T_XS)
                        .line_height(px(14.0))
                        .text_color(c.subtle)
                        .child(f.clone()),
                );
            }
            hdr.child(details).into_any_element()
        });

        let mut out = div().flex().flex_col().gap_1p5();
        if let Some(t) = task {
            let is_board = t.is_swarm_board();
            if !is_board && t.ev.agent.is_some() && !t.recent_lines.is_empty() {
                let mut steps = div().flex().flex_col().gap_0p5().font_family(mono.clone()).text_size(T_XS);
                let n = t.recent_lines.len();
                for (i, l) in t.recent_lines.iter().enumerate() {
                    let current = t.running() && i + 1 == n;
                    steps = steps.child(div().flex().gap_1p5().child(div().text_color(c.subtle).child(if current { "›" } else { "·" })).child(div().flex_1().min_w_0().whitespace_normal().text_color(if current { c.fg } else { c.muted }).child(l.clone())));
                }
                out = out.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_0p5()
                        .child(div().text_size(px(10.5)).line_height(px(13.5)).text_color(c.subtle).child("RECENT STEPS"))
                        .child(steps),
                );
            }
        }
        let content = match output {
            Some(text) => out.child(div().rounded_md().border_1().border_color(c.edge).bg(c.app).p_2().font_family(mono).text_size(px(11.5)).text_color(c.muted).whitespace_normal().child(text)),
            None if task.is_some_and(|t| t.active()) => out.child(dim(c, if task.is_some_and(|t| t.ev.agent.is_some() && t.ev.output_file.is_none()) { "Its result shows here when it finishes." } else if asked { "No output yet." } else { "Loading…" })),
            None => out.child(dim(c, "No output.")),
        }
        .into_any_element();

        TaskLogParts { header, header_est_h, content }
    }

    fn sheet_btw(&mut self, c: Colors, cx: &mut Context<Self>) -> AnyElement {
        let btw = self.model.read(cx).state.btw.clone();
        if btw.is_empty() {
            return dim(c, "Ask a side question with /btw <question>. It sees this session but doesn't interrupt the turn.").into_any_element();
        }
        let mut out = div().flex().flex_col().gap_4().px_1();
        for (i, b) in btw.into_iter().enumerate() {
            // The answer is markdown, as in the chat.
            let answer = match (b.answer, b.error) {
                (Some(a), _) => div().w_full().min_w_0().text_size(T_MD).line_height(relative(1.6)).text_color(crate::theme::alpha(c.fg, 0.92))
                    .child(gpui_kit::component::text::TextView::markdown(SharedString::from(format!("btw-{}", b.id)), SharedString::from(a)).style(super::code_view::md_style(c)).selectable(true)).into_any_element(),
                (_, Some(e)) => div().text_size(T_MD).text_color(c.danger).whitespace_normal().child(e).into_any_element(),
                _ => shimmer_text("Thinking…", format!("btw-think-{}", b.id), c.muted, c.fg, T_MD).into_any_element(),
            };
            out = out.child(div().flex().flex_col().gap_1p5().when(i > 0, |d| d.pt_4().border_t_1().border_color(c.border))
                .child(div().text_size(T_MD).font_weight(FontWeight::MEDIUM).text_color(c.fg).child(b.question))
                .child(answer));
        }
        out.into_any_element()
    }
}

/// Text whose colour sweeps left to right as a soft gradient highlight (muted → bright → muted), so a pending state reads as live.
pub(super) fn shimmer_text(text: impl Into<SharedString>, id: String, base: Hsla, peak: Hsla, size: Pixels) -> impl IntoElement {
    let text: SharedString = text.into();
    let n = text.chars().count().max(2);
    div().flex().flex_row().text_size(size).whitespace_nowrap().with_animation(SharedString::from(id), Animation::new(std::time::Duration::from_millis(1800)).repeat().with_max_fps(30.0), move |d, t| {
        // Head travels past both ends so the band fully enters and leaves.
        let head = -0.35 + 1.7 * t;
        d.children(text.chars().enumerate().map(|(i, ch)| {
            let x = i as f32 / (n - 1) as f32;
            let k = (1.0 - (x - head).abs() / 0.35).max(0.0);
            let k = k * k * (3.0 - 2.0 * k);
            let col = Hsla { h: base.h + (peak.h - base.h) * k, s: base.s + (peak.s - base.s) * k, l: base.l + (peak.l - base.l) * k, a: base.a + (peak.a - base.a) * k };
            // A plain space on its own measures as nothing.
            div().text_color(col).child(if ch == ' ' { '\u{a0}' } else { ch }.to_string())
        }))
    })
}

#[cfg(test)]
mod tests {
    use super::{estimate_task_log_header_h, should_fix_task_log_header};

    #[test]
    fn task_log_header_is_fixed_only_with_enough_height() {
        let header = estimate_task_log_header_h(true, Some("/tmp/bg-1.log"), 560.0);
        assert!(should_fix_task_log_header(600.0, header));
        // Short sheet: the header scrolls with the log.
        assert!(!should_fix_task_log_header(299.0, header));
        // A header (wrapped path) taking more than a third of the sheet scrolls too.
        let tall = estimate_task_log_header_h(true, Some(&"/very-long-dir".repeat(60)), 320.0);
        assert!(!should_fix_task_log_header(320.0, tall));
        assert!(should_fix_task_log_header(1200.0, tall));
        // Nothing to pin, or an unknown size.
        assert!(!should_fix_task_log_header(600.0, estimate_task_log_header_h(false, None, 560.0)));
        assert!(!should_fix_task_log_header(f32::NAN, header));
    }
}
