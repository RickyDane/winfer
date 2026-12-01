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

/// Whether `item` is part of the model's answer (as opposed to a user message or an informational
/// notice like "OpenCode takes this after the current turn."). Error notices end a turn.
fn is_reply(item: &Item) -> bool {
    matches!(item, Item::Text { .. } | Item::Reasoning { .. } | Item::Tool { .. } | Item::Worked { .. } | Item::Notice { error: true, .. })
}

/// The turn that just ended: the index of the message it answered (the latest one with something
/// after it) and where its answer stops (the next message, sent while Home worked, or the end).
pub fn ended_turn(items: &[Item]) -> Option<(usize, usize)> {
    let users: Vec<usize> = items.iter().enumerate().filter(|(_, i)| matches!(i, Item::User { .. })).map(|(n, _)| n).collect();
    users.iter().enumerate().rev().find_map(|(n, &u)| {
        let end = users.get(n + 1).copied().unwrap_or(items.len());
        items[u + 1..end].iter().any(is_reply).then_some((u, end))
    })
}

/// Who the message at `index` is from.
pub fn origin_at(items: &[Item], index: usize) -> Option<Origin> {
    match items.get(index) {
        Some(Item::User { text, .. }) => Some(origin(text)),
        _ => None,
    }
}

/// Whether a voice request is still waiting for Home (nothing after it but other messages or
/// informational notices).
pub fn voice_waiting(items: &[Item]) -> bool {
    let answered = items.iter().rposition(is_reply).map_or(0, |n| n + 1);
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
    /// The answer being spoken; None once cut (explicitly stopped/dismissed: nothing more is said
    /// until the next request).
    stream: Option<ReplyStream>,
    /// True while the user is speaking an additional input: new reply pieces are buffered in
    /// `held` instead of played into the microphone, and spoken once resumed (or dropped if cut).
    holding: bool,
    /// Reply pieces produced while `holding` was true.
    held: Vec<String>,
}

/// What to do about a request just added to Home's chat.
#[derive(Debug, PartialEq, Eq)]
pub struct Asked {
    /// Play the instant acknowledgement (only when Home isn't already on a voice request and no
    /// held reply pieces are about to be spoken).
    pub ack: bool,
    /// Its answer is spoken under a new barge-in mark and speaker session.
    pub fresh: bool,
    /// Pieces of the ongoing answer buffered while the user spoke this request, to speak now
    /// under the (refreshed) mark.
    pub pieces: Vec<String>,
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
    /// The answer was explicitly cut (stopped/dismissed).
    pub cut: bool,
    /// Speaking is currently held while the user speaks another input.
    pub holding: bool,
}

impl Conversation {
    /// A voice request was added to Home's chat (`items` include it). `stopped`: playback was
    /// silenced since the current answer's mark (e.g. while listening to this request), so a new
    /// playback mark and speaker session are needed — without dropping the ongoing answer.
    pub fn asked(&mut self, items: &[Item], stopped: bool) -> Asked {
        let was_open = self.open;
        let was_holding = std::mem::take(&mut self.holding);
        let pieces = std::mem::take(&mut self.held);
        self.open = true;
        let keep_stream = self.stream.is_some() && (was_open || !pieces.is_empty());
        if !keep_stream {
            // What Home had written by now isn't part of this answer.
            self.stream = Some(ReplyStream::muting(items.iter().filter(|i| matches!(i, Item::Text { .. })).map(Item::key)));
        }
        let ack = !was_open && pieces.is_empty();
        let fresh = !keep_stream || stopped || was_holding;
        Asked { ack, fresh, pieces }
    }

    /// Pauses speaking while the user gives another voice input: new reply pieces are buffered
    /// instead of spoken into the microphone, without cutting the ongoing answer.
    pub fn hold(&mut self) {
        if self.stream.is_some() {
            self.holding = true;
        }
    }

    /// Whether speaking is currently held while the user speaks another input.
    pub fn holding(&self) -> bool {
        self.holding
    }

    /// Ends a hold (the user steered, or said nothing without interrupting speech): returns any
    /// pieces buffered while listening so they can be spoken now.
    pub fn resume(&mut self) -> Vec<String> {
        self.holding = false;
        std::mem::take(&mut self.held)
    }

    /// Explicit stop/dismissal/cancel: nothing more of the answer is said, and buffered pieces
    /// are dropped.
    pub fn cut(&mut self) {
        self.stream = None;
        self.holding = false;
        self.held.clear();
    }

