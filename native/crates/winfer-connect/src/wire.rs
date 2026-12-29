//! Frames on a transport (the relay drops client text frames starting with `{`):
//! - text `h.<base64url(JSON)>`: handshake and pairing messages, in the clear (they carry no secrets);
//! - text `<base64url(AES-GCM)>`, or binary, the AES-GCM bytes as they are: everything after the
//!   handshake. Binary only where the relay passes it on and the peer reads it.
//!
//! The plaintext's first byte has [`MORE`] when more chunks of the same message follow, and [`COMPACT`]
//! when the message is in the compact form (`compact`) instead of JSON.

use crate::compact;
use crate::crypto::{Sealer, b64, unb64};
use serde_json::Value;

/// Plaintext per chunk: base64 makes it ~683 KiB, under the relay's 1 MiB frame limit.
pub const CHUNK: usize = 512 * 1024;
/// Largest message a receiver assembles.
pub const MAX_MESSAGE: usize = 64 * 1024 * 1024;

const MORE: u8 = 1;
const COMPACT: u8 = 2;

/// A frame as a transport carries it.
#[derive(Debug, Clone, PartialEq)]
pub enum Packet {
    Text(String),
    Binary(Vec<u8>),
}

impl Packet {
    pub fn size(&self) -> usize {
        match self {
            Packet::Text(t) => t.len(),
            Packet::Binary(b) => b.len(),
        }
    }
}

impl From<String> for Packet {
    fn from(text: String) -> Packet {
        Packet::Text(text)
    }
}

pub enum Frame {
    Handshake(Value),
    Data(Vec<u8>),
}

pub fn parse(frame: &str) -> Option<Frame> {
    if let Some(rest) = frame.strip_prefix("h.") {
        return serde_json::from_slice(&unb64(rest)?).ok().map(Frame::Handshake);
    }
    unb64(frame).map(Frame::Data)
}

pub fn handshake(msg: &Value) -> String {
    format!("h.{}", b64(msg.to_string().as_bytes()))
}

/// Both directions of an established connection.
pub struct Channel {
    tx: Sealer,
    rx: Sealer,
    partial: Vec<u8>,
    /// Its keys come from the hybrid handshake (version 2).
    pub post_quantum: bool,
    /// The peer reads the compact form and binary frames (it said so on this channel).
    pub compact: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub enum OpenError {
    /// Not the next frame under this key: stale, replayed or forged.
    Bad,
    TooLarge,
}

impl Channel {
    pub fn new(tx_key: &[u8; 32], rx_key: &[u8; 32]) -> Channel {
        Channel { tx: Sealer::new(tx_key), rx: Sealer::new(rx_key), partial: Vec::new(), post_quantum: false, compact: false }
    }

    /// One message as one or more text frames.
    pub fn seal(&mut self, message: &[u8]) -> Vec<String> {
        self.seal_chunks(message, 0).iter().map(|sealed| b64(sealed)).collect()
    }

    /// One message in the smallest form the peer reads; `binary`: the transport takes binary frames.
    pub fn send(&mut self, msg: Value, binary: bool) -> Vec<Packet> {
        if !self.compact {
            return self.seal(msg.to_string().as_bytes()).into_iter().map(Packet::Text).collect();
        }
        let sealed = self.seal_chunks(&compact::pack(msg), COMPACT);
        sealed.into_iter().map(|s| if binary { Packet::Binary(s) } else { Packet::Text(b64(&s)) }).collect()
    }

    fn seal_chunks(&mut self, message: &[u8], form: u8) -> Vec<Vec<u8>> {
        let chunks: Vec<&[u8]> = if message.is_empty() { vec![&[][..]] } else { message.chunks(CHUNK).collect() };
        let last = chunks.len() - 1;
        chunks
            .into_iter()
            .enumerate()
            .map(|(i, chunk)| {
                let mut plain = Vec::with_capacity(chunk.len() + 1);
                plain.push(form | if i != last { MORE } else { 0 });
                plain.extend_from_slice(chunk);
                self.tx.seal(&plain)
            })
            .collect()
    }

