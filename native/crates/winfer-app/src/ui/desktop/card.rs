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
    /// A page's live webview (it runs, animates and fills the card; the chat shows a snapshot).
    web: LiveWeb,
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
        Self { link, id, model, body, pressed: false, web: LiveWeb::default() }
    }

    pub fn set(&mut self, model: CardModel, cx: &mut Context<Self>) {
        if self.model != model {
            if self.model.content != model.content {
                self.body = body_of(&model.content);
                if !matches!(self.body, Body::Html(_)) {
                    self.web = LiveWeb::default();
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

    /// Starts the page's webview, or loads a changed page into it.
    fn sync_web(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Body::Html(spec) = &self.body else { return };
        let c = theme::colors(&self.model.theme);
        let (css, dark) = crate::ui::media::page_theme(&c, &crate::fonts::sans(cx), &crate::fonts::mono(cx));
        let page = winfer_backend::media::page(&spec.html, &css, dark);
        if let Some(webview) = &self.web.webview {
            if self.web.loaded.as_ref() != Some(&page) {
                let _ = webview.load_html(&page);
                self.web.loaded = Some(page);
            }
            return;
        }
        if self.web.starting || self.web.failed.is_some() {
            return;
        }
        self.web.starting = true;
        cx.spawn_in(window, async move |this, cx| {
            let Ok(parent) = cx.update(|window, _| wry::raw_window_handle::HasWindowHandle::window_handle(window).map(|h| ParentWindow(h.as_raw()))) else {
                return;
            };
            // Sandboxed as in the chat (the page's own CSP): it never navigates away or opens windows.
            let first = std::sync::atomic::AtomicBool::new(true);
            let built = parent.map_err(|e| e.to_string()).and_then(|parent| {
                wry::WebViewBuilder::new()
                    .with_html(page.clone())
                    .with_navigation_handler(move |_| first.swap(false, std::sync::atomic::Ordering::SeqCst))
                    .with_new_window_req_handler(|_, _| wry::NewWindowResponse::Deny)
                    .with_transparent(true)
                    .with_focused(false)
                    .with_devtools(cfg!(debug_assertions))
                    .with_bounds(wry::Rect { position: wry::dpi::LogicalPosition::new(0.0, 0.0).into(), size: wry::dpi::LogicalSize::new(1.0, 1.0).into() })
                    .build_as_child(&parent)
                    .map_err(|e| e.to_string())
            });
            let _ = this.update(cx, |this, cx| {
                this.web.starting = false;
                match built {
                    Ok(webview) => {
                        this.web.webview = Some(webview);
                        this.web.loaded = Some(page);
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

    /// An HTML card's body: the title, then the room the live page fills.
    fn live_page(&self, c: Colors, spec: &HtmlSpec, cx: &mut Context<Self>) -> AnyElement {
        let measure = cx.entity();
        let title = spec.title.clone().unwrap_or_else(|| "HTML".into());
        let head = div().flex().items_center().gap_1p5().pb_1p5().text_size(px(12.5)).text_color(c.muted).child(Icon::new(IconName::Code).size(px(13.0))).child(div().text_color(c.fg).truncate().child(title));
        let room = div().relative().flex_1().min_h_0().w_full().rounded_lg().overflow_hidden().border_1().border_color(c.edge)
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
            .when_some(self.web.failed.clone(), |d, e| d.p_3().text_size(px(12.0)).text_color(c.danger).child(e));
        div().size_full().flex().flex_col().child(head).child(room).into_any_element()
    }

    /// What the chat's picture and page rows need, outside a chat.
    /// `height`: the room the card's body has (pictures and pages fill the card, not a chat column).
    fn env(&self, c: Colors, width: f32, height: f32, cx: &mut Context<Self>) -> Env {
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
            height,
            refs: None,
            open: Some(open),
        }
    }

    fn content(&self, c: Colors, window_h: f32, cx: &mut Context<Self>) -> AnyElement {
        let width = (self.model.width - 2.0 * PADDING as f32 - 2.0).max(120.0);
        let height = (window_h - HEADER as f32 - PADDING as f32 - 2.0).max(80.0);
        let key = format!("desktop-card-{}", self.id);
        match &self.body {
            Body::Chart(report) => {
                let style = crate::ui::viz::Style { c, mono: crate::fonts::mono(cx), scale: 1.0, width, on_export: None, on_copy: None };
                crate::ui::viz::report(&style, &key, std::slice::from_ref(report)).into_any_element()
            }
            Body::Image(shown) => crate::ui::media::image_row(&self.env(c, width, height, cx), &key, shown),
            Body::Html(page) => {
                let theme = crate::ui::media::page_theme(&c, &crate::fonts::sans(cx), &crate::fonts::mono(cx));
                crate::ui::media::request_snapshot(&key, page, width, theme, cx);
                crate::ui::media::html_row(&self.env(c, width, height, cx), &key, page, true)
            }
            Body::Text(markdown) => div().w_full().py_1().text_size(px(13.0)).text_color(c.fg)
                .child(TextView::markdown(SharedString::from(key), markdown.clone()).style(crate::ui::code_view::md_style(c)).selectable(true))
                .into_any_element(),
            Body::Broken(why) => div().text_size(px(12.0)).text_color(c.muted).child(why.clone()).into_any_element(),
        }
    }
}

impl Render for CardView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let c = theme::colors(&self.model.theme);
        let window_h = f32::from(window.viewport_size().height);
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
            .cursor(CursorStyle::OpenHand)
            .child(div().flex_1().min_w_0().truncate().text_size(px(11.5)).text_color(c.muted).children(title))
            .child(pin)
            .child(close)
            .on_mouse_down(MouseButton::Left, cx.listener(|this, _, _, cx| {
                this.pressed = true;
                this.send(CardAct::Press, cx);
            }));
        let live = match &self.body {
            Body::Html(spec) => {
                let spec = spec.clone();
                self.sync_web(window, cx);
                Some(self.live_page(c, &spec, cx))
            }
            _ => None,
        };
        let scroll = live.is_none();
        let content = match live {
            Some(page) => page,
            None => self.content(c, window_h, cx),
        };
        div()
            .id("card")
            .group("card")
            .size_full()
            .flex()
            .flex_col()
            .overflow_hidden()
            .rounded_xl()
            .border_1()
            .border_color(c.edge)
            .bg(c.panel)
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
    }
}
