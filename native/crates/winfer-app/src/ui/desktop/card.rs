//! A desktop card's window: borderless floating content (report, picture, live HTML, live web
//! page, or text) draggable by holding right-click, with minimal top-right corner controls on hover.

use crate::theme::{T_LG, T_MD, T_SM};
use super::{Act, Link};
use crate::code::media::Shown;
use crate::desktop::cards::{CardBriefing, Content, Kind, PADDING, card_briefing};
use crate::theme::{self, Colors};
use gpui_kit::assets::IconName;
use gpui_kit::component::Icon;
use gpui_kit::component::text::{TextView, TextViewStyle};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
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
    winfer_backend::media::page(html, &css, dark, winfer_backend::media::Fit::Whole)
}

/// The content, read once.
enum Body {
    Chart(Report),
    Card(CardBriefing),
    Image(Shown),
    Html(HtmlSpec),
    Web(String),
    Text(SharedString),
    Broken(String),
}

// Translucent dark-navy HUD glass palette matching Jarvis's cyan orb and projection rays.
const HUD_SCRIM: Hsla = Hsla { h: 0.59, s: 0.48, l: 0.07, a: 0.80 };
const HUD_CHIP_BG: Hsla = Hsla { h: 0.57, s: 0.52, l: 0.14, a: 0.62 };
const HUD_TITLE: Hsla = Hsla { h: 0.55, s: 0.28, l: 0.95, a: 0.98 };
const HUD_BODY: Hsla = Hsla { h: 0.56, s: 0.18, l: 0.89, a: 0.96 };
const HUD_LABEL: Hsla = Hsla { h: 0.55, s: 0.30, l: 0.68, a: 0.88 };
fn hud_cyan(a: f32) -> Hsla { Hsla { h: 0.53, s: 0.96, l: 0.72, a: a.clamp(0.0, 1.0) } }

