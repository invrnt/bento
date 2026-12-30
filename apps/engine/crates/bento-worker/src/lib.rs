//! The worker: job dispatch, handlers and the worker runtime.
#![allow(dead_code, unused_imports, unused_variables)]

pub mod dispatch;
pub mod handlers_models;
#[path = "main.rs"]
pub mod main_module;
pub mod people;
pub mod runtime;
pub mod smart_search;
pub mod spaces;
pub mod storage_pipeline;
pub mod sync_loop;
pub mod telegram;
