//! Generates the Kotlin bindings for the Android app: `cargo run -p bento-ffi --features bindgen --bin uniffi-bindgen
//! -- generate --library <libbento_ffi.so> --language kotlin --out-dir <dir>` (apps/android/core/engine runs it).
fn main() {
    uniffi::uniffi_bindgen_main()
}
