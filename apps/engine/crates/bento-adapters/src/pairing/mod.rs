//! Port of `bento/adapters/pairing/`.
//!
//! Pairing relay client (WebSocket) for the relay contract in `docs/api/pairing-relay-contract.md`.
pub mod frames;
pub mod relay;

pub use relay::{WebSocketPairingChannel, WebSocketPairingRelay, WebSocketPairingRelayOptions};
