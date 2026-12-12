//! Calm T3-style worktree/thread setup progress: the first row of a chat's transcript, and a
//! block above a terminal pane's screen.

use crate::theme::{SP_3, SP_4, T_XS};
use crate::theme::Colors;
use crate::ui::code_view::{hover_chev, icon_col, spinner, ROW_GAP, ROW_ICON, ROW_INDENT};
use gpui_kit::assets::IconName;
use gpui_kit::component::Icon;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use winfer_core::setup::{SetupPhase, SetupStepId, StepStatus, ThreadSetup};

/// User interactions emitted by the setup block (handled by `Root::handle_setup_action`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SetupActionEvent {
    ToggleCollapsed(String),
    ToggleDetails(String),
    Cancel(String),
    Retry(String),
    StartAnyway(String),
    CloseThread(String),
}

fn first_line_preview(s: &str, max_chars: usize) -> String {
    let trimmed = s.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or(s.trim());
    if trimmed.chars().count() <= max_chars {
        trimmed.to_string()
    } else {
        let mut out: String = trimmed.chars().take(max_chars.saturating_sub(1)).collect();
        out.push('…');
        out
    }
}

fn start_anyway_tip(step: SetupStepId) -> &'static str {
    match step {
        SetupStepId::FetchBase => "Skip fetching remote and create the worktree from the local base branch",
        SetupStepId::InitSubmodules => "Skip submodule initialization and continue setting up the thread",
        SetupStepId::RunSetupScript => "Skip the setup script and start the agent in the worktree",
        SetupStepId::CheckoutFiles | SetupStepId::StartAgent => "",
    }
}

/// The setup block above a terminal, padded and centred in a column of `max_width`.
pub fn render_setup_block<V: EventEmitter<SetupActionEvent> + 'static>(
    pane_id: &str,
    setup: &ThreadSetup,
    c: Colors,
    mono: SharedString,
    max_width: Option<f32>,
    compact: bool,
    cx: &mut Context<V>,
) -> Option<AnyElement> {
    let content = setup_content(pane_id, setup, c, mono, compact, px(8.0), cx)?;
    let (top, bottom) = match (setup.phase == SetupPhase::Done && setup.collapsed, compact) {
        (true, true) => (6.0, 2.0),
        (true, false) => (10.0, 2.0),
        (false, true) => (8.0, 4.0),
        (false, false) => (12.0, 4.0),
    };
    Some(
        div()
            .w_full()
            .flex_shrink_0()
            .flex()
            .justify_center()
            .font_family(crate::fonts::sans(cx))
            .text_color(c.fg)
            .px(px(if compact { 10.0 } else { 16.0 }))
            .pt(px(top))
            .pb(px(bottom))
            .child(div().w_full().min_w_0().when_some(max_width, |d, m| d.max_w(px(m))).child(content))
            .into_any_element(),
    )
}

