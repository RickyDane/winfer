//! An Antigravity `/swarm` in winfer code. While it runs, one quiet line above the composer: its
//! goal, how many workers are done, a micro timeline of who works, and a sentence for what happens
//! now (or, in color, what needs the user). Clicked, its timeline opens in a window over the chat: a
//! lane per member, its messages as dots and handoffs, an inspector beside it, and all messages as
//! plain reading. Color only for what needs the user or is final; the rest is type and hairlines.

use super::code_view::{CodeView, alpha, md_style, tip};
use crate::code::protocol::Cmd;
use crate::code::state::{SwarmPick, SwarmView, now_ms};
use crate::code::swarm::{COORDINATOR, Member, Post, State, Swarm};
use crate::theme::{Colors, T_SM, T_XS};
use gpui_kit::assets::IconName;
use gpui_kit::component::Icon;
use gpui_kit::component::text::TextView;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use std::time::Duration;

/// Height of a timeline lane, and the room above the first for the time axis.
const LANE_H: f32 = 62.0;
const AXIS_H: f32 = 30.0;
/// Below this window width the inspector moves under the chart.
const STACK_W: f32 = 700.0;
/// The swarm window's largest size, and the pane's margin around it.
const MODAL_W: f32 = 1180.0;
const MODAL_H: f32 = 780.0;
const MODAL_PAD: f32 = 24.0;
/// Messages older than this before the end fold away when there are many.
const RECENT_MS: u64 = 5 * 60_000;

/// `HH:MM` in local time.
fn hhmm(ms: u64) -> String {
    let secs = (ms / 1000) as i64;
    let local = secs + winfer_core::reminders::local_offset(secs);
    format!("{:02}:{:02}", local.rem_euclid(86_400) / 3600, local.rem_euclid(3600) / 60)
}

/// A run's length as a clock: `16:48`, `1:02:03`.
fn run_len(ms: u64) -> String {
    let s = ms / 1000;
    if s >= 3600 { format!("{}h {:02}m", s / 3600, s % 3600 / 60) } else if s >= 60 { format!("{}m {:02}s", s / 60, s % 60) } else { format!("{s}s") }
}

fn ago(ms: u64) -> String {
    let s = ms / 1000;
    if s < 60 { format!("{s}s ago") } else if s < 3600 { format!("{}m ago", s / 60) } else { format!("{}h ago", s / 3600) }
}

/// Where `at` falls between the swarm's start and end, 0..1.
fn frac(s: &Swarm, at: u64) -> f32 {
    let dur = s.end.saturating_sub(s.start).max(60_000) as f32;
    (at.saturating_sub(s.start) as f32 / dur).clamp(0.0, 1.0)
}

fn tag_color(tag: &str, c: Colors) -> Hsla {
    if tag == "done" { c.success } else if tag.contains("ready") { c.accent } else { c.subtle }
}

fn first_line(body: &str) -> String {
    body.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("").replace('`', "").replace("**", "")
}

/// A dot that breathes: something works right now.
fn pulse(id: impl Into<ElementId>, c: Colors) -> impl IntoElement {
    div().size(px(6.0)).flex_shrink_0().rounded_full().bg(c.accent).with_animation(id, Animation::new(Duration::from_millis(2200)).repeat().with_max_fps(30.0), |d, t| {
        d.opacity(0.675 + 0.325 * (t * std::f32::consts::TAU).cos())
    })
}

fn mark(color: Hsla) -> Div {
    div().size(px(6.0)).flex_shrink_0().rounded_full().bg(color)
}

/// A text button: quiet until hovered.
fn link(id: impl Into<ElementId>, c: Colors, danger: bool) -> Stateful<Div> {
    let hover = if danger { c.danger } else { c.fg };
    div().id(id).flex_shrink_0().text_size(px(12.5)).text_color(c.muted).cursor_pointer().hover(move |d| d.text_color(hover)).on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
}

/// "who → whom".
fn head_line(p: &Post, c: Colors) -> Div {
    div()
        .flex()
        .items_baseline()
        .min_w_0()
        .child(div().flex_shrink_0().text_color(c.fg).font_weight(FontWeight::MEDIUM).child(p.agent.clone()))
        .when(!p.to.is_empty(), |d| d.child(div().flex_shrink_0().px(px(6.0)).text_color(c.subtle).child("→")).child(div().min_w_0().truncate().text_color(c.muted).child(p.to.join(", "))))
}

fn prose(id: String, text: &str, c: Colors, muted: bool) -> Div {
    div().w_full().min_w_0().text_size(px(13.0)).line_height(relative(1.62)).text_color(if muted { c.muted } else { alpha(c.fg, 0.92) }).child(TextView::markdown(SharedString::from(id), SharedString::from(text.to_string())).style(md_style(c)).selectable(true))
}

fn label(text: impl Into<SharedString>, c: Colors) -> Div {
    div().mb(px(7.0)).text_size(px(11.5)).text_color(c.subtle).child(text.into())
}

/// One hairline per worker, a stroke where it worked: the dock's signature.
fn micro(s: &Swarm, w: f32, h: f32, c: Colors) -> impl IntoElement + use<> {
    let finished = !s.active;
    let lanes: Vec<Vec<(f32, f32, bool)>> = s
        .workers()
        .map(|m| m.spans.iter().map(|(a, b)| (frac(s, *a), frac(s, *b), !finished && m.state == State::Working && *b >= s.end)).collect())
        .collect();
    let (idle, done) = (c.muted, alpha(c.fg, 0.5));
    canvas(|_, _, _| {}, move |bounds, _, window, _| {
        let n = lanes.len().max(1) as f32;
        let gap = bounds.size.height / n;
        let width = bounds.size.width - px(2.0);
        for (i, spans) in lanes.iter().enumerate() {
            let y = bounds.origin.y + gap * (i as f32 + 0.5);
            for (a, b, live) in spans {
                let x0 = bounds.origin.x + px(1.0) + width * *a;
                let w = (width * (b - a)).max(px(1.6));
                let color = if *live { c.accent } else if finished { done } else { idle };
                window.paint_quad(fill(Bounds::new(point(x0, y - px(0.8)), size(w, px(1.6))), color).corner_radii(px(0.8)));
            }
        }
    })
    .w(px(w))
    .h(px(h))
    .flex_shrink_0()
}

