//! Port of `bento/interfaces/worker`. Module tree mirrors the Python package 1:1 (docs/architecture/rust-migration.md).
#![allow(dead_code, unused_imports, unused_variables)]

pub mod dispatch;
pub mod handlers_models;
#[path = "main.rs"]
pub mod main_module;
pub mod runtime;
pub mod smart_search;
pub mod storage_pipeline;
pub mod sync_loop;
pub mod telegram;
