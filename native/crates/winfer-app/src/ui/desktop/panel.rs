//! The panel next to the bubble, a window of its own that is only there while it has something to
//! show: what was said and answered, expanding to Home's recent turns; who waits for the user;
//! and the text field (the one time the companion takes the keyboard). Its window is as tall as
//! its content.

use super::model::{Pick, Speech, Turn};
use super::{Act, Link};
use crate::theme::{self, Colors};
use gpui_kit::assets::IconName;
use gpui_kit::component::Icon;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;

#[derive(Clone, PartialEq)]
pub(super) struct PanelModel {
    pub speech: Speech,
    pub turns: Vec<Turn>,
    pub expanded: bool,
    pub typing: bool,
    /// A voice conversation is going on (it can be stopped).
    pub talking: bool,
    pub theme: String,
    /// Jarvis's open questions, each with Allow and Don't.
    pub confirms: Vec<Confirm>,
    /// "Jarvis steuert …" while Jarvis controls the computer.
    pub control: Option<String>,
    /// A permission the desktop helper lacks (its label), with a button to System Settings.
    pub permission: Option<String>,
    /// "Should I remember …?": the suggestion's id and text.
    pub remember: Option<(String, String)>,
    /// What is observed: the status, the latest observations, paused.
    pub watching: Option<(String, Vec<String>, bool)>,
}

/// A confirmation card: the exact action, where, why, and how it may be answered.
#[derive(Clone, PartialEq)]
pub(super) struct Confirm {
    pub id: winfer_core::jarvis_policy::RequestId,
    pub what: String,
    pub detail: String,
    pub click_only: bool,
}

pub(super) struct PanelView {
    link: Link,
    model: PanelModel,
    input: Option<Entity<InputState>>,
    /// The window had the keyboard since the field opened: losing it closes the field.
    had_keyboard: bool,
    height: f32,
}

impl PanelView {
    pub fn new(link: Link, model: PanelModel, window: &mut Window, cx: &mut Context<Self>) -> Self {
        cx.observe_window_activation(window, |this, window, cx| {
            if window.is_window_active() {
                this.had_keyboard = this.model.typing;
            } else if std::mem::take(&mut this.had_keyboard) && this.model.typing {
                this.link.send(Act::CloseInput, cx);
            }
        })
        .detach();
        Self { link, model, input: None, had_keyboard: false, height: 0.0 }
    }

    pub fn set(&mut self, model: PanelModel, cx: &mut Context<Self>) {
        if self.model != model {
            self.model = model;
            cx.notify();
        }
    }

    fn sync_input(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.model.typing {
            self.input = None;
        } else if self.input.is_none() {
            let input = cx.new(|cx| InputState::new(window, cx).placeholder("Message Jarvis…"));
            cx.subscribe(&input, |this, input, event: &InputEvent, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    let text = input.read(cx).value().trim().to_string();
                    this.link.send(Act::Say(text), cx);
                }
            })
            .detach();
            input.read(cx).focus_handle(cx).focus(window, cx);
            self.input = Some(input);
        }
    }

    fn button(&self, c: Colors, id: &'static str, icon: IconName, tip: &str, act: Act, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        div().id(id).p_1().rounded_md().cursor_pointer().text_color(c.muted).hover(move |d| d.bg(c.hover).text_color(c.fg))
            .tooltip(crate::ui::code_view::tip(tip.to_string()))
            .child(Icon::new(icon).size(px(14.0)))
            .on_click(cx.listener(move |this, _, _, cx| {
                cx.stop_propagation();
                this.link.send(act.clone(), cx);
            }))
    }
}

fn line(c: Colors, who: &str, text: &str, color: Hsla, limit: usize) -> Div {
    let mut shown: String = text.chars().take(limit).collect();
    if shown.len() < text.len() {
        shown.push('…');
    }
    div().flex().gap_1p5().text_size(px(12.5))
        .child(div().flex_shrink_0().text_color(color).child(who.to_string()))
        .child(div().flex_1().min_w_0().text_color(c.fg).whitespace_normal().child(shown))
}

