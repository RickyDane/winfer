//! A desktop card's window: its title bar (which moves it, with pin and close on hover) over a
//! report, picture, page or text, drawn as in the chat.

use super::{Act, Link};
use crate::code::media::Shown;
use crate::desktop::cards::{Content, HEADER, Kind, PADDING};
use crate::theme::{self, Colors};
use crate::ui::code_view::{CodeView, Env, OpenWith};
use gpui_kit::assets::IconName;
use gpui_kit::component::Icon;
use gpui_kit::component::text::TextView;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Instant;
use winfer_backend::media::HtmlSpec;
use winfer_backend::viz::Report;

/// What the user did with a card.
#[derive(Clone, Debug)]
pub(in crate::ui) enum CardAct {
    Press,
    Drag,
    Release,
    Close,
    Pin,
    /// A picture or page was clicked: to be shown in winfer.
    Open(String),
}

#[derive(Clone, PartialEq)]
pub(super) struct CardModel {
    pub content: Content,
    pub pinned: bool,
    pub width: f32,
    pub theme: String,
}

/// The content, read once.
enum Body {
    Chart(Report),
    Image(Shown),
    Html(HtmlSpec),
    Text(SharedString),
    Broken(String),
}

const DRAW_IN_MS: f32 = 1200.0;
fn alpha(c: Hsla, a: f32) -> Hsla { Hsla { a: c.a * a, ..c } }
#[derive(Clone, Copy, Debug, PartialEq)]
struct FxPoint { x: f32, y: f32 }
fn clamp01(t: f32) -> f32 { t.clamp(0.0, 1.0) }
fn ease_out(t: f32) -> f32 { 1.0 - (1.0 - clamp01(t)).powi(3) }
fn ease_quart(t: f32) -> f32 { 1.0 - (1.0 - clamp01(t)).powi(4) }
fn ease_both(t: f32) -> f32 { let t = clamp01(t); if t < 0.5 { 4.0 * t * t * t } else { 1.0 - (-2.0 * t + 2.0).powi(3) / 2.0 } }
fn fade(t: f32, from: f32, until: f32) -> f32 { 1.0 - clamp01((t - from) / (until - from)) }
/// A point around a rectangular perimeter, clockwise from its top-left corner.
fn perimeter_point(w: f32, h: f32, fraction: f32) -> FxPoint {
    let mut d = fraction.rem_euclid(1.0) * 2.0 * (w + h);
    if d <= w { return FxPoint { x: d, y: 0.0 } }
    d -= w;
    if d <= h { return FxPoint { x: w, y: d } }
    d -= h;
    if d <= w { return FxPoint { x: w - d, y: h } }
    d -= w;
    FxPoint { x: 0.0, y: h - d }
}
#[derive(Clone, Copy)]
struct DrawPhase { t: f32, brackets: f32, trace: f32, trace_alpha: f32, header: f32, header_alpha: f32, scan: f32 }
fn draw_phase(ms: f32) -> DrawPhase {
    let t = clamp01(ms / DRAW_IN_MS);
    DrawPhase { t, brackets: ease_quart(t / 0.26) * fade(t, 0.72, 1.0), trace: ease_both((t - 0.12) / 0.44), trace_alpha: fade(t, 0.68, 1.0), header: ease_out((t - 0.34) / 0.26), header_alpha: fade(t, 0.70, 0.98), scan: ease_out((t - 0.42) / 0.52) }
}

fn body_of(content: &Content) -> Body {
    let text = |key: &str| content.spec[key].as_str().map(str::to_string);
    match content.kind {
        Kind::Chart => Report::parse(&content.spec).map_or_else(Body::Broken, Body::Chart),
        Kind::Html => HtmlSpec::parse(&content.spec).map_or_else(Body::Broken, Body::Html),
        Kind::Image => {
            let file = text("file").map(PathBuf::from);
            let label = file.as_ref().and_then(|f| f.file_name()).map_or_else(|| "The image".into(), |n| n.to_string_lossy().into_owned());
            Body::Image(Shown { file: file.filter(|f| f.is_file()), url: None, caption: text("caption"), alt: text("alt"), label })
        }
        Kind::Card | Kind::Text => Body::Text(text("text").unwrap_or_default().into()),
    }
}

pub(super) struct CardView {
    link: Link,
    id: u32,
    model: CardModel,
    body: Body,
    pressed: bool,
    draw_started: Option<Instant>,
}

