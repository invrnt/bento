//! Folder backup, storage pipeline, trash, and activity adapters (SQLite,
//! filesystem, notify).
pub mod activity;
pub mod media;
pub mod pipeline;
pub mod repositories;
pub mod scanner;
pub(crate) mod sql;
pub mod staging;
pub mod suggestions;
pub mod trash;
pub mod watcher;

#[cfg(test)]
mod rules_tests;
