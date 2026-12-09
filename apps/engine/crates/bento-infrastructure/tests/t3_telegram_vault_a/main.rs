//! Telegram vault tests (part A): account sign-in, removed-device status,
//! and the vault blob store (personal and shared spaces). Each device has its own temporary SQLite catalog and key
//! store over one fake Telegram cloud directory; nothing touches the network.

mod account_service;
mod blob_store_spaces;
mod remote_blob_store;
mod removed_device_status;
mod support;
