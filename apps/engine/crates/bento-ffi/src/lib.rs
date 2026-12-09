//! The embedded engine for Android, exported to Kotlin through uniffi.
#![allow(dead_code, unused_imports, unused_variables)]
// uniffi's generated scaffolding uses #[unsafe(no_mangle)].
#![allow(unsafe_code)]

uniffi::setup_scaffolding!();

pub mod engine;
pub mod redaction;
pub mod server_proof;
