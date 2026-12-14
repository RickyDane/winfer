//! The parsed markdown of a chat's messages, kept by the chat while their rows are shown.
//!
//! A `TextView::markdown` element keeps its parsed text only while it is drawn in consecutive
//! frames, and text over 4 KiB is parsed in the background, so the first layout of a long message
//! is an empty document. The transcript list measures the rows just above the viewport (its
//! overdraw) once and keeps that height while they stay there: a long answer measured on its way
//! in was taken as ~0 px tall, and scrolling up past the next user message landed at its start or
//! above it. Here each message's state lives as long as its row is in the list, its parse starts
//! when the row appears, and the row is measured again once a parse lands.

use super::code_view::CodeView;
use gpui_kit::component::text::TextViewState;
use gpui_kit::{App, AppContext, Context, Entity, ListState, Subscription};
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

pub(super) type MdStates = Rc<RefCell<MdCache>>;

#[derive(Default)]
pub(super) struct MdCache {
    entries: HashMap<String, Entry>,
    /// What the texts were made from besides the item (folder, peer, Home's links): when it
    /// changes, every text is made again.
    ctx: u64,
    /// The sync each entry was last seen in; the others are dropped at its end.
    sync: u64,
}

struct Entry {
    state: Entity<TextViewState>,
    /// The length of the item text the state's text was made from: an item's text only grows
    /// (streaming) or is replaced by one of another length, as its row signature assumes.
    len: usize,
    /// The list index of the row showing it.
    row: usize,
    /// The length of the source the last parse that landed rendered.
    parsed: usize,
    _observe: Subscription,
    seen: u64,
}

impl MdCache {
    /// Starts a sync of the rows shown; `ctx` hashes what the texts depend on besides the items.
    pub(super) fn begin(&mut self, ctx: u64) {
        self.sync += 1;
        if self.ctx != ctx {
            self.ctx = ctx;
            for e in self.entries.values_mut() {
                e.len = usize::MAX;
            }
        }
    }

    /// Ends a sync: messages no longer shown let go of their state.
    pub(super) fn end(&mut self) {
        let sync = self.sync;
        self.entries.retain(|_, e| e.seen == sync);
    }

    /// The state of the message `id`, made from an item text `len` bytes long.
    pub(super) fn get(&self, id: &str, len: usize) -> Option<Entity<TextViewState>> {
        self.entries.get(id).filter(|e| e.len == len).map(|e| e.state.clone())
    }

    #[cfg(test)]
    pub(super) fn len(&self) -> usize {
        self.entries.len()
    }
}

/// Keeps the state of message `id` (list row `row`, item text `len` bytes) for this sync, its text
/// made by `text` when the item changed.
pub(super) fn ensure(cache: &MdStates, list: &ListState, id: &str, len: usize, row: usize, text: impl FnOnce() -> String, cx: &mut Context<CodeView>) {
    let mut c = cache.borrow_mut();
    let sync = c.sync;
    if let Some(e) = c.entries.get_mut(id) {
        e.seen = sync;
        e.row = row;
        if e.len != len {
            let text = text();
            e.state.update(cx, |s, cx| s.set_text(&text, cx));
            e.len = len;
        }
        return;
    }
    let body = text();
    let state = cx.new(|cx| TextViewState::markdown(&body, cx));
    let parsed = state.read(cx).rendered_text().source().len();
    // Weak: the subscription lives in the cache it would otherwise keep alive.
    let (weak, list, key) = (Rc::downgrade(cache), list.clone(), id.to_string());
    let observe = cx.observe(&state, move |_, state, cx| {
        if let Some(cache) = weak.upgrade() {
            landed(&cache, &list, &key, &state, cx);
        }
        // The rows draw from the state: show what changed (a parse, a selection, a fade).
        cx.notify();
    });
    c.entries.insert(id.to_string(), Entry { state, len, row, parsed, _observe: observe, seen: sync });
}

/// A state changed: when a parse landed, its row is measured again (the list keeps the height
/// rows above the viewport had when they were first laid out).
fn landed(cache: &MdStates, list: &ListState, id: &str, state: &Entity<TextViewState>, cx: &App) {
    let parsed = state.read(cx).rendered_text().source().len();
    let mut c = cache.borrow_mut();
    let Some(e) = c.entries.get_mut(id) else { return };
    if e.parsed != parsed {
        e.parsed = parsed;
        if e.row < list.item_count() {
            list.remeasure_items(e.row..e.row + 1);
        }
    }
}
