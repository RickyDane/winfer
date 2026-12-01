//! A desktop card's window: its title bar (which moves it, with pin and close on hover) over a
//! report, picture, page or text, drawn as in the chat.

use super::{Act, Link};
use crate::code::media::Shown;
use crate::desktop::cards::{Content, HEADER, Kind, PADDING};
use crate::theme::{self, Colors};
use gpui_kit::assets::IconName;
use gpui_kit::component::Icon;
use gpui_kit::component::text::TextView;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use std::path::PathBuf;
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
    pub fullscreen: bool,
    pub click_through: bool,
    pub width: f32,
    pub theme: String,
}

/// Wraps a desktop HTML card's markup with transparent-by-default wrapper CSS so graphics float
/// directly over the desktop unless the HTML sets its own background.
pub(super) fn desktop_html_page(html: &str, c: &Colors, sans: &str, mono: &str) -> String {
    let (css, dark) = crate::ui::media::desktop_page_theme(c, sans, mono);
    winfer_backend::media::page(html, &css, dark)
}

/// The content, read once.
enum Body {
    Chart(Report),
    Image(Shown),
    Html(HtmlSpec),
    Web(String),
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

/// Whether a card kind scrolls its body (charts/markdown/text) rather than filling the window
/// directly (live HTML, live web pages, and images).
fn body_scrolls(kind: Kind) -> bool {
    !matches!(kind, Kind::Html | Kind::Web | Kind::Image)
}

fn body_of(content: &Content) -> Body {
    let text = |key: &str| content.spec[key].as_str().map(str::to_string);
    match content.kind {
        Kind::Chart => Report::parse(&content.spec).map_or_else(Body::Broken, Body::Chart),
        Kind::Html => HtmlSpec::parse(&content.spec).map_or_else(Body::Broken, Body::Html),
        Kind::Web => text("url").map_or_else(|| Body::Broken("missing URL".into()), |u| crate::desktop::cards::validate_web_url(&u).map_or_else(Body::Broken, Body::Web)),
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
    /// A page's live webview (it runs, animates and fills the card; the chat shows a snapshot).
    web: LiveWeb,
    draw_started: Option<Instant>,
}

/// The live page of an HTML card: a webview laid over the card's body.
#[derive(Default)]
struct LiveWeb {
    webview: Option<wry::WebView>,
    starting: bool,
    failed: Option<String>,
    /// The page (with the theme) it shows.
    loaded: Option<String>,
    bounds: Bounds<Pixels>,
    placed: Option<Bounds<Pixels>>,
}

/// The card window's raw handle, so the webview can be built while nothing borrows the window.
struct ParentWindow(wry::raw_window_handle::RawWindowHandle);

impl wry::raw_window_handle::HasWindowHandle for ParentWindow {
    fn window_handle(&self) -> Result<wry::raw_window_handle::WindowHandle<'_>, wry::raw_window_handle::HandleError> {
        // SAFETY: taken from the live window right before the synchronous build (as the viewer does).
        Ok(unsafe { wry::raw_window_handle::WindowHandle::borrow_raw(self.0) })
    }
}

impl CardView {
    pub fn new(link: Link, id: u32, model: CardModel) -> Self {
        let body = body_of(&model.content);
        Self { link, id, model, body, pressed: false, web: LiveWeb::default(), draw_started: Some(Instant::now()) }
    }

