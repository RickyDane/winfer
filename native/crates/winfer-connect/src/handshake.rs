//! The per-connection handshake between two paired instances (on the relay and on the LAN alike).
//!
//! Roles are fixed so the two sides never race: the instance with the smaller id initiates. A
//! responder that (re)connects asks for a handshake with `hs0` (no content, just a nudge).
//! ```text
//! R → I  hs0                                     (optional)
//! I → R  hs1 {i: I, n: Ni, e: X25519 public, k: ML-KEM-768 public}
//! R → I  hs2 {i: R, n: Nr, e: X25519 public, c: ML-KEM ciphertext, m: HMAC(auth, "resp", Ni, Nr, I, R)}
//! I → R  hs3 {m: HMAC(auth, "init", Ni, Nr, I, R)}
//! ```
//! Version 2 mixes a one-time hybrid secret with the pairing key, over a hash `th` of everything in
//! hs1 and hs2: `HKDF(salt = th, ML-KEM ‖ X25519 ‖ pairKey, "auth" | "i2r" | "r2i")`. The one-time keys
//! are gone afterwards, so a pairing key that leaks (or that a quantum computer finds) later doesn't
//! open recorded traffic. Each direction gets its own key, with counter nonces (see `crypto::Sealer`).
//!
//! Version 1 (instances from before) has no `e`, `k` and `c`: `auth` is the pairing's, and the
//! directions' keys are `HKDF(salt = Ni‖Nr, pairKey, …)`. An instance that answers a version 1 hs1
//! though it knows version 2 ends its nonce with [`KNOWS_V2`], which the proof covers (as TLS 1.3
//! does). An initiator that asked for version 2 and sees it knows that someone on the way took the
//! new fields out, and stops.

use crate::crypto::{HybridAnswer, HybridKey, HybridSecret, b64, hkdf32, hmac, hmac_verify, random, sha256, unb64, unb64_n};
use crate::keys::PairKeys;
use crate::wire::Channel;
use serde_json::{Value, json};

pub const VERSION: u64 = 2;

const KNOWS_V2: &[u8; 8] = b"winfer-2";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    Initiator,
    Responder,
}

impl Role {
    pub fn of(me: &str, peer: &str) -> Role {
        if me < peer { Role::Initiator } else { Role::Responder }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum HsError {
    Malformed,
    WrongPeer,
    BadProof,
    Unexpected,
    /// Both sides know version 2, but it was stripped on the way.
    Downgraded,
}

enum State {
    Idle,
    /// Initiator: sent hs1 with this nonce and these one-time keys.
    Sent(Box<([u8; 16], HybridKey)>),
    /// Responder: answered hs1; the channel is ready once hs3 checks out.
    Answered(Session),
}

pub struct Handshake {
    pub role: Role,
    me: String,
    peer: String,
    keys: PairKeys,
    state: State,
}

/// What a handshake message led to.
#[derive(Default)]
pub struct Step {
    pub reply: Option<Value>,
    pub channel: Option<Channel>,
}

/// What both sides derive once hs1 and hs2 are fixed.
struct Session {
    ni: [u8; 16],
    nr: [u8; 16],
    auth: [u8; 32],
    i2r: [u8; 32],
    r2i: [u8; 32],
    post_quantum: bool,
}

/// The public fields of a version 2 hs1 and hs2, besides the ids and nonces.
struct Exchange<'a> {
    ei: &'a [u8; 32],
    k: &'a [u8],
    er: &'a [u8; 32],
    c: &'a [u8],
}

impl Handshake {
    pub fn new(me: &str, peer: &str, keys: PairKeys) -> Handshake {
        Handshake { role: Role::of(me, peer), me: me.into(), peer: peer.into(), keys, state: State::Idle }
    }

    /// The opening message, on every new connection or retry: the initiator's hs1, the responder's hs0.
    pub fn start(&mut self) -> Value {
        if self.role != Role::Initiator {
            self.state = State::Idle;
            return json!({"t": "hs0"});
        }
        let (ni, key) = (random::<16>(), HybridKey::new());
        let hs1 = json!({"t": "hs1", "v": VERSION, "i": self.me, "n": b64(&ni), "e": b64(&key.x25519_public), "k": b64(&key.kem_public)});
        self.state = State::Sent(Box::new((ni, key)));
        hs1
    }