/// Markdown table styling tuned for the translucent dark-navy HUD briefing surface.
fn hud_md_style() -> TextViewStyle {
    let mut table = StyleRefinement::default().bg(gpui::transparent_black());
    table.border_color = Some(hud_cyan(0.24));
    let mut head = StyleRefinement::default().bg(HUD_CHIP_BG).text_color(hud_cyan(0.88));
    head.text.font_weight = Some(FontWeight::MEDIUM);
    TextViewStyle::default().table(table).table_head(head)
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
struct DrawPhase { t: f32, brackets: f32, trace: f32, trace_alpha: f32, scan: f32 }
fn draw_phase(ms: f32) -> DrawPhase {
    let t = clamp01(ms / DRAW_IN_MS);
    DrawPhase { t, brackets: ease_quart(t / 0.26) * fade(t, 0.72, 1.0), trace: ease_both((t - 0.12) / 0.44), trace_alpha: fade(t, 0.68, 1.0), scan: ease_out((t - 0.42) / 0.52) }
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
        Kind::Html => HtmlSpec::kept(&content.spec).map_or_else(Body::Broken, Body::Html),
        Kind::Web => text("url").map_or_else(|| Body::Broken("missing URL".into()), |u| crate::desktop::cards::validate_web_url(&u).map_or_else(Body::Broken, Body::Web)),
        Kind::Image => {
            let file = text("file").map(PathBuf::from);
            let label = file.as_ref().and_then(|f| f.file_name()).map_or_else(|| "The image".into(), |n| n.to_string_lossy().into_owned());
            Body::Image(Shown { file: file.filter(|f| f.is_file()), url: None, caption: text("caption"), alt: text("alt"), label })
        }
        Kind::Card => Body::Card(card_briefing(&content.spec)),
        Kind::Text => Body::Text(text("text").unwrap_or_default().into()),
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
struct LiveWeb {
    webview: Option<wry::WebView>,
    starting: bool,
    failed: Option<String>,
    /// The page (with the theme) it shows.
    loaded: Option<String>,
    /// Permits one sandboxed `load_html` navigation when initially loading or reloading an HTML
    /// card in place, while keeping all page-initiated navigations blocked.
    allow_reload: Arc<AtomicBool>,
    bounds: Bounds<Pixels>,
    scale_factor: f32,
    placed: Option<(Bounds<Pixels>, u32)>,
}

impl Default for LiveWeb {
    fn default() -> Self {
        Self {
            webview: None,
            starting: false,
            failed: None,
            loaded: None,
            allow_reload: Arc::new(AtomicBool::new(true)),
            bounds: Bounds::default(),
            scale_factor: 1.0,
            placed: None,
        }
    }
}

/// Consumes one permitted HTML load/reload in the sandboxed webview navigation handler.
fn permit_html_navigation(gate: &AtomicBool) -> bool {
    gate.swap(false, Ordering::SeqCst)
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
                    let bounds = self.web.bounds;
                    self.web = LiveWeb { bounds, ..LiveWeb::default() };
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
                    self.web.allow_reload.store(true, Ordering::SeqCst);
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
        let allow_reload = Arc::new(AtomicBool::new(true));
        let nav_allow = allow_reload.clone();
        cx.spawn_in(window, async move |this, cx| {
            let Ok((parent, native)) = cx.update(|window, _| {
                (
                    wry::raw_window_handle::HasWindowHandle::window_handle(window).map(|h| ParentWindow(h.as_raw())),
                    crate::desktop::NativeWindow::of(window),
                )
            }) else {
                return;
            };
            let built = parent.map_err(|e| e.to_string()).and_then(|parent| {
                let bounds = wry::Rect { position: wry::dpi::LogicalPosition::new(0.0, 0.0).into(), size: wry::dpi::LogicalSize::new(1.0, 1.0).into() };
                let builder = if let Some(page) = html_page {
                    // Sandboxed as in the chat (the page's own CSP): never navigates away or opens
                    // windows, while permitting explicit in-place `load_html` reloads via `nav_allow`.
                    wry::WebViewBuilder::new()
                        .with_html(page)
                        .with_navigation_handler(move |_| permit_html_navigation(&nav_allow))
                        .with_new_window_req_handler(|_, _| wry::NewWindowResponse::Deny)
                        .with_transparent(true)
                        .with_background_color((0, 0, 0, 0))
                } else {
                    // Live website: allow normal http(s) navigation inside the card while respecting "Local only".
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
                        this.web.allow_reload = allow_reload;
                        this.web.loaded = Some(target_key);
                        if let Some(native) = native {
                            let show_controls = !(this.model.fullscreen || this.model.click_through);
                            let has_open = matches!(this.body, Body::Web(_));
                            crate::desktop::platform().set_card_controls(native, this.id, show_controls, this.model.pinned, has_open);
                        }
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

    /// Lays the webview over the card's body (only when that moved, resized, or changed DPI).
    fn place_web(&mut self) {
        let Some(webview) = &self.web.webview else { return };
        let b = self.web.bounds;
        let scale = self.web.scale_factor;
        if b.size.width <= px(1.0) || b.size.height <= px(1.0) || !crate::ui::live_html::wry_placement_changed(self.web.placed, b, scale) {
            return;
        }
        self.web.placed = Some((b, scale.to_bits()));
        crate::ui::web_views::place(webview, crate::ui::live_html::wry_rect(b));
    }

    /// An HTML or live web card's body: transparent with zero chrome for `Html`, framed opaque surface for `Web`.
    fn live_page(&self, c: Colors, cx: &mut Context<Self>) -> AnyElement {
        let measure = cx.entity();
        let is_web = matches!(self.body, Body::Web(_));
        div().relative().size_full().min_h_0().overflow_hidden()
            .when(is_web, |d| d.bg(c.panel).when(!self.model.fullscreen, |d| d.rounded_lg().border_1().border_color(c.edge)))
            .child(
                canvas(
                    move |bounds, window, cx| {
                        let scale = window.scale_factor();
                        measure.update(cx, |this, _| {
                            if this.web.bounds != bounds || this.web.scale_factor.to_bits() != scale.to_bits() {
                                this.web.bounds = bounds;
                                this.web.scale_factor = scale;
                                this.place_web();
                            }
                        })
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .size_full(),
            )
            .when_some(self.web.failed.clone(), |d, e| d.p_3().text_size(T_SM).text_color(c.danger).child(e))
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
                            .when_some(shown.alt.clone(), |d, alt| d.tooltip(crate::ui::code_view::tip(alt)))
                            .on_click(cx.listener(move |this, _, _, cx| this.send(CardAct::Open(target.clone()), cx)))
                    })
                    .child(img(file.clone()).size_full().object_fit(ObjectFit::Contain))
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
                .text_size(T_SM)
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
                        .text_size(T_SM)
                        .line_height(relative(1.4))
                        .text_color(c.fg)
                        .child(caption),
                )
            })
            .into_any_element()
    }

    /// A J.A.R.V.I.S. HUD technical/scientific briefing card: translucent dark-navy glass scrim,
    /// subtle cyan top/left accent hairlines, optional monospace category `tag` and `metrics` row,
    /// and crisp readable markdown prose.
    fn hud_card_view(&self, key: String, briefing: &CardBriefing, cx: &mut Context<Self>) -> AnyElement {
        let mono = crate::fonts::mono(cx);
        let has_header = briefing.tag.is_some() || briefing.title.is_some() || !briefing.metrics.is_empty();
        let has_body = !briefing.text.is_empty();
        let tag_row = briefing.tag.as_ref().map(|tag| {
            div()
                .flex()
                .items_center()
                .gap_1p5()
                .font_family(mono.clone())
                .text_size(px(10.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(hud_cyan(0.92))
                .child(div().w(px(5.0)).h(px(5.0)).rounded_full().flex_shrink_0().bg(hud_cyan(0.95)))
                .child(tag.to_uppercase())
        });
        let title_row = briefing.title.as_ref().map(|title| {
            div()
                .text_size(T_LG)
                .line_height(relative(1.25))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(HUD_TITLE)
                .child(title.clone())
        });
        let metrics_row = (!briefing.metrics.is_empty()).then(|| {
            div()
                .flex()
                .flex_wrap()
                .gap_1p5()
                .pt_0p5()
                .children(briefing.metrics.iter().map(|m| {
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(1.0))
                        .px_2()
                        .py_1()
                        .rounded_md()
                        .bg(HUD_CHIP_BG)
                        .border_1()
                        .border_color(hud_cyan(0.24))
                        .child(
                            div()
                                .font_family(mono.clone())
                                .text_size(px(9.5))
                                .line_height(relative(1.2))
                                .text_color(HUD_LABEL)
                                .child(m.label.to_uppercase()),
                        )
                        .child(
                            div()
                                .font_family(mono.clone())
                                .text_size(T_SM)
                                .line_height(relative(1.25))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(hud_cyan(0.98))
                                .child(m.value.clone()),
                        )
                }))
        });
        let divider = (has_header && has_body).then(|| div().w_full().h(px(1.0)).bg(hud_cyan(0.18)));
        let body = has_body.then(|| {
            div()
                .w_full()
                .text_size(T_MD)
                .line_height(relative(1.48))
                .text_color(HUD_BODY)
                .child(TextView::markdown(SharedString::from(key), SharedString::from(briefing.text.clone())).style(hud_md_style()).selectable(true))
        });
        div()
            .relative()
            .w_full()
            .overflow_hidden()
            .rounded_lg()
            .bg(HUD_SCRIM)
            .border_1()
            .border_color(hud_cyan(0.28))
            // Subtle cyan top and left HUD projection accent hairlines.
            .child(div().absolute().top_0().left_0().right_0().h(px(1.5)).bg(hud_cyan(0.62)))
            .child(div().absolute().top_0().bottom_0().left_0().w(px(2.0)).bg(hud_cyan(0.55)))
            .child(
                div()
                    .w_full()
                    .pl_3p5()
                    .pr_3()
                    .py_2p5()
                    .flex()
                    .flex_col()
                    .gap_1p5()
                    .children(tag_row)
                    .children(title_row)
                    .children(metrics_row)
                    .children(divider)
                    .children(body),
            )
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
            Body::Card(briefing) => self.hud_card_view(key, briefing, cx),
            Body::Image(shown) => self.image_view(c, shown, cx),
            Body::Html(_) | Body::Web(_) => div().into_any_element(),
            Body::Text(markdown) => {
                let heading = self.model.content.spec["title"].as_str().map(str::trim).filter(|s| !s.is_empty()).map(str::to_string);
                div().w_full().rounded_lg().px_2p5().py_2().bg(alpha(c.panel, 0.72)).text_size(T_MD).text_color(c.fg)
                    .when_some(heading, |d, t| d.child(div().pb_1().font_weight(FontWeight::SEMIBOLD).child(t)))
                    .child(TextView::markdown(SharedString::from(key), markdown.clone()).style(crate::ui::code_view::md_style(c)).selectable(true))
                    .into_any_element()
            }
            Body::Broken(why) => div().rounded_lg().px_2p5().py_2().bg(alpha(c.panel, 0.72)).text_size(T_SM).text_color(c.muted).child(why.clone()).into_any_element(),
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
        let is_live_web = live.is_some();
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
            // Minimal floating top-right hover buttons (no top title bar). Live webviews (`Html` /
            // `Web`) show the same corner pill natively above `WKWebView` via `companion.swift`.
            let corner_controls = (!is_live_web).then(|| {
                let open_file = match &self.body {
                    Body::Image(shown) => shown.file.as_ref().map(|f| f.display().to_string()).or_else(|| shown.url.clone()),
                    _ => None,
                };
                let open_btn = open_file.map(|target| self.button(c, "card-open", (IconName::PanelRight, c.muted), "Open in the file viewer", CardAct::Open(target), cx));
                let pin = self.button(c, "card-pin", (IconName::Pin, if pinned { c.accent } else { c.muted }), if pinned { "Unpin" } else { "Pin" }, CardAct::Pin, cx);
                let close = self.button(c, "card-close", (IconName::X, c.muted), "Close", CardAct::Close, cx);
                div()
                    .id("card-controls")
                    .absolute()
                    .top(px(8.0))
                    .right(px(8.0))
                    .flex()
                    .items_center()
                    .gap_0p5()
                    .p_0p5()
                    .rounded_lg()
                    .bg(alpha(c.panel, 0.84))
                    .border_1()
                    .border_color(c.edge)
                    .opacity(0.0)
                    .group_hover("card", |s| s.opacity(1.0))
                    .children(open_btn)
                    .child(pin)
                    .child(close)
            });
            div()
                .id("card")
                .group("card")
                .relative()
                .size_full()
                .flex()
                .flex_col()
                .overflow_hidden()
                .rounded_xl()
                .font_family(crate::fonts::sans(cx))
                .on_mouse_down(MouseButton::Right, cx.listener(|this, _, _, cx| {
                    this.pressed = true;
                    this.send(CardAct::Press, cx);
                }))
                .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _, cx| {
                    if event.pressed_button != Some(MouseButton::Right) {
                        this.release(cx);
                    } else if this.pressed {
                        this.send(CardAct::Drag, cx);
                    }
                }))
                .on_mouse_up(MouseButton::Right, cx.listener(|this, _, _, cx| this.release(cx)))
                .on_mouse_up_out(MouseButton::Right, cx.listener(|this, _, _, cx| this.release(cx)))
                .child(
                    div()
                        .id("card-body")
                        .size_full()
                        .when(scroll, |d| d.overflow_y_scroll().p(px(PADDING as f32)))
                        .when(!scroll, |d| d.flex().flex_col())
                        .child(content),
                )
                .children(corner_controls)
        };
        let height = (window.viewport_size().height / px(1.0)).round() as i32;
        let label = (!self.model.fullscreen).then(|| format!("LOCK {}×{height}", self.model.width.round() as i32));
        div().id("card-draw-stage").size_full().relative().child(card.opacity(phase.map_or(1.0, |p| clamp01(p.scan * 1.4))))
            .children(phase.map(|p| Self::draw_overlay(p, self.model.fullscreen, label, cx)))
    }
}

#[cfg(test)]
mod tests {
    use super::{Body, DRAW_IN_MS, FxPoint, HUD_SCRIM, Kind, body_of, body_scrolls, desktop_html_page, draw_phase, perimeter_point, permit_html_navigation};
    use crate::desktop::cards::{CardMetric, Content};
    use crate::theme;
    use serde_json::json;
    use std::sync::atomic::{AtomicBool, Ordering};

    #[test]
    fn html_webview_reload_gate_allows_in_place_reloads_while_blocking_external_nav() {
        let gate = AtomicBool::new(true);
        // Initial load is permitted, then immediately locked against page-initiated navigation.
        assert!(permit_html_navigation(&gate));
        assert!(!permit_html_navigation(&gate));
        // Re-arming for an in-place revision allows exactly one reload, then re-locks.
        gate.store(true, Ordering::SeqCst);
        assert!(permit_html_navigation(&gate));
        assert!(!permit_html_navigation(&gate));
    }

    #[test]
    fn card_body_extracts_hud_briefing_and_preserves_legacy_text() {
        let rich = Content::new(
            Kind::Card,
            &json!({
                "title": "TLS 1.3 Handshake",
                "tag": "NETWORKING · TLS 1.3",
                "metrics": [{ "label": "RTT", "value": "1-RTT" }],
                "text": "Ephemeral Diffie-Hellman key exchange establishes forward secrecy on the first flight."
            }),
        )
        .unwrap();
        match body_of(&rich) {
            Body::Card(b) => {
                assert_eq!(b.title.as_deref(), Some("TLS 1.3 Handshake"));
                assert_eq!(b.tag.as_deref(), Some("NETWORKING · TLS 1.3"));
                assert_eq!(b.metrics, vec![CardMetric { label: "RTT".into(), value: "1-RTT".into() }]);
                assert!(b.text.contains("forward secrecy"));
            }
            _ => panic!("expected Body::Card"),
        }

        let legacy = Content::new(Kind::Card, &json!({ "title": "Reminder", "text": "Standup at 10:00" })).unwrap();
        match body_of(&legacy) {
            Body::Card(b) => {
                assert_eq!(b.title.as_deref(), Some("Reminder"));
                assert!(b.tag.is_none() && b.metrics.is_empty());
                assert_eq!(b.text, "Standup at 10:00");
            }
            _ => panic!("expected Body::Card for legacy Kind::Card"),
        }

        let note = Content::new(Kind::Text, &json!("Quick note")).unwrap();
        assert!(matches!(body_of(&note), Body::Text(t) if t.as_ref() == "Quick note"));
        const { assert!(HUD_SCRIM.a > 0.5 && HUD_SCRIM.a < 1.0) };
    }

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
        assert!(mid.trace > 0.98 && mid.scan > 0.0);
        assert_eq!((done.brackets, done.trace_alpha, done.scan), (0.0, 0.0, 1.0));
    }
    #[test]
    fn perimeter_sampling_is_clockwise_and_wraps() {
        let p = |t| perimeter_point(100.0, 50.0, t);
        assert_eq!(p(0.0), FxPoint { x: 0.0, y: 0.0 }); assert_eq!(p(0.5), FxPoint { x: 100.0, y: 50.0 }); assert_eq!(p(0.75), FxPoint { x: 25.0, y: 50.0 }); assert_eq!(p(-0.25), p(0.75));
    }
}
