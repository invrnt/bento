//! Port of `bento/adapters/security/primitives.py`.
//!
//! Shared building blocks for the Telegram-first crypto adapters. Only compositions of standard primitives live
//! here; formats are defined in `docs/architecture/telegram-first.md` § Cryptography.

use std::collections::BTreeMap;
use std::fs::File;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use ::aes_gcm::Aes256Gcm;
use ::aes_gcm::aead::{Aead, Payload};
use base64::Engine as _;
use base64::alphabet;
use base64::engine::{DecodePaddingMode, GeneralPurpose, GeneralPurposeConfig};
use hkdf::Hkdf;
use hmac::{Hmac, KeyInit, Mac};
use once_cell::sync::Lazy;
use regex::Regex;
use serde_json::{Map, Value};
use sha2::Sha256;
use subtle::ConstantTimeEq;

use bento_domain::errors::DomainError;
use bento_domain::security::{DeviceIdentity, VaultKeyring};

/// Re-export: adapters import it from here (Python: `from bento.domain.sync_codec import b64url_encode`).
pub use bento_domain::sync_codec::b64url_encode;

pub const KEY_BYTES: usize = 32;
pub const NONCE_BYTES: usize = 12;
pub const TAG_BYTES: usize = 16;
pub const U32_MAX: i64 = 0xFFFF_FFFF;

/// Source of cryptographically secure random bytes (`os.urandom`); injectable only for known-answer tests.
pub type RandomBytes = Arc<dyn Fn(usize) -> Vec<u8> + Send + Sync>;

/// The operating-system CSPRNG (through `rand`'s thread RNG, reseeded from the OS).
pub fn os_random() -> RandomBytes {
    Arc::new(|size: usize| {
        let mut buffer = vec![0u8; size];
        rand::fill(&mut buffer[..]);
        buffer
    })
}

static B64URL: Lazy<Regex> = Lazy::new(|| Regex::new(r"^[A-Za-z0-9_-]*$").expect("static regex"));

/// URL-safe alphabet, no padding written, padding ignored on input, non-zero trailing bits accepted (like Python's
/// non-strict `base64.urlsafe_b64decode`).
const B64URL_LENIENT: GeneralPurpose = GeneralPurpose::new(
    &alphabet::URL_SAFE,
    GeneralPurposeConfig::new()
        .with_encode_padding(false)
        .with_decode_allow_trailing_bits(true)
        .with_decode_padding_mode(DecodePaddingMode::Indifferent),
);

/// `HKDF-SHA256(ikm, salt, info)` of `length` bytes (Python's default length is [`KEY_BYTES`]).
///
/// `salt = None` and `salt = Some(b"")` are equivalent (RFC 5869: a zero-filled HashLen key).
///
/// # Panics
/// When `length > 255 * 32` (never for the fixed lengths of the Bento formats).
pub fn hkdf_sha256(ikm: &[u8], salt: Option<&[u8]>, info: &[u8], length: usize) -> Vec<u8> {
    let mut okm = vec![0u8; length];
    Hkdf::<Sha256>::new(salt, ikm)
        .expand(info, &mut okm)
        .expect("HKDF-SHA256 output is at most 255 * 32 bytes");
    okm
}

pub fn hmac_sha256(key: &[u8], message: &[u8]) -> Vec<u8> {
    let mut mac = <Hmac<Sha256> as KeyInit>::new_from_slice(key).expect("HMAC accepts keys of any length");
    mac.update(message);
    mac.finalize().into_bytes().to_vec()
}

/// `HKDF-SHA256(ikm=VMK_e, salt=vault_id_utf8, info="bento/v1/<label>", length=32)`.
pub fn vault_subkey(keyring: &VaultKeyring, label: &str, epoch: Option<i64>) -> Result<Vec<u8>, DomainError> {
    let key = keyring_key(keyring, epoch)?;
    let mut info = b"bento/v1/".to_vec();
    info.extend_from_slice(label.as_bytes());
    Ok(hkdf_sha256(key, Some(keyring.vault_id.as_bytes()), &info, KEY_BYTES))
}

/// Strict URL-safe base64 decoding; accepts optional `=` padding and nothing else.
pub fn b64url_decode(text: &str) -> Result<Vec<u8>, DomainError> {
    let body = text.trim_end_matches('=');
    if text.len() - body.len() > 2 || !B64URL.is_match(body) || body.len() % 4 == 1 {
        return Err(validation_failed("Invalid base64url value"));
    }
    B64URL_LENIENT
        .decode(body)
        .map_err(|_| validation_failed("Invalid base64url value"))
}