    pub fn set(&mut self, model: CardModel, cx: &mut Context<Self>) {
        if self.model != model {
            if self.model.content != model.content {
                let kind_changed = self.model.content.kind != model.content.kind;
                self.body = body_of(&model.content);
                if kind_changed || !matches!(self.body, Body::Html(_) | Body::Web(_)) {
                    self.web = LiveWeb::default();
                } else {
                    self.web.failed = None;
                }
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

    /// Starts the page's or live website's webview, or loads a changed target into it.
    fn sync_web(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (target_key, html_page, live_url) = match &self.body {
            Body::Html(spec) => {
                let c = theme::colors(&self.model.theme);
                let page = desktop_html_page(&spec.html, &c, &crate::fonts::sans(cx), &crate::fonts::mono(cx));
                (page.clone(), Some(page), None)
            }
            Body::Web(url) => match crate::desktop::cards::check_web_url(url) {
                Ok(checked) => (checked.clone(), None, Some(checked)),
                Err(why) => {
                    self.web.webview = None;
                    self.web.loaded = None;
                    self.web.failed = Some(why);
                    return;
                }
            },
            _ => return,
        };
        if let Some(webview) = &self.web.webview {
            if self.web.loaded.as_ref() != Some(&target_key) {
                if let Some(page) = &html_page {
                    let _ = webview.load_html(page);
                } else if let Some(url) = &live_url {
                    let _ = webview.load_url(url);
                }
                self.web.loaded = Some(target_key);
            }
            return;
        }
        if self.web.starting || self.web.failed.is_some() {
            return;
        }
        self.web.starting = true;
        let transparent = html_page.is_some();
        cx.spawn_in(window, async move |this, cx| {
            let Ok(parent) = cx.update(|window, _| wry::raw_window_handle::HasWindowHandle::window_handle(window).map(|h| ParentWindow(h.as_raw()))) else {
                return;
            };
            let built = parent.map_err(|e| e.to_string()).and_then(|parent| {
                let bounds = wry::Rect { position: wry::dpi::LogicalPosition::new(0.0, 0.0).into(), size: wry::dpi::LogicalSize::new(1.0, 1.0).into() };
                let builder = if let Some(page) = html_page {
                    // Sandboxed as in the chat (the page's own CSP): never navigates away or opens windows.
                    let first = std::sync::atomic::AtomicBool::new(true);
                    wry::WebViewBuilder::new()
                        .with_html(page)
                        .with_navigation_handler(move |_| first.swap(false, std::sync::atomic::Ordering::SeqCst))
                        .with_new_window_req_handler(|_, _| wry::NewWindowResponse::Deny)
                        .with_transparent(true)
                        .with_background_color((0, 0, 0, 0))
                } else {
                    // Live website: allow normal http(s) navigation inside the card while respecting "Alles lokal".
                    let url = live_url.unwrap_or_default();
                    wry::WebViewBuilder::new()
                        .with_url(url)
                        .with_navigation_handler(|nav| crate::desktop::cards::check_web_url(&nav).is_ok())
                        .with_new_window_req_handler(|_, _| wry::NewWindowResponse::Deny)
                        .with_transparent(false)
                };
                builder
                    .with_focused(false)
                    .with_devtools(cfg!(debug_assertions))
                    .with_bounds(bounds)
                    .build_as_child(&parent)
                    .map_err(|e| e.to_string())
            });
            let _ = this.update(cx, |this, cx| {
                this.web.starting = false;
                match built {
                    Ok(webview) => {
                        if transparent {
                            // Also disables `drawsBackground` on the WKWebView instance itself and
                            // keeps `underPageBackgroundColor` clear on macOS.
                            let _ = webview.set_background_color((0, 0, 0, 0));
                        }
                        this.web.webview = Some(webview);
                        this.web.loaded = Some(target_key);
                    }
                    Err(e) => this.web.failed = Some(format!("Can't show the page here: {e}")),
                }
                this.web.placed = None;
                this.place_web();
                cx.notify();
            });
        })
        .detach();
    }

    /// Lays the webview over the card's body (only when that moved or resized).
    fn place_web(&mut self) {
        let Some(webview) = &self.web.webview else { return };
        let b = self.web.bounds;
        if b.size.width <= px(1.0) || b.size.height <= px(1.0) || self.web.placed == Some(b) {
            return;
        }
        self.web.placed = Some(b);
        let _ = webview.set_bounds(wry::Rect {
            position: wry::dpi::LogicalPosition::new(f64::from(b.origin.x / px(1.0)), f64::from(b.origin.y / px(1.0))).into(),
            size: wry::dpi::LogicalSize::new(f64::from(b.size.width / px(1.0)), f64::from(b.size.height / px(1.0))).into(),
        });
    }

    /// An HTML or live web card's body: transparent with zero chrome for `Html`, framed opaque surface for `Web`.
    fn live_page(&self, c: Colors, cx: &mut Context<Self>) -> AnyElement {
        let measure = cx.entity();
        let is_web = matches!(self.body, Body::Web(_));
        div().relative().size_full().min_h_0().overflow_hidden()
            .when(is_web, |d| d.bg(c.panel).when(!self.model.fullscreen, |d| d.rounded_lg().border_1().border_color(c.edge)))
            .child(
                canvas(
                    move |bounds, _, cx| {
                        measure.update(cx, |this, _| {
                            if this.web.bounds != bounds {
                                this.web.bounds = bounds;
                                this.place_web();
                            }
                        })
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .size_full(),
            )
            .when_some(self.web.failed.clone(), |d, e| d.p_3().text_size(px(12.0)).text_color(c.danger).child(e))
            .into_any_element()
    }

    /// An image card's body: fills the available window area while preserving aspect ratio (never
    /// clamped to chat thumbnail dimensions), with optional caption below and hover open button.
    fn image_view(&self, c: Colors, shown: &Shown, cx: &mut Context<Self>) -> AnyElement {
        let interactive = !self.model.click_through;
        let round = !self.model.fullscreen;
        let media = match (&shown.file, &shown.url) {
            (Some(file), _) => {
                let target = file.display().to_string();
                let open_target = target.clone();
                div()
                    .id("card-img")
                    .group("card-img")
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .overflow_hidden()
                    .when(round, |d| d.rounded_lg())
                    .when(interactive, |d| {
                        d.cursor_pointer()
                            .when_some(shown.alt.clone(), |d, alt| d.tooltip(crate::ui::code_view::tip(alt)))
                            .on_click(cx.listener(move |this, _, _, cx| this.send(CardAct::Open(target.clone()), cx)))
                    })
                    .child(img(file.clone()).size_full().object_fit(ObjectFit::Contain))
                    .when(interactive, |d| {
                        d.child(
                            div()
                                .id("card-img-open")
                                .absolute()
                                .top(px(8.0))
                                .right(px(8.0))
                                .size(px(26.0))
                                .flex()
                                .items_center()
                                .justify_center()
                                .rounded_md()
                                .cursor_pointer()
                                .bg(alpha(c.panel, 0.88))
                                .border_1()
                                .border_color(c.edge)
                                .text_color(c.fg)
                                .opacity(0.0)
                                .group_hover("card-img", |s| s.opacity(1.0))
                                .hover(move |d| d.bg(c.hover))
                                .tooltip(crate::ui::code_view::tip("Open in the file viewer".to_string()))
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    cx.stop_propagation();
                                    this.send(CardAct::Open(open_target.clone()), cx);
                                }))
                                .child(Icon::new(IconName::PanelRight).size(px(14.0))),
                        )
                    })
                    .into_any_element()
            }
            (None, Some(url)) => {
                let target = url.clone();
                div()
                    .id("card-img")
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .overflow_hidden()
                    .when(round, |d| d.rounded_lg())
                    .when(interactive, |d| {
                        d.cursor_pointer()
                            .tooltip(crate::ui::code_view::tip(shown.alt.clone().unwrap_or_else(|| target.clone())))
                            .on_click(cx.listener(move |this, _, _, cx| this.send(CardAct::Open(target.clone()), cx)))
                    })
                    .child(img(SharedUri::from(url.clone())).size_full().object_fit(ObjectFit::Contain))
                    .into_any_element()
            }
            (None, None) => div()
                .flex()
                .items_center()
                .gap_2()
                .px_3()
                .py_2()
                .rounded_lg()
                .border_1()
                .border_color(c.edge)
                .bg(alpha(c.panel, 0.82))
                .text_size(px(12.0))
                .text_color(c.muted)
                .child(Icon::new(IconName::Image).size(px(14.0)))
                .child(format!("{} isn't available any more", shown.label))
                .into_any_element(),
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap_1p5()
            .child(media)
            .when_some(shown.caption.clone(), |d, caption| {
                d.child(
                    div()
                        .flex_shrink_0()
                        .max_w_full()
                        .px_2()
                        .py_0p5()
                        .rounded_md()
                        .bg(alpha(c.panel, 0.72))
                        .text_size(px(12.0))
                        .line_height(relative(1.4))
                        .text_color(c.fg)
                        .child(caption),
                )
            })
            .into_any_element()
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
            Body::Image(shown) => self.image_view(c, shown, cx),
            Body::Html(_) | Body::Web(_) => div().into_any_element(),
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

    fn draw_overlay(phase: DrawPhase, fullscreen: bool, label: Option<String>, cx: &mut Context<Self>) -> impl IntoElement {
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
            if !fullscreen && phase.brackets > 0.01 {
                let (bw, bh) = (w * (0.45 + 0.55 * phase.brackets), h * (0.45 + 0.55 * phase.brackets));
                let (x, y, arm) = ((w - bw) / 2.0, (h - bh) / 2.0, 14.0);
                let color = Hsla { a: 0.95 * phase.brackets, ..cyan };
                for ps in [[FxPoint { x, y: y + arm }, FxPoint { x, y }, FxPoint { x: x + arm, y }], [FxPoint { x: x + bw, y: y + arm }, FxPoint { x: x + bw, y }, FxPoint { x: x + bw - arm, y }], [FxPoint { x, y: y + bh - arm }, FxPoint { x, y: y + bh }, FxPoint { x: x + arm, y: y + bh }], [FxPoint { x: x + bw, y: y + bh - arm }, FxPoint { x: x + bw, y: y + bh }, FxPoint { x: x + bw - arm, y: y + bh }]] {
                    line(window, &ps, 5.0, Hsla { a: 0.18 * phase.brackets, ..cyan }); line(window, &ps, 1.8, color);
                }
            }
            if !fullscreen && phase.trace > 0.0 && phase.trace_alpha > 0.01 {
                let color = Hsla { a: 0.95 * phase.trace_alpha, ..cyan };
                for (from, to) in [(0.0, 0.5 * phase.trace), (1.0 - 0.5 * phase.trace, 1.0)] {
                    let ps: Vec<_> = (0..=48).map(|n| { let mut p = perimeter_point(w - 2.0, h - 2.0, from + (to - from) * n as f32 / 48.0); p.x += 1.0; p.y += 1.0; p }).collect();
                    line(window, &ps, 5.0, Hsla { a: 0.18 * phase.trace_alpha, ..cyan }); line(window, &ps, 1.7, color);
                }
                if phase.trace < 0.99 { for f in [0.5 * phase.trace, 1.0 - 0.5 * phase.trace] { let mut p = perimeter_point(w - 2.0, h - 2.0, f); p.x += 1.0; p.y += 1.0; window.paint_quad(fill(Bounds::new(point(o.x + px(p.x - 2.0), o.y + px(p.y - 2.0)), size(px(4.0), px(4.0))), Hsla { h: 0.53, s: 1.0, l: 0.95, a: phase.trace_alpha }).corner_radii(Corners::all(px(2.0)))); } }
            }
            if !fullscreen && phase.header > 0.0 { line(window, &[FxPoint { x: 8.0, y: HEADER as f32 }, FxPoint { x: 8.0 + (w - 16.0).max(0.0) * phase.header, y: HEADER as f32 }], 1.0, Hsla { a: 0.7 * phase.header_alpha, ..cyan }) }
            if phase.scan > 0.0 && phase.scan < 0.995 {
                let sy = h * phase.scan;
                let (x0, x1) = if fullscreen { (0.0, w) } else { (2.0, w - 2.0) };
                for n in 0..8 { let y = sy - n as f32 * 3.5; if y >= 0.0 { line(window, &[FxPoint { x: x0, y }, FxPoint { x: x1, y }], 3.5, Hsla { a: 0.025 * (8 - n) as f32, ..cyan }) } }
                line(window, &[FxPoint { x: x0, y: sy }, FxPoint { x: x1, y: sy }], 5.0, Hsla { a: 0.16, ..cyan });
                line(window, &[FxPoint { x: x0, y: sy }, FxPoint { x: x1, y: sy }], 1.5, Hsla { h: 0.53, s: 1.0, l: 0.9, a: 0.95 });
            }
        }).absolute().top_0().left_0().size_full();
        div().absolute().top_0().left_0().size_full().child(ink).when_some(label, |d, label| {
            d.child(
                div().absolute().top(px(4.0)).left(px(18.0)).text_size(px(10.0)).font_family(crate::fonts::mono(cx))
                    .text_color(Hsla { h: 0.53, s: 0.93, l: 0.72, a: 0.7 * label_alpha }).child(label),
            )
        })
    }
}

impl Render for CardView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let c = theme::colors(&self.model.theme);
        let phase = self.draw_started.map(|t| draw_phase(t.elapsed().as_secs_f32() * 1000.0));
        if phase.is_some_and(|p| p.t < 1.0) { window.request_animation_frame() } else { self.draw_started = None }
        let live = match &self.body {
            Body::Html(_) | Body::Web(_) => {
                if self.draw_started.is_none() {
                    self.sync_web(window, cx);
                }
                Some(self.live_page(c, cx))
            }
            _ => None,
        };
        let scroll = body_scrolls(self.model.content.kind);
        let content = match live {
            Some(page) => page,
            None => self.content(c, cx),
        };
        let frameless = self.model.fullscreen || self.model.click_through;
        let card = if frameless {
            div()
                .id("card")
                .size_full()
                .flex()
                .flex_col()
                .overflow_hidden()
                .font_family(crate::fonts::sans(cx))
                .child(div().id("card-body").size_full().when(scroll, |d| d.overflow_y_scroll()).when(!scroll, |d| d.flex().flex_col()).child(content))
        } else {
            let pinned = self.model.pinned;
            let web_url = match &self.body {
                Body::Web(url) => Some(url.clone()),
                _ => None,
            };
            // Reports and pictures say what they are themselves; HTML and web cards show their
            // title/domain in the hover header.
            let title = matches!(self.model.content.kind, Kind::Card | Kind::Text | Kind::Html | Kind::Web).then(|| self.model.content.title());
            let open_ext = web_url.map(|url| {
                self.button(c, "card-open", (IconName::ExternalLink, c.muted), "Open in browser", CardAct::Open(url), cx)
                    .opacity(0.0).group_hover("card", |s| s.opacity(1.0))
            });
            let pin = self.button(c, "card-pin", (IconName::Pin, if pinned { c.accent } else { c.muted }), if pinned { "Unpin" } else { "Pin" }, CardAct::Pin, cx)
                .opacity(0.0).group_hover("card", |s| s.opacity(1.0));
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
                .when(self.model.content.kind == Kind::Web, |d| d.child(div().flex().items_center().text_color(c.muted).opacity(0.0).group_hover("card", |s| s.opacity(1.0)).child(Icon::new(IconName::Globe).size(px(12.0)))))
                .child(div().flex_1().min_w_0().truncate().text_size(px(11.5)).text_color(c.muted).opacity(0.0).group_hover("card", |s| s.opacity(1.0)).children(title))
                .children(open_ext)
                .child(pin)
                .child(close)
                .on_mouse_down(MouseButton::Left, cx.listener(|this, _, _, cx| {
                    this.pressed = true;
                    this.send(CardAct::Press, cx);
                }));
            div()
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
                .child(div().id("card-body").flex_1().min_h_0().when(scroll, |d| d.overflow_y_scroll()).when(!scroll, |d| d.flex().flex_col()).px(px(PADDING as f32)).pb(px(PADDING as f32)).child(content))
        };
        let height = (window.viewport_size().height / px(1.0)).round() as i32;
        let label = (!self.model.fullscreen).then(|| format!("LOCK {}×{height}", self.model.width.round() as i32));
        div().id("card-draw-stage").size_full().relative().child(card.opacity(phase.map_or(1.0, |p| clamp01(p.scan * 1.4))))
            .children(phase.map(|p| Self::draw_overlay(p, self.model.fullscreen, label, cx)))
    }
}

#[cfg(test)]
mod tests {
    use super::{DRAW_IN_MS, FxPoint, Kind, body_scrolls, desktop_html_page, draw_phase, perimeter_point};
    use crate::theme;

