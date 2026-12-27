//! Pairing relay client (WebSocket) for the relay contract in `docs/api/pairing-relay-contract.md`.
pub mod frames;
pub mod mailbox;
pub mod relay;

pub use mailbox::HttpPhoneMailbox;
pub use relay::{WebSocketPairingChannel, WebSocketPairingRelay, WebSocketPairingRelayOptions};
