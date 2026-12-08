//! Port of `bento/infrastructure`. Module tree mirrors the Python package 1:1 (docs/architecture/rust-migration.md).
#![allow(dead_code, unused_imports, unused_variables)]

pub mod db;
pub mod embedding_setup;
pub mod loopback;
pub mod models;
pub mod mtproto;
pub mod parent_watch;
pub mod runtime;
pub mod services;
pub mod settings;
pub mod storage;
pub mod storage_pipeline;