    /// The message, once its last chunk is in; None too when it's no JSON.
    pub fn receive(&mut self, sealed: &[u8]) -> Result<Option<Value>, OpenError> {
        Ok(self.open_chunk(sealed)?.and_then(|(form, bytes)| if form & COMPACT != 0 { compact::unpack(&bytes) } else { serde_json::from_slice(&bytes).ok() }))
    }

    /// A data frame's bytes: the whole message once its last chunk is in.
    pub fn open(&mut self, sealed: &[u8]) -> Result<Option<Vec<u8>>, OpenError> {
        Ok(self.open_chunk(sealed)?.map(|(_, bytes)| bytes))
    }

    fn open_chunk(&mut self, sealed: &[u8]) -> Result<Option<(u8, Vec<u8>)>, OpenError> {
        let plain = self.rx.open(sealed).ok_or(OpenError::Bad)?;
        let (&head, body) = plain.split_first().ok_or(OpenError::Bad)?;
        if self.partial.len() + body.len() > MAX_MESSAGE {
            self.partial.clear();
            return Err(OpenError::TooLarge);
        }
        self.partial.extend_from_slice(body);
        Ok(if head & MORE == 0 { Some((head, std::mem::take(&mut self.partial))) } else { None })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn data(frame: &str) -> Vec<u8> {
        match parse(frame) {
            Some(Frame::Data(d)) => d,
            _ => panic!("not data"),
        }
    }

    #[test]
    fn frames_never_look_like_relay_control_frames() {
        let mut ch = Channel::new(&[1; 32], &[2; 32]);
        for f in ch.seal(b"{}") {
            assert!(!f.starts_with('{'));
        }
        assert!(!handshake(&serde_json::json!({"t": "hs1"})).starts_with('{'));
    }

    #[test]
    fn chunks_large_messages_and_reassembles() {
        let mut a = Channel::new(&[1; 32], &[2; 32]);
        let mut b = Channel::new(&[2; 32], &[1; 32]);
        let big: Vec<u8> = (0..CHUNK * 2 + 17).map(|i| i as u8).collect();
        let frames = a.seal(&big);
        assert_eq!(frames.len(), 3);
        assert!(frames.iter().all(|f| f.len() < 1 << 20));
        let mut out = None;
        for f in &frames {
            out = b.open(&data(f)).unwrap();
        }
        assert_eq!(out.unwrap(), big);
        let empty = a.seal(b"");
        assert_eq!(b.open(&data(&empty[0])).unwrap().unwrap(), b"");
    }

    #[test]
    fn both_forms_arrive_the_same() {
        use base64::Engine;
        let noise: Vec<u8> = (0..CHUNK / 32 + 40).flat_map(|_| crate::crypto::random::<32>()).collect();
        let msg = serde_json::json!({"t": "file", "data": base64::engine::general_purpose::STANDARD.encode(noise)});
        let mut a = Channel::new(&[1; 32], &[2; 32]);
        let mut b = Channel::new(&[2; 32], &[1; 32]);
        for (compact, binary) in [(false, true), (true, false), (true, true)] {
            a.compact = compact;
            let packets = a.send(msg.clone(), binary);
            assert!(packets.len() > 1 && packets.iter().all(|p| p.size() < 1 << 20));
            let mut out = None;
            for p in &packets {
                out = match p {
                    Packet::Text(t) => b.receive(&data(t)),
                    Packet::Binary(s) => b.receive(s),
                }
                .unwrap();
            }
            assert_eq!(out.as_ref(), Some(&msg));
            // A peer that didn't say it reads them gets neither.
            assert_eq!(matches!(packets[0], Packet::Binary(_)), compact && binary);
        }
    }

    #[test]
    fn handshake_frames_round_trip() {
        let msg = serde_json::json!({"t": "hs1", "n": "x"});
        match parse(&handshake(&msg)) {
            Some(Frame::Handshake(v)) => assert_eq!(v, msg),
            _ => panic!(),
        }
    }
}
