//! What a paired instance can do beyond the base protocol: each side says so in a `hello {caps}`
//! message after its link comes up. Peers that never send one have none.

use crate::pairing::Kind;
use serde_json::{Value, json};

/// Jarvis's memory sync (`mem.hello`, `mem.delta`, `mem.ack`).
pub const MEMORY: &str = "memory";

/// The `hello` advertising `caps`.
pub fn hello(caps: &[&str]) -> Value {
    json!({ "t": "hello", "caps": caps })
}

pub fn has(hello: &Value, cap: &str) -> bool {
    hello["caps"].as_array().is_some_and(|c| c.iter().any(|v| v.as_str() == Some(cap)))
}

/// Whether memory syncs with a peer: only paired desktops the user left switched on, never servers.
pub fn syncs_memory(peer: Kind, switched_on: bool) -> bool {
    peer == Kind::Desktop && switched_on
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hello_carries_caps() {
        assert!(has(&hello(&[MEMORY]), MEMORY));
        assert!(!has(&hello(&[]), MEMORY));
        assert!(!has(&json!({ "t": "hello" }), MEMORY));
    }

    #[test]
    fn memory_never_syncs_to_servers() {
        assert!(syncs_memory(Kind::Desktop, true));
        assert!(!syncs_memory(Kind::Desktop, false));
        assert!(!syncs_memory(Kind::Server, true));
    }
}
