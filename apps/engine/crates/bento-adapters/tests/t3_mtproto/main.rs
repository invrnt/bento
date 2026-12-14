//! MTProto adapter tests: the Telethon session formats, the
//! MTProto part layout, and the session/account behaviour that needs no Telegram connection.
//!
//! The adapters talk to a
//! concrete grammers client with no TL-level seam, so the flows that need Telegram's answers are covered by their
//! pure helpers (unit tests next to the code) and, at the port level, by the fake Telegram backend; what is
//! covered here is everything observable without a connection. Nothing here touches the network.

mod account_offline;
mod part_layout;
mod session_codec;
mod session_offline;
mod support;
mod upload_pool;