    /// Home's chat changed: the pieces of the answer to speak now. `stopped`: playback was
    /// silenced since the current answer's mark, so hold new pieces instead of dropping the stream
    /// or sending them to a stale mark.
    pub fn changed(&mut self, items: &[Item], stopped: bool) -> Vec<String> {
        if stopped {
            self.hold();
        }
        let Some(stream) = self.stream.as_mut() else { return Vec::new() };
        let texts = voice_replies(items, stream.following());
        let pieces = stream.feed(texts);
        if self.holding {
            self.held.extend(pieces);
            Vec::new()
        } else {
            pieces
        }
    }

    /// A conductor turn ended (`items`: Home's chat by then).
    pub fn turn_ended(&mut self, items: &[Item], stopped: bool) -> TurnEnd {
        let mut pieces = self.changed(items, stopped);
        let origin = ended_turn(items).and_then(|(u, _)| origin_at(items, u));
        let waiting = voice_waiting(items);
        self.open = waiting;
        let cut = self.stream.is_none();
        if origin == Some(Origin::Voice)
            && let Some(stream) = self.stream.as_mut()
        {
            let rest = stream.finish();
            if self.holding {
                self.held.extend(rest);
            } else {
                pieces.extend(rest);
            }
        }
        TurnEnd { origin, pieces, waiting, cut, holding: self.holding }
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
    fn speech_before_a_diagram_call_streams_immediately_and_continues_after() {
        let mut c = Chat::new(vec![]);
        c.ask("u1", "how does TLS work", false);
        c.push(text("t1", "Let me sketch that, sir. The handshake first", true));
        // The opening sentence is spoken while the diagram has not even been called yet.
        assert_eq!(c.said, ["Let me sketch that, sir."]);
        c.push(Item::Tool { key: "d1".into(), name: "desktop_diagram".into(), title: "Diagram".into(), input: serde_json::json!({ "kind": "sequence" }), output: String::new(), ok: None, diff: None, started: 1, ended: None });
        // The tool call neither stalls nor re-says anything.
        assert_eq!(c.said, ["Let me sketch that, sir."]);
        c.grow("t1", "Let me sketch that, sir. The handshake first agrees keys.", false);
        c.push(Item::Tool { key: "d1".into(), name: "desktop_diagram".into(), title: "Diagram".into(), input: serde_json::json!({}), output: "ok".into(), ok: Some(true), diff: None, started: 1, ended: Some(2) });
        c.push(text("t2", "Then data flows encrypted. Done", true));
        assert_eq!(c.said, ["Let me sketch that, sir.", "The handshake first agrees keys.", "Then data flows encrypted."]);
        let _ = c.end_turn();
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
        fn ask(&mut self, key: &str, request: &str, stopped: bool) -> Asked {
            self.items.push(user(key, &format!("{VOICE_PREFIX} {request}")));
            let a = self.c.asked(&self.items, stopped);
            self.said.extend(a.pieces.iter().cloned());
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
        assert_eq!(chat.ask("u2", "welche Panes laufen?", false), Asked { ack: true, fresh: true, pieces: Vec::new() });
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
        assert!(!end.waiting && !end.cut && !end.holding && !chat.c.open());
        assert_eq!(chat.said, ["Drei Panes laufen, Sir.", "Eins wartet auf Sie."]);
        assert_eq!(chat.acks, 1);
    }

    #[test]
    fn a_voice_request_queued_behind_a_voice_turn() {
        let mut chat = Chat::new(vec![user("u0", "earlier"), text("t0", "Earlier answer.", false)]);
        assert!(chat.ask("u1", "which agents run?", false).ack);
        chat.push(text("t1", "Two agents are running, sir. One", true));
        // A second request while Home is on the first: no second acknowledgement, same answer stream.
        assert_eq!(chat.ask("u2", "and which model?", false), Asked { ack: false, fresh: false, pieces: Vec::new() });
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
    fn explicit_cut_then_asking_again_while_home_works() {
        let mut chat = Chat::new(Vec::new());
        assert!(chat.ask("u1", "summarize the tasks", false).ack);
        chat.push(text("t1", "Task 1 is merged. Task 2", true));
        assert_eq!(chat.said, ["Task 1 is merged."]);
        // Explicit dismissal/cut: the rest of that answer is dropped.
        chat.c.cut();
        chat.grow("t1", "Task 1 is merged. Task 2 failed twice.", true);
        assert_eq!(chat.said.len(), 1);
        // A new request while Home still works: no second acknowledgement, but its answer is said.
        assert_eq!(chat.ask("u2", "just the failures", false), Asked { ack: false, fresh: true, pieces: Vec::new() });
        chat.grow("t1", "Task 1 is merged. Task 2 failed twice. Task 3 is open.", true);
        let end = chat.end_turn();
        assert_eq!(end.origin, Some(Origin::Voice));
        assert!(end.waiting);
        chat.push(text("t2", "Only Task 2 failed, sir.", false));
        let end = chat.end_turn();
        assert!(!end.waiting && !end.cut);
        assert_eq!(chat.said, ["Task 1 is merged.", "Only Task 2 failed, sir."]);
        assert_eq!(chat.acks, 1);
    }

    #[test]
    fn steering_while_thinking_and_running_tools_speaks_combined_reply() {
        let mut chat = Chat::new(Vec::new());
        assert_eq!(chat.ask("u1", "show me a simulation of a black hole", false), Asked { ack: true, fresh: true, pieces: Vec::new() });
        // Conductor is thinking and calling a tool.
        chat.push(Item::Reasoning { key: "r1".into(), text: "Building black hole HTML".into(), streaming: false, started: 0, ended: Some(1) });
        chat.push(Item::Tool { key: "tool1".into(), name: "show_html".into(), title: "Black hole".into(), input: serde_json::json!({}), output: String::new(), ok: None, diff: None, started: 1, ended: None });
        // User triggers listening again (silencing any playback / wake cue) to steer the running turn.
        chat.c.hold();
        assert!(chat.c.holding());
        assert_eq!(
            chat.ask("u2", "Oh, and could you tell me what's next on my calendar?", true),
            Asked { ack: false, fresh: true, pieces: Vec::new() }
        );
        assert!(!chat.c.holding());
        // Conductor continues in the same turn: finishes tool1, checks calendar, and answers both.
        chat.push(Item::Tool { key: "tool2".into(), name: "calendar_events".into(), title: "Calendar".into(), input: serde_json::json!({}), output: "3pm Standup".into(), ok: Some(true), diff: None, started: 2, ended: Some(3) });
        chat.push(text("t1", "Your black hole simulation is open. Next on your calendar", true));
        chat.grow("t1", "Your black hole simulation is open. Next on your calendar is Standup at 3.", true);
        let end = chat.end_turn();
        assert_eq!((end.origin, end.waiting, end.cut, end.holding), (Some(Origin::Voice), false, false, false));
        assert!(!chat.c.open());
        assert_eq!(chat.said, ["Your black hole simulation is open.", "Next on your calendar is Standup at 3."]);
        assert_eq!(chat.acks, 1);
    }

    #[test]
    fn steering_while_speaking_holds_during_capture_and_keeps_ongoing_reply() {
        let mut chat = Chat::new(Vec::new());
        assert!(chat.ask("u1", "show me a simulation of a black hole", false).ack);
        chat.push(text("t1", "Your black hole simulation is open. You can drag", true));
        assert_eq!(chat.said, ["Your black hole simulation is open."]);
        // User triggers listening while Jarvis is actively speaking: audio stops and talk holds.
        chat.c.hold();
        // While the user is speaking their steer, t1 finishes streaming: buffered, not spoken into mic.
        chat.grow("t1", "Your black hole simulation is open. You can drag to orbit the event horizon.", false);
        assert_eq!(chat.said, ["Your black hole simulation is open."], "nothing spoken while listening");
        // User finishes speaking the steer: stream is kept (t1 is not muted), held piece flushes under fresh mark.
        let asked = chat.ask("u2", "Oh, and what's next on my calendar?", true);
        assert_eq!(asked, Asked { ack: false, fresh: true, pieces: vec!["You can drag to orbit the event horizon.".into()] });
        // Steered answer arrives in the same turn (or next) and is spoken cleanly.
        chat.push(text("t2", "Next on your calendar is Design Review at 3.", false));
        let end = chat.end_turn();
        assert_eq!((end.origin, end.waiting, end.cut, end.holding), (Some(Origin::Voice), false, false, false));
        assert_eq!(
            chat.said,
            ["Your black hole simulation is open.", "You can drag to orbit the event horizon.", "Next on your calendar is Design Review at 3."]
        );
        assert_eq!(chat.acks, 1);
    }

    #[test]
    fn turn_ending_while_user_speaks_steer_speaks_both_answers_without_duplicate_ack() {
        let mut chat = Chat::new(Vec::new());
        assert!(chat.ask("u1", "show me a simulation of a black hole", false).ack);
        chat.c.hold();
        // Turn 1 finishes while the user is mid-sentence speaking their steer.
        chat.push(text("t1", "Here is your black hole simulation.", false));
        let end1 = chat.end_turn();
        assert!(end1.pieces.is_empty(), "held while user is speaking");
        assert!(end1.holding && !end1.cut && !end1.waiting);
        // User finishes speaking Request 2: Turn 1's buffered answer flushes immediately (no "On it." ack),
        // and Turn 2's answer follows cleanly without repeating t1.
        let asked = chat.ask("u2", "what's next on my calendar?", true);
        assert_eq!(asked, Asked { ack: false, fresh: true, pieces: vec!["Here is your black hole simulation.".into()] });
        chat.push(text("t2", "Standup is at 3.", false));
        let end2 = chat.end_turn();
        assert_eq!((end2.origin, end2.waiting, end2.cut, end2.holding), (Some(Origin::Voice), false, false, false));
        assert_eq!(chat.said, ["Here is your black hole simulation.", "Standup is at 3."]);
        assert_eq!(chat.acks, 1);
    }

    #[test]
    fn explicit_dismissal_cuts_held_and_ongoing_reply() {
        let mut chat = Chat::new(Vec::new());
        assert!(chat.ask("u1", "summarize the tasks", false).ack);
        chat.push(text("t1", "Task 1 is merged. Task 2", true));
        assert_eq!(chat.said, ["Task 1 is merged."]);
        chat.c.hold();
        chat.grow("t1", "Task 1 is merged. Task 2 failed twice.", true);
        // User said "stop" (dismissal): cut drops buffered and future pieces.
        chat.c.cut();
        assert!(!chat.c.holding());
        chat.grow("t1", "Task 1 is merged. Task 2 failed twice. Task 3 is open.", false);
        let end = chat.end_turn();
        assert!(end.cut && !end.holding && end.pieces.is_empty());
        assert_eq!(chat.said, ["Task 1 is merged."]);
    }

    #[test]
    fn quiet_capture_while_thinking_resumes_held_reply() {
        let mut chat = Chat::new(Vec::new());
        assert!(chat.ask("u1", "show me a black hole", false).ack);
        chat.c.hold();
        chat.push(text("t1", "Simulation is open. Ready to orbit", true));
        assert!(chat.said.is_empty(), "buffered while listening");
        // User said nothing without interrupting speech: resume flushes buffered pieces and continues streaming.
        chat.said.extend(chat.c.resume());
        assert_eq!(chat.said, ["Simulation is open."]);
        chat.grow("t1", "Simulation is open. Ready to orbit.", false);
        let end = chat.end_turn();
        assert!(!end.cut && !end.holding);
        assert_eq!(chat.said, ["Simulation is open.", "Ready to orbit."]);
    }

    #[test]
    fn stopped_signal_before_woke_holds_instead_of_cutting() {
        let mut chat = Chat::new(Vec::new());
        assert!(chat.ask("u1", "show me a black hole", false).ack);
        // Audio thread stopped playback before Event::Woke reached the UI thread.
        chat.items.push(text("t1", "Here is the simulation. Enjoy", true));
        assert!(chat.c.changed(&chat.items, true).is_empty());
        assert!(chat.c.holding());
        // Steer arrives: t1 is NOT cut/muted, buffered sentence flushes under fresh mark.
        let asked = chat.ask("u2", "and my calendar?", true);
        assert_eq!(asked, Asked { ack: false, fresh: true, pieces: vec!["Here is the simulation.".into()] });
        chat.grow("t1", "Here is the simulation. Enjoy the view.", false);
        chat.push(text("t2", "Nothing on your calendar.", false));
        let end = chat.end_turn();
        assert!(!end.cut && !end.waiting);
        assert_eq!(chat.said, ["Here is the simulation.", "Enjoy the view.", "Nothing on your calendar."]);
    }

    #[test]
    fn informational_steer_notice_keeps_voice_waiting() {
        let items = [
            user("u1", "User (via voice): black hole"),
            text("t1", "Simulation ready.", false),
            user("u2", "User (via voice): calendar?"),
            Item::Notice { key: "n1".into(), text: "OpenCode takes this after the current turn.".into(), error: false },
        ];
        assert_eq!(ended_turn(&items), Some((0, 2)));
        assert!(voice_waiting(&items), "informational steer notice must not close the waiting voice turn");
        // Error notices still end a turn so voice_waiting cannot hang.
        let errored = [
            user("u1", "User (via voice): black hole"),
            Item::Notice { key: "e1".into(), text: "Backend error".into(), error: true },
        ];
        assert_eq!(ended_turn(&errored), Some((0, 2)));
        assert!(!voice_waiting(&errored));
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
