//! Test helpers for the security adapters: the Python `DeterministicRandom`, blob patterns and conformance vectors.

use std::sync::{Arc, Mutex};

use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::security::primitives::RandomBytes;

/// Reproducible byte stream: `SHA-256(seed || u64 BE counter)` blocks consumed in order.
///
/// Byte-identical to `DeterministicRandom` in `apps/api/tests/unit/security/crypto_support.py` and
/// `apps/api/scripts/export_conformance.py`, so Rust and Python draw the same "random" values in the same order.
pub fn deterministic_random(seed: &[u8]) -> RandomBytes {
    let seed = seed.to_vec();
    let state = Mutex::new((0u64, Vec::<u8>::new()));
    Arc::new(move |size: usize| {
        let mut guard = state.lock().unwrap();
        let (counter, buffer) = &mut *guard;
        while buffer.len() < size {
            let mut hasher = Sha256::new();
            hasher.update(&seed);
            hasher.update(counter.to_be_bytes());
            buffer.extend_from_slice(&hasher.finalize());
            *counter += 1;
        }
        buffer.drain(..size).collect()
    })
}

/// Plaintext of every blob vector: `i % 251`.
pub fn pattern(size: usize) -> Vec<u8> {
    (0..size).map(|index| (index % 251) as u8).collect()
}

pub fn flip_bit(data: &[u8], bit: usize) -> Vec<u8> {
    let mut mutated = data.to_vec();
    mutated[bit / 8] ^= 1 << (bit % 8);
    mutated
}

/// `apps/engine/conformance/<name>`, exported from the Python reference by `apps/api/scripts/export_conformance.py`.
pub fn load(name: &str) -> Value {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../conformance")
        .join(name);
    let text = std::fs::read_to_string(&path).unwrap_or_else(|error| panic!("{}: {error}", path.display()));
    serde_json::from_str(&text).unwrap()
}

/// Decode a hex string JSON value.
pub fn unhex(value: &Value) -> Vec<u8> {
    hex::decode(value.as_str().expect("hex string")).expect("valid hex")
}

pub fn sha256_hex(data: &[u8]) -> String {
    hex::encode(Sha256::digest(data))
}

#[test]
fn deterministic_random_matches_python_counter_mode() {
    let random = deterministic_random(b"seed");
    let first = random(10);
    let second = random(30);
    let mut expected = Vec::new();
    for counter in 0u64..2 {
        let mut hasher = Sha256::new();
        hasher.update(b"seed");
        hasher.update(counter.to_be_bytes());
        expected.extend_from_slice(&hasher.finalize());
    }
    assert_eq!([first, second].concat(), expected[..40]);
}