/// The step rows of a setup: icon, label, and result per step.
fn steps_list(pid: &str, setup: &ThreadSetup, c: Colors, mono: SharedString, compact: bool) -> Div {
    let mut steps_col = div().w_full().flex().flex_col().gap(px(if compact { 3.0 } else { 5.0 }));
    for (idx, step) in setup.steps.iter().enumerate() {
        let icon_el: AnyElement = match &step.status {
            StepStatus::Done { .. } => Icon::new(IconName::Check).size(px(11.5)).text_color(c.success).into_any_element(),
            StepStatus::Skipped { .. } | StepStatus::Cancelled => {
                div().text_size(px(11.5)).text_color(c.subtle).child("—").into_any_element()
            }
            StepStatus::Pending => {
                div().text_size(px(10.5)).text_color(Hsla { a: 0.45, ..c.subtle }).child("○").into_any_element()
            }
            StepStatus::Running { .. } => {
                spinner(c.accent, 11.5, SharedString::from(format!("setup-step-spin-{pid}-{idx}"))).into_any_element()
            }
            StepStatus::Failed { .. } => Icon::new(IconName::X).size(px(11.5)).text_color(c.danger).into_any_element(),
        };

        let (label_color, label_weight) = match &step.status {
            StepStatus::Pending => (Hsla { a: 0.52, ..c.muted }, FontWeight::NORMAL),
            StepStatus::Running { .. } => (c.fg, FontWeight::MEDIUM),
            StepStatus::Done { .. } => (c.fg, FontWeight::NORMAL),
            StepStatus::Skipped { .. } | StepStatus::Cancelled => (c.muted, FontWeight::NORMAL),
            StepStatus::Failed { .. } => (c.danger, FontWeight::MEDIUM),
        };

        let err_line = match &step.status {
            StepStatus::Failed { error, .. } if !error.trim().is_empty() => Some(
                div()
                    .w_full()
                    .min_w_0()
                    .text_size(T_XS)
                    .line_height(px(15.0))
                    .text_color(Hsla { a: 0.9, ..c.danger })
                    .child(first_line_preview(error, 220)),
            ),
            _ => None,
        };

        let right_text = step.result_text();
        let right_color = match &step.status {
            StepStatus::Failed { .. } => Hsla { a: 0.75, ..c.danger },
            _ => c.subtle,
        };

        let row = div()
            .w_full()
            .flex()
            .items_start()
            .justify_between()
            .gap_3()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_start()
                    .gap_2()
                    .child(icon_col(icon_el).h(px(17.0)))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(1.5))
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(if compact { 11.5 } else { 12.0 }))
                                    .line_height(px(17.0))
                                    .font_weight(label_weight)
                                    .text_color(label_color)
                                    .child(step.label.clone()),
                            )
                            .children(err_line),
                    ),
            )
            .when_some(right_text, |d, res| {
                d.child(
                    div()
                        .flex_shrink_0()
                        .font_family(mono.clone())
                        .text_size(T_XS)
                        .line_height(px(17.0))
                        .text_color(right_color)
                        .child(res),
                )
            });

        steps_col = steps_col.child(row);
    }
    steps_col
}

/// A setup that has no pane yet (a thread asked for on another machine, not shown there yet):
/// the title and steps only, nothing to click.
pub fn pending_setup_block(pane_id: &str, setup: &ThreadSetup, c: Colors, mono: SharedString, max_width: f32, cx: &App) -> AnyElement {
    let header = div()
        .max_w_full()
        .self_start()
        .flex()
        .items_center()
        .gap(ROW_GAP)
        .h(px(28.0))
        .child(icon_col(spinner(c.accent, 12.5, SharedString::from(format!("setup-hdr-spin-{pane_id}")))))
        .child(div().truncate().text_size(px(12.5)).font_weight(FontWeight::MEDIUM).text_color(c.fg).child(setup.header_title()));
    let content = div().w_full().min_w_0().max_w(px(max_width)).flex().flex_col().child(header).child(steps_list(pane_id, setup, c, mono, false));
    div().w_full().flex().justify_center().font_family(crate::fonts::sans(cx)).text_color(c.fg).px_4().pt_3().child(content).into_any_element()
}

