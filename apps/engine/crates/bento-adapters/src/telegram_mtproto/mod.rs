//! Telegram over MTProto with grammers 0.12, compatible with the Telethon 1.x session format.
pub mod account;
pub mod chats;
pub mod client;
pub mod errors;
pub mod fast_upload;
mod liveness;
pub mod media;
pub mod messages;
pub mod parts;
pub mod session;
pub mod session_string;
pub mod space_channels;
pub mod spaces;
pub mod transport;
pub mod upload;
pub mod vault_state;
