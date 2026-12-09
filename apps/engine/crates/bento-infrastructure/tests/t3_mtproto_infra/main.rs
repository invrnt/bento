//! MTProto infrastructure tests: idempotent part sends through
//! the vault blob store, the transfer lanes and the per-process Telegram runtime. Everything runs on the fake
//! Telegram backend; nothing touches the network.

mod idempotent_send;
mod support;
mod transfer_and_runtime;
