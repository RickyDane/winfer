//! Who may talk to the helper: the decision on a connecting process (same user, and in bundled
//! builds the winfer app's own code signature, read from the peer's audit token) and the
//! handshake with the per-launch secret the app handed over at spawn. Pure; the facts come from
//! `macos::peer_facts`.

use crate::proto::{PROTOCOL, Request, Response};

/// What the OS says about the process on the other end of a connection.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PeerFacts {
    pub uid: u32,
    pub pid: i32,
    pub signature: Signature,
}

/// The peer's code signature against the winfer app's designated requirement.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Signature {
    /// It is the app this helper was shipped in.
    Matches,
    /// Signed otherwise (or not at all): a shell, an agent, another app.
    Mismatch(String),
    /// Not checked: the helper isn't inside an app bundle (dev builds), or the check failed.
    Unchecked(String),
}

/// What a peer must be.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PeerRules {
    /// The helper's own user.
    pub uid: u32,
    /// Bundled builds: the peer must be the containing app, by its code signature.
    pub require_signature: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PeerError {
    OtherUser,
    WrongSignature(String),
    Unverifiable(String),
    /// The first frame wasn't a hello.
    NoHello,
    BadSecret,
    Protocol(u32),
}

impl std::fmt::Display for PeerError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::OtherUser => f.write_str("another user's process"),
            Self::WrongSignature(s) => write!(f, "not the winfer app ({s})"),
            Self::Unverifiable(s) => write!(f, "couldn't verify the caller ({s})"),
            Self::NoHello => f.write_str("expected a hello first"),
            Self::BadSecret => f.write_str("wrong secret"),
            Self::Protocol(p) => write!(f, "protocol {p}, expected {PROTOCOL}"),
        }
    }
}

/// Whether a connecting process may go on to the handshake.
pub fn admit(peer: &PeerFacts, rules: &PeerRules) -> Result<(), PeerError> {
    if peer.uid != rules.uid {
        return Err(PeerError::OtherUser);
    }
    match &peer.signature {
        Signature::Matches => Ok(()),
        Signature::Mismatch(why) => Err(PeerError::WrongSignature(why.clone())),
        Signature::Unchecked(_) if !rules.require_signature => Ok(()),
        Signature::Unchecked(why) => Err(PeerError::Unverifiable(why.clone())),
    }
}

/// A fresh per-launch secret (256 bits, hex).
pub fn new_secret() -> String {
    format!("{:032x}{:032x}", rand::random::<u128>(), rand::random::<u128>())
}

/// Compares in time independent of where the first difference is.
fn same(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// What to do with a frame.
#[derive(Debug, PartialEq)]
pub enum Gate {
    /// Answer it directly (the handshake).
    Reply(Response),
    /// Authenticated: route it.
    Pass(Request),
    /// Answer and hang up.
    Close(Response),
}

/// One connection's handshake: nothing but a hello with the right secret until it succeeded.
#[derive(Debug)]
pub struct Session {
    secret: String,
    ready: bool,
}

impl Session {
    pub fn new(secret: &str) -> Self {
        Self { secret: secret.to_string(), ready: false }
    }

    pub fn ready(&self) -> bool {
        self.ready
    }

    pub fn gate(&mut self, req: Request) -> Gate {
        if self.ready {
            return match req {
                Request::Hello { .. } => Gate::Close(Response::Error { message: "already greeted".into() }),
                req => Gate::Pass(req),
            };
        }
        let error = match req {
            Request::Hello { protocol, .. } if protocol != PROTOCOL => PeerError::Protocol(protocol),
            Request::Hello { secret, .. } if same(&secret, &self.secret) => {
                self.ready = true;
                return Gate::Reply(Response::Welcome { protocol: PROTOCOL, version: env!("CARGO_PKG_VERSION").into() });
            }
            Request::Hello { .. } => PeerError::BadSecret,
            _ => PeerError::NoHello,
        };
        Gate::Close(Response::Error { message: error.to_string() })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn peer(uid: u32, signature: Signature) -> PeerFacts {
        PeerFacts { uid, pid: 42, signature }
    }

    #[test]
    fn bundled_helpers_take_only_the_signed_app() {
        let rules = PeerRules { uid: 501, require_signature: true };
        assert_eq!(admit(&peer(501, Signature::Matches), &rules), Ok(()));
        assert_eq!(admit(&peer(502, Signature::Matches), &rules), Err(PeerError::OtherUser));
        // A shell or agent started by winfer runs as the same user but isn't winfer's code.
        assert!(matches!(admit(&peer(501, Signature::Mismatch("/bin/zsh".into())), &rules), Err(PeerError::WrongSignature(_))));
        assert!(matches!(admit(&peer(501, Signature::Unchecked("no audit token".into())), &rules), Err(PeerError::Unverifiable(_))));
    }

    #[test]
    fn dev_helpers_rely_on_the_secret() {
        let rules = PeerRules { uid: 501, require_signature: false };
        assert_eq!(admit(&peer(501, Signature::Unchecked("not bundled".into())), &rules), Ok(()));
        // A signature that is checked and wrong still loses.
        assert!(admit(&peer(501, Signature::Mismatch("x".into())), &rules).is_err());
        assert_eq!(admit(&peer(0, Signature::Unchecked("x".into())), &rules), Err(PeerError::OtherUser));
    }

    #[test]
    fn handshake_needs_the_secret_first() {
        let secret = new_secret();
        assert_eq!(secret.len(), 64);
        let mut s = Session::new(&secret);
        assert!(matches!(s.gate(Request::Status), Gate::Close(_)));
        let mut s = Session::new(&secret);
        assert!(matches!(s.gate(Request::Hello { secret: "nope".into(), protocol: PROTOCOL }), Gate::Close(_)));
        assert!(!s.ready());
        let mut s = Session::new(&secret);
        assert!(matches!(s.gate(Request::Hello { secret: secret.clone(), protocol: PROTOCOL + 1 }), Gate::Close(_)));
        let mut s = Session::new(&secret);
        assert!(matches!(s.gate(Request::Hello { secret: secret.clone(), protocol: PROTOCOL }), Gate::Reply(Response::Welcome { .. })));
        assert!(s.ready());
        assert_eq!(s.gate(Request::Status), Gate::Pass(Request::Status));
        assert!(matches!(s.gate(Request::Hello { secret, protocol: PROTOCOL }), Gate::Close(_)));
    }

    #[test]
    fn secrets_compare_fully() {
        assert!(same("abc", "abc"));
        assert!(!same("abc", "abd"));
        assert!(!same("abc", "abcd"));
        assert!(!same("", "a"));
    }
}
