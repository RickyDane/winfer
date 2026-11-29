//! Home's reply, spoken while it's written: the conductor's text items of the turn are followed as
//! they grow, cut into pieces to speak (`spoken::Sentences`), and nothing is said for a turn that
//! is `[silent]`.

use crate::spoken::Sentences;

/// The conductor's way of saying nothing.
const SILENT: &str = "[silent]";

/// Follows one turn's text items.
#[derive(Default)]
pub struct ReplyStream {
    /// The item being followed, and how much of it has been taken.
    key: Option<String>,
    taken: usize,
    /// Whether the item's start showed it isn't `[silent]` (until then nothing is cut).
    decided: bool,
    sentences: Sentences,
    /// Items already done with in this turn.
    done: Vec<String>,
    spoke: bool,
    /// The user talked over it: nothing more of this turn is said.
    cut: bool,
}

/// Whether `text` (an item's start) can still turn out to be `[silent]`.
fn may_be_silent(text: &str) -> bool {
    let t = text.trim_start().to_lowercase();
    let t = t.trim_end().trim_end_matches('.');
    SILENT.starts_with(t) || t == SILENT
}

impl ReplyStream {
    /// The turn's text items so far, in order (key, text, still streaming): the pieces to speak now.
    pub fn feed<'a>(&mut self, items: impl IntoIterator<Item = (&'a str, &'a str, bool)>) -> Vec<String> {
        let mut out = Vec::new();
        if self.cut {
            return out;
        }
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
        self.spoke |= !out.is_empty();
        out
    }

    /// The turn is over: what's left.
    pub fn finish(&mut self) -> Vec<String> {
        if self.cut {
            return Vec::new();
        }
        let out = self.close();
        self.spoke |= !out.is_empty();
        out
    }

    /// Whether anything of the turn was said (else its answer is said whole at the end).
    pub fn spoke(&self) -> bool {
        self.spoke
    }

    pub fn cut(&mut self) {
        self.cut = true;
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_reply_is_spoken_as_it_streams() {
        let mut s = ReplyStream::default();
        assert!(s.feed([("t1", "Two agents are", true)]).is_empty());
        assert_eq!(s.feed([("t1", "Two agents are running right now, sir. One is", true)]), ["Two agents are running right now, sir."]);
        assert_eq!(s.feed([("t1", "Two agents are running right now, sir. One is stuck.", false)]), ["One is stuck."]);
        assert!(s.finish().is_empty());
        assert!(s.spoke());
    }

    #[test]
    fn silent_is_never_said() {
        let mut s = ReplyStream::default();
        for part in ["[", "[sil", "[silent"] {
            assert!(s.feed([("t1", part, true)]).is_empty());
        }
        assert!(s.feed([("t1", "[silent]", false)]).is_empty());
        assert!(s.finish().is_empty());
        assert!(!s.spoke());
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
    fn talking_over_it_drops_the_rest() {
        let mut s = ReplyStream::default();
        assert_eq!(s.feed([("t1", "Two agents are done. Then more", true)]), ["Two agents are done."]);
        s.cut();
        assert!(s.feed([("t1", "Two agents are done. Then more and more. And more.", true)]).is_empty());
        assert!(s.finish().is_empty());
    }
}