impl CardView {
    pub fn new(link: Link, id: u32, model: CardModel) -> Self {
        let body = body_of(&model.content);
        Self { link, id, model, body, pressed: false, draw_started: Some(Instant::now()) }
    }

    pub fn set(&mut self, model: CardModel, cx: &mut Context<Self>) {
        if self.model != model {
            if self.model.content != model.content {
                self.body = body_of(&model.content);
            }
            self.model = model;
            cx.notify();
        }
    }

    fn send(&self, act: CardAct, cx: &mut App) {
        self.link.send(Act::Card(self.id, act), cx);
    }

    fn release(&mut self, cx: &mut Context<Self>) {
        if std::mem::take(&mut self.pressed) {
            self.send(CardAct::Release, cx);
        }
    }

    /// A title bar button; `look`: its icon and color.
    fn button(&self, c: Colors, id: &'static str, look: (IconName, Hsla), tip: &str, act: CardAct, cx: &mut Context<Self>) -> Stateful<Div> {
        let (icon, color) = look;
        div().id(id).p_1().rounded_md().cursor_pointer().text_color(color).hover(move |d| d.bg(c.hover).text_color(c.fg))
            .tooltip(crate::ui::code_view::tip(tip.to_string()))
            .child(Icon::new(icon).size(px(13.0)))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |this, _, _, cx| {
                cx.stop_propagation();
                this.send(act.clone(), cx);
            }))
    }

    /// What the chat's picture and page rows need, outside a chat.
    fn env(&self, c: Colors, width: f32, cx: &mut Context<Self>) -> Env {
        let (link, id) = (self.link.clone(), self.id);
        let open: OpenWith = Rc::new(move |target, cx| link.send(Act::Card(id, CardAct::Open(target)), cx));
        Env {
            c,
            mono: crate::fonts::mono(cx),
            scale: 1.0,
            compact: true,
            view: WeakEntity::<CodeView>::new_invalid(),
            flipped: Rc::new(HashSet::new()),
            toggled: Rc::new(HashMap::new()),
            expand_thinking: false,
            expand_shell: false,
            images: Rc::new(RefCell::default()),
            wg_scrolls: Rc::new(RefCell::default()),
            now: 0,
            cwd: None,
            remote: false,
            born: Rc::new(HashMap::new()),
            width,
            height: 0.0,
            refs: None,
            open: Some(open),
        }
    }

    fn content(&self, c: Colors, cx: &mut Context<Self>) -> AnyElement {
        let width = (self.model.width - 2.0 * PADDING as f32 - 2.0).max(120.0);
        let key = format!("desktop-card-{}", self.id);
        match &self.body {
            Body::Chart(report) => {
                let style = crate::ui::viz::Style { c, mono: crate::fonts::mono(cx), scale: 1.0, width: (width - 20.0).max(120.0), on_export: None, on_copy: None };
                div().w_full().rounded_lg().px_2p5().py_2().bg(alpha(c.panel, 0.72))
                    .child(crate::ui::viz::report(&style, &key, std::slice::from_ref(report)))
                    .into_any_element()
            }
            Body::Image(shown) => crate::ui::media::image_row(&self.env(c, width, cx), &key, shown),
            Body::Html(page) => {
                let theme = crate::ui::media::page_theme(&c, &crate::fonts::sans(cx), &crate::fonts::mono(cx));
                crate::ui::media::request_snapshot(&key, page, width, theme, cx);
                crate::ui::media::html_row(&self.env(c, width, cx), &key, page, true)
            }
            Body::Text(markdown) => {
                let heading = self.model.content.spec["title"].as_str().map(str::trim).filter(|s| !s.is_empty()).map(str::to_string);
                div().w_full().rounded_lg().px_2p5().py_2().bg(alpha(c.panel, 0.72)).text_size(px(13.0)).text_color(c.fg)
                    .when_some(heading, |d, t| d.child(div().pb_1().font_weight(FontWeight::SEMIBOLD).child(t)))
                    .child(TextView::markdown(SharedString::from(key), markdown.clone()).style(crate::ui::code_view::md_style(c)).selectable(true))
                    .into_any_element()
            }
            Body::Broken(why) => div().rounded_lg().px_2p5().py_2().bg(alpha(c.panel, 0.72)).text_size(px(12.0)).text_color(c.muted).child(why.clone()).into_any_element(),
        }
    }

    fn draw_overlay(phase: DrawPhase, label: String, cx: &mut Context<Self>) -> impl IntoElement {
        let label_alpha = fade(phase.t, 0.72, 1.0);
        let ink = canvas(|_, _, _| {}, move |bounds, _, window, _| {
            let (w, h) = (f32::from(bounds.size.width), f32::from(bounds.size.height));
            let o = bounds.origin;
            let cyan = Hsla { h: 0.53, s: 0.93, l: 0.68, a: 1.0 };
            let line = |window: &mut Window, ps: &[FxPoint], stroke: f32, color: Hsla| {
                if ps.len() < 2 || color.a <= 0.0 { return }
                let mut path = PathBuilder::stroke(px(stroke));
                for (n, p) in ps.iter().enumerate() {
                    let p = point(o.x + px(p.x), o.y + px(p.y));
                    if n == 0 { path.move_to(p) } else { path.line_to(p) }
                }
                if let Ok(path) = path.build() { window.paint_path(path, color) }
            };
            if phase.brackets > 0.01 {
                let (bw, bh) = (w * (0.45 + 0.55 * phase.brackets), h * (0.45 + 0.55 * phase.brackets));
                let (x, y, arm) = ((w - bw) / 2.0, (h - bh) / 2.0, 14.0);
                let color = Hsla { a: 0.95 * phase.brackets, ..cyan };
                for ps in [[FxPoint { x, y: y + arm }, FxPoint { x, y }, FxPoint { x: x + arm, y }], [FxPoint { x: x + bw, y: y + arm }, FxPoint { x: x + bw, y }, FxPoint { x: x + bw - arm, y }], [FxPoint { x, y: y + bh - arm }, FxPoint { x, y: y + bh }, FxPoint { x: x + arm, y: y + bh }], [FxPoint { x: x + bw, y: y + bh - arm }, FxPoint { x: x + bw, y: y + bh }, FxPoint { x: x + bw - arm, y: y + bh }]] {
                    line(window, &ps, 5.0, Hsla { a: 0.18 * phase.brackets, ..cyan }); line(window, &ps, 1.8, color);
                }
            }
            if phase.trace > 0.0 && phase.trace_alpha > 0.01 {
                let color = Hsla { a: 0.95 * phase.trace_alpha, ..cyan };
                for (from, to) in [(0.0, 0.5 * phase.trace), (1.0 - 0.5 * phase.trace, 1.0)] {
                    let ps: Vec<_> = (0..=48).map(|n| { let mut p = perimeter_point(w - 2.0, h - 2.0, from + (to - from) * n as f32 / 48.0); p.x += 1.0; p.y += 1.0; p }).collect();
                    line(window, &ps, 5.0, Hsla { a: 0.18 * phase.trace_alpha, ..cyan }); line(window, &ps, 1.7, color);
                }
                if phase.trace < 0.99 { for f in [0.5 * phase.trace, 1.0 - 0.5 * phase.trace] { let mut p = perimeter_point(w - 2.0, h - 2.0, f); p.x += 1.0; p.y += 1.0; window.paint_quad(fill(Bounds::new(point(o.x + px(p.x - 2.0), o.y + px(p.y - 2.0)), size(px(4.0), px(4.0))), Hsla { h: 0.53, s: 1.0, l: 0.95, a: phase.trace_alpha }).corner_radii(Corners::all(px(2.0)))); } }
            }
            if phase.header > 0.0 { line(window, &[FxPoint { x: 8.0, y: HEADER as f32 }, FxPoint { x: 8.0 + (w - 16.0).max(0.0) * phase.header, y: HEADER as f32 }], 1.0, Hsla { a: 0.7 * phase.header_alpha, ..cyan }) }
            if phase.scan > 0.0 && phase.scan < 0.995 {
                let sy = h * phase.scan;
                for n in 0..8 { let y = sy - n as f32 * 3.5; if y >= 0.0 { line(window, &[FxPoint { x: 2.0, y }, FxPoint { x: w - 2.0, y }], 3.5, Hsla { a: 0.025 * (8 - n) as f32, ..cyan }) } }
                line(window, &[FxPoint { x: 2.0, y: sy }, FxPoint { x: w - 2.0, y: sy }], 5.0, Hsla { a: 0.16, ..cyan });
                line(window, &[FxPoint { x: 2.0, y: sy }, FxPoint { x: w - 2.0, y: sy }], 1.5, Hsla { h: 0.53, s: 1.0, l: 0.9, a: 0.95 });
            }
        }).absolute().top_0().left_0().size_full();
        div().absolute().top_0().left_0().size_full().child(ink).child(
            div().absolute().top(px(4.0)).left(px(18.0)).text_size(px(10.0)).font_family(crate::fonts::mono(cx))
                .text_color(Hsla { h: 0.53, s: 0.93, l: 0.72, a: 0.7 * label_alpha }).child(label),
        )
    }
}

