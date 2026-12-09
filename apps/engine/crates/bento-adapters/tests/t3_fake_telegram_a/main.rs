//! The fake Telegram backend (account, chats, faults, multiprocess, vault). Independent devices are separate
//! sessions over one shared cloud directory.

mod fake_account;
mod fake_chats;
mod fake_faults;
mod fake_multiprocess;
mod fake_vault;
mod support;