// Helpers shared by the security adapters (not part of the Python module's public surface).

/// `keyring.key(epoch)`: the master key of `epoch` (default: the current one).
pub(crate) fn keyring_key(keyring: &VaultKeyring, epoch: Option<i64>) -> Result<&[u8], DomainError> {
    let selected = epoch.unwrap_or(keyring.current_epoch);
    match keyring.keys.get(&selected) {
        Some(key) => Ok(key.as_slice()),
        None => {
            let mut details = Map::new();
            details.insert("epoch".to_owned(), Value::from(selected));
            Err(validation_failed_with("Unknown key epoch", details))
        }
    }
}

/// `VaultKeyring(...)` with the dataclass `__post_init__` checks.
pub(crate) fn new_keyring(
    vault_id: String,
    current_epoch: i64,
    keys: BTreeMap<i64, Vec<u8>>,
) -> Result<VaultKeyring, DomainError> {
    if vault_id.trim().is_empty() {
        return Err(validation_failed("Vault id is required"));
    }
    if !keys.contains_key(&current_epoch) {
        return Err(validation_failed("Keyring must contain its current epoch"));
    }
    if keys.values().any(|key| key.len() != KEY_BYTES) {
        return Err(validation_failed("Vault master keys must be 32 bytes"));
    }
    Ok(VaultKeyring {
        vault_id,
        current_epoch,
        keys: keys.into_iter().collect(),
    })
}

/// `DeviceIdentity(...)` with the dataclass `__post_init__` checks.
pub(crate) fn new_device_identity(
    device_id: String,
    private_key: Vec<u8>,
    public_key: Vec<u8>,
) -> Result<DeviceIdentity, DomainError> {
    if !device_id.starts_with("dev_") {
        return Err(validation_failed("Device id must start with dev_"));
    }
    if private_key.len() != KEY_BYTES || public_key.len() != KEY_BYTES {
        return Err(validation_failed("Device keys must be 32-byte X25519 keys"));
    }
    Ok(DeviceIdentity {
        device_id,
        private_key,
        public_key,
    })
}

/// `ValidationFailedError(message)`.
pub(crate) fn validation_failed(message: &str) -> DomainError {
    validation_failed_with(message, Map::new())
}

pub(crate) fn validation_failed_with(message: &str, details: Map<String, Value>) -> DomainError {
    DomainError {
        code: "validation_failed".to_owned(),
        message: message.to_owned(),
        details,
    }
}

/// `IntegrityError(what)`.
pub(crate) fn integrity_error(what: &str) -> DomainError {
    let mut details = Map::new();
    details.insert("what".to_owned(), Value::from(what));
    DomainError {
        code: "integrity_failed".to_owned(),
        message: "Encrypted data failed authentication".to_owned(),
        details,
    }
}

/// `RecoveryCodeInvalidError()`.
pub(crate) fn recovery_code_invalid() -> DomainError {
    DomainError {
        code: "recovery_code_invalid".to_owned(),
        message: "Recovery code is invalid or does not match this vault".to_owned(),
        details: Map::new(),
    }
}

/// An `OSError` that Python let propagate (an unexpected local failure, HTTP 500). Never carries the path.
pub(crate) fn io_failure(error: &io::Error) -> DomainError {
    let mut details = Map::new();
    details.insert("kind".to_owned(), Value::from(format!("{:?}", error.kind())));
    DomainError {
        code: "internal_error".to_owned(),
        message: "Local file operation failed".to_owned(),
        details,
    }
}

/// A blocking task that panicked or was cancelled.
pub(crate) fn task_failure() -> DomainError {
    DomainError {
        code: "internal_error".to_owned(),
        message: "Background crypto task failed".to_owned(),
        details: Map::new(),
    }
}

/// Run blocking crypto/file work off the async runtime (Python `asyncio.to_thread`).
pub(crate) async fn run_blocking<T, F>(work: F) -> Result<T, DomainError>
where
    T: Send + 'static,
    F: FnOnce() -> Result<T, DomainError> + Send + 'static,
{
    tokio::task::spawn_blocking(work).await.map_err(|_| task_failure())?
}

/// Constant-time equality (`cryptography`'s `bytes_eq` / `hmac.compare_digest`); different lengths are unequal.
pub(crate) fn bytes_eq(left: &[u8], right: &[u8]) -> bool {
    left.ct_eq(right).into()
}

