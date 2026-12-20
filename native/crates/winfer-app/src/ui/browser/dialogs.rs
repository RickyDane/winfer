//! The panel's sheet for a page's JavaScript dialog (`alert`/`confirm`/`prompt`/`beforeunload`).

use crate::theme::T_SM;
use gpui_kit::assets::IconName;
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    AnyElement, Context, Entity, InteractiveElement, IntoElement, KeyDownEvent,
    MouseButton, ParentElement, StatefulInteractiveElement, Styled, Window, div, px,
};
use serde_json::Value;

use crate::theme::Colors;

#[derive(Clone, Debug)]
pub struct JsDialogState {
    pub dialog_type: String,
    pub message: String,
    pub url: String,
    pub default_prompt: String,
    /// A prompt's text field, made when the dialog is first drawn.
    pub prompt_input: Option<Entity<InputState>>,
}

impl JsDialogState {
    pub fn from_event(payload: &Value) -> Self {
        let text = |key: &str| payload[key].as_str().unwrap_or_default().to_string();
        Self { dialog_type: text("type"), message: text("message"), url: text("url"), default_prompt: text("defaultPrompt"), prompt_input: None }
    }

    /// What Escape answers: an alert has only OK.
    pub fn escape_accepts(&self) -> bool {
        self.dialog_type == "alert"
    }
}

fn dialog_origin(url: &str) -> String {
    url::Url::parse(url)
        .ok()
        .and_then(|u| {
            let host = u.host_str()?;
            Some(match u.port() {
                Some(p) => format!("{host}:{p}"),
                None => host.to_string(),
            })
        })
        .unwrap_or_else(|| "This page".to_string())
}

pub fn render_js_dialog<V: 'static>(
    dlg: &JsDialogState,
    c: Colors,
    cx: &mut Context<V>,
    on_respond: impl Fn(&mut V, bool, &mut Window, &mut Context<V>) + Copy + 'static,
) -> AnyElement {
    let is_alert = dlg.dialog_type == "alert";
    let is_beforeunload = dlg.dialog_type == "beforeunload";
    let title = if is_beforeunload {
        format!("Leave {}?", dialog_origin(&dlg.url))
    } else {
        format!("{} says", dialog_origin(&dlg.url))
    };
    let ok_label = if is_beforeunload { "Leave" } else { "OK" };
    let cancel_label = if is_beforeunload { "Stay" } else { "Cancel" };
    let body = if dlg.message.is_empty() && is_beforeunload {
        "Changes you made may not be saved.".to_string()
    } else {
        dlg.message.clone()
    };

    let escape = dlg.escape_accepts();
    use crate::ui::kit::{self, Look, Size};
    let card = kit::modal_frame(c, "browser-js-dialog")
        .w(px(378.0))
        .max_w(gpui_kit::relative(0.92))
        .text_color(c.fg)
        .occlude()
        .capture_key_down(cx.listener(move |this, e: &KeyDownEvent, window, cx| {
            if e.keystroke.key == "escape" {
                on_respond(this, escape, window, cx);
                cx.stop_propagation();
            } else if e.keystroke.key == "enter" {
                on_respond(this, true, window, cx);
                cx.stop_propagation();
            }
        }))
        .child(kit::modal_head(c, Some(IconName::Globe), title))
        .child(
            kit::modal_inset(c)
                .p_4()
                .gap_3()
                .child(div().id("js-dialog-message").max_h(px(180.0)).overflow_y_scroll().text_size(T_SM).text_color(c.muted).whitespace_normal().child(body))
                .when_some(dlg.prompt_input.clone(), |d, input| d.child(kit::field_box(c, false).child(div().flex_1().min_w_0().child(Input::new(&input).appearance(false))))),
        )
        .child(
            kit::modal_foot()
                .when(!is_alert, |d| {
                    d.child(kit::btn(c, "js-dialog-cancel", Look::Line, Size::Sm, true).on_click(cx.listener(move |this, _, window, cx| {
                        on_respond(this, false, window, cx);
                    })).child(cancel_label))
                })
                .child(kit::btn(c, "js-dialog-ok", Look::Primary, Size::Sm, true).on_click(cx.listener(move |this, _, window, cx| {
                    on_respond(this, true, window, cx);
                })).child(ok_label)),
        );

    let backdrop = div()
        .absolute()
        .top_0()
        .left_0()
        .size_full()
        .flex()
        .items_center()
        .justify_center()
        .bg(c.scrim)
        .occlude()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
        .child(card);
    // The page's last child, over everything in it: no need to draw it later.
    backdrop.into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_a_dialog_event() {
        let d = JsDialogState::from_event(&serde_json::json!({"type": "prompt", "message": "Name?", "url": "http://localhost:3000/x", "defaultPrompt": "a"}));
        assert_eq!((d.dialog_type.as_str(), d.default_prompt.as_str()), ("prompt", "a"));
        assert!(!d.escape_accepts());
        assert_eq!(dialog_origin(&d.url), "localhost:3000");
        assert_eq!(dialog_origin("data:text/html,x"), "This page");
    }
}
