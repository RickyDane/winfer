//! Hostile input: what someone between two instances, or anyone who can reach one, may send. The
//! bodies take plain bytes, so a coverage-guided fuzzer can drive them too; here a fixed random
//! sequence does.

use serde_json::Value;
use winfer_connect::crypto::b64;
use winfer_connect::handshake::Handshake;
use winfer_connect::keys::PairKeys;
use winfer_connect::pairing::{Kind, Me, PairLink, Pairing, Side};
use winfer_connect::wire::{self, Channel, Frame};

/// Reads choices off the input; zeros once it's used up.
struct Input<'a>(&'a [u8]);

impl Input<'_> {
    fn byte(&mut self) -> u8 {
        let Some((&b, rest)) = self.0.split_first() else { return 0 };
        self.0 = rest;
        b
    }

    fn bytes(&mut self, n: usize) -> Vec<u8> {
        (0..n).map(|_| self.byte()).collect()
    }
}

const FIELDS: [&str; 11] = ["t", "v", "i", "n", "e", "k", "c", "m", "name", "kind", "reason"];

/// Changes a handshake or pairing message the way the input says; None drops it.
fn tamper(input: &mut Input, msg: &Value, other: &Value) -> Option<Value> {
    let mut msg = msg.clone();
    for _ in 0..input.byte() % 4 {
        let field = FIELDS[input.byte() as usize % FIELDS.len()];
        match input.byte() % 8 {
            0 => drop(msg.as_object_mut()?.remove(field)),
            1 => msg[field] = other[field].clone(),
            2 => msg[field] = Value::Null,
            3 => msg[field] = Value::from(input.byte()),
            4 => {
                let n = [0, 8, 16, 32, 64, 1088, 1184][input.byte() as usize % 7];
                msg[field] = b64(&input.bytes(n)).into();
            }
            5 => return None,
            // One bit of the value it has.
            _ => {
                if let Some(mut raw) = msg[field].as_str().and_then(winfer_connect::crypto::unb64).filter(|r| !r.is_empty()) {
                    let at = (usize::from(input.byte()) << 8 | usize::from(input.byte())) % raw.len();
                    raw[at] ^= 1 << (input.byte() % 8);
                    msg[field] = b64(&raw).into();
                }
            }
        }
    }
    Some(msg)
}

/// Passes a message on as the wire does.
fn over_the_wire(msg: &Value) -> Value {
    match wire::parse(&wire::handshake(msg)) {
        Some(Frame::Handshake(m)) => m,
        _ => panic!("a handshake frame reads back as one"),
    }
}

/// Two new instances shake hands through someone who changes, drops, swaps and repeats messages.
/// Whatever they do, a channel is post-quantum, and one that both sides have works. Whether they got there.
pub fn handshake(data: &[u8]) -> bool {
    let mut input = Input(data);
    let (a, b) = ("A".repeat(22), "B".repeat(22));
    let keys = PairKeys::derive(&[7; 32]);
    let (mut i, mut r) = (Handshake::new(&a, &b, keys.clone()), Handshake::new(&b, &a, keys));
    let (mut to_r, mut to_i) = (vec![i.start()], vec![r.start()]);
    let mut seen = vec![to_r[0].clone(), to_i[0].clone()];
    let (mut ci, mut cr): (Option<Channel>, Option<Channel>) = (None, None);
    for turn in 0..12 {
        let initiators_turn = input.byte() % 2 == turn % 2;
        let queue = if initiators_turn { &mut to_i } else { &mut to_r };
        let old = seen[input.byte() as usize % seen.len()].clone();
        let msg = if input.byte() % 8 == 1 || queue.is_empty() { old.clone() } else { queue.remove(0) };
        let Some(msg) = tamper(&mut input, &msg, &old) else { continue };
        let side = if initiators_turn { &mut i } else { &mut r };
        let Ok(step) = side.on_message(&over_the_wire(&msg)) else { continue };
        if let Some(reply) = step.reply {
            seen.push(reply.clone());
            if initiators_turn { to_r.push(reply) } else { to_i.push(reply) }
        }
        if let Some(channel) = step.channel {
            assert!(channel.post_quantum, "downgraded");
            *(if initiators_turn { &mut ci } else { &mut cr }) = Some(channel);
            // The responder's channel answers the initiator's newest: they fit.
            if !initiators_turn {
                let (ci, cr) = (ci.as_mut().expect("the initiator finishes first"), cr.as_mut().unwrap());
                let sealed = ci.seal(b"hi");
                let Some(Frame::Data(d)) = wire::parse(&sealed[0]) else { panic!("not data") };
                assert_eq!(cr.open(&d), Ok(Some(b"hi".to_vec())));
                return true;
            }
        }
    }
    false
}

