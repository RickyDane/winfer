//! Home's reply, spoken while it's written: the conductor's text items answering a voice request
//! are followed as they grow, cut into pieces to speak (`spoken::Sentences`), and nothing is said
//! for a turn that is `[silent]`. [`Conversation`] keeps track of the voice requests in Home's chat
//! (by their messages there, since requests sent while Home works join its running turn).

use crate::code::state::Item;
use crate::spoken::Sentences;

/// The conductor's way of saying nothing.
const SILENT: &str = "[silent]";

/// How a request said aloud starts in Home's chat (see `Root::orchestrate`).
pub const VOICE_PREFIX: &str = "User (via voice):";

/// Who a message in Home's chat is from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Origin {
    /// Said to Jarvis.
    Voice,
    /// An app event (`[winfer] …`: a task's report, a reminder, a watcher).
    Event,
    /// Typed in Home's chat.
    Typed,
}

pub fn origin(text: &str) -> Origin {
    let t = text.trim_start();
    if t.starts_with(VOICE_PREFIX) {
        Origin::Voice
    } else if t.starts_with(crate::code::home_event::PREFIX.trim_end()) {
        Origin::Event
    } else {
        Origin::Typed
    }
}

/// The turn that just ended: the index of the message it answered (the latest one with something
/// after it) and where its answer stops (the next message, sent while Home worked, or the end).
pub fn ended_turn(items: &[Item]) -> Option<(usize, usize)> {
    let users: Vec<usize> = items.iter().enumerate().filter(|(_, i)| matches!(i, Item::User { .. })).map(|(n, _)| n).collect();
    users.iter().enumerate().rev().find_map(|(n, &u)| {
        let end = users.get(n + 1).copied().unwrap_or(items.len());
        (end > u + 1).then_some((u, end))
    })
}

/// Who the message at `index` is from.
pub fn origin_at(items: &[Item], index: usize) -> Option<Origin> {
    match items.get(index) {
        Some(Item::User { text, .. }) => Some(origin(text)),
        _ => None,
    }
}

/// Whether a voice request is still waiting for Home (nothing after it but other messages).
pub fn voice_waiting(items: &[Item]) -> bool {
    let answered = items.iter().rposition(|i| !matches!(i, Item::User { .. })).map_or(0, |n| n + 1);
    items[answered..].iter().any(|i| matches!(i, Item::User { text, .. } if origin(text) == Origin::Voice))
}

/// The text items answering voice requests (each answer runs until the next message), in order
/// (key, text, still streaming), plus `following` (the item being spoken, even if a message came
/// in before its end).
pub fn voice_replies<'a>(items: &'a [Item], following: Option<&str>) -> Vec<(&'a str, &'a str, bool)> {
    let mut voice = false;
    let mut out = Vec::new();
    for i in items {
        match i {
            Item::User { text, .. } => voice = origin(text) == Origin::Voice,
            Item::Text { key, text, streaming } if voice || following == Some(key.as_str()) => out.push((key.as_str(), text.as_str(), *streaming)),
            _ => {}
        }
    }
    out
}

/// Follows the text items of Home's replies, saying each once.
#[derive(Default)]
pub struct ReplyStream {
    /// The item being followed, and how much of it has been taken.
    key: Option<String>,
    taken: usize,
    /// Whether the item's start showed it isn't `[silent]` (until then nothing is cut).
    decided: bool,
    sentences: Sentences,
    /// Items done with (said, silent, or there before this stream started).
    done: Vec<String>,
}

/// Whether `text` (an item's start) can still turn out to be `[silent]`.
fn may_be_silent(text: &str) -> bool {
    let t = text.trim_start().to_lowercase();
    let t = t.trim_end().trim_end_matches('.');
    SILENT.starts_with(t) || t == SILENT
}

