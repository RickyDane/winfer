//! The `mem.*` messages of Winfer Connect (docs/connect/protocol.md) and what each side does with
//! them. No network here: callers hand in received JSON and send back what comes out.

use std::collections::BTreeMap;

use serde_json::{Value, json};

use super::{MemAck, MemDelta, MemHello, MemoryError, MemoryStore, Stand};

#[derive(Clone, Debug, PartialEq)]
pub enum Message {
    Hello(MemHello),
    Delta(MemDelta),
    Ack(MemAck),
}

impl Message {
    pub fn encode(&self) -> Value {
        let (t, body) = match self {
            Message::Hello(m) => ("mem.hello", serde_json::to_value(m)),
            Message::Delta(m) => ("mem.delta", serde_json::to_value(m)),
            Message::Ack(m) => ("mem.ack", serde_json::to_value(m)),
        };
        let mut body = body.unwrap_or_else(|_| json!({}));
        body["t"] = json!(t);
        body
    }

    /// None for other messages and malformed ones.
    pub fn decode(msg: &Value) -> Option<Message> {
        let body = msg.clone();
        match msg["t"].as_str()? {
            "mem.hello" => serde_json::from_value(body).ok().map(Message::Hello),
            "mem.delta" => serde_json::from_value(body).ok().map(Message::Delta),
            "mem.ack" => serde_json::from_value(body).ok().map(Message::Ack),
            _ => None,
        }
    }
}

/// The peers syncing right now and what each has seen.
#[derive(Debug, Default)]
pub struct Sync {
    peers: BTreeMap<String, Stand>,
}

#[derive(Debug, Default)]
pub struct Handled {
    pub reply: Option<Message>,
    /// Something here changed: worth passing on to the other peers.
    pub changed: bool,
}

impl Sync {
    /// Handles a message from a peer the caller has checked may sync.
    pub fn handle(&mut self, store: &mut MemoryStore, peer: &str, msg: Message) -> Result<Handled, MemoryError> {
        Ok(match msg {
            Message::Hello(hello) => {
                self.peers.insert(peer.to_string(), hello.stand);
                Handled { reply: self.delta_for(store, peer), changed: false }
            }
            Message::Delta(delta) => {
                let ack = store.apply_delta(&delta)?;
                if let Some(seen) = self.peers.get_mut(peer) {
                    observe(seen, &delta);
                }
                let changed = ack.applied_entries + ack.applied_tombstones + ack.conflicts > 0;
                Handled { reply: Some(Message::Ack(ack)), changed }
            }
            Message::Ack(ack) => {
                self.peers.insert(peer.to_string(), ack.stand);
                Handled::default()
            }
        })
    }

    /// What `peer` is missing, remembered as sent (a reconnect compares stands afresh).
    fn delta_for(&mut self, store: &MemoryStore, peer: &str) -> Option<Message> {
        let seen = self.peers.get_mut(peer)?;
        let delta = store.compute_delta(seen);
        if delta.is_empty() {
            return None;
        }
        observe(seen, &delta);
        Some(Message::Delta(delta))
    }

    /// The deltas to send after a local change.
    pub fn push(&mut self, store: &MemoryStore) -> Vec<(String, Message)> {
        let peers: Vec<String> = self.peers.keys().cloned().collect();
        peers.into_iter().filter_map(|p| self.delta_for(store, &p).map(|m| (p, m))).collect()
    }

    pub fn has(&self, peer: &str) -> bool {
        self.peers.contains_key(peer)
    }

    /// The peer went offline or stopped syncing.
    pub fn drop_peer(&mut self, peer: &str) {
        self.peers.remove(peer);
    }
}

fn observe(stand: &mut Stand, delta: &MemDelta) {
    delta.entries.iter().for_each(|e| stand.observe(&e.revision));
    delta.tombstones.iter().for_each(|t| stand.observe(&t.revision));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::memory::{Area, Source};

    fn store(name: &str) -> (MemoryStore, std::path::PathBuf) {
        let dir = std::env::temp_dir().join(format!("wc-memwire-{name}-{}-{}", std::process::id(), rand::random::<u32>()));
        (MemoryStore::open(&dir, name).unwrap(), dir)
    }

    /// Carries `msg` from one side to the other over the wire form until nobody answers.
    fn deliver(a: (&mut MemoryStore, &mut Sync), b: (&mut MemoryStore, &mut Sync), msg: Message) {
        let wire = msg.encode();
        let handled = b.1.handle(b.0, "peer", Message::decode(&wire).unwrap()).unwrap();
        if let Some(reply) = handled.reply {
            deliver(b, a, reply);
        }
    }

    #[test]
    fn two_machines_sync_and_forgetting_reaches_both() {
        let ((mut a, da), (mut b, db)) = (store("a"), store("b"));
        let (mut sa, mut sb) = (Sync::default(), Sync::default());
        let from_a = a.remember("Likes tea", Area::Me, Source::Said).unwrap();
        b.remember("Works late", Area::Me, Source::Said).unwrap();

        let hello_b = Message::Hello(b.hello());
        deliver((&mut b, &mut sb), (&mut a, &mut sa), hello_b);
        let hello_a = Message::Hello(a.hello());
        deliver((&mut a, &mut sa), (&mut b, &mut sb), hello_a);
        assert_eq!((a.entries().len(), b.entries().len()), (2, 2));
        assert!(sa.push(&a).is_empty(), "nothing left to send");

        a.forget(&from_a.id).unwrap();
        for (_, msg) in sa.push(&a) {
            deliver((&mut a, &mut sa), (&mut b, &mut sb), msg);
        }
        assert!(b.get(&from_a.id).is_none());
        assert!(b.tombstones().contains_key(&from_a.id));

        sa.drop_peer("peer");
        assert!(!sa.has("peer"));
        let _ = (std::fs::remove_dir_all(da), std::fs::remove_dir_all(db));
    }

    #[test]
    fn other_messages_are_not_memory() {
        assert_eq!(Message::decode(&json!({ "t": "panes.get" })), None);
        assert_eq!(Message::decode(&json!({ "t": "mem.delta" })), None);
    }
}
