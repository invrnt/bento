//! Port of `bento/adapters/android/`.
//!
//! Android adapters: ports implemented by calling the Kotlin host bridges (`architecture/android-runtime.md` §5).
//!
//! Bridges are passed in as trait objects (`engine.configure(config)["bridges"]`, implemented by the FFI layer over
//! the Kotlin objects), so nothing here looks Java classes up by name and tests inject plain Rust fakes with the
//! same methods. Only this module and `bento-ffi` may touch host bridge objects.
pub mod bridge;
pub mod conditions;
pub mod content_imports;
pub mod host;
pub mod media_store;
pub mod media_tools;
pub mod notifier;
pub mod ocr_mlkit;
pub mod time_zone;