impl ReplyStream {
    /// A stream that never says `keys` (what Home had written before the request).
    pub fn muting<'a>(keys: impl IntoIterator<Item = &'a str>) -> Self {
        Self { done: keys.into_iter().map(str::to_string).collect(), ..Default::default() }
    }

    /// The item being spoken.
    pub fn following(&self) -> Option<&str> {
        self.key.as_deref()
    }

    /// The text items so far, in order (key, text, still streaming): the pieces to speak now.
    pub fn feed<'a>(&mut self, items: impl IntoIterator<Item = (&'a str, &'a str, bool)>) -> Vec<String> {
        let mut out = Vec::new();
        for (key, text, streaming) in items {
            if self.done.iter().any(|d| d == key) {
                continue;
            }
            if self.key.as_deref() != Some(key) {
                // A new item: the one before it is over.
                out.extend(self.close());
                self.key = Some(key.to_string());
            }
            if !self.decided {
                if may_be_silent(text) && (streaming || text.trim().trim_end_matches('.').eq_ignore_ascii_case(SILENT) || text.trim().is_empty()) {
                    if !streaming {
                        self.drop_item();
                    }
                    continue;
                }
                self.decided = true;
            }
            let new = text.get(self.taken..).unwrap_or_default();
            self.taken = text.len();
            out.extend(self.sentences.push(new));
            if !streaming {
                out.extend(self.close());
            }
        }
        out
    }

    /// A turn is over: what's left.
    pub fn finish(&mut self) -> Vec<String> {
        self.close()
    }

    fn close(&mut self) -> Vec<String> {
        let out = if self.decided { self.sentences.finish().into_iter().collect() } else { Vec::new() };
        self.drop_item();
        out
    }

    fn drop_item(&mut self) {
        if let Some(k) = self.key.take() {
            self.done.push(k);
        }
        self.taken = 0;
        self.decided = false;
        self.sentences = Sentences::default();
    }
}

/// The voice requests on their way through Home's conductor, and the spoken answer.
#[derive(Default)]
pub struct Conversation {
    /// A voice request is waiting for its answer (asked, and no turn answering it has ended).
    open: bool,
    /// The answer being spoken; None once the user talked over it (nothing more is said until the
    /// next request).
    stream: Option<ReplyStream>,
}

/// What to do about a request just added to Home's chat.
#[derive(Debug, PartialEq, Eq)]
pub struct Asked {
    /// Play the instant acknowledgement (only when Home isn't already on a voice request).
    pub ack: bool,
    /// Its answer is spoken under a new barge-in mark and speaker session.
    pub fresh: bool,
}

/// A conductor turn ended.
#[derive(Debug, PartialEq, Eq)]
pub struct TurnEnd {
    /// Who the message it answered is from.
    pub origin: Option<Origin>,
    /// The last of the answer to speak.
    pub pieces: Vec<String>,
    /// A voice request is still waiting (sent while Home worked).
    pub waiting: bool,
    /// The user talked over the answer.
    pub cut: bool,
}

impl Conversation {
    /// A voice request was added to Home's chat (`items` include it). `cut`: the user talked over
    /// Jarvis since the answer being spoken started.
    pub fn asked(&mut self, items: &[Item], cut: bool) -> Asked {
        let ack = !self.open;
        self.open = true;
        let fresh = ack || cut || self.stream.is_none();
        if fresh {
            // What Home had written by now isn't part of this answer.
            self.stream = Some(ReplyStream::muting(items.iter().filter(|i| matches!(i, Item::Text { .. })).map(Item::key)));
        }
        Asked { ack, fresh }
    }

    /// The user talked over Jarvis: nothing more of the answer is said.
    pub fn cut(&mut self) {
        self.stream = None;
    }

    /// Home's chat changed: the pieces of the answer to speak now.
    pub fn changed(&mut self, items: &[Item], cut: bool) -> Vec<String> {
        if cut {
            self.cut();
        }
        let Some(stream) = self.stream.as_mut() else { return Vec::new() };
        let texts = voice_replies(items, stream.following());
        stream.feed(texts)
    }

    /// A conductor turn ended (`items`: Home's chat by then).
    pub fn turn_ended(&mut self, items: &[Item], cut: bool) -> TurnEnd {
        let mut pieces = self.changed(items, cut);
        let origin = ended_turn(items).and_then(|(u, _)| origin_at(items, u));
        let waiting = voice_waiting(items);
        self.open = waiting;
        let cut = self.stream.is_none();
        if origin == Some(Origin::Voice)
            && let Some(stream) = self.stream.as_mut()
        {
            pieces.extend(stream.finish());
        }
        TurnEnd { origin, pieces, waiting, cut }
    }

    /// Whether a voice request is waiting for its answer.
    pub fn open(&self) -> bool {
        self.open
    }