/// AES-256-GCM encryption (`AESGCM(key).encrypt(nonce, plaintext, aad)`): `ciphertext || tag`.
pub(crate) fn aes_gcm_encrypt(key: &[u8], nonce: &[u8], plaintext: &[u8], aad: &[u8]) -> Result<Vec<u8>, DomainError> {
    let cipher = Aes256Gcm::new_from_slice(key).map_err(|_| validation_failed("AES-256-GCM keys must be 32 bytes"))?;
    let nonce: &::aes_gcm::aead::Nonce<Aes256Gcm> = nonce
        .try_into()
        .map_err(|_| validation_failed("AES-GCM nonces must be 12 bytes"))?;
    cipher
        .encrypt(nonce, Payload { msg: plaintext, aad })
        .map_err(|_| validation_failed("Payload is too large to seal"))
}

/// AES-256-GCM decryption; `None` when the tag does not verify (`InvalidTag`) or the inputs are malformed.
pub(crate) fn aes_gcm_decrypt(key: &[u8], nonce: &[u8], ciphertext: &[u8], aad: &[u8]) -> Option<Vec<u8>> {
    let cipher = Aes256Gcm::new_from_slice(key).ok()?;
    let nonce: &::aes_gcm::aead::Nonce<Aes256Gcm> = nonce.try_into().ok()?;
    cipher.decrypt(nonce, Payload { msg: ciphertext, aad }).ok()
}