/// Anything at all, as a frame, a pair link, a handshake message and a pairing message.
pub fn anything(data: &[u8]) {
    let text = String::from_utf8_lossy(data);
    let _ = PairLink::parse(&text);
    let _ = PairLink::parse(&b64(data));
    let mut channel = Channel::new(&[1; 32], &[2; 32]);
    assert!(channel.open(data).is_err(), "opened without the key");
    for frame in [text.to_string(), format!("h.{}", b64(data)), b64(data)] {
        let Some(Frame::Handshake(msg)) = wire::parse(&frame) else { continue };
        for (me, peer) in [("A", "B"), ("B", "A")] {
            let mut hs = Handshake::new(&me.repeat(22), &peer.repeat(22), PairKeys::derive(&[7; 32]));
            hs.start();
            assert!(!hs.on_message(&msg).is_ok_and(|s| s.channel.is_some()), "a channel without the key");
        }
        for side in [Side::Host, Side::Joiner] {
            let mut p = Pairing::new(side, me('A'), None);
            p.start();
            let _ = p.on_message(&msg);
        }
    }
}

fn me(c: char) -> Me {
    Me { id: c.to_string().repeat(22), name: "machine".into(), kind: Kind::Server }
}

/// A link pairing through someone without the link: both end up with the same key, or it fails. Whether they paired.
pub fn pairing(data: &[u8]) -> bool {
    let mut input = Input(data);
    let link = Some([5; 32]);
    let (mut j, mut h) = (Pairing::new(Side::Joiner, me('J'), link), Pairing::new(Side::Host, me('H'), link));
    let (mut to_h, mut to_j) = (j.start().send, h.start().send);
    let (mut pj, mut ph) = (None, None);
    let (mut confirmed_j, mut confirmed_h) = (false, false);
    let mut last = to_h[0].clone();
    for _ in 0..10 {
        let hosts_turn = !to_h.is_empty() && (to_j.is_empty() || input.byte() % 2 == 0);
        let queue = if hosts_turn { &mut to_h } else { &mut to_j };
        if queue.is_empty() {
            break;
        }
        let msg = queue.remove(0);
        let Some(msg) = tamper(&mut input, &msg, &last) else { continue };
        last = msg.clone();
        let (side, confirmed) = if hosts_turn { (&mut h, &mut confirmed_h) } else { (&mut j, &mut confirmed_j) };
        let Ok(out) = side.on_message(&over_the_wire(&msg)) else { return false };
        let (mut send, mut paired) = (out.send, out.paired);
        if out.code.is_some() && !*confirmed {
            *confirmed = true;
            let out = side.confirm().unwrap();
            send.extend(out.send);
            paired = paired.or(out.paired);
        }
        if hosts_turn {
            to_j.extend(send);
            ph = ph.or(paired);
        } else {
            to_h.extend(send);
            pj = pj.or(paired);
        }
    }
    if let (Some(pj), Some(ph)) = (pj, ph) {
        assert_eq!(pj.pair_key, ph.pair_key);
        assert_eq!((pj.peer_id, ph.peer_id), (me('H').id, me('J').id));
        return true;
    }
    false
}

/// xorshift64*: the same inputs on every run, so a failure repeats.
#[cfg(test)]
fn inputs(seed: u64, runs: usize, max: usize) -> impl Iterator<Item = Vec<u8>> {
    let mut x = seed;
    let mut next = move || {
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 32
    };
    (0..runs).map(move |_| (0..next() as usize % max).map(|_| next() as u8).collect())
}

#[test]
fn a_tampered_handshake_never_downgrades() {
    assert!(handshake(&[]), "left alone, it works");
    let up = inputs(1, 5_000, 80).filter(|d| handshake(d)).count();
    assert!((250..4_750).contains(&up), "{up} got through: the tampering is too mild or too rough to tell");
}

#[test]
fn a_tampered_pairing_agrees_or_fails() {
    assert!(pairing(&[]), "left alone, it works");
    let paired = inputs(2, 5_000, 60).filter(|d| pairing(d)).count();
    assert!((250..4_750).contains(&paired), "{paired} paired: the tampering is too mild or too rough to tell");
}

#[test]
fn garbage_is_refused() {
    inputs(3, 5_000, 400).for_each(|d| anything(&d));
    // JSON of the right shape with the wrong contents gets further in.
    for d in inputs(4, 5_000, 40) {
        let mut input = Input(&d);
        let t = ["hs0", "hs1", "hs2", "hs3", "p0", "p1", "p2", "p3", "px"][input.byte() as usize % 9];
        let i = ["A", "B", "J"][input.byte() as usize % 3].repeat(22);
        let base = serde_json::json!({"t": t, "v": 2, "i": i, "n": b64(&[1; 16]), "e": b64(&[9; 32]), "c": b64(&[2; 1088]), "m": b64(&[3; 32])});
        if let Some(msg) = tamper(&mut input, &base, &Value::Null) {
            anything(msg.to_string().as_bytes());
        }
    }
}