    #[test]
    fn image_html_and_web_cards_fill_body_without_scroll_container() {
        assert!(!body_scrolls(Kind::Image));
        assert!(!body_scrolls(Kind::Html));
        assert!(!body_scrolls(Kind::Web));
        assert!(body_scrolls(Kind::Chart));
        assert!(body_scrolls(Kind::Card));
        assert!(body_scrolls(Kind::Text));
    }

    #[test]
    fn desktop_html_page_defaults_to_transparent_background() {
        let c = theme::colors("dark");
        let html = desktop_html_page("<style>#x{color:var(--fg)}</style><canvas id='g'></canvas>", &c, "Inter", "JetBrains Mono");
        assert!(html.contains("html,body{margin:0;padding:0;background:transparent;"), "{html}");
        assert!(!html.contains("background:var(--bg)"), "must not force opaque var(--bg) on body: {html}");
        for var in ["--bg:", "--fg:", "--muted:", "--accent:", "--border:", "--card:"] {
            assert!(html.contains(var), "missing theme variable {var}: {html}");
        }
        // Injected transparent style comes before the page's own styles so the page can opt into a background if desired.
        let injected = html.find("background:transparent").unwrap();
        let user_style = html.find("#x{color:var(--fg)}").unwrap();
        assert!(injected < user_style, "{html}");
    }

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
