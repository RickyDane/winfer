//! IME composition and dead keys: GPUI's input handler feeds `Input.imeSetComposition` and
//! `Input.insertText`. Ordinary keys are still sent as key events by `key_down`, which stops
//! them there, so the platform never types them a second time.

use std::ops::Range;

use gpui_kit::{Bounds, Context, EntityInputHandler, KeyDownEvent, Pixels, UTF16Selection, Window, point, px, size};
use serde_json::{Value, json};

use super::{BrowserPanel, MAC};

#[derive(Default)]
pub struct Ime {
    /// The text being composed, and the tab it's composed in.
    marked: Option<(String, String)>,
    /// The caret within it, in UTF-16 units.
    caret: usize,
    /// A key was left to the platform and its character hasn't come yet: it was a dead key, and
    /// the next one must go the same way to combine with it (Windows).
    char_pending: bool,
}

#[derive(Debug, PartialEq, Eq)]
enum KeyRoute {
    /// Sent to the page as a key event, as ever.
    Page,
    /// Left to the platform, which answers with the character it makes.
    Platform,
    /// Ends the composition with this text.
    Commit(String),
    /// Part of the composition; the page doesn't get it.
    Swallow,
}

fn route(key: &str, typed: Option<&str>, prefer_char: bool, command: bool, composing: bool, char_pending: bool, mac: bool) -> KeyRoute {
    let typed = typed.filter(|t| !t.is_empty() && !t.chars().any(char::is_control));
    if prefer_char && !command {
        return KeyRoute::Platform;
    }
    if char_pending && typed.is_some() && !command {
        return KeyRoute::Platform;
    }
    // On macOS the input method sees composing keys first; what reaches us it passed on.
    if composing && !mac && !command {
        if let Some(text) = typed {
            return KeyRoute::Commit(text.to_string());
        }
        let key = key.to_ascii_lowercase();
        if key.starts_with("dead") || key == "multi_key" {
            return KeyRoute::Swallow;
        }
    }
    KeyRoute::Page
}

fn composition_params(text: &str, caret: usize) -> Value {
    json!({ "text": text, "selectionStart": caret, "selectionEnd": caret })
}

impl BrowserPanel {
    pub(super) fn composing(&self) -> Option<&str> {
        let (tab, text) = self.ime.marked.as_ref()?;
        self.active().is_some_and(|(_, t)| &t.id == tab).then_some(text.as_str())
    }

    /// True if the key press is the input method's, and mustn't be sent as a key event.
    pub(super) fn ime_key_down(&mut self, event: &KeyDownEvent, cx: &mut Context<Self>) -> bool {
        let k = &event.keystroke;
        let m = k.modifiers;
        // Ctrl+Alt is AltGr typing, not a command.
        let command = m.platform || (m.control && !m.alt);
        match route(&k.key, k.key_char.as_deref(), event.prefer_character_input, command, self.composing().is_some(), self.ime.char_pending, MAC) {
            KeyRoute::Page => {
                self.ime.char_pending = false;
                return false;
            }
            KeyRoute::Platform => self.ime.char_pending = true,
            KeyRoute::Commit(text) => {
                self.commit_text(&text);
                cx.stop_propagation();
            }
            KeyRoute::Swallow => cx.stop_propagation(),
        }
        self.menu_keys.insert(k.key.clone());
        true
    }

    fn commit_text(&mut self, text: &str) {
        self.ime.marked = None;
        self.send("Input.insertText", json!({ "text": text }));
    }

    fn page_takes_text(&self) -> bool {
        self.active().is_some() && self.active_dialog().is_none() && self.select_menu.is_none() && !self.picking
    }
}

impl EntityInputHandler for BrowserPanel {
    fn text_for_range(&mut self, range: Range<usize>, _: &mut Option<Range<usize>>, _: &mut Window, _: &mut Context<Self>) -> Option<String> {
        let text: Vec<u16> = self.composing()?.encode_utf16().collect();
        text.get(range).map(String::from_utf16_lossy)
    }