/// What a lane says under its name.
fn lane_status(m: &Member, id: &str, c: Colors) -> Div {
    let row = div().flex().items_center().gap(px(6.0)).min_w_0().text_size(px(11.5)).text_color(c.subtle);
    match m.state {
        State::Working => row.child(pulse(SharedString::from(format!("sw-lp-{id}")), c)).child(div().min_w_0().truncate().text_color(c.muted).child(m.step().filter(|_| m.name != COORDINATOR).map_or("working".to_string(), short_step))),
        State::Waiting if !m.waits_on.is_empty() => row.child(div().min_w_0().truncate().child(format!("waiting on {}", m.waits_on.join(", ")))),
        State::Waiting => row.child("waiting"),
        State::Watching => row.child("watching"),
        State::Idle => row.child("idle"),
        State::Done => row.child(match m.done_at { Some(at) if m.name != COORDINATOR => format!("done {}", hhmm(at)), _ => "done".to_string() }),
        State::Stopped => row.child(div().text_color(c.danger).child("stopped")),
        State::Failed => row.child(div().text_color(c.danger).child("failed")),
    }
}

/// A step line without the board's "Posted #N:" prefix.
fn short_step(step: &str) -> String {
    match step.strip_prefix("Posted #") {
        Some(_) => "posting to the board".into(),
        None => step.to_string(),
    }
}

/// One drawing instruction of the timeline, in fractions of its width and px of its height.
enum Ink {
    Bar { f0: f32, f1: f32, y: f32, w: f32, color: Hsla },
    Rule { f: f32, y0: f32, y1: f32, w: f32, color: Hsla },
    Head { f: f32, y: f32, down: bool, color: Hsla },
    Dotted { f0: f32, f1: f32, y: f32, color: Hsla },
}

fn ink(inks: Vec<Ink>) -> impl IntoElement {
    canvas(|_, _, _| {}, move |bounds, _, window, _| {
        let x = |f: f32| bounds.origin.x + bounds.size.width * f;
        let y = |v: f32| bounds.origin.y + px(v);
        for i in &inks {
            match *i {
                Ink::Bar { f0, f1, y: v, w, color } => {
                    let (x0, x1) = (x(f0), x(f1).max(x(f0) + px(w)));
                    window.paint_quad(fill(Bounds::new(point(x0, y(v) - px(w / 2.0)), size(x1 - x0, px(w))), color).corner_radii(px(w / 2.0)));
                }
                Ink::Rule { f, y0, y1, w, color } => {
                    let (a, b) = (y0.min(y1), y0.max(y1));
                    window.paint_quad(fill(Bounds::new(point(x(f) - px(w / 2.0), y(a)), size(px(w), px(b - a))), color));
                }
                Ink::Head { f, y: v, down, color } => {
                    let d = if down { 1.0 } else { -1.0 };
                    let mut p = PathBuilder::stroke(px(1.0));
                    p.move_to(point(x(f) - px(3.0), y(v - d * 3.5)));
                    p.line_to(point(x(f), y(v)));
                    p.line_to(point(x(f) + px(3.0), y(v - d * 3.5)));
                    if let Ok(path) = p.build() {
                        window.paint_path(path, color);
                    }
                }
                Ink::Dotted { f0, f1, y: v, color } => {
                    let mut at = x(f0) + px(3.0);
                    while at < x(f1) {
                        window.paint_quad(fill(Bounds::new(point(at - px(0.6), y(v) - px(0.6)), size(px(1.2), px(1.2))), color).corner_radii(px(0.6)));
                        at += px(5.0);
                    }
                }
            }
        }
    })
    .absolute()
    .top_0()
    .left_0()
    .size_full()
}

impl CodeView {
    fn swarm_set(&mut self, cx: &mut Context<Self>, f: impl FnOnce(&mut Option<SwarmView>)) {
        self.model.update(cx, |m, cx| {
            f(&mut m.state.swarm_view);
            cx.notify();
        });
        cx.notify();
    }

    /// Opens the swarm's window over the conversation (render takes the keyboard from the composer).
    fn swarm_open(&mut self, cx: &mut Context<Self>) {
        self.swarm_set(cx, |v| *v = Some(SwarmView::default()));
    }

    fn swarm_pick(&mut self, pick: SwarmPick, cx: &mut Context<Self>) {
        self.swarm_set(cx, |v| {
            let v = v.get_or_insert_with(SwarmView::default);
            v.pick = if v.pick.as_ref() == Some(&pick) { None } else { Some(pick) };
        });
    }

    /// Opens a member's own chat (its transcript), over the swarm view.
    fn swarm_open_thread(&mut self, task: String, window: &mut Window, cx: &mut Context<Self>) {
        self.open_sub(Some(task), window, cx);
        cx.notify();
    }