    fn ids(&self) -> (&[u8], &[u8]) {
        match self.role {
            Role::Initiator => (self.me.as_bytes(), self.peer.as_bytes()),
            Role::Responder => (self.peer.as_bytes(), self.me.as_bytes()),
        }
    }

    fn session_v1(&self, ni: [u8; 16], nr: [u8; 16]) -> Session {
        let salt = [ni, nr].concat();
        let key = |info: &[u8]| hkdf32(&salt, &self.keys.pair_key, info);
        Session { ni, nr, auth: self.keys.auth_key, i2r: key(b"i2r"), r2i: key(b"r2i"), post_quantum: false }
    }

    fn session_v2(&self, ni: [u8; 16], nr: [u8; 16], x: &Exchange, secret: &HybridSecret) -> Session {
        let (i, r) = self.ids();
        let th = sha256(&[b"winfer-connect-hs-v2", i, r, &ni, x.ei, x.k, &nr, x.er, x.c]);
        let ikm = [&secret[..], &self.keys.pair_key].concat();
        let key = |info: &[u8]| hkdf32(&th, &ikm, info);
        Session { ni, nr, auth: key(b"auth"), i2r: key(b"i2r"), r2i: key(b"r2i"), post_quantum: true }
    }

    /// The proof of the side `label` ("resp" or "init") names.
    fn proof(&self, s: &Session, label: &[u8]) -> String {
        let (i, r) = self.ids();
        b64(&hmac(&s.auth, &[label, &s.ni, &s.nr, i, r]))
    }

    fn check(&self, s: &Session, label: &[u8], msg: &Value) -> Result<(), HsError> {
        let (i, r) = self.ids();
        let m = unb64(msg["m"].as_str().unwrap_or_default()).ok_or(HsError::Malformed)?;
        if hmac_verify(&s.auth, &[label, &s.ni, &s.nr, i, r], &m) { Ok(()) } else { Err(HsError::BadProof) }
    }

    fn channel(&self, s: &Session) -> Channel {
        let mut channel = match self.role {
            Role::Initiator => Channel::new(&s.i2r, &s.r2i),
            Role::Responder => Channel::new(&s.r2i, &s.i2r),
        };
        channel.post_quantum = s.post_quantum;
        channel
    }

    fn check_peer(&self, msg: &Value) -> Result<(), HsError> {
        if msg["i"].as_str() == Some(self.peer.as_str()) { Ok(()) } else { Err(HsError::WrongPeer) }
    }