/// `tempfile.mkstemp(prefix, suffix, dir)`: a new private (`0600`) file with a random name in `directory`.
pub(crate) fn create_temporary(directory: &Path, prefix: &str, suffix: &str) -> io::Result<(File, PathBuf)> {
    let mut last_error = None;
    for _ in 0..100 {
        let token = hex::encode((os_random())(8));
        let path = directory.join(format!("{prefix}{token}{suffix}"));
        let mut options = std::fs::OpenOptions::new();
        options.write(true).read(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        match options.open(&path) {
            Ok(file) => return Ok((file, path)),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => last_error = Some(error),
            Err(error) => return Err(error),
        }
    }
    Err(last_error.unwrap_or_else(|| io::Error::other("could not create a temporary file")))
}

/// `fsync` a directory so a rename inside it is durable (no-op outside POSIX or when it cannot be opened).
pub(crate) fn fsync_directory(directory: &Path) {
    #[cfg(unix)]
    {
        if let Ok(handle) = File::open(directory) {
            let _ = handle.sync_all();
        }
    }
    #[cfg(not(unix))]
    {
        let _ = directory;
    }
}

/// Read until `buffer` is full or EOF; returns the number of bytes read (Python `_read_up_to`).
pub(crate) fn read_up_to<R: io::Read>(reader: &mut R, size: usize) -> io::Result<Vec<u8>> {
    let mut buffer = vec![0u8; size];
    let mut filled = 0;
    while filled < size {
        match reader.read(&mut buffer[filled..]) {
            Ok(0) => break,
            Ok(count) => filled += count,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
    buffer.truncate(filled);
    Ok(buffer)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::security::test_support::{load, unhex};

    fn keyring_from_json(value: &Value) -> VaultKeyring {
        let keys = value["keys"]
            .as_object()
            .unwrap()
            .iter()
            .map(|(epoch, key)| (epoch.parse::<i64>().unwrap(), unhex(key)))
            .collect();
        new_keyring(
            value["vault_id"].as_str().unwrap().to_owned(),
            value["current_epoch"].as_i64().unwrap(),
            keys,
        )
        .unwrap()
    }

    #[test]
    fn hkdf_matches_python_vectors() {
        let vectors = load("primitives.json");
        for case in vectors["hkdf_sha256"].as_array().unwrap() {
            let salt = case["salt"].as_str().map(|text| hex::decode(text).unwrap());
            let okm = hkdf_sha256(
                &unhex(&case["ikm"]),
                salt.as_deref(),
                &unhex(&case["info"]),
                case["length"].as_u64().unwrap() as usize,
            );
            assert_eq!(hex::encode(okm), case["okm"].as_str().unwrap());
        }
    }

    #[test]
    fn hmac_matches_python_vectors() {
        let vectors = load("primitives.json");
        for case in vectors["hmac_sha256"].as_array().unwrap() {
            let mac = hmac_sha256(&unhex(&case["key"]), &unhex(&case["message"]));
            assert_eq!(hex::encode(mac), case["mac"].as_str().unwrap());
        }
    }

    #[test]
    fn b64url_encode_matches_python_vectors() {
        let vectors = load("primitives.json");
        for case in vectors["b64url_encode"].as_array().unwrap() {
            assert_eq!(b64url_encode(&unhex(&case["data"])), case["text"].as_str().unwrap());
        }
    }

    #[test]
    fn b64url_decode_matches_python_vectors() {
        let vectors = load("primitives.json");
        for case in vectors["b64url_decode"].as_array().unwrap() {
            let text = case["text"].as_str().unwrap();
            match (b64url_decode(text), case.get("ok")) {
                (Ok(decoded), Some(expected)) => assert_eq!(hex::encode(decoded), expected.as_str().unwrap(), "{text}"),
                (Err(error), None) => assert_eq!(error.code, case["error"].as_str().unwrap(), "{text}"),
                (result, expected) => panic!("{text:?}: got {result:?}, expected {expected:?}"),
            }
        }
    }

    #[test]
    fn vault_subkeys_match_python_vectors() {
        let vectors = load("primitives.json");
        for case in vectors["vault_subkey"].as_array().unwrap() {
            let keyring = keyring_from_json(&case["keyring"]);
            let key = vault_subkey(&keyring, case["label"].as_str().unwrap(), case["epoch"].as_i64()).unwrap();
            assert_eq!(hex::encode(key), case["key"].as_str().unwrap());
        }
    }

    #[test]
    fn constants_match_python() {
        let vectors = load("primitives.json");
        let constants = &vectors["constants"];
        assert_eq!(constants["KEY_BYTES"].as_u64().unwrap() as usize, KEY_BYTES);
        assert_eq!(constants["NONCE_BYTES"].as_u64().unwrap() as usize, NONCE_BYTES);
        assert_eq!(constants["TAG_BYTES"].as_u64().unwrap() as usize, TAG_BYTES);
        assert_eq!(constants["U32_MAX"].as_i64().unwrap(), U32_MAX);
    }

    #[test]
    fn subkeys_are_separated_by_purpose_epoch_and_vault() {
        let mut keys = BTreeMap::new();
        keys.insert(1, vec![1u8; 32]);
        keys.insert(2, vec![2u8; 32]);
        let keyring = new_keyring("vlt_alpha".to_owned(), 2, keys.clone()).unwrap();
        let labels = ["blob", "sync", "snapshot", "header-mac", "device-record", "pairing"];
        let mut derived = std::collections::HashSet::new();
        for label in labels {
            for epoch in [1, 2] {
                assert!(derived.insert(vault_subkey(&keyring, label, Some(epoch)).unwrap()));
            }
        }
        let other = new_keyring("vlt_beta".to_owned(), 2, keys).unwrap();
        assert!(!derived.contains(&vault_subkey(&other, "sync", Some(2)).unwrap()));
        let missing = vault_subkey(&keyring, "sync", Some(3)).unwrap_err();
        assert_eq!(missing.code, "validation_failed");
        assert_eq!(missing.details["epoch"], Value::from(3));
    }

    #[test]
    fn keyring_and_identity_invariants() {
        let mut keys = BTreeMap::new();
        keys.insert(1, vec![0u8; 32]);
        assert!(new_keyring(" ".to_owned(), 1, keys.clone()).is_err());
        assert!(new_keyring("v".to_owned(), 2, keys.clone()).is_err());
        keys.insert(2, vec![0u8; 31]);
        assert!(new_keyring("v".to_owned(), 1, keys).is_err());
        assert!(new_device_identity("bad".to_owned(), vec![0; 32], vec![0; 32]).is_err());
        assert!(new_device_identity("dev_1".to_owned(), vec![0; 31], vec![0; 32]).is_err());
        assert!(new_device_identity("dev_1".to_owned(), vec![0; 32], vec![0; 32]).is_ok());
    }

    #[test]
    fn aes_gcm_helpers_round_trip_and_fail_closed() {
        let key = [7u8; 32];
        let nonce = [1u8; 12];
        let sealed = aes_gcm_encrypt(&key, &nonce, b"payload", b"aad").unwrap();
        assert_eq!(sealed.len(), 7 + TAG_BYTES);
        assert_eq!(aes_gcm_decrypt(&key, &nonce, &sealed, b"aad").unwrap(), b"payload");
        assert!(aes_gcm_decrypt(&key, &nonce, &sealed, b"other").is_none());
        assert!(aes_gcm_decrypt(&key, &nonce[..11], &sealed, b"aad").is_none());
        assert!(aes_gcm_encrypt(&key[..16], &nonce, b"x", b"").is_err());
    }
}