    fn selected_text_range(&mut self, _: bool, _: &mut Window, _: &mut Context<Self>) -> Option<UTF16Selection> {
        let caret = if self.composing().is_some() { self.ime.caret } else { 0 };
        Some(UTF16Selection { range: caret..caret, reversed: false })
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        self.composing().map(|t| 0..t.encode_utf16().count())
    }

    fn unmark_text(&mut self, _: &mut Window, _: &mut Context<Self>) {
        if let Some(text) = self.composing().map(str::to_string) {
            self.commit_text(&text);
        }
        self.ime.marked = None;
    }

    fn replace_text_in_range(&mut self, _: Option<Range<usize>>, text: &str, _: &mut Window, _: &mut Context<Self>) {
        self.ime.char_pending = false;
        if !self.page_takes_text() {
            self.ime.marked = None;
        } else if !text.is_empty() && !text.chars().all(char::is_control) {
            self.commit_text(text);
        } else if text.is_empty() && self.composing().is_some() {
            self.ime.marked = None;
            self.send("Input.imeSetComposition", composition_params("", 0));
        }
    }

    fn replace_and_mark_text_in_range(&mut self, _: Option<Range<usize>>, text: &str, selected: Option<Range<usize>>, _: &mut Window, _: &mut Context<Self>) {
        if !self.page_takes_text() || (text.is_empty() && self.composing().is_none()) {
            self.ime.marked = None;
            return;
        }
        let Some(tab) = self.active().map(|(_, t)| t.id.clone()) else { return };
        let len = text.encode_utf16().count();
        self.ime.caret = selected.map_or(len, |r| r.end.min(len));
        self.ime.marked = (!text.is_empty()).then(|| (tab, text.to_string()));
        // A winfer server from before this refuses it: the text still arrives when committed.
        self.send("Input.imeSetComposition", composition_params(text, self.ime.caret));
    }

    fn bounds_for_range(&mut self, _: Range<usize>, element: Bounds<Pixels>, _: &mut Window, _: &mut Context<Self>) -> Option<Bounds<Pixels>> {
        // Where the page's caret is isn't known: the last click is where typing usually goes.
        let at = self.ime_anchor.filter(|p| element.contains(p)).unwrap_or(point(element.origin.x, element.origin.y + element.size.height - px(20.0)));
        Some(Bounds::new(at, size(px(1.0), px(18.0))))
    }

    fn character_index_for_point(&mut self, _: gpui_kit::Point<Pixels>, _: &mut Window, _: &mut Context<Self>) -> Option<usize> {
        None
    }

    fn accepts_text_input(&self, _: &mut Window, _: &mut Context<Self>) -> bool {
        self.page_takes_text()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ordinary_keys_and_altgr_go_to_the_page() {
        assert_eq!(route("a", Some("a"), false, false, false, false, true), KeyRoute::Page);
        assert_eq!(route("q", Some("@"), false, false, false, false, false), KeyRoute::Page);
        assert_eq!(route("enter", Some("\n"), false, false, false, false, false), KeyRoute::Page);
    }

    #[test]
    fn windows_dead_key_and_the_key_after_it_go_to_the_platform() {
        assert_eq!(route("'", Some("´"), true, false, false, false, false), KeyRoute::Platform);
        assert_eq!(route("e", Some("é"), false, false, false, true, false), KeyRoute::Platform);
        assert_eq!(route("backspace", None, false, false, false, true, false), KeyRoute::Page);
        assert_eq!(route("c", Some("c"), false, true, false, true, false), KeyRoute::Page);
    }

    #[test]
    fn linux_compose_commits_once() {
        assert_eq!(route("dead_acute", None, false, false, true, false, false), KeyRoute::Swallow);
        assert_eq!(route("eacute", Some("é"), false, false, true, false, false), KeyRoute::Commit("é".into()));
        assert_eq!(route("left", None, false, false, true, false, false), KeyRoute::Page);
    }
}
