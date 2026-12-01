//! The bubble: a round button in a window of its own. A click talks (push-to-talk), a drag moves
//! it, a right click opens its menu, and the small button on it mutes the microphone. A ring
//! around it shows while the microphone is open.

use super::model::{Look, Pick, Watching, shortcut};
use super::{Act, Link};
use crate::theme;
use gpui_kit::assets::IconName;
use gpui_kit::component::Icon;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;

#[derive(Clone, Default, PartialEq)]
pub(super) struct BubbleModel {
    /// "Alles lokal" is on.
    pub local: bool,
    pub look: Look,
    pub mic_open: bool,
    pub muted: bool,
    /// Jarvis took up something he overheard: the ✕ takes it back.
    pub correctable: bool,
    pub theme: String,
    /// A proactive message just came in.
    pub pulse: bool,
    /// An overlay takes the mouse: the badge says so and ends it.
    pub drawing: bool,
    /// Jarvis controls the computer: the badge says so and stops it.
    pub controlling: bool,
    /// Observing outside winfer (or paused): the eye says so and shows what was seen.
    pub eye: Option<Watching>,
}

pub(super) struct BubbleView {
    link: Link,
    model: BubbleModel,
    pressed: bool,
}

impl BubbleView {
    pub fn new(link: Link, model: BubbleModel) -> Self {
        Self { link, model, pressed: false }
    }

    pub fn set(&mut self, model: BubbleModel, cx: &mut Context<Self>) {
        if self.model != model {
            self.model = model;
            cx.notify();
        }
    }

    fn release(&mut self, cx: &mut Context<Self>) {
        if std::mem::take(&mut self.pressed) {
            self.link.send(Act::Release, cx);
        }
    }
}

/// The bubble's diameter and the mic ring's width around it, in points.
const ROUND: f32 = 72.0;
const RING: f32 = 3.0;

