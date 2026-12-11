//! The find-in-page bar (⌘F / Ctrl+F): Enter and Shift+Enter step through the matches, Escape
//! closes it.

use crate::theme::{R_SM, T_XS};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{Icon, Sizable};
use gpui_kit::assets::IconName;
use gpui_kit::prelude::*;
use gpui_kit::{AnyElement, Context, Entity, Focusable, KeyDownEvent, Modifiers, Subscription, Window, div, px};

use super::shortcuts::primary_mod;
use super::{BrowserPanel, native, ops};
use crate::theme::Colors;

pub fn is_find_shortcut(key: &str, m: &Modifiers, mac: bool) -> bool {
    primary_mod(m, mac) && !m.shift && key.eq_ignore_ascii_case("f")
}

pub struct FindBar {
    input: Entity<InputState>,
    /// The workspace and tab it searches.
    target: (String, String),
    count: u64,
    index: u64,
    /// One search runs at a time; the latest wanted meanwhile follows it.
    busy: bool,
    queued: Option<Option<i64>>,
    error: Option<String>,
    _events: Subscription,
}

impl BrowserPanel {
    pub(super) fn open_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(target) = self.active().map(|(w, t)| (w.clone(), t.id.clone())) else { return };
        if self.find.as_ref().is_none_or(|f| f.target != target) {
            let input = cx.new(|cx| InputState::new(window, cx).placeholder("Find in page"));
            let events = cx.subscribe_in(&input, window, |this, _, event: &InputEvent, window, cx| match event {
                InputEvent::Change => this.search(None, cx),
                InputEvent::PressEnter { .. } => this.find_step(if window.modifiers().shift { -1 } else { 1 }, cx),
                _ => {}
            });
            self.find = Some(FindBar { input, target, count: 0, index: 0, busy: false, queued: None, error: None, _events: events });
        }
        if let Some(find) = &self.find {
            find.input.update(cx, |i, cx| {
                i.focus(window, cx);
                i.select_all(window, cx);
            });
        }
        cx.notify();
    }

    pub(super) fn close_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(find) = self.find.take() {
            if !ops::is_remote(&find.target.0) {
                native::stop_finding(&find.target.1);
            }
            self.focus.focus(window, cx);
            cx.notify();
        }
    }

    pub(super) fn find_focused(&self, window: &Window, cx: &gpui_kit::App) -> bool {
        self.find.as_ref().is_some_and(|f| f.input.read(cx).focus_handle(cx).is_focused(window))
    }

    /// What the engine found (the selected match counted from 1).
    pub(super) fn found(&mut self, tab: &str, count: u64, index: u64) {
        if let Some(find) = self.find.as_mut().filter(|f| f.target.1 == tab) {
            (find.count, find.index) = (count, index.saturating_sub(1));
        }
    }

    fn find_step(&mut self, delta: i64, cx: &mut Context<Self>) {
        let Some(find) = &self.find else { return };
        if self.is_native() {
            native::find(&find.target.1, &find.input.read(cx).value(), delta > 0, true);
            return;
        }
        let index = (find.count > 0).then(|| find.index as i64 + delta);
        self.search(index, cx);
    }

    fn search(&mut self, index: Option<i64>, cx: &mut Context<Self>) {
        let native = self.is_native();
        let Some(find) = self.find.as_mut() else { return };
        if native {
            let query = find.input.read(cx).value();
            if query.is_empty() {
                (find.count, find.index) = (0, 0);
                native::stop_finding(&find.target.1);
            } else {
                native::find(&find.target.1, &query, true, false);
            }
            return;
        }
        if find.busy {
            find.queued = Some(index);
            return;
        }
        find.busy = true;
        let (workspace, tab) = find.target.clone();
        let query = find.input.read(cx).value().to_string();
        let id = find.input.entity_id();
        cx.spawn(async move |this, cx| {
            let found = tauri::async_runtime::spawn(ops::find(workspace, tab, query, index)).await;
            let _ = this.update(cx, |this, cx| {
                // The bar may have been closed, or made anew for another tab.
                let Some(find) = this.find.as_mut().filter(|f| f.input.entity_id() == id) else { return };
                find.busy = false;
                match found.map_err(|e| e.to_string()).and_then(|r| r) {
                    Ok(v) => {
                        find.count = v["count"].as_u64().unwrap_or(0);
                        find.index = v["index"].as_u64().unwrap_or(0);
                        find.error = None;
                    }
                    Err(err) => find.error = Some(err),
                }
                if let Some(next) = find.queued.take() {
                    this.search(next, cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn render_find(&mut self, c: Colors, cx: &mut Context<Self>) -> Option<AnyElement> {
        let active = self.active().map(|(w, t)| (w.clone(), t.id.clone()));
        if self.find.as_ref().is_some_and(|f| Some(&f.target) != active.as_ref()) {
            self.find = None;
        }
        let find = self.find.as_ref()?;
        let status = match &find.error {
            Some(err) => err.clone(),
            None if find.input.read(cx).value().is_empty() => String::new(),
            None if find.count == 0 => "No matches".into(),
            None => format!("{} / {}", find.index + 1, find.count),
        };
        let button = |id: &'static str, icon: IconName| {
            div().id(id).size(px(24.0)).flex_shrink_0().flex().items_center().justify_center().rounded(R_SM).cursor_pointer()
                .text_color(c.muted).hover(move |d| d.bg(c.hover).text_color(c.fg)).child(Icon::new(icon).size(px(13.0)))
        };
        Some(
            div()
                .flex_shrink_0()
                .flex()
                .items_center()
                .gap_1()
                .px_2()
                .py(px(4.0))
                .bg(c.raised)
                .capture_key_down(cx.listener(|this, e: &KeyDownEvent, window, cx| {
                    let m = e.keystroke.modifiers;
                    if e.keystroke.key == "escape" && !m.platform && !m.control && !m.alt {
                        this.close_find(window, cx);
                        cx.stop_propagation();
                    } else if is_find_shortcut(&e.keystroke.key, &m, super::MAC) {
                        this.open_find(window, cx);
                        cx.stop_propagation();
                    }
                }))
                .child(div().flex_1().min_w_0().child(Input::new(&find.input).small()))
                .child(div().max_w(px(220.0)).truncate().text_size(T_XS).text_color(c.muted).child(status))
                .child(button("find-prev", IconName::ChevronUp).on_click(cx.listener(|this, _, _, cx| this.find_step(-1, cx))))
                .child(button("find-next", IconName::ChevronDown).on_click(cx.listener(|this, _, _, cx| this.find_step(1, cx))))
                .child(button("find-close", IconName::X).on_click(cx.listener(|this, _, window, cx| this.close_find(window, cx))))
                .into_any_element(),
        )
    }
}
