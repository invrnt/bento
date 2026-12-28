//! The `bento` CLI and the desktop sidecar launcher.
#![allow(dead_code, unused_imports, unused_variables)]

pub mod __main__;
pub mod app;
pub mod catalog;
#[cfg(test)]
mod cli_tests;
pub mod client;
pub mod commands;
pub mod completion;
pub mod context;
pub mod daemon;
pub mod desktop;
pub mod errors;
pub mod i18n;
pub mod local_files;
#[path = "main.rs"]
pub mod main_module;
pub mod output;
pub mod paths;
pub mod profiles;
pub mod qr;
pub mod target;
pub mod transfer;
pub mod webdav;