    /// Cancelled: the requests are let go, nothing more is said.
    pub fn clear(&mut self) {
        *self = Self::default();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn user(key: &str, text: &str) -> Item {
        Item::User { key: key.into(), text: text.into(), at: 0, images: Vec::new() }
    }

    fn text(key: &str, text: &str, streaming: bool) -> Item {
        Item::Text { key: key.into(), text: text.into(), streaming }
    }

    fn worked(key: &str) -> Item {
        Item::Worked { key: key.into(), ms: 1200 }
    }

    #[test]
    fn the_reply_is_spoken_as_it_streams() {
        let mut s = ReplyStream::default();
        assert!(s.feed([("t1", "Two agents are", true)]).is_empty());
        assert_eq!(s.feed([("t1", "Two agents are running right now, sir. One is", true)]), ["Two agents are running right now, sir."]);
        assert_eq!(s.feed([("t1", "Two agents are running right now, sir. One is stuck.", false)]), ["One is stuck."]);
        assert!(s.finish().is_empty());
    }

    #[test]
    fn silent_is_never_said() {
        let mut s = ReplyStream::default();
        for part in ["[", "[sil", "[silent"] {
            assert!(s.feed([("t1", part, true)]).is_empty());
        }
        assert!(s.feed([("t1", "[silent]", false)]).is_empty());
        assert!(s.finish().is_empty());
        // A reply that starts like it but isn't.
        let mut s = ReplyStream::default();
        assert!(s.feed([("t1", "[s", true)]).is_empty());
        assert_eq!(s.feed([("t1", "[see Task 3] done, sir.", false)]), ["[see Task 3] done, sir."]);
    }

    #[test]
    fn several_items_are_said_in_order_once() {
        let mut s = ReplyStream::default();
        assert_eq!(s.feed([("a", "Checking, sir.", false)]), ["Checking, sir."]);
        // The tool ran; the answer streams in a new item, and the first is offered again.
        assert!(s.feed([("a", "Checking, sir.", false), ("b", "Task 3 is", true)]).is_empty());
        assert_eq!(s.feed([("a", "Checking, sir.", false), ("b", "Task 3 is merged.", true)]), Vec::<String>::new());
        assert_eq!(s.finish(), ["Task 3 is merged."]);
    }

    #[test]
    fn what_was_there_before_is_never_said() {
        let mut s = ReplyStream::muting(["old"]);
        assert!(s.feed([("old", "An earlier answer, still growing. More of it.", true)]).is_empty());
        assert_eq!(s.feed([("old", "An earlier answer.", false), ("new", "Done, sir.", false)]), ["Done, sir."]);
    }

    #[test]
    fn who_a_message_is_from() {
        assert_eq!(origin("User (via voice): welche Panes laufen?"), Origin::Voice);
        assert_eq!(origin("[winfer] Task 3 · api/1 (Codex) finished."), Origin::Event);
        assert_eq!(origin("what's running?"), Origin::Typed);
    }

    #[test]
    fn the_turn_that_ended_is_the_last_answered_message() {
        // A message sent while Home worked waits at the end: the turn answered the one before.
        let items = [user("u1", "User (via voice): a"), text("t1", "Done.", false), worked("w1"), user("u2", "typed")];
        assert_eq!(ended_turn(&items), Some((0, 3)));
        assert!(!voice_waiting(&items));
        let items = [user("u1", "typed"), text("t1", "Done.", false), user("u2", "User (via voice): b")];
        assert_eq!(ended_turn(&items), Some((0, 2)));
        assert!(voice_waiting(&items));
        assert_eq!(ended_turn(&[user("u1", "x")]), None);
        // Only the answers to voice requests are spoken, plus the item being spoken.
        let items = [user("u1", "typed"), text("t1", "Typed answer.", false), user("u2", "User (via voice): b"), text("t2", "Voice answer.", true), user("u3", "[winfer] event"), text("t3", "Event answer.", false)];
        assert_eq!(voice_replies(&items, None), [("t2", "Voice answer.", true)]);
        assert_eq!(voice_replies(&items, Some("t1")).len(), 2);
    }

    /// Plays a conversation through: Home's chat as it grows.
    struct Chat {
        items: Vec<Item>,
        c: Conversation,
        said: Vec<String>,
        acks: usize,
    }

    impl Chat {
        fn new(items: Vec<Item>) -> Self {
            Self { items, c: Conversation::default(), said: Vec::new(), acks: 0 }
        }
        fn ask(&mut self, key: &str, request: &str, cut: bool) -> Asked {
            self.items.push(user(key, &format!("{VOICE_PREFIX} {request}")));
            let a = self.c.asked(&self.items, cut);
            self.acks += a.ack as usize;
            a
        }
        fn push(&mut self, item: Item) {
            self.items.push(item);
            let p = self.c.changed(&self.items, false);
            self.said.extend(p);
        }
        fn grow(&mut self, key: &str, to: &str, streaming: bool) {
            for i in &mut self.items {
                if let Item::Text { key: k, text, streaming: st } = i
                    && k == key
                {
                    (*text, *st) = (to.to_string(), streaming);
                }
            }
            let p = self.c.changed(&self.items, false);
            self.said.extend(p);
        }
        fn end_turn(&mut self) -> TurnEnd {
            for i in &mut self.items {
                if let Item::Text { streaming, .. } = i {
                    *streaming = false;
                }
            }
            let end = self.c.turn_ended(&self.items, false);
            self.said.extend(end.pieces.iter().cloned());
            end
        }
    }

    #[test]
    fn a_voice_request_queued_behind_a_typed_turn() {
        let mut chat = Chat::new(vec![user("u1", "typed: refactor the api"), text("t1", "Looking at the api", true)]);
        assert_eq!(chat.ask("u2", "welche Panes laufen?", false), Asked { ack: true, fresh: true });
        // The typed turn keeps writing; none of it is said.
        chat.grow("t1", "Looking at the api now. It has three routes.", true);
        let end = chat.end_turn();
        assert_eq!(end.origin, Some(Origin::Typed));
        assert!(end.waiting && chat.c.open(), "the voice request still waits");
        assert!(chat.said.is_empty());
        // Home goes on with the voice request: its answer is said, and the turn is a voice turn.
        chat.push(text("t2", "Drei Panes laufen, Sir. Eins wartet", true));
        chat.grow("t2", "Drei Panes laufen, Sir. Eins wartet auf Sie.", true);
        let end = chat.end_turn();
        assert_eq!(end.origin, Some(Origin::Voice));
        assert!(!end.waiting && !end.cut && !chat.c.open());
        assert_eq!(chat.said, ["Drei Panes laufen, Sir.", "Eins wartet auf Sie."]);
        assert_eq!(chat.acks, 1);
    }

    #[test]
    fn a_voice_request_queued_behind_a_voice_turn() {
        let mut chat = Chat::new(vec![user("u0", "earlier"), text("t0", "Earlier answer.", false)]);
        assert!(chat.ask("u1", "which agents run?", false).ack);
        chat.push(text("t1", "Two agents are running, sir. One", true));
        // A second request while Home is on the first: no second acknowledgement, same answer stream.
        assert_eq!(chat.ask("u2", "and which model?", false), Asked { ack: false, fresh: false });
        // The first answer keeps streaming after the second message: it's still said, to its end.
        chat.grow("t1", "Two agents are running, sir. One is building.", true);
        let end = chat.end_turn();
        assert_eq!(end.origin, Some(Origin::Voice));
        assert!(end.waiting, "the second still waits: no follow-up window yet");
        chat.push(text("t2", "Both run on Opus, sir.", false));
        let end = chat.end_turn();
        assert_eq!((end.origin, end.waiting), (Some(Origin::Voice), false));
        assert_eq!(chat.said, ["Two agents are running, sir.", "One is building.", "Both run on Opus, sir."]);
        assert_eq!(chat.acks, 1);
    }

    #[test]
    fn talking_over_jarvis_then_asking_again_while_home_works() {
        let mut chat = Chat::new(Vec::new());
        assert!(chat.ask("u1", "summarize the tasks", false).ack);
        chat.push(text("t1", "Task 1 is merged. Task 2", true));
        assert_eq!(chat.said, ["Task 1 is merged."]);
        // The user talks over it: the rest of that answer is dropped.
        chat.c.cut();
        chat.grow("t1", "Task 1 is merged. Task 2 failed twice.", true);
        assert_eq!(chat.said.len(), 1);
        // A new request while Home still works: no second acknowledgement, but its answer is said.
        assert_eq!(chat.ask("u2", "stop, just the failures", false), Asked { ack: false, fresh: true });
        chat.grow("t1", "Task 1 is merged. Task 2 failed twice. Task 3 is open.", true);
        let end = chat.end_turn();
        assert_eq!(end.origin, Some(Origin::Voice));
        assert!(end.waiting);
        chat.push(text("t2", "Only Task 2 failed, sir.", false));
        let end = chat.end_turn();
        assert!(!end.waiting && !end.cut);
        assert_eq!(chat.said, ["Task 1 is merged.", "Only Task 2 failed, sir."]);
        assert_eq!(chat.acks, 1);
        // A barge-in noticed at the next change (the speaker was stopped) cuts as well.
        assert!(chat.ask("u3", "and now?", false).ack);
        chat.items.push(text("t3", "Nothing new. Really", true));
        assert!(chat.c.changed(&chat.items, true).is_empty());
        assert!(chat.c.turn_ended(&chat.items, false).cut);
    }

    #[test]
    fn the_final_words_in_the_same_batch_as_the_turn_end_are_said() {
        let mut chat = Chat::new(Vec::new());
        chat.ask("u1", "status?", false);
        chat.push(text("t1", "All green", true));
        // The last delta and the turn's end arrive together: the turn end still says it.
        for i in &mut chat.items {
            if let Item::Text { text, .. } = i {
                *text = "All green, sir. Nothing to do.".into();
            }
        }
        chat.end_turn();
        assert_eq!(chat.said, ["All green, sir.", "Nothing to do."]);
    }
}