impl Render for PanelView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.sync_input(window, cx);
        let c = theme::colors(&self.model.theme);
        let m = &self.model;
        let exchange = |you: &Option<String>, jarvis: &Option<String>, limit: usize| {
            div().flex().flex_col().gap_1()
                .children(you.as_deref().map(|t| line(c, "You", t, c.subtle, limit)))
                .children(jarvis.as_deref().map(|t| line(c, "Jarvis", t, c.accent, limit)))
        };
        let body = if m.expanded {
            let empty = m.turns.is_empty().then(|| div().text_size(px(12.0)).text_color(c.subtle).child("Nothing said yet."));
            div().id("panel-history").max_h(px(360.0)).overflow_y_scroll().flex().flex_col().gap_2p5().children(empty).children(m.turns.iter().map(|t| exchange(&t.you, &t.jarvis, 600))).into_any_element()
        } else {
            // A click expands to the recent turns.
            div().id("panel-speech").cursor_pointer().child(exchange(&m.speech.you, &m.speech.jarvis, 280))
                .on_click(cx.listener(|this, _, _, cx| this.link.send(Act::Pick(Pick::History), cx)))
                .into_any_element()
        };
        let header = div().flex().items_center().gap_1()
            .child(div().flex_1().text_size(px(11.0)).text_color(c.subtle).child(if m.expanded { "Recent turns" } else { "Jarvis" }))
            .when(m.talking, |d| d.child(self.button(c, "panel-stop", IconName::Square, "Stop", Act::Pick(Pick::Stop), cx)))
            .child(self.button(c, "panel-hide-transcript", IconName::EyeOff, "Hide the conversation (bubble menu: Show Conversation)", Act::Pick(Pick::Transcript), cx))
            .child(self.button(c, "panel-history-toggle", if m.expanded { IconName::ChevronDown } else { IconName::ChevronUp }, "Recent turns", Act::Pick(Pick::History), cx))
            .child(self.button(c, "panel-main", IconName::AppWindow, "Open winfer", Act::Pick(Pick::MainWindow), cx))
            .child(self.button(c, "panel-close", IconName::X, "Close", Act::Dismiss, cx));
        let m = &self.model;
        let question = m.speech.question.as_ref().map(|q| {
            div().id("panel-question").flex().flex_col().gap_1().rounded_md().border_1().border_color(c.warning).px_2().py_1p5().cursor_pointer()
                .child(line(c, "Needs you", q, c.warning, 220))
                .child(div().text_size(px(11.0)).text_color(c.subtle).child("Click to answer in winfer"))
                .on_click(cx.listener(|this, _, _, cx| this.link.send(Act::Pick(Pick::MainWindow), cx)))
        });
        let confirms: Vec<AnyElement> = m.confirms.iter().enumerate().map(|(i, q)| {
            let (yes, no) = (Act::Approve(q.id.clone(), true), Act::Approve(q.id.clone(), false));
            let hint = if q.click_only { "Only a click counts for this." } else { "Click, or say yes or no." };
            div().id(("panel-confirm", i)).flex().flex_col().gap_1().rounded_md().border_1().border_color(c.warning).px_2().py_1p5()
                .child(line(c, "Allow?", &q.what, c.warning, 300))
                .child(div().text_size(px(11.0)).text_color(c.subtle).whitespace_normal().child(format!("{} · {hint}", q.detail)))
                .child(div().flex().gap_1p5().justify_end()
                    .child(div().id(("panel-confirm-no", i)).px_2().py_0p5().rounded_md().cursor_pointer().text_size(px(12.0)).text_color(c.fg).bg(c.hover)
                        .child("Don't")
                        .on_click(cx.listener(move |this, _, _, cx| { cx.stop_propagation(); this.link.send(no.clone(), cx); })))
                    .child(div().id(("panel-confirm-yes", i)).px_2().py_0p5().rounded_md().cursor_pointer().text_size(px(12.0)).text_color(c.on_accent).bg(c.accent)
                        .child("Allow")
                        .on_click(cx.listener(move |this, _, _, cx| { cx.stop_propagation(); this.link.send(yes.clone(), cx); }))))
                .into_any_element()
        }).collect();
        let control = m.control.as_ref().map(|t| {
            div().flex().items_center().gap_1p5().rounded_md().border_1().border_color(c.danger).px_2().py_1()
                // Wraps instead of pushing Stop out of the panel.
                .child(div().flex_1().min_w_0().whitespace_normal().text_size(px(12.0)).text_color(c.fg).child(t.clone()))
                .child(div().id("panel-control-stop").flex_none().px_2().py_0p5().rounded_md().cursor_pointer().text_size(px(12.0)).text_color(c.on_accent).bg(c.danger)
                    .child("Stop")
                    .on_click(cx.listener(|this, _, _, cx| { cx.stop_propagation(); this.link.send(Act::Pick(Pick::StopControl), cx); })))
        });
        let permission = m.permission.as_ref().map(|label| {
            div().flex().flex_col().gap_1().rounded_md().border_1().border_color(c.warning).px_2().py_1p5()
                .child(line(c, "Permission", &format!("Jarvis needs {label} for that."), c.warning, 200))
                .child(div().text_size(px(11.0)).text_color(c.subtle).whitespace_normal().child(format!("Allow \"winfer Desktop Helper\" in System Settings → Privacy & Security → {label}, then ask again.")))
                .child(div().flex().gap_1p5().justify_end()
                    .child(div().id("panel-permission-no").px_2().py_0p5().rounded_md().cursor_pointer().text_size(px(12.0)).text_color(c.fg).bg(c.hover)
                        .child("Not now")
                        .on_click(cx.listener(|this, _, _, cx| { cx.stop_propagation(); this.link.send(Act::Permission(false), cx); })))
                    .child(div().id("panel-permission-open").px_2().py_0p5().rounded_md().cursor_pointer().text_size(px(12.0)).text_color(c.on_accent).bg(c.accent)
                        .child("Open System Settings")
                        .on_click(cx.listener(|this, _, _, cx| { cx.stop_propagation(); this.link.send(Act::Permission(true), cx); }))))
        });
        let remember = m.remember.as_ref().map(|(id, text)| {
            let button = |key: &'static str, label: &'static str, color: Hsla, answer: Option<bool>, cx: &mut Context<Self>| {
                let id = id.clone();
                div().id(key).px_2().py_0p5().rounded_md().cursor_pointer().text_size(px(12.0)).text_color(color).hover(move |d| d.bg(c.hover)).child(label)
                    .on_click(cx.listener(move |this, _, _, cx| { cx.stop_propagation(); this.link.send(Act::Remember(id.clone(), answer), cx); }))
            };
            // In the suggestion's own language.
            let (question, from) = if text.starts_with("Du ") { ("Soll ich mir merken:", "Aus dem, was auf deinem Mac zu sehen war.") } else { ("Should I remember this?", "From what was seen on your Mac.") };
            div().flex().flex_col().gap_1().rounded_md().border_1().border_color(c.border_strong).px_2().py_1p5()
                .child(line(c, "Jarvis", &format!("{question} {text}"), c.accent, 300))
                .child(div().text_size(px(11.0)).text_color(c.subtle).child(from))
                .child(div().flex().justify_end().gap_1()
                    .child(button("panel-remember-later", "Later", c.subtle, None, cx))
                    .child(button("panel-remember-no", "Discard", c.muted, Some(false), cx))
                    .child(button("panel-remember-yes", "Keep", c.accent, Some(true), cx)))
        });
        let watching = m.watching.as_ref().map(|(status, recent, paused)| {
            let (label, pick) = if *paused { ("Resume", Pick::ResumeWatching) } else { ("Pause 15 min", Pick::PauseWatching(winfer_core::observe::PauseFor::Quarter)) };
            let button = |key: &'static str, label: &'static str, pick: Pick, cx: &mut Context<Self>| {
                div().id(key).px_2().py_0p5().rounded_md().cursor_pointer().text_size(px(12.0)).text_color(c.accent).hover(move |d| d.bg(c.hover)).child(label)
                    .on_click(cx.listener(move |this, _, _, cx| { cx.stop_propagation(); this.link.send(Act::Pick(pick), cx); }))
            };
            div().flex().flex_col().gap_1().rounded_md().border_1().border_color(c.border_strong).px_2().py_1p5()
                .child(div().text_size(px(12.0)).text_color(c.fg).whitespace_normal().child(status.clone()))
                .children(recent.iter().map(|r| div().text_size(px(11.0)).text_color(c.subtle).whitespace_normal().child(r.chars().take(120).collect::<String>())))
                .child(div().flex().justify_end().gap_1()
                    .child(button("panel-watching-pause", label, pick, cx))
                    .child(button("panel-watching-close", "Hide", Pick::ShowWatching, cx)))
        });
        let notice = m.speech.notice.as_ref().map(|n| div().text_size(px(12.0)).text_color(c.muted).whitespace_normal().child(n.clone()));
        let offer = m.speech.offer.as_ref().map(|(text, shadow)| {
            let button = |id: &'static str, label: &'static str, color: Hsla, pick: Pick, cx: &mut Context<Self>| {
                div().id(id).px_2().py_0p5().rounded_md().cursor_pointer().text_size(px(12.0)).text_color(color).hover(move |d| d.bg(c.hover)).child(label)
                    .on_click(cx.listener(move |this, _, _, cx| this.link.send(Act::Pick(pick), cx)))
            };
            div().flex().flex_col().gap_1().rounded_md().border_1().border_color(c.border_strong).px_2().py_1p5()
                .child(line(c, super::super::listen_ui::offer_title(*shadow), text, c.subtle, 220).flex_col())
                .child(div().flex().justify_end().gap_1()
                    .child(button("panel-offer-no", "Not for you", c.muted, Pick::DismissOffer, cx))
                    .child(button("panel-offer-send", "Send", c.accent, Pick::SendOffer, cx)))
        });
        let input = self.input.as_ref().map(Input::new);
        let (measure, last) = (cx.entity(), self.height);
        div()
            .size_full()
            .font_family(crate::fonts::sans(cx))
            .capture_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                if event.keystroke.key == "escape" {
                    cx.stop_propagation();
                    let act = if this.model.typing { Act::CloseInput } else { Act::Dismiss };
                    this.link.send(act, cx);
                }
            }))
            .child(
                div().relative().flex_shrink_0().w_full().flex().flex_col().gap_1p5().rounded_xl().border_1().border_color(c.edge).bg(c.raised).px_3().py_2()
                    .child(header)
                    .child(body)
                    .children(notice)
                    .children(question)
                    .children(offer)
                    .children(control)
                    .children(permission)
                    .children(confirms)
                    .children(remember)
                    .children(watching)
                    .children(input)
                    .child(
                        canvas(
                            move |bounds, _, cx| {
                                let height = bounds.size.height / px(1.0);
                                if (height - last).abs() > 0.5 {
                                    measure.update(cx, |this, cx| {
                                        this.height = height;
                                        this.link.send(Act::PanelHeight(height), cx);
                                    });
                                }
                            },
                            |_, _, _, _| {},
                        )
                        .absolute()
                        .top_0()
                        .left_0()
                        .size_full(),
                    ),
            )
    }
}
