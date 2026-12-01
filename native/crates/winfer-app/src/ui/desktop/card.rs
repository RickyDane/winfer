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
}

impl CardView {
    pub fn new(link: Link, id: u32, model: CardModel) -> Self {
        let body = body_of(&model.content);
        Self { link, id, model, body, pressed: false }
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
        let content = self.content(c, window_h, cx);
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
            .child(div().id("card-body").flex_1().min_h_0().overflow_y_scroll().px(px(PADDING as f32)).pb(px(PADDING as f32)).child(content))
    }
}