/// The setup progress for `pane_id` filling its column (`line_px` insets the collapsed line), or
/// `None` if nothing should be displayed (e.g., a shared-folder thread whose agent already
/// started).
pub fn setup_content<V: EventEmitter<SetupActionEvent> + 'static>(
    pane_id: &str,
    setup: &ThreadSetup,
    c: Colors,
    mono: SharedString,
    compact: bool,
    line_px: Pixels,
    cx: &mut Context<V>,
) -> Option<AnyElement> {
    if !setup.should_display() {
        return None;
    }

    let pid = pane_id.to_string();

    // Collapsed one-line summary after the agent starts.
    if setup.phase == SetupPhase::Done && setup.collapsed {
        let toggle_id = pid.clone();
        let group = SharedString::from(format!("grp-setup-{pid}"));
        let line = div()
            .id(SharedString::from(format!("setup-collapsed-{pid}")))
            .debug_selector({
                let pid = pid.clone();
                move || format!("setup-collapsed-{pid}")
            })
            .group(group.clone())
            .max_w_full()
            .flex()
            .items_center()
            .gap(ROW_GAP)
            .h(px(28.0))
            .cursor_pointer()
            .text_size(px(if compact { 11.5 } else { 12.0 }))
            .text_color(c.muted)
            .hover(move |d| d.text_color(c.fg))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |_, _, _, cx| {
                cx.stop_propagation();
                cx.emit(SetupActionEvent::ToggleCollapsed(toggle_id.clone()));
            }))
            .child(icon_col(Icon::new(IconName::Check).size(ROW_ICON).text_color(Hsla { a: 0.85, ..c.success })))
            .child(setup.collapsed_summary())
            .child(hover_chev(&group, "setup", false, None, c));

        // Only the text is the button, not the whole row.
        return Some(div().w_full().flex().child(line).into_any_element());
    }

    // Expanded, inline like a tool-call group: header, then steps, actions and raw details hung off a thin line.
    let header_icon: AnyElement = match setup.phase {
        SetupPhase::Running => spinner(c.accent, 12.5, SharedString::from(format!("setup-hdr-spin-{pid}"))).into_any_element(),
        SetupPhase::Done => Icon::new(IconName::Check).size(px(12.5)).text_color(c.success).into_any_element(),
        SetupPhase::Failed | SetupPhase::Interrupted => Icon::new(IconName::X).size(px(12.5)).text_color(c.danger).into_any_element(),
        SetupPhase::Cancelled => Icon::new(IconName::X).size(px(12.5)).text_color(c.subtle).into_any_element(),
    };
    let header_color = match setup.phase {
        SetupPhase::Failed | SetupPhase::Interrupted => c.danger,
        SetupPhase::Cancelled => c.muted,
        SetupPhase::Running | SetupPhase::Done => c.fg,
    };

    // A finished setup folds back from its whole title, not just the chevron.
    let can_collapse = setup.phase == SetupPhase::Done;
    let toggle_id = pid.clone();
    let group = SharedString::from(format!("grp-setup-{pid}"));
    let header = div()
        .id(SharedString::from(format!("setup-collapse-{pid}")))
        .group(group.clone())
        .max_w_full()
        .self_start()
        .flex()
        .items_center()
        .gap(ROW_GAP)
        .h(px(28.0))
        .child(icon_col(header_icon))
        .child(
            div()
                .truncate()
                .text_size(px(if compact { 12.0 } else { 12.5 }))
                .font_weight(FontWeight::MEDIUM)
                .text_color(header_color)
                .child(setup.header_title()),
        )
        .when(can_collapse, |d| {
            d.cursor_pointer()
                .text_color(c.subtle)
                .tooltip(|window, cx| Tooltip::new("Collapse setup summary").build(window, cx))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(move |_, _, _, cx| {
                    cx.stop_propagation();
                    cx.emit(SetupActionEvent::ToggleCollapsed(toggle_id.clone()));
                }))
                .child(hover_chev(&group, "setup", true, None, c))
        });

    let steps_col = steps_list(&pid, setup, c, mono.clone(), compact);

    let note_el = setup.note.as_ref().map(|note| {
        div()
            .w_full()
            .text_size(T_XS)
            .line_height(px(15.0))
            .text_color(c.muted)
            .child(note.clone())
    });

    // Footer: "› Details" on the left; actions (Retry / Start anyway / ✕ Cancel / Close thread) on the right.
    let details_id = pid.clone();
    let details_open = setup.details_open;
    let details_btn = div()
        .id(SharedString::from(format!("setup-details-btn-{pid}")))
        .debug_selector({
            let pid = pid.clone();
            move || format!("setup-details-btn-{pid}")
        })
        .flex()
        .items_center()
        .gap(ROW_GAP)
        .py_0p5()
        .cursor_pointer()
        .text_size(px(11.5))
        .text_color(c.muted)
        .hover(move |d| d.text_color(c.fg))
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(cx.listener(move |_, _, _, cx| {
            cx.stop_propagation();
            cx.emit(SetupActionEvent::ToggleDetails(details_id.clone()));
        }))
        .child(icon_col(Icon::new(if details_open { IconName::ChevronDown } else { IconName::ChevronRight }).size(px(11.0))))
        .child("Details");

    let mut actions = div().flex().items_center().gap_1p5().flex_shrink_0();

    if matches!(setup.phase, SetupPhase::Failed | SetupPhase::Interrupted | SetupPhase::Cancelled) {
        let retry_id = pid.clone();
        actions = actions.child(
            div()
                .id(SharedString::from(format!("setup-retry-{pid}")))
                .debug_selector({
                    let pid = pid.clone();
                    move || format!("setup-retry-{pid}")
                })
                .flex()
                .items_center()
                .gap_1()
                .px_2()
                .py_0p5()
                .rounded_md()
                .cursor_pointer()
                .bg(Hsla { a: 0.14, ..c.accent })
                .text_size(px(11.5))
                .font_weight(FontWeight::MEDIUM)
                .text_color(c.accent)
                .hover(move |d| d.bg(Hsla { a: 0.22, ..c.accent }))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(move |_, _, _, cx| {
                    cx.stop_propagation();
                    cx.emit(SetupActionEvent::Retry(retry_id.clone()));
                }))
                .child(Icon::new(IconName::RotateCcw).size(px(11.0)))
                .child("Retry"),
        );
    }

    if let Some(failed_step) = setup.can_start_anyway() {
        let skip_id = pid.clone();
        let tip = start_anyway_tip(failed_step);
        actions = actions.child(
            div()
                .id(SharedString::from(format!("setup-start-anyway-{pid}")))
                .debug_selector({
                    let pid = pid.clone();
                    move || format!("setup-start-anyway-{pid}")
                })
                .flex()
                .items_center()
                .px_2()
                .py_0p5()
                .rounded_md()
                .border_1()
                .border_color(Hsla { a: 0.65, ..c.edge })
                .cursor_pointer()
                .text_size(px(11.5))
                .text_color(c.muted)
                .hover(move |d| d.bg(c.hover).text_color(c.fg))
                .tooltip(move |window, cx| Tooltip::new(tip).build(window, cx))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(move |_, _, _, cx| {
                    cx.stop_propagation();
                    cx.emit(SetupActionEvent::StartAnyway(skip_id.clone()));
                }))
                .child("Start anyway"),
        );
    }

    if matches!(setup.phase, SetupPhase::Running | SetupPhase::Failed | SetupPhase::Interrupted) {
        let cancel_id = pid.clone();
        actions = actions.child(
            div()
                .id(SharedString::from(format!("setup-cancel-{pid}")))
                .debug_selector({
                    let pid = pid.clone();
                    move || format!("setup-cancel-{pid}")
                })
                .flex()
                .items_center()
                .gap_1()
                .px_1p5()
                .py_0p5()
                .rounded_md()
                .cursor_pointer()
                .text_size(px(11.5))
                .text_color(c.muted)
                .hover(move |d| d.bg(Hsla { a: 0.14, ..c.danger }).text_color(c.danger))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(move |_, _, _, cx| {
                    cx.stop_propagation();
                    cx.emit(SetupActionEvent::Cancel(cancel_id.clone()));
                }))
                .child(Icon::new(IconName::X).size(px(11.0)))
                .child("Cancel"),
        );
    }

    if setup.phase == SetupPhase::Cancelled {
        let close_id = pid.clone();
        actions = actions.child(
            div()
                .id(SharedString::from(format!("setup-close-thread-{pid}")))
                .flex()
                .items_center()
                .gap_1()
                .px_1p5()
                .py_0p5()
                .rounded_md()
                .cursor_pointer()
                .text_size(px(11.5))
                .text_color(c.muted)
                .hover(move |d| d.bg(c.hover).text_color(c.fg))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(move |_, _, _, cx| {
                    cx.stop_propagation();
                    cx.emit(SetupActionEvent::CloseThread(close_id.clone()));
                }))
                .child("Close thread"),
        );
    }

    let footer = div()
        .w_full()
        .flex()
        .items_center()
        .justify_between()
        .gap_2()
        .child(details_btn)
        .child(actions);

    let details_box = setup.details_open.then(|| {
        div()
            .id(SharedString::from(format!("setup-details-log-{pid}")))
            .w_full()
            .max_h(px(if compact { 120.0 } else { 180.0 }))
            .overflow_y_scroll()
            .rounded_lg()
            .border_1()
            .border_color(Hsla { a: 0.45, ..c.edge })
            .bg(c.app)
            .px_2p5()
            .py_2()
            .font_family(mono.clone())
            .text_size(px(10.5))
            .line_height(px(15.0))
            .text_color(c.muted)
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(setup.details_text())
    });

    // Narrow enough that each step's time stays near its name.
    let body = div()
        .w_full()
        .max_w(px(440.0))
        .min_w_0()
        .ml(ROW_INDENT)
        .flex()
        .flex_col()
        .gap(if compact { SP_3 } else { SP_4 })
        .child(steps_col)
        .children(note_el)
        .child(footer)
        .children(details_box);

    let card = div()
        .id(SharedString::from(format!("setup-card-{pid}")))
        .debug_selector({
            let pid = pid.clone();
            move || format!("setup-card-{pid}")
        })
        .w_full()
        .min_w_0()
        .px(line_px)
        .py_1()
        .flex()
        .flex_col()
        .gap(if compact { SP_3 } else { SP_4 })
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .child(header)
        .child(body);

    Some(card.into_any_element())
}