    /// The quiet line above the composer while a swarm runs, and its receipt once it's done.
    pub(super) fn render_swarm_dock(&self, c: Colors, mono: SharedString, cx: &mut Context<Self>) -> Option<AnyElement> {
        let st = &self.model.read(cx).state;
        let now = now_ms();
        let s = st.swarm(now)?;
        if !s.active && self.swarm_dismissed.as_deref() == Some(s.board.ev.id.as_str()) {
            return None;
        }
        let mark_disc = {
            let model = s.workers().find_map(|m| m.task.and_then(|t| t.ev.model.as_deref()));
            crate::ui::root::model_badge::calm_disc(c, &crate::ui::root::thread_view::subagent_mark(st, model), c.raised, 16.0)
        };
        let title = div().min_w_0().truncate().font_weight(FontWeight::MEDIUM).text_color(c.fg).child(s.title.clone());
        let open = cx.listener(|this, _, _, cx| this.swarm_open(cx));
        let card = div()
            .id("sw-dock")
            .debug_selector(|| "sw-dock".to_string())
            .mb_2()
            .px(px(14.0))
            .pt(px(10.0))
            .pb(px(11.0))
            .rounded(px(12.0))
            .border_1()
            .border_color(c.border)
            .bg(c.panel)
            .cursor_pointer()
            .hover(move |d| d.border_color(c.border_strong))
            .on_click(open);
        if !s.active {
            let board = s.board.ev.id.clone();
            let row = div()
                .h(px(20.0))
                .flex()
                .items_center()
                .gap(px(10.0))
                .text_size(px(13.5))
                .child(Icon::new(IconName::Check).size(px(14.0)).text_color(c.success))
                .child(title)
                .child(div().flex_shrink_0().text_size(T_SM).text_color(c.subtle).child(format!("done in {}", run_len(s.end - s.start))))
                .child(div().flex_1())
                .child(micro(&s, 132.0, 20.0, c))
                .child(link("sw-dock-timeline", c, false).ml(px(6.0)).on_click(cx.listener(|this, _, _, cx| this.swarm_open(cx))).child("Timeline"))
                .child(
                    div()
                        .id("sw-dock-x")
                        .debug_selector(|| "sw-dock-x".to_string())
                        .size(px(20.0))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(6.0))
                        .text_color(c.subtle)
                        .cursor_pointer()
                        .hover(move |d| d.bg(c.hover).text_color(c.fg))
                        .tooltip(tip("Dismiss"))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.swarm_dismissed = Some(board.clone());
                            cx.notify();
                        }))
                        .child(Icon::new(IconName::X).size(px(13.0))),
                );
            return Some(super::code_view::dock_inset(card.child(row), false).into_any_element());
        }
        let stopped = s.workers().filter(|m| matches!(m.state, State::Stopped | State::Failed)).count();
        let ratio = if stopped > 0 { format!("{} of {} · {stopped} stopped", s.done(), s.total()) } else { format!("{} of {}", s.done(), s.total()) };
        let row1 = div()
            .h(px(20.0))
            .flex()
            .items_center()
            .gap(px(10.0))
            .text_size(px(13.5))
            .child(mark_disc)
            .child(title)
            .child(div().flex_shrink_0().text_size(T_SM).text_color(c.subtle).child(ratio))
            .child(div().flex_1())
            .child(micro(&s, 132.0, 20.0, c))
            .child(div().w(px(56.0)).flex_shrink_0().flex().justify_end().font_family(mono).text_size(px(11.5)).text_color(c.subtle).child(run_len(now.saturating_sub(s.start))))
            .child(Icon::new(IconName::ChevronUp).size(px(14.0)).text_color(c.subtle));
        let row2 = div().mt(px(5.0)).flex().items_center().gap(px(8.0)).min_w_0().text_size(T_SM).text_color(c.muted);
        let stuck = s.workers().find(|m| matches!(m.state, State::Stopped | State::Failed));
        let row2 = if let Some(m) = stuck {
            let task = m.task.map(|t| t.ev.id.clone());
            row2.child(mark(c.danger))
                .child(div().flex_shrink_0().text_color(c.fg).child(format!("{} {}", m.name, if m.state == State::Failed { "failed" } else { "stopped" })))
                .children(m.step().map(|step| div().min_w_0().truncate().child(short_step(step))))
                .child(div().flex_1())
                .children(task.map(|task| link("sw-dock-err", c, false).on_click(cx.listener(move |this, _, window, cx| this.swarm_open_thread(task.clone(), window, cx))).child("See error")))
        } else if let Some(stall) = s.stall(now) {
            let task = s.member(&stall.who).and_then(|m| m.task).map(|t| t.ev.id.clone());
            let quiet = now.saturating_sub(stall.quiet_since) / 60_000;
            row2.child(mark(c.warning))
                .child(div().flex_shrink_0().text_color(c.fg).child(format!("{} has been quiet for {quiet} minute{}", stall.who, if quiet == 1 { "" } else { "s" })))
                .child(div().min_w_0().truncate().child("monitor nudged it, no reply"))
                .child(div().flex_1())
                .children(task.map(|task| link("sw-dock-open", c, false).on_click(cx.listener(move |this, _, window, cx| this.swarm_open_thread(task.clone(), window, cx))).child("Open thread")))
        } else {
            let working: Vec<&Member> = s.workers().filter(|m| m.state == State::Working && !m.monitor).collect();
            let waiting = s.workers().find(|m| m.state == State::Waiting && !m.waits_on.is_empty());
            let mut line = div().min_w_0().truncate().flex().items_center();
            line = match working.as_slice() {
                [] if st.busy => line.child(div().text_color(c.fg).child("coordinator")).child(div().pl(px(5.0)).child("is reading the board")),
                [] => line.child(match s.latest() {
                    Some(p) => format!("{} → {}: {}", p.agent, if p.to.is_empty() { "board".into() } else { p.to.join(", ") }, first_line(&p.body)),
                    None => "Briefing the workers".into(),
                }),
                [one] => line.child(div().flex_shrink_0().text_color(c.fg).child(one.name.clone())).child(div().pl(px(6.0)).min_w_0().truncate().child(one.step().map_or("is working".to_string(), short_step))),
                many => line.child(div().flex_shrink_0().text_color(c.fg).child(format!("{} working", many.len()))).child(div().pl(px(6.0)).min_w_0().truncate().text_color(c.subtle).child(many.iter().map(|m| m.name.as_str()).collect::<Vec<_>>().join(", "))),
            };
            if let Some(w) = waiting {
                line = line.child(div().flex_shrink_0().px(px(7.0)).text_color(c.subtle).child("·")).child(div().flex_shrink_0().child(format!("{} waits on {}", w.name, w.waits_on.join(", "))));
            }
            row2.when(!working.is_empty() || st.busy, |d| d.child(pulse("sw-dock-pulse", c))).child(line)
        };
        Some(super::code_view::dock_inset(card.child(row1).child(row2), false).into_any_element())
    }

    /// The swarm's timeline (or its messages): a window over the conversation while it's open.
    pub(super) fn render_swarm_view(&self, c: Colors, mono: SharedString, window: &Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let st = &self.model.read(cx).state;
        let view = st.swarm_view.clone()?;
        let now = now_ms();
        let s = st.swarm(now)?;
        let pane = if self.pane_size.width > px(1.0) { self.pane_size } else { window.viewport_size() };
        let card_w = (pane.width / px(1.0) - 2.0 * MODAL_PAD).clamp(280.0, MODAL_W);
        let wide = card_w >= STACK_W;
        // Side by side, the window fits the chart (and keeps that height across tabs and picks);
        // stacked, it takes the pane's height and scrolls.
        let room = (pane.height / px(1.0) - 2.0 * MODAL_PAD).max(240.0);
        let fit = 172.0 + s.members.len() as f32 * LANE_H;
        let card_h = if wide { fit.clamp(440.0, MODAL_H).min(room) } else { room.min(MODAL_H) };
        let toggle = |id: &'static str, text: &'static str, on: bool, messages: bool| {
            div()
                .id(id)
                .h(px(26.0))
                .px(px(10.0))
                .flex()
                .items_center()
                .rounded(px(6.0))
                .text_size(px(12.5))
                .cursor_pointer()
                .when(on, |d| d.bg(c.hover).text_color(c.fg))
                .when(!on, |d| d.text_color(c.subtle).hover(move |d| d.text_color(c.fg)))
                .on_click(cx.listener(move |this, _, _, cx| this.swarm_set(cx, |v| if let Some(v) = v { v.messages = messages })))
                .child(text)
        };
        let shown = s.posts.iter().filter(|p| !p.brief).count();
        let head = div()
            .h(px(48.0))
            .flex_shrink_0()
            .flex()
            .items_center()
            .gap(px(14.0))
            .pl(px(22.0))
            .pr(px(14.0))
            .border_b_1()
            .border_color(c.border)
            .child(div().min_w_0().truncate().text_size(px(13.5)).font_weight(FontWeight::MEDIUM).text_color(c.fg).child(s.title.clone()))
            .when(wide, |d| d.child(div().flex_shrink_0().text_size(T_SM).text_color(c.subtle).child(format!("{} of {} done · {} · {} message{}", s.done(), s.total(), run_len(s.end - s.start), shown, if shown == 1 { "" } else { "s" }))))
            .child(div().flex_1())
            .child(div().flex().gap(px(2.0)).child(toggle("sw-tab-timeline", "Timeline", !view.messages, false)).child(toggle("sw-tab-messages", "Messages", view.messages, true)))
            .child(
                div()
                    .id("sw-close")
                    .debug_selector(|| "sw-close".to_string())
                    .size(px(26.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(6.0))
                    .text_color(c.subtle)
                    .cursor_pointer()
                    .hover(move |d| d.bg(c.hover).text_color(c.fg))
                    .tooltip(tip("Close"))
                    .on_click(cx.listener(|this, _, _, cx| this.swarm_set(cx, |v| *v = None)))
                    .child(Icon::new(IconName::X).size(px(15.0))),
            );
        let body = if view.messages {
            self.swarm_messages(&s, c, cx).into_any_element()
        } else {
            let chart = self.swarm_chart(&s, &view, c, wide, cx);
            let insp = self.swarm_inspector(&s, &view, c, mono, now, cx);
            if wide {
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .child(div().id("sw-chart-scroll").flex_1().min_w_0().overflow_y_scroll().child(chart))
                    .child(div().id("sw-insp").w(px(352.0)).flex_shrink_0().border_l_1().border_color(c.border).overflow_y_scroll().child(insp))
                    .into_any_element()
            } else {
                div().id("sw-stack").flex_1().min_h_0().overflow_y_scroll().child(chart).child(div().border_t_1().border_color(c.border).child(insp)).into_any_element()
            }
        };
        let card = div()
            .id("sw-card")
            .debug_selector(|| "sw-view".to_string())
            .w(px(card_w))
            .h(px(card_h))
            .max_w_full()
            .max_h_full()
            .flex()
            .flex_col()
            .overflow_hidden()
            .rounded_xl()
            .border_1()
            .border_color(c.edge)
            .bg(c.raised)
            .shadow_lg()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(head)
            .child(body);
        let scrim = div()
            .id("sw-scrim")
            .debug_selector(|| "sw-scrim".to_string())
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .bg(Hsla { a: 0.5, ..black() })
            .occlude()
            .on_mouse_down(MouseButton::Left, cx.listener(|this, _, _, cx| this.swarm_set(cx, |v| *v = None)))
            .child(super::code_view::rise(card, "sw-card-in", 0, 12.0));
        Some(scrim.with_animation("sw-scrim-in", Animation::new(Duration::from_millis(180)), |d, t| d.opacity(t)).into_any_element())
    }

    /// Lane labels, the time axis and the chart, and the key under them.
    fn swarm_chart(&self, s: &Swarm, view: &SwarmView, c: Colors, wide: bool, cx: &Context<Self>) -> Div {
        let lanes: Vec<&Member> = s.members.iter().collect();
        let lane_of = |name: &str| lanes.iter().position(|m| m.name == name);
        let y = |i: usize| AXIS_H + i as f32 * LANE_H + LANE_H / 2.0;
        let pick_post = match &view.pick {
            Some(SwarmPick::Post(seq)) => s.posts.iter().find(|p| p.seq == *seq),
            _ => None,
        };
        let pick_member = match &view.pick {
            Some(SwarmPick::Member(n)) => Some(n.as_str()),
            _ => None,
        };
        let focus = |name: &str| match (pick_post, pick_member) {
            (None, None) => true,
            (Some(p), _) => p.agent == name || p.names(name),
            (_, Some(m)) => m == name,
        };
        let linked = |p: &Post| pick_member.is_some_and(|m| p.agent == m || p.names(m));
        let label_w = if wide { 148.0 } else { 112.0 };

        // Lane labels.
        let mut labels = div().w(px(label_w)).flex_shrink_0().pt(px(AXIS_H));
        for m in &lanes {
            let name = m.name.clone();
            let dim = pick_member.is_some_and(|p| p != m.name);
            labels = labels.child(
                div()
                    .id(SharedString::from(format!("sw-lane-{name}")))
                    .debug_selector({ let n = name.clone(); move || format!("sw-lane-{n}") })
                    .h(px(LANE_H))
                    .flex()
                    .flex_col()
                    .justify_center()
                    .gap(px(2.0))
                    .pr(px(12.0))
                    .cursor_pointer()
                    .when(dim, |d| d.opacity(0.38))
                    .on_click(cx.listener(move |this, _, _, cx| this.swarm_pick(SwarmPick::Member(name.clone()), cx)))
                    .child(div().min_w_0().truncate().text_size(px(13.0)).text_color(c.fg).when(pick_member == Some(m.name.as_str()), |d| d.font_weight(FontWeight::MEDIUM)).child(m.name.clone()))
                    .child(lane_status(m, &m.name, c)),
            );
        }

        // The drawing: rails, stretches of work, waits, handoffs and the now line.
        let mut inks = Vec::new();
        let dim_of = |name: &str| if focus(name) { 1.0 } else { 0.3 };
        let end_f = frac(s, s.end);
        for (i, m) in lanes.iter().enumerate() {
            let o = dim_of(&m.name);
            inks.push(Ink::Bar { f0: 0.0, f1: end_f, y: y(i), w: 1.0, color: alpha(c.border, c.border.a * o) });
            for (a, b) in &m.spans {
                let live = s.active && m.state == State::Working && *b >= s.end;
                inks.push(Ink::Bar { f0: frac(s, *a), f1: frac(s, *b), y: y(i), w: 2.0, color: if live { alpha(c.accent, o) } else { alpha(c.fg, 0.42 * o) } });
            }
            if s.active && m.state == State::Waiting && !m.waits_on.is_empty() {
                let from = m.spans.last().map(|(_, b)| *b).into_iter().chain(m.last_post).max().unwrap_or(s.start);
                inks.push(Ink::Dotted { f0: frac(s, from), f1: end_f, y: y(i), color: alpha(c.muted, o) });
            }
        }
        for p in s.posts {
            let selected = pick_post.is_some_and(|q| q.seq == p.seq);
            if !(p.is_handoff() || selected || linked(p)) || p.brief {
                continue;
            }
            let Some(from) = lane_of(&p.agent) else { continue };
            let hi = selected || linked(p);
            let dim = (pick_post.is_some() && !selected) || (pick_member.is_some() && !linked(p));
            let (line_a, head_a) = if hi { (0.9, 0.9) } else if dim { (0.07, 0.07) } else { (0.22, 0.35) };
            let color = if hi { c.accent } else { c.fg };
            for to in &p.to {
                let Some(t) = lane_of(to).filter(|t| *t != from) else { continue };
                let down = t > from;
                let d = if down { 1.0 } else { -1.0 };
                let f = frac(s, p.at);
                inks.push(Ink::Rule { f, y0: y(from) + d * 6.0, y1: y(t) - d * 4.0, w: if hi { 1.3 } else { 1.0 }, color: alpha(color, line_a) });
                inks.push(Ink::Head { f, y: y(t) - d * 3.5, down, color: alpha(color, head_a) });
            }
        }
        let bottom = AXIS_H + lanes.len() as f32 * LANE_H;
        if s.active {
            inks.push(Ink::Rule { f: end_f, y0: AXIS_H - 6.0, y1: bottom - 6.0, w: 1.0, color: alpha(c.accent, 0.55) });
        }

        // The time axis.
        let mut plot = div().relative().h(px(bottom)).ml(px(4.0)).mr(px(16.0)).child(ink(inks));
        let dur_min = (s.end.saturating_sub(s.start) / 60_000).max(1);
        let step = [1u64, 2, 5, 10, 15, 30, 60, 120, 240].into_iter().find(|st| dur_min / st <= 6).unwrap_or(480) * 60_000;
        let axis = |f: f32, text: String, color: Hsla, start: bool| {
            let el = div().absolute().top(px(AXIS_H - 25.0)).left(relative(f)).text_size(px(11.0)).text_color(color);
            if start { el.child(text) } else { el.ml(px(-24.0)).w(px(48.0)).flex().justify_center().child(text) }
        };
        plot = plot.child(axis(0.0, hhmm(s.start), c.subtle, true));
        let off = winfer_core::reminders::local_offset((s.start / 1000) as i64) * 1000;
        let mut tick = ((s.start as i64 + off) as u64).div_ceil(step) * step;
        while tick < (s.end as i64 + off) as u64 {
            let at = (tick as i64 - off) as u64;
            let f = frac(s, at);
            if f > 0.09 && (!s.active || f < 0.9) && f < 0.97 {
                plot = plot.child(axis(f, hhmm(at), c.subtle, false));
            }
            tick += step;
        }
        if s.active {
            plot = plot.child(axis(end_f, "now".into(), c.accent, false));
        }

        // Waiting labels, at the end of their dotted tails.
        for (i, m) in lanes.iter().enumerate() {
            if s.active && m.state == State::Waiting && !m.waits_on.is_empty() {
                plot = plot.child(
                    div()
                        .absolute()
                        .top(px(y(i) - 22.0))
                        .right(px(8.0))
                        .text_size(px(11.0))
                        .text_color(c.subtle)
                        .opacity(dim_of(&m.name))
                        .child(format!("waiting on {}", m.waits_on.join(", "))),
                );
            }
        }

        // The dots: every post, clickable.
        let mut briefed = false;
        for p in s.posts {
            let selected = pick_post.is_some_and(|q| q.seq == p.seq);
            let seq = p.seq;
            let (lane, nudge) = if p.brief { (p.to.first().and_then(|t| lane_of(t)), 3.0) } else { (lane_of(&p.agent), 0.0) };
            let Some(lane) = lane else { continue };
            let o = if p.brief {
                if pick_member.is_some_and(|m| p.to.first().is_none_or(|t| t != m)) { 0.3 } else { 1.0 }
            } else if (pick_post.is_some_and(|q| !selected && q.agent != p.agent)) || (pick_member.is_some() && !linked(p)) {
                0.28
            } else {
                1.0
            };
            let visual: AnyElement = if p.brief {
                div().size(px(5.0)).rounded_full().border_1().border_color(c.muted).bg(c.raised).into_any_element()
            } else if p.is_done() {
                div().size(px(11.0)).rounded_full().border(px(1.4)).border_color(c.success).bg(c.raised).flex().items_center().justify_center().child(Icon::new(IconName::Check).size(px(7.0)).text_color(c.success)).into_any_element()
            } else if p.tag.is_some() {
                div().size(px(9.0)).rounded_full().border(px(1.4)).border_color(c.fg).bg(c.raised).into_any_element()
            } else {
                let monitor = s.member(&p.agent).is_some_and(|m| m.monitor) && !p.to.is_empty();
                div().size(px(5.2)).rounded_full().bg(if monitor { c.warning } else { c.muted }).into_any_element()
            };
            let what = match (p.brief, p.tag_words()) {
                (true, _) => format!("Brief to {} · #{seq}", p.to.first().map_or("", String::as_str)),
                (_, Some(tag)) => format!("#{seq} {} · {tag}", p.agent),
                _ => format!("#{seq} {}{}", p.agent, if p.to.is_empty() { String::new() } else { format!(" → {}", p.to.join(", ")) }),
            };
            plot = plot.child(
                div()
                    .id(SharedString::from(format!("sw-dot-{seq}")))
                    .debug_selector(move || format!("sw-dot-{seq}"))
                    .absolute()
                    .left(relative(frac(s, p.at)))
                    .ml(px(-8.0 + nudge))
                    .top(px(y(lane) - 8.0))
                    .size(px(16.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .opacity(o)
                    .tooltip(tip(what))
                    .on_click(cx.listener(move |this, _, _, cx| this.swarm_pick(SwarmPick::Post(seq), cx)))
                    .when(selected, |d| d.child(div().absolute().size(px(18.0)).rounded_full().border_1().border_color(c.accent)))
                    .child(visual),
            );
            if p.brief && !briefed {
                briefed = true;
                if let Some(coord) = lane_of(&p.agent) {
                    plot = plot.child(div().absolute().left(relative(frac(s, p.at))).ml(px(-2.6)).top(px(y(coord) - 2.6)).size(px(5.2)).rounded_full().bg(c.muted));
                }
            }
        }

        let key_item = |swatch: AnyElement, text: &'static str| div().flex().items_center().gap(px(7.0)).child(swatch).child(text);
        let key = div()
            .mt(px(18.0))
            .pl(px(label_w))
            .flex()
            .flex_wrap()
            .items_center()
            .gap_x(px(22.0))
            .gap_y(px(6.0))
            .text_size(px(11.5))
            .text_color(c.subtle)
            .child(key_item(div().w(px(16.0)).h(px(2.0)).rounded_full().bg(alpha(c.fg, 0.42)).into_any_element(), "working"))
            .child(key_item(div().w(px(16.0)).flex().justify_between().children((0..4).map(|_| div().size(px(1.2)).rounded_full().bg(c.muted))).into_any_element(), "waiting"))
            .child(key_item(div().size(px(8.0)).rounded_full().border(px(1.3)).border_color(c.fg).into_any_element(), "handoff"))
            .child(key_item(div().size(px(10.0)).rounded_full().border(px(1.3)).border_color(c.success).into_any_element(), "done"))
            .child(key_item(div().size(px(5.2)).rounded_full().bg(c.muted).into_any_element(), "message"));
        div().pt(px(18.0)).pb(px(16.0)).pl(px(22.0)).flex().flex_col().child(div().flex().child(labels).child(div().flex_1().min_w_0().child(plot))).child(key)
    }

    fn swarm_inspector(&self, s: &Swarm, view: &SwarmView, c: Colors, mono: SharedString, now: u64, cx: &Context<Self>) -> Div {
        let wrap = div().px(px(24.0)).pt(px(22.0)).pb(px(24.0)).flex().flex_col().gap(px(22.0));
        let chain_row = |id: String, seq: u64, time: String, content: Div, cur: bool| {
            div()
                .id(SharedString::from(id))
                .flex()
                .gap(px(10.0))
                .py(px(6.0))
                .text_size(px(12.5))
                .text_color(if cur { c.fg } else { c.muted })
                .cursor_pointer()
                .hover(move |d| d.text_color(c.fg))
                .on_click(cx.listener(move |this, _, _, cx| this.swarm_set(cx, |v| if let Some(v) = v { v.pick = Some(SwarmPick::Post(seq)) })))
                .child(div().w(px(38.0)).flex_shrink_0().text_color(c.subtle).child(time))
                .child(content.flex_1().min_w_0())
        };
        let picked_post = match &view.pick {
            Some(SwarmPick::Post(seq)) => s.posts.iter().find(|p| p.seq == *seq),
            _ => None,
        };
        let picked_member = match &view.pick {
            Some(SwarmPick::Member(name)) if name != COORDINATOR => s.member(name),
            _ => None,
        };
        match (picked_post, picked_member) {
            (Some(p), _) => {
                let mut meta = div().mt(px(3.0)).flex().items_center().gap(px(5.0)).text_size(T_SM).text_color(c.subtle).child(p.clock.clone()).child("·").child(format!("#{}", p.seq));
                if let Some(tag) = p.tag.as_deref() {
                    meta = meta.child("·").child(div().text_color(tag_color(tag, c)).child(tag.replace(['-', '_'], " ")));
                } else if p.brief {
                    meta = meta.child("·").child("brief");
                }
                let replies = s.replies(p);
                let task = s.member(&p.agent).and_then(|m| m.task).map(|t| t.ev.id.clone());
                let agent = p.agent.clone();
                wrap.child(div().child(head_line(p, c).text_size(px(13.5))).child(meta))
                    .child(prose(format!("sw-mdp-{}", p.seq), &p.body, c, false))
                    .when(!replies.is_empty(), |d| {
                        let mut chain = div().flex().flex_col();
                        for r in &replies {
                            let mut content = div().min_w_0().truncate().child(div().flex().min_w_0().gap(px(5.0)).child(div().flex_shrink_0().text_color(c.fg).child(r.agent.clone())).children(r.tag.as_deref().map(|t| div().flex_shrink_0().text_color(tag_color(t, c)).child(t.replace(['-', '_'], " ")))).child(div().flex_shrink_0().text_color(c.subtle).child("·")).child(div().min_w_0().truncate().child(first_line(&r.body))));
                            content = content.w_full();
                            chain = chain.child(chain_row(format!("sw-reply-{}", r.seq), r.seq, r.clock.clone(), content, false));
                        }
                        d.child(div().child(label("What came of it", c)).child(chain))
                    })
                    .child(
                        div()
                            .flex()
                            .gap(px(16.0))
                            .children(task.map(|task| link("sw-insp-thread", c, false).on_click(cx.listener(move |this, _, window, cx| this.swarm_open_thread(task.clone(), window, cx))).child(format!("Open {agent}'s thread"))))
                            .child(link("sw-insp-inmsgs", c, false).on_click(cx.listener(|this, _, _, cx| this.swarm_set(cx, |v| if let Some(v) = v { v.messages = true }))).child("Show in messages")),
                    )
            }
            (None, Some(m)) => {
                let name = &m.name;
                let task = m.task.map(|t| t.ev.id.clone());
                let mut meta: Vec<String> = Vec::new();
                if let Some(model) = m.task.and_then(|t| t.ev.model.clone()) {
                    meta.push(crate::code::names::model_name(&model, Some(&model)));
                }
                if let Some(n) = m.task.and_then(|t| t.ev.tools) {
                    meta.push(format!("{n} tool{}", if n == 1 { "" } else { "s" }));
                }
                if !m.spans.is_empty() {
                    meta.push(format!("worked {}", run_len(m.spans.iter().map(|(a, b)| b - a).sum())));
                }
                let state_row = div().mt(px(12.0)).flex().items_center().gap(px(8.0)).text_size(px(12.5)).text_color(c.fg).child(match m.state {
                    State::Working => div().flex().items_center().gap(px(8.0)).min_w_0().child(pulse("sw-insp-pulse", c)).child(div().min_w_0().truncate().font_family(mono.clone()).text_size(px(12.0)).child(m.step().map_or("Working".to_string(), short_step))),
                    _ => lane_status(m, "insp", c).text_size(px(12.5)),
                });
                let steps: Vec<String> = m.task.map(|t| t.recent_lines.iter().filter(|l| !l.starts_with("Posted #")).cloned().collect()).unwrap_or_default();
                let about: Vec<&Post> = s.about(name).collect();
                let brief = crate::code::swarm::brief_of(s.posts, name);
                let mut msgs = div().flex().flex_col();
                for p in about.iter().rev().take(5).rev() {
                    let mine = p.agent == *name;
                    let content = div().min_w_0().truncate().child(match (mine, p.to.is_empty()) {
                        (true, true) => first_line(&p.body),
                        (true, false) => format!("→ {} · {}", p.to.join(", "), first_line(&p.body)),
                        (false, _) => format!("{} · {}", p.agent, first_line(&p.body)),
                    });
                    msgs = msgs.child(chain_row(format!("sw-wmsg-{}", p.seq), p.seq, p.clock.clone(), content, false));
                }
                wrap.child(
                    div()
                        .child(div().text_size(px(16.0)).font_weight(FontWeight::MEDIUM).text_color(c.fg).child(m.name.clone()))
                        .children(m.job().map(|job| div().mt(px(2.0)).text_size(px(12.5)).text_color(c.muted).max_h(px(60.0)).overflow_hidden().child(first_line(job))))
                        .child(state_row)
                        .when(!meta.is_empty(), |d| d.child(div().mt(px(6.0)).text_size(T_SM).text_color(c.subtle).child(meta.join(" · ")))),
                )
                .when(!steps.is_empty(), |d| {
                    let n = steps.len();
                    let mut chain = div().flex().flex_col();
                    for (i, step) in steps.iter().enumerate().skip(n.saturating_sub(6)) {
                        let cur = i + 1 == n && m.state == State::Working;
                        chain = chain.child(div().py(px(3.0)).min_w_0().truncate().font_family(mono.clone()).text_size(px(11.5)).text_color(if cur { c.fg } else { c.muted }).child(step.clone()));
                    }
                    d.child(div().child(label("Steps", c)).child(chain))
                })
                .children(brief.map(|b| div().child(label("Brief", c)).child(prose(format!("sw-mdb-{}", b.seq), &b.body, c, true))))
                .when(!about.is_empty(), |d| d.child(div().child(label(format!("Messages · {}", about.len()), c)).child(msgs)))
                .child(div().flex().gap(px(16.0)).children(task.map(|task| link("sw-insp-wthread", c, false).on_click(cx.listener(move |this, _, window, cx| this.swarm_open_thread(task.clone(), window, cx))).child("Open thread"))))
            }
            _ => {
                let mut progress = div().mt(px(8.0)).flex().gap(px(3.0));
                let mut rows = div().mt(px(12.0)).flex().flex_col();
                for (i, m) in s.deliverers().enumerate() {
                    progress = progress.child(div().flex_1().h(px(2.0)).rounded(px(1.0)).bg(match m.state {
                        State::Done => c.fg,
                        State::Working => c.accent,
                        State::Stopped | State::Failed => c.danger,
                        _ => c.active,
                    }));
                    let (text, color) = match m.state {
                        State::Done => (m.done_at.map_or("done".into(), |at| format!("done {}", hhmm(at))), c.subtle),
                        State::Working => ("in progress".to_string(), c.accent),
                        State::Waiting if !m.waits_on.is_empty() => (format!("waiting on {}", m.waits_on.join(", ")), c.subtle),
                        State::Stopped => ("stopped".into(), c.danger),
                        State::Failed => ("failed".into(), c.danger),
                        _ => ("waiting".into(), c.subtle),
                    };
                    let name = m.name.clone();
                    rows = rows.child(
                        div()
                            .id(SharedString::from(format!("sw-prog-{name}")))
                            .flex()
                            .items_baseline()
                            .gap(px(12.0))
                            .py(px(7.0))
                            .when(i > 0, |d| d.border_t_1().border_color(c.border))
                            .text_size(px(12.5))
                            .cursor_pointer()
                            .on_click(cx.listener(move |this, _, _, cx| this.swarm_pick(SwarmPick::Member(name.clone()), cx)))
                            .child(div().flex_1().min_w_0().truncate().text_color(c.fg).child(m.name.clone()))
                            .child(div().flex_shrink_0().text_color(color).child(text)),
                    );
                }
                let latest = s.latest();
                wrap.children(s.goal.as_deref().map(|g| div().child(label("Goal", c)).child(prose("sw-md-goal".into(), g, c, false))))
                    .child(div().child(div().flex().child(label("Progress", c)).child(div().flex_1()).child(div().text_size(px(11.5)).text_color(c.subtle).child(format!("{} of {}", s.done(), s.total())))).child(progress).child(rows))
                    .children(latest.map(|p| {
                        let seq = p.seq;
                        div()
                            .id("sw-latest")
                            .cursor_pointer()
                            .on_click(cx.listener(move |this, _, _, cx| this.swarm_pick(SwarmPick::Post(seq), cx)))
                            .child(label("Latest", c))
                            .child(div().flex().items_baseline().text_size(px(13.5)).child(head_line(p, c).flex_1()).child(div().flex_shrink_0().text_size(T_SM).text_color(c.subtle).child(ago(now.saturating_sub(p.at)))))
                            .child(div().mt(px(4.0)).child(prose(format!("sw-mdl-{seq}"), &p.body, c, false)))
                    }))
                    .child(
                        div()
                            .flex()
                            .gap(px(16.0))
                            .child(link("sw-insp-all", c, false).on_click(cx.listener(|this, _, _, cx| this.swarm_set(cx, |v| if let Some(v) = v { v.messages = true }))).child("All messages"))
                            .when(s.active && self.model.read(cx).state.busy, |d| d.child(link("sw-insp-stop", c, true).on_click(cx.listener(|this, _, _, cx| this.send(Cmd::Interrupt, cx))).child("Stop swarm"))),
                    )
            }
        }
    }

    /// The board as plain reading: time, who to whom, what they said. Briefs and older messages
    /// fold away.
    fn swarm_messages(&self, s: &Swarm, c: Colors, cx: &Context<Self>) -> impl IntoElement + use<> {
        let folds = &self.swarm_folds;
        let briefs: Vec<&Post> = s.posts.iter().filter(|p| p.brief).collect();
        let rest: Vec<&Post> = s.posts.iter().filter(|p| !p.brief).collect();
        let recent_from = s.end.saturating_sub(RECENT_MS);
        let older = rest.iter().filter(|p| p.at < recent_from).count();
        let fold_older = older > 6 && rest.len() > older;
        let toggle = |key: String| cx.listener(move |this, _, _, cx| {
            if !this.swarm_folds.remove(&key) {
                this.swarm_folds.insert(key.clone());
            }
            cx.notify();
        });
        let row = |p: &Post| {
            let key = format!("p{}", p.seq);
            let open = folds.contains(&key);
            let long = p.body.len() > 260 || p.body.lines().filter(|l| !l.trim().is_empty()).count() > 3;
            div()
                .flex()
                .gap(px(16.0))
                .py(px(11.0))
                .child(div().w(px(38.0)).flex_shrink_0().pt(px(1.0)).text_size(T_SM).text_color(c.subtle).child(p.clock.clone()))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(head_line(p, c).text_size(px(13.0)).children(p.tag.as_deref().map(|t| div().flex_shrink_0().ml(px(8.0)).text_size(T_SM).text_color(tag_color(t, c)).child(t.replace(['-', '_'], " ")))))
                        .child(
                            div()
                                .mt(px(3.0))
                                .relative()
                                .when(long && !open, |d| d.max_h(px(64.0)).overflow_hidden())
                                .child(prose(format!("sw-mdm-{}", p.seq), &p.body, c, false))
                                // Fades the cut line out instead of slicing it.
                                .when(long && !open, |d| d.child(div().absolute().left_0().right_0().bottom_0().h(px(24.0)).bg(linear_gradient(180.0, linear_color_stop(Hsla { a: 0.0, ..c.raised }, 0.0), linear_color_stop(c.raised, 1.0))))),
                        )
                        .when(long, |d| d.child(div().id(SharedString::from(format!("sw-more-{}", p.seq))).mt(px(3.0)).text_size(T_SM).text_color(c.subtle).cursor_pointer().hover(move |d| d.text_color(c.fg)).on_click(toggle(key.clone())).child(if open { "Less" } else { "More" }))),
                )
        };
        let fold = |id: &'static str, time: String, text: Div, open: bool| {
            div()
                .id(id)
                .flex()
                .gap(px(16.0))
                .py(px(11.0))
                .text_size(px(12.5))
                .text_color(c.muted)
                .cursor_pointer()
                .hover(move |d| d.text_color(c.fg))
                .on_click(toggle(id.to_string()))
                .child(div().w(px(38.0)).flex_shrink_0().text_color(c.subtle).child(time))
                .child(text.flex_1().min_w_0().child(div().pl(px(6.0)).text_color(c.subtle).child(if open { "‹" } else { "›" })))
        };
        let mut col = div().w_full().max_w(px(700.0)).px(px(24.0)).flex().flex_col();
        if let Some(first) = briefs.first() {
            let open = folds.contains("briefs");
            let names: Vec<&str> = briefs.iter().filter_map(|b| b.to.first().map(String::as_str)).collect();
            col = col.child(fold("briefs", first.clock.clone(), div().flex().min_w_0().child(div().flex_shrink_0().text_color(c.fg).child(first.agent.clone())).child(div().pl(px(5.0)).min_w_0().truncate().child(format!("briefed {}", names.join(", ")))), open));
            if open {
                col = col.children(briefs.iter().map(|p| row(p)));
            }
        }
        if fold_older {
            let open = folds.contains("early");
            if open {
                col = col.children(rest.iter().filter(|p| p.at < recent_from).map(|p| row(p)));
            } else {
                col = col.child(fold("early", String::new(), div().flex().child(format!("{older} earlier messages")), false));
            }
            col = col.child(div().flex().items_center().gap(px(12.0)).mt(px(8.0)).mb(px(4.0)).ml(px(54.0)).text_size(px(11.5)).text_color(c.subtle).child("last 5 minutes").child(div().flex_1().h(px(1.0)).bg(c.border)));
            col = col.children(rest.iter().filter(|p| p.at >= recent_from).map(|p| row(p)));
        } else {
            col = col.children(rest.iter().map(|p| row(p)));
        }
        if s.posts.is_empty() {
            col = col.child(div().py(px(24.0)).text_size(T_XS).text_color(c.subtle).child("No messages yet"));
        }
        div().id("sw-msgs").flex_1().min_h_0().overflow_y_scroll().pt(px(20.0)).pb(px(24.0)).flex().justify_center().child(col)
    }
}
