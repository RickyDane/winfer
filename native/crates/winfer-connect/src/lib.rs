//! Winfer Connect: pairing, encryption and transports between winfer instances
//! (docs/connect/protocol.md). Free of GPUI so the desktop app and headless `winferd` share it.

pub mod caps;
pub mod compact;
pub mod crypto;
pub mod handshake;
pub mod keys;
pub mod lan;
pub mod link;
pub mod manager;
pub mod pairing;
pub mod peers;
/// Shared with the phones' connections.
#[path = "../../../../src-tauri/src/mobile/pulse.rs"]
mod pulse;
pub mod store;
pub mod tls;
pub mod transport;
pub mod wire;

pub use manager::{Connect, Event, LinkAsk, Linkable, Linking, PairStatus, PeerView, Status};