    pub fn on_message(&mut self, msg: &Value) -> Result<Step, HsError> {
        fn fixed<const N: usize>(v: &Value) -> Result<[u8; N], HsError> {
            unb64_n(v.as_str().unwrap_or_default()).ok_or(HsError::Malformed)
        }
        let bytes = |v: &Value| unb64(v.as_str().unwrap_or_default()).ok_or(HsError::Malformed);
        match (msg["t"].as_str(), self.role) {
            (Some("hs0"), Role::Initiator) => Ok(Step { reply: Some(self.start()), channel: None }),
            (Some("hs1"), Role::Responder) => {
                self.check_peer(msg)?;
                // A new hs1 always restarts: the initiator reconnected.
                let ni = fixed(&msg["n"])?;
                let mut nr = random::<16>();
                let mut hs2 = json!({"t": "hs2", "v": VERSION, "i": self.me});
                let session = if msg["k"].is_null() {
                    nr[8..].copy_from_slice(KNOWS_V2);
                    self.session_v1(ni, nr)
                } else {
                    let (ei, k) = (fixed(&msg["e"])?, bytes(&msg["k"])?);
                    let answer = HybridAnswer::to(&ei, &k).ok_or(HsError::Malformed)?;
                    hs2["e"] = json!(b64(&answer.x25519_public));
                    hs2["c"] = json!(b64(&answer.ciphertext));
                    self.session_v2(ni, nr, &Exchange { ei: &ei, k: &k, er: &answer.x25519_public, c: &answer.ciphertext }, &answer.secret)
                };
                hs2["n"] = json!(b64(&nr));
                hs2["m"] = json!(self.proof(&session, b"resp"));
                self.state = State::Answered(session);
                Ok(Step { reply: Some(hs2), channel: None })
            }
            (Some("hs2"), Role::Initiator) => {
                // Stays until an answer checks out: one to an earlier hs1 can still come in first.
                let State::Sent(sent) = &self.state else { return Err(HsError::Unexpected) };
                let (ni, key) = &**sent;
                self.check_peer(msg)?;
                let nr = fixed::<16>(&msg["n"])?;
                let session = if msg["c"].is_null() {
                    self.session_v1(*ni, nr)
                } else {
                    let (er, c) = (fixed(&msg["e"])?, bytes(&msg["c"])?);
                    let secret = key.open(&er, &c).ok_or(HsError::Malformed)?;
                    self.session_v2(*ni, nr, &Exchange { ei: &key.x25519_public, k: &key.kem_public, er: &er, c: &c }, &secret)
                };
                self.check(&session, b"resp", msg)?;
                if !session.post_quantum && nr.ends_with(KNOWS_V2) {
                    return Err(HsError::Downgraded);
                }
                let m = self.proof(&session, b"init");
                let channel = self.channel(&session);
                self.state = State::Idle;
                Ok(Step { reply: Some(json!({"t": "hs3", "m": m})), channel: Some(channel) })
            }
            (Some("hs3"), Role::Responder) => {
                let State::Answered(session) = &self.state else { return Err(HsError::Unexpected) };
                self.check(session, b"init", msg)?;
                let channel = self.channel(session);
                self.state = State::Idle;
                Ok(Step { reply: None, channel: Some(channel) })
            }
            _ => Err(HsError::Unexpected),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wire::{Frame, parse};

    const A: &str = "AAAAAAAAAAAAAAAAAAAAAA";
    const B: &str = "BBBBBBBBBBBBBBBBBBBBBB";

    fn pair(key: [u8; 32]) -> (Handshake, Handshake) {
        (Handshake::new(A, B, PairKeys::derive(&key)), Handshake::new(B, A, PairKeys::derive(&key)))
    }

    fn run(i: &mut Handshake, r: &mut Handshake) -> (Channel, Channel) {
        let hs1 = i.start();
        assert_eq!(r.start(), json!({"t": "hs0"}));
        let hs2 = r.on_message(&hs1).unwrap().reply.unwrap();
        let step = i.on_message(&hs2).unwrap();
        let ci = step.channel.unwrap();
        let cr = r.on_message(&step.reply.unwrap()).unwrap().channel.unwrap();
        (ci, cr)
    }

    fn open(ch: &mut Channel, frame: &str) -> Vec<u8> {
        let Some(Frame::Data(d)) = parse(frame) else { panic!() };
        ch.open(&d).unwrap().unwrap()
    }

    #[test]
    fn establishes_both_directions() {
        let (mut i, mut r) = pair([9; 32]);
        assert_eq!(i.role, Role::Initiator);
        let (mut ci, mut cr) = run(&mut i, &mut r);
        let f = ci.seal(b"to responder");
        assert_eq!(open(&mut cr, &f[0]), b"to responder");
        let f = cr.seal(b"to initiator");
        assert_eq!(open(&mut ci, &f[0]), b"to initiator");
    }

    #[test]
    fn wrong_pairing_key_fails() {
        let mut i = Handshake::new(A, B, PairKeys::derive(&[1; 32]));
        let mut r = Handshake::new(B, A, PairKeys::derive(&[2; 32]));
        let hs2 = r.on_message(&i.start()).unwrap().reply.unwrap();
        assert_eq!(i.on_message(&hs2).err(), Some(HsError::BadProof));
    }

    #[test]
    fn replayed_handshake_gets_nowhere() {
        let (mut i, mut r) = pair([9; 32]);
        let hs1 = i.start();
        let hs2 = r.on_message(&hs1).unwrap().reply.unwrap();
        let hs3 = i.on_message(&hs2).unwrap().reply.unwrap();
        r.on_message(&hs3).unwrap();
        // An attacker replays the old hs1 and hs3: the responder's fresh nonce breaks the old proof.
        r.on_message(&hs1).unwrap();
        assert_eq!(r.on_message(&hs3).err(), Some(HsError::BadProof));
    }

    #[test]
    fn responder_can_ask_for_a_handshake() {
        let (mut i, mut r) = pair([9; 32]);
        let hs1 = i.on_message(&r.start()).unwrap().reply.unwrap();
        assert_eq!(hs1["t"], "hs1");
        assert!(r.on_message(&hs1).unwrap().reply.is_some());
    }

    /// An instance from before version 2: the messages it sent and what it made of the answers.
    struct Old {
        keys: PairKeys,
        ni: [u8; 16],
        nr: [u8; 16],
    }

    impl Old {
        fn new(key: [u8; 32]) -> Old {
            Old { keys: PairKeys::derive(&key), ni: random(), nr: random() }
        }

        fn mac(&self, label: &[u8]) -> [u8; 32] {
            hmac(&self.keys.auth_key, &[label, &self.ni, &self.nr, A.as_bytes(), B.as_bytes()])
        }

        fn channel_keys(&self) -> ([u8; 32], [u8; 32]) {
            let salt = [self.ni, self.nr].concat();
            (hkdf32(&salt, &self.keys.pair_key, b"i2r"), hkdf32(&salt, &self.keys.pair_key, b"r2i"))
        }
    }

    #[test]
    fn is_post_quantum_between_new_instances() {
        let (mut i, mut r) = pair([9; 32]);
        let (ci, cr) = run(&mut i, &mut r);
        assert!(ci.post_quantum && cr.post_quantum);
    }

    #[test]
    fn the_pairing_key_alone_opens_nothing() {
        // Someone with the pairing key and the recording derives what version 1 would have used.
        let (mut i, mut r) = pair([9; 32]);
        let hs1 = i.start();
        let hs2 = r.on_message(&hs1).unwrap().reply.unwrap();
        let mut ci = i.on_message(&hs2).unwrap().channel.unwrap();
        let mut old = Old::new([9; 32]);
        (old.ni, old.nr) = (unb64_n(hs1["n"].as_str().unwrap()).unwrap(), unb64_n(hs2["n"].as_str().unwrap()).unwrap());
        let (i2r, r2i) = old.channel_keys();
        let Some(Frame::Data(d)) = parse(&ci.seal(b"secret")[0]) else { panic!() };
        assert!(Channel::new(&r2i, &i2r).open(&d).is_err());
    }

    #[test]
    fn talks_to_an_old_responder() {
        let mut i = Handshake::new(A, B, PairKeys::derive(&[9; 32]));
        let mut old = Old::new([9; 32]);
        old.ni = unb64_n(i.start()["n"].as_str().unwrap()).unwrap();
        let step = i.on_message(&json!({"t": "hs2", "v": 1, "i": B, "n": b64(&old.nr), "m": b64(&old.mac(b"resp"))})).unwrap();
        assert_eq!(step.reply.unwrap()["m"], b64(&old.mac(b"init")));
        let mut ci = step.channel.unwrap();
        assert!(!ci.post_quantum);
        let (i2r, r2i) = old.channel_keys();
        assert_eq!(open(&mut Channel::new(&r2i, &i2r), &ci.seal(b"hi")[0]), b"hi");
    }

    #[test]
    fn talks_to_an_old_initiator() {
        let mut r = Handshake::new(B, A, PairKeys::derive(&[9; 32]));
        let mut old = Old::new([9; 32]);
        let hs2 = r.on_message(&json!({"t": "hs1", "v": 1, "i": A, "n": b64(&old.ni)})).unwrap().reply.unwrap();
        old.nr = unb64_n(hs2["n"].as_str().unwrap()).unwrap();
        assert_eq!(hs2["m"], b64(&old.mac(b"resp")));
        let mut cr = r.on_message(&json!({"t": "hs3", "m": b64(&old.mac(b"init"))})).unwrap().channel.unwrap();
        assert!(!cr.post_quantum);
        let (i2r, r2i) = old.channel_keys();
        assert_eq!(open(&mut Channel::new(&i2r, &r2i), &cr.seal(b"hi")[0]), b"hi");
    }

    fn without(msg: &Value, fields: &[&str]) -> Value {
        let mut msg = msg.clone();
        for f in fields {
            msg.as_object_mut().unwrap().remove(*f);
        }
        msg
    }

    #[test]
    fn stripping_the_new_fields_is_noticed() {
        // From hs1: the responder falls back to version 1, and its nonce says it needn't have.
        let (mut i, mut r) = pair([9; 32]);
        let hs2 = r.on_message(&without(&i.start(), &["e", "k"])).unwrap().reply.unwrap();
        assert_eq!(i.on_message(&hs2).err(), Some(HsError::Downgraded));
        // Hiding that breaks the proof.
        let mut hidden = hs2.clone();
        hidden["n"] = json!(b64(&random::<16>()));
        assert_eq!(i.on_message(&hidden).err(), Some(HsError::BadProof));
        // From hs2: its proof is version 2's.
        let (mut i, mut r) = pair([9; 32]);
        let hs2 = r.on_message(&i.start()).unwrap().reply.unwrap();
        assert_eq!(i.on_message(&without(&hs2, &["e", "c"])).err(), Some(HsError::BadProof));
    }

    #[test]
    fn swapped_keys_are_noticed() {
        let theirs = HybridKey::new();
        for (field, value) in [("e", b64(&theirs.x25519_public)), ("k", b64(&theirs.kem_public))] {
            let (mut i, mut r) = pair([9; 32]);
            let mut hs1 = i.start();
            hs1[field] = json!(value);
            let hs2 = r.on_message(&hs1).unwrap().reply.unwrap();
            assert_eq!(i.on_message(&hs2).err(), Some(HsError::BadProof), "{field} of hs1");
        }
        for field in ["e", "c"] {
            let (mut i, mut r) = pair([9; 32]);
            let hs1 = i.start();
            let mut hs2 = r.on_message(&hs1).unwrap().reply.unwrap();
            hs2[field] = r.on_message(&hs1).unwrap().reply.unwrap()[field].clone();
            assert_eq!(i.on_message(&hs2).err(), Some(HsError::BadProof), "{field} of hs2");
        }
    }

    #[test]
    fn malformed_keys_are_refused() {
        let (mut i, mut r) = pair([9; 32]);
        let hs1 = i.start();
        for (field, value) in [("e", json!("AAAA")), ("e", Value::Null), ("k", json!("AAAA")), ("k", json!(7))] {
            let mut bad = hs1.clone();
            bad[field] = value;
            assert_eq!(r.on_message(&bad).err(), Some(HsError::Malformed), "{field}");
        }
        let mut hs2 = r.on_message(&hs1).unwrap().reply.unwrap();
        hs2["c"] = json!("AAAA");
        assert_eq!(i.on_message(&hs2).err(), Some(HsError::Malformed));
    }

    #[test]
    fn a_late_answer_doesnt_spoil_the_next() {
        // Both connect at once: the initiator starts, then the responder's hs0 makes it start again.
        let (mut i, mut r) = pair([9; 32]);
        let first = i.start();
        let second = i.on_message(&r.start()).unwrap().reply.unwrap();
        let late = r.on_message(&first).unwrap().reply.unwrap();
        let hs2 = r.on_message(&second).unwrap().reply.unwrap();
        assert_eq!(i.on_message(&late).err(), Some(HsError::BadProof));
        let step = i.on_message(&hs2).unwrap();
        assert!(r.on_message(&step.reply.unwrap()).unwrap().channel.is_some());
    }

    #[test]
    fn rejects_other_instances() {
        let (mut i, _) = pair([9; 32]);
        let mut stranger = Handshake::new("DDDDDDDDDDDDDDDDDDDDDD", "CCCCCCCCCCCCCCCCCCCCCC", PairKeys::derive(&[9; 32]));
        assert_eq!(stranger.on_message(&i.start()).err(), Some(HsError::WrongPeer));
    }
}
