//! Port of `bento/interfaces/android`. Module tree mirrors the Python package 1:1 (docs/architecture/rust-migration.md).
#![allow(dead_code, unused_imports, unused_variables)]
// uniffi's generated scaffolding uses #[unsafe(no_mangle)].
#![allow(unsafe_code)]

uniffi::setup_scaffolding!();

pub mod engine;
pub mod redaction;
pub mod server_proof;
