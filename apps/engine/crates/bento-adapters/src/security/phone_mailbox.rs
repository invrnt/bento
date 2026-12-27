//! Phone-mailbox keys (`docs/architecture/telegram-first.md` § Phone sign-in).
//!
//! bucket = hex(SHA-256("bento/v1/phone-mailbox/bucket\0" || digits)[0..2])
//! key    = PBKDF2-HMAC-SHA256(digits, salt = "bento/v1/phone-mailbox/key", 200 000 iterations, 32 bytes)
//! sealed = base64url(nonce 12B || AES-256-GCM(key, nonce, plaintext, aad = "bento/v1/phone-mailbox/" || bucket))
//!
//! A phone number has little entropy: whoever holds a sealed request and its bucket can try every number in the
//! bucket. The stretching makes that cost hours instead of seconds; requests also only live ten minutes.

use std::collections::HashMap;

use ::aes_gcm::Aes256Gcm;
use ::aes_gcm::aead::{Aead, KeyInit, Payload};
use parking_lot::Mutex;
use sha2::{Digest, Sha256};
use zeroize::Zeroizing;

use bento_domain::errors::DomainError;
use bento_domain::sync_codec::b64url_encode;
use bento_ports::security::PhoneMailboxCryptoPort;

use crate::security::primitives::{b64url_decode, hmac_sha256, os_random, validation_failed};

const BUCKET_PREFIX: &[u8] = b"bento/v1/phone-mailbox/bucket\0";
const KEY_SALT: &[u8] = b"bento/v1/phone-mailbox/key";
const AAD_PREFIX: &str = "bento/v1/phone-mailbox/";
pub const KEY_ITERATIONS: u32 = 200_000;
const NONCE_BYTES: usize = 12;

/// Digits only; the same number typed with spaces, `+` or dashes gives the same mailbox.
pub fn phone_digits(phone: &str) -> String {
    phone.chars().filter(char::is_ascii_digit).collect()
}

/// PBKDF2-HMAC-SHA256 with one output block (32 bytes).
fn pbkdf2_sha256(password: &[u8], salt: &[u8], iterations: u32) -> [u8; 32] {
    let mut message = salt.to_vec();
    message.extend_from_slice(&1u32.to_be_bytes());
    let mut block = hmac_sha256(password, &message);
    let mut out = [0u8; 32];
    out.copy_from_slice(&block);
    for _ in 1..iterations {
        block = hmac_sha256(password, &block);
        for (slot, byte) in out.iter_mut().zip(&block) {
            *slot ^= byte;
        }
    }
    out
}

/// Keys are derived once per number and process.
#[derive(Default)]
pub struct PhoneMailboxCrypto {
    iterations: u32,
    keys: Mutex<HashMap<String, Zeroizing<[u8; 32]>>>,
}

impl PhoneMailboxCrypto {
    pub fn new() -> Self {
        Self::with_iterations(KEY_ITERATIONS)
    }

    /// Fewer iterations, for tests only.
    pub fn with_iterations(iterations: u32) -> Self {
        Self {
            iterations: iterations.max(1),
            keys: Mutex::new(HashMap::new()),
        }
    }

    fn key(&self, digits: &str) -> Zeroizing<[u8; 32]> {
        if let Some(key) = self.keys.lock().get(digits) {
            return key.clone();
        }
        let key = Zeroizing::new(pbkdf2_sha256(digits.as_bytes(), KEY_SALT, self.iterations));
        self.keys.lock().insert(digits.to_owned(), key.clone());
        key
    }
}

impl PhoneMailboxCryptoPort for PhoneMailboxCrypto {
    fn bucket(&self, phone: &str) -> String {
        let mut hasher = Sha256::new();
        hasher.update(BUCKET_PREFIX);
        hasher.update(phone_digits(phone).as_bytes());
        hex::encode(&hasher.finalize()[..2])
    }

    fn seal(&self, phone: &str, plaintext: &[u8]) -> Result<String, DomainError> {
        let digits = phone_digits(phone);
        if digits.len() < 6 {
            return Err(validation_failed("Invalid phone number"));
        }
        let key = self.key(&digits);
        let cipher = Aes256Gcm::new_from_slice(key.as_ref()).map_err(|_| validation_failed("Invalid key"))?;
        let nonce = os_random()(NONCE_BYTES);
        let aad = format!("{AAD_PREFIX}{}", self.bucket(&digits));
        let ciphertext = cipher
            .encrypt(
                <&::aes_gcm::aead::Nonce<Aes256Gcm>>::try_from(nonce.as_slice())
                    .map_err(|_| validation_failed("Invalid nonce"))?,
                Payload {
                    msg: plaintext,
                    aad: aad.as_bytes(),
                },
            )
            .map_err(|_| validation_failed("Could not seal the request"))?;
        let mut sealed = nonce;
        sealed.extend_from_slice(&ciphertext);
        Ok(b64url_encode(&sealed))
    }

    fn open(&self, phone: &str, sealed: &str) -> Option<Vec<u8>> {
        let digits = phone_digits(phone);
        let bytes = b64url_decode(sealed).ok()?;
        if bytes.len() <= NONCE_BYTES + 16 || digits.len() < 6 {
            return None;
        }
        let key = self.key(&digits);
        let cipher = Aes256Gcm::new_from_slice(key.as_ref()).ok()?;
        let aad = format!("{AAD_PREFIX}{}", self.bucket(&digits));
        cipher
            .decrypt(
                <&::aes_gcm::aead::Nonce<Aes256Gcm>>::try_from(&bytes[..NONCE_BYTES]).ok()?,
                Payload {
                    msg: &bytes[NONCE_BYTES..],
                    aad: aad.as_bytes(),
                },
            )
            .ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pbkdf2_matches_rfc7914_vector() {
        // RFC 7914 §11: PBKDF2-HMAC-SHA256("passwd", "salt", c = 1), first 32 bytes.
        assert_eq!(
            hex::encode(pbkdf2_sha256(b"passwd", b"salt", 1)),
            "55ac046e56e3089fec1691c22544b605f94185216dde0465e68b9d57c20dacbc"
        );
    }

    #[test]
    fn bucket_ignores_formatting_and_is_16_bits() {
        let crypto = PhoneMailboxCrypto::with_iterations(10);
        let bucket = crypto.bucket("+57 300 123 4567");
        assert_eq!(bucket, crypto.bucket("573001234567"));
        assert_eq!(bucket.len(), 4);
        assert!(bucket.chars().all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()));
    }

    #[test]
    fn only_the_same_number_opens_a_request() {
        let crypto = PhoneMailboxCrypto::with_iterations(10);
        let sealed = crypto.seal("+57 300 123 4567", b"hello").unwrap();
        assert_eq!(crypto.open("573001234567", &sealed).as_deref(), Some(&b"hello"[..]));
        assert_eq!(crypto.open("573001234568", &sealed), None);
        assert_eq!(crypto.open("573001234567", "AAAA"), None);
        let mut tampered = b64url_decode(&sealed).unwrap();
        let last = tampered.len() - 1;
        tampered[last] ^= 1;
        assert_eq!(crypto.open("573001234567", &b64url_encode(&tampered)), None);
    }

    #[test]
    fn refuses_numbers_that_are_too_short() {
        let crypto = PhoneMailboxCrypto::with_iterations(10);
        assert!(crypto.seal("12345", b"x").is_err());
    }
}