impl Render for BubbleView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let c = theme::colors(&self.model.theme);
        let look = self.model.look;
        let (icon, color) = match look {
            Look::Ready => (IconName::AudioLines, c.fg),
            Look::Listening => (IconName::Mic, c.success),
            Look::Thinking => (IconName::AudioLines, c.accent),
            Look::Speaking => (IconName::Volume2, c.accent),
            Look::NeedsYou => (IconName::MessageCircleQuestionMark, c.warning),
            Look::Muted => (IconName::MicOff, c.subtle),
        };
        let center = if look == Look::Thinking {
            crate::ui::code_view::spinner(color, 28.0, "bubble-thinking").into_any_element()
        } else {
            Icon::new(icon).size(px(28.0)).text_color(color).into_any_element()
        };
        let muted = self.model.muted;
        let pulse = self.model.pulse.then(|| {
            div().absolute().top(px(RING)).left(px(RING)).size(px(ROUND)).rounded_full().border_3().border_color(c.accent)
                .with_animation("bubble-pulse", Animation::new(std::time::Duration::from_millis(1200)).repeat(), |d, t| d.opacity(1.0 - t))
        });
        let round = div()
            .id("bubble")
            .size(px(ROUND))
            .rounded_full()
            .flex()
            .items_center()
            .justify_center()
            .bg(c.raised)
            .border_1()
            .border_color(if matches!(look, Look::Ready | Look::Muted) { c.border_strong } else { color })
            .cursor_pointer()
            .hover(move |d| d.bg(c.panel))
            .tooltip(crate::ui::code_view::tip(look.label().to_string()))
            .child(center)
            .on_mouse_down(MouseButton::Left, cx.listener(|this, _, _, cx| {
                this.pressed = true;
                this.link.send(Act::Press, cx);
            }))
            .on_mouse_down(MouseButton::Right, cx.listener(|this, _, _, cx| this.link.send(Act::Menu, cx)));
        let mute = div()
            .id("bubble-mute")
            .absolute()
            .left(px(2.0))
            .bottom(px(2.0))
            .size(px(24.0))
            .rounded_full()
            .flex()
            .items_center()
            .justify_center()
            .bg(if muted { c.danger } else { c.panel })
            .border_1()
            .border_color(c.border_strong)
            .cursor_pointer()
            .occlude()
            .tooltip(crate::ui::code_view::tip(format!("{} ({})", if muted { "Unmute" } else { "Mute" }, shortcut(Pick::ToggleMute))))
            .child(Icon::new(if muted { IconName::MicOff } else { IconName::Mic }).size(px(13.0)).text_color(if muted { c.on_accent } else { c.muted }))
            .on_mouse_down(MouseButton::Left, cx.listener(|this, _, _, cx| {
                cx.stop_propagation();
                this.link.send(Act::Pick(Pick::ToggleMute), cx);
            }));
        let not_you = self.model.correctable.then(|| {
            div()
                .id("bubble-not-you")
                .absolute()
                .right(px(2.0))
                .top(px(2.0))
                .size(px(24.0))
                .rounded_full()
                .flex()
                .items_center()
                .justify_center()
                .bg(c.panel)
                .border_1()
                .border_color(c.border_strong)
                .cursor_pointer()
                .occlude()
                .tooltip(crate::ui::code_view::tip("Not you: stop and forget that".to_string()))
                .child(Icon::new(IconName::X).size(px(13.0)).text_color(c.muted))
                .on_mouse_down(MouseButton::Left, cx.listener(|this, _, _, cx| {
                    cx.stop_propagation();
                    this.link.send(Act::Pick(Pick::NotYou), cx);
                }))
        });
        let local = self.model.local.then(|| {
            div()
                .absolute()
                .bottom(px(0.0))
                .right(px(0.0))
                .px(px(5.0))
                .rounded_full()
                .bg(c.success)
                .text_size(px(9.5))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(c.on_accent)
                .child("lokal")
        });
        let drawing = self.model.drawing.then(|| {
            div()
                .id("bubble-drawing")
                .absolute()
                .left(px(2.0))
                .top(px(2.0))
                .size(px(24.0))
                .rounded_full()
                .flex()
                .items_center()
                .justify_center()
                .bg(c.warning)
                .cursor_pointer()
                .occlude()
                .tooltip(crate::ui::code_view::tip("Drawing on the screen: stop (Esc)".to_string()))
                .child(Icon::new(IconName::Pencil).size(px(13.0)).text_color(c.on_accent))
                .on_mouse_down(MouseButton::Left, cx.listener(|this, _, _, cx| {
                    cx.stop_propagation();
                    this.link.send(Act::Pick(Pick::StopDrawing), cx);
                }))
        });
        let controlling = self.model.controlling.then(|| {
            div()
                .id("bubble-controlling")
                .absolute()
                .right(px(2.0))
                .top(px(2.0))
                .size(px(24.0))
                .rounded_full()
                .flex()
                .items_center()
                .justify_center()
                .bg(c.danger)
                .cursor_pointer()
                .occlude()
                .tooltip(crate::ui::code_view::tip("Jarvis steuert: stop (Esc)".to_string()))
                .child(Icon::new(IconName::Square).size(px(11.0)).text_color(c.on_accent))
                .on_mouse_down(MouseButton::Left, cx.listener(|this, _, _, cx| {
                    cx.stop_propagation();
                    this.link.send(Act::Pick(Pick::StopControl), cx);
                }))
        });
        let eye = self.model.eye.map(|w| {
            let tip = if w.paused { format!("Watching paused ({} resumes)", shortcut(Pick::Privacy)) } else { format!("Watching: level {} ({}). {} pauses", w.level.number(), w.level.name(), shortcut(Pick::Privacy)) };
            div()
                .id("bubble-eye")
                .absolute()
                .left(px(24.0))
                .top(px(0.0))
                .h(px(20.0))
                .px(px(5.0))
                .gap(px(2.0))
                .rounded_full()
                .flex()
                .items_center()
                .justify_center()
                .bg(c.panel)
                .border_1()
                .border_color(if w.paused { c.border_strong } else { c.accent })
                .cursor_pointer()
                .occlude()
                .tooltip(crate::ui::code_view::tip(tip))
                .child(Icon::new(if w.paused { IconName::EyeOff } else { IconName::Eye }).size(px(12.0)).text_color(if w.paused { c.subtle } else { c.accent }))
                .child(div().text_size(px(10.0)).text_color(c.muted).child(w.level.number().to_string()))
                .on_mouse_down(MouseButton::Left, cx.listener(|this, _, _, cx| {
                    cx.stop_propagation();
                    this.link.send(Act::Pick(Pick::ShowWatching), cx);
                }))
        });
        div()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .font_family(crate::fonts::sans(cx))
            .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _, cx| {
                if event.pressed_button != Some(MouseButton::Left) {
                    this.release(cx);
                } else if this.pressed {
                    this.link.send(Act::Drag, cx);
                }
            }))
            .on_mouse_up(MouseButton::Left, cx.listener(|this, _, _, cx| this.release(cx)))
            .on_mouse_up_out(MouseButton::Left, cx.listener(|this, _, _, cx| this.release(cx)))
            .child(
                // The bubble, the mic ring tight around it, then the badges on top of both (a
                // border is painted over its own children, so the ring is a layer of its own).
                div()
                    .relative()
                    .size(px(ROUND + 2.0 * RING))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(round)
                    .when(self.model.mic_open, |d| d.child(div().absolute().top_0().left_0().size_full().rounded_full().border_3().border_color(c.success)))
                    .children(pulse)
                    .child(mute)
                    .children(not_you)
                    .children(drawing)
                    .children(controlling)
                    .children(eye)
                    .children(local),
            )
    }
}