impl Render for CardView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let c = theme::colors(&self.model.theme);
        let phase = self.draw_started.map(|t| draw_phase(t.elapsed().as_secs_f32() * 1000.0));
        if phase.is_some_and(|p| p.t < 1.0) { window.request_animation_frame() } else { self.draw_started = None }
        let pinned = self.model.pinned;
        // Reports, pages and pictures say what they are themselves.
        let title = matches!(self.model.content.kind, Kind::Card | Kind::Text).then(|| self.model.content.title());
        let pin = self.button(c, "card-pin", (IconName::Pin, if pinned { c.accent } else { c.muted }), if pinned { "Unpin" } else { "Pin" }, CardAct::Pin, cx)
            .when(!pinned, |d| d.opacity(0.0).group_hover("card", |s| s.opacity(1.0)));
        let close = self.button(c, "card-close", (IconName::X, c.muted), "Close", CardAct::Close, cx).opacity(0.0).group_hover("card", |s| s.opacity(1.0));
        let header = div()
            .id("card-header")
            .h(px(HEADER as f32))
            .flex_shrink_0()
            .flex()
            .items_center()
            .gap_1()
            .pl(px(PADDING as f32))
            .pr_1()
            .rounded_lg()
            .group_hover("card", move |s| s.bg(alpha(c.panel, 0.82)))
            .cursor(CursorStyle::OpenHand)
            .child(div().flex_1().min_w_0().truncate().text_size(px(11.5)).text_color(c.muted).opacity(0.0).group_hover("card", |s| s.opacity(1.0)).children(title))
            .child(pin)
            .child(close)
            .on_mouse_down(MouseButton::Left, cx.listener(|this, _, _, cx| {
                this.pressed = true;
                this.send(CardAct::Press, cx);
            }));
        let content = self.content(c, cx);
        let card = div()
            .id("card")
            .group("card")
            .size_full()
            .flex()
            .flex_col()
            .overflow_hidden()
            .rounded_xl()
            .hover(move |s| s.bg(alpha(c.panel, 0.06)))
            .font_family(crate::fonts::sans(cx))
            .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _, cx| {
                if event.pressed_button != Some(MouseButton::Left) {
                    this.release(cx);
                } else if this.pressed {
                    this.send(CardAct::Drag, cx);
                }
            }))
            .on_mouse_up(MouseButton::Left, cx.listener(|this, _, _, cx| this.release(cx)))
            .on_mouse_up_out(MouseButton::Left, cx.listener(|this, _, _, cx| this.release(cx)))
            .child(header)
            .child(div().id("card-body").flex_1().min_h_0().overflow_y_scroll().px(px(PADDING as f32)).pb(px(PADDING as f32)).child(content));
        let height = (window.viewport_size().height / px(1.0)).round() as i32;
        div().id("card-draw-stage").size_full().relative().child(card.opacity(phase.map_or(1.0, |p| clamp01(p.scan * 1.4))))
            .children(phase.map(|p| Self::draw_overlay(p, format!("LOCK {}×{height}", self.model.width.round() as i32), cx)))
    }
}

#[cfg(test)]
mod tests {
    use super::{draw_phase, perimeter_point, FxPoint, DRAW_IN_MS};
    #[test]
    fn draw_timeline_seals_then_settles() {
        let early = draw_phase(600.0);
        let mid = draw_phase(DRAW_IN_MS * 0.56);
        let done = draw_phase(DRAW_IN_MS);
        assert!(early.t < 0.6 && early.trace > 0.5 && early.scan > 0.0 && early.scan < 0.5);
        assert!(mid.trace > 0.98 && mid.header > 0.98 && mid.scan > 0.0);
        assert_eq!((done.brackets, done.trace_alpha, done.header_alpha, done.scan), (0.0, 0.0, 0.0, 1.0));
    }
    #[test]
    fn perimeter_sampling_is_clockwise_and_wraps() {
        let p = |t| perimeter_point(100.0, 50.0, t);
        assert_eq!(p(0.0), FxPoint { x: 0.0, y: 0.0 }); assert_eq!(p(0.5), FxPoint { x: 100.0, y: 50.0 }); assert_eq!(p(0.75), FxPoint { x: 25.0, y: 50.0 }); assert_eq!(p(-0.25), p(0.75));
    }
}
