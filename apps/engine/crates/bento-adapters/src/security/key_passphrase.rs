//! Optional passphrase for the file-based device wrapping key (headless installs without an OS keychain).
//!
//! Without it, `<data_dir>/secure/wrapping.key` sits next to the key files it unlocks, so a copy of the data folder
//! (a backup) opens the vault keys and the Telegram session. With it, the key is kept only as
//! `<data_dir>/secure/wrapping.key.sealed`:
//!
//! ```txt
//! {"version": 1, "kdf": "argon2id", "m_cost": KiB, "t_cost": n, "p_cost": n,
//!  "salt": b64url(16B), "nonce": b64url(12B), "ciphertext": b64url(AES-256-GCM(argon2id(passphrase), key, AAD))}
//! ```
//!
//! The passphrase is never stored. The engine reads it from `BENTO_KEY_PASSPHRASE` (moved out of the environment at
//! start), or from the file named by `BENTO_KEY_PASSPHRASE_FILE`.

use std::collections::HashMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use argon2::{Algorithm, Argon2, Params, Version};
use serde_json::{Map, Value, json};
use zeroize::Zeroizing;

use bento_domain::errors::DomainError;

use crate::process_secrets;
use crate::security::key_store::{
    WRAPPING_KEY_FILE, atomic_write, create_exclusive, ensure_private_directory, read_or_create_wrapping_key,
    read_wrapping_key_file_domain,
};
use crate::security::primitives::{
    KEY_BYTES, NONCE_BYTES, aes_gcm_decrypt, aes_gcm_encrypt, b64url_decode, b64url_encode, fsync_directory,
    io_failure, os_random, validation_failed,
};

/// Relative to the data directory.
pub const WRAPPING_KEY_SEALED_FILE: &str = "secure/wrapping.key.sealed";
pub const KEY_PASSPHRASE_ENV: &str = "BENTO_KEY_PASSPHRASE";
pub const KEY_PASSPHRASE_FILE_ENV: &str = "BENTO_KEY_PASSPHRASE_FILE";
/// The device key is sealed and no passphrase was given.
pub const KEY_LOCKED: &str = "key_locked";
/// The passphrase does not open the sealed device key.
pub const KEY_PASSPHRASE_INVALID: &str = "key_passphrase_invalid";
/// Shorter passphrases are refused when one is set.
pub const MIN_PASSPHRASE_CHARS: usize = 8;

const SEALED_VERSION: i64 = 1;
const SALT_BYTES: usize = 16;
const AAD: &[u8] = b"bento/v1/wrapping-key-sealed";
/// OWASP's first Argon2id profile with more memory: about a second on a Raspberry Pi 4.
const M_COST_KIB: u32 = 64 * 1024;
const T_COST: u32 = 3;
const P_COST: u32 = 1;

/// Whether the profile's device key is protected by a passphrase.
pub fn is_sealed(data_dir: &Path) -> bool {
    data_dir.join(WRAPPING_KEY_SEALED_FILE).exists()
}

/// The passphrase the engine was started with: the adopted secret, the environment, then the file it names.
pub fn configured_passphrase(settings_env: &HashMap<String, String>) -> Result<Option<Zeroizing<String>>, DomainError> {
    if let Some(value) = process_secrets::get(KEY_PASSPHRASE_ENV) {
        return Ok(Some(Zeroizing::new(value)));
    }
    if let Some(value) = settings_env.get(KEY_PASSPHRASE_ENV).filter(|value| !value.is_empty()) {
        return Ok(Some(Zeroizing::new(value.clone())));
    }
    let Some(path) = settings_env
        .get(KEY_PASSPHRASE_FILE_ENV)
        .filter(|value| !value.trim().is_empty())
    else {
        return Ok(None);
    };
    let content = Zeroizing::new(fs::read_to_string(path.trim()).map_err(|error| io_failure(&error))?);
    Ok(Some(Zeroizing::new(content.trim_end_matches(['\r', '\n']).to_owned())))
}

/// The sealed device key, opened with `passphrase`.
pub fn unseal_wrapping_key(data_dir: &Path, passphrase: &str) -> Result<Zeroizing<Vec<u8>>, DomainError> {
    let path = data_dir.join(WRAPPING_KEY_SEALED_FILE);
    let text = Zeroizing::new(fs::read_to_string(&path).map_err(|error| io_failure(&error))?);
    let sealed = Sealed::parse(&text)?;
    let derived = derive(passphrase, &sealed.salt, sealed.m_cost, sealed.t_cost, sealed.p_cost)?;
    let key = aes_gcm_decrypt(&derived, &sealed.nonce, &sealed.ciphertext, AAD)
        .map(Zeroizing::new)
        .ok_or_else(passphrase_invalid)?;
    if key.len() != KEY_BYTES {
        return Err(corrupt());
    }
    Ok(key)
}

/// Protect the device key with `passphrase` (or change it: `current` must open the sealed key).
///
/// The sealed file is written and synced before the plain key file goes, so an interruption leaves a key that opens.
pub fn seal_wrapping_key(data_dir: &Path, current: Option<&str>, passphrase: &str) -> Result<(), DomainError> {
    check_new_passphrase(passphrase)?;
    let plain = data_dir.join(WRAPPING_KEY_FILE);
    let key = if is_sealed(data_dir) {
        let current = current.ok_or_else(locked)?;
        unseal_wrapping_key(data_dir, current)?
    } else {
        read_or_create_wrapping_key(&plain)?
    };
    let salt = os_random()(SALT_BYTES);
    let nonce = os_random()(NONCE_BYTES);
    let derived = derive(passphrase, &salt, M_COST_KIB, T_COST, P_COST)?;
    let ciphertext = aes_gcm_encrypt(&derived, &nonce, &key, AAD)?;
    let document = json!({
        "version": SEALED_VERSION,
        "kdf": "argon2id",
        "m_cost": M_COST_KIB,
        "t_cost": T_COST,
        "p_cost": P_COST,
        "salt": b64url_encode(&salt),
        "nonce": b64url_encode(&nonce),
        "ciphertext": b64url_encode(&ciphertext),
    });
    let sealed_path = data_dir.join(WRAPPING_KEY_SEALED_FILE);
    let directory = parent(&sealed_path);
    ensure_private_directory(&directory).map_err(|error| io_failure(&error))?;
    atomic_write(&sealed_path, format!("{document}\n").as_bytes()).map_err(|error| io_failure(&error))?;
    // Proof the new file opens before the only other copy goes.
    if unseal_wrapping_key(data_dir, passphrase)? != key {
        return Err(corrupt());
    }
    remove_if_present(&plain)?;
    fsync_directory(&directory);
    Ok(())
}

/// Go back to a plain key file next to the data (the default); `passphrase` must open the sealed key.
pub fn unseal_to_file(data_dir: &Path, passphrase: &str) -> Result<(), DomainError> {
    let key = unseal_wrapping_key(data_dir, passphrase)?;
    let plain = data_dir.join(WRAPPING_KEY_FILE);
    let content = Zeroizing::new(format!("{}\n", b64url_encode(&key)).into_bytes());
    if !create_exclusive(&plain, &content).map_err(|error| io_failure(&error))? {
        // A plain file left by an interrupted `seal` must hold this very key.
        if read_wrapping_key_file_domain(&plain)? != key {
            return Err(corrupt());
        }
    }
    let sealed = data_dir.join(WRAPPING_KEY_SEALED_FILE);
    remove_if_present(&sealed)?;
    fsync_directory(&parent(&sealed));
    Ok(())
}

pub fn check_new_passphrase(passphrase: &str) -> Result<(), DomainError> {
    if passphrase.chars().count() < MIN_PASSPHRASE_CHARS {
        let mut details = Map::new();
        details.insert("min_chars".to_owned(), Value::from(MIN_PASSPHRASE_CHARS as u64));
        return Err(DomainError::new(
            "key_passphrase_too_short",
            format!("The passphrase needs at least {MIN_PASSPHRASE_CHARS} characters"),
            details,
        ));
    }
    Ok(())
}

pub fn locked() -> DomainError {
    DomainError::simple(
        KEY_LOCKED,
        "The device key is protected by a passphrase; start Bento with `bento daemon start` to type it",
    )
}

fn passphrase_invalid() -> DomainError {
    DomainError::simple(KEY_PASSPHRASE_INVALID, "The passphrase does not open the device key")
}

fn corrupt() -> DomainError {
    validation_failed("The sealed device wrapping key file is corrupt")
}

fn derive(
    passphrase: &str,
    salt: &[u8],
    m_cost: u32,
    t_cost: u32,
    p_cost: u32,
) -> Result<Zeroizing<Vec<u8>>, DomainError> {
    let params = Params::new(m_cost, t_cost, p_cost, Some(KEY_BYTES)).map_err(|_| corrupt())?;
    let mut out = Zeroizing::new(vec![0u8; KEY_BYTES]);
    Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
        .hash_password_into(passphrase.as_bytes(), salt, &mut out)
        .map_err(|_| corrupt())?;
    Ok(out)
}

fn parent(path: &Path) -> PathBuf {
    path.parent().expect("key file path has a parent").to_path_buf()
}

fn remove_if_present(path: &Path) -> Result<(), DomainError> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(io_failure(&error)),
    }
}

struct Sealed {
    m_cost: u32,
    t_cost: u32,
    p_cost: u32,
    salt: Vec<u8>,
    nonce: Vec<u8>,
    ciphertext: Vec<u8>,
}

impl Sealed {
    fn parse(text: &str) -> Result<Self, DomainError> {
        let value: Value = serde_json::from_str(text.trim()).map_err(|_| corrupt())?;
        if value.get("version").and_then(Value::as_i64) != Some(SEALED_VERSION)
            || value.get("kdf").and_then(Value::as_str) != Some("argon2id")
        {
            return Err(corrupt());
        }
        let cost = |name: &str| -> Result<u32, DomainError> {
            value
                .get(name)
                .and_then(Value::as_u64)
                .and_then(|cost| u32::try_from(cost).ok())
                .ok_or_else(corrupt)
        };
        let bytes = |name: &str| -> Result<Vec<u8>, DomainError> {
            b64url_decode(value.get(name).and_then(Value::as_str).ok_or_else(corrupt)?).map_err(|_| corrupt())
        };
        let sealed = Self {
            m_cost: cost("m_cost")?,
            t_cost: cost("t_cost")?,
            p_cost: cost("p_cost")?,
            salt: bytes("salt")?,
            nonce: bytes("nonce")?,
            ciphertext: bytes("ciphertext")?,
        };
        // A file that asks for more than 1 GiB or 10 passes is not one Bento wrote.
        if sealed.m_cost > 1024 * 1024 || sealed.t_cost > 10 || sealed.p_cost > 8 || sealed.nonce.len() != NONCE_BYTES {
            return Err(corrupt());
        }
        Ok(sealed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn data_dir() -> tempfile::TempDir {
        tempfile::tempdir().unwrap()
    }

    #[test]
    fn sealing_keeps_the_same_key_and_removes_the_plain_file() {
        let dir = data_dir();
        let plain = dir.path().join(WRAPPING_KEY_FILE);
        let original = read_or_create_wrapping_key(&plain).unwrap();

        seal_wrapping_key(dir.path(), None, "correct horse").unwrap();

        assert!(!plain.exists());
        assert!(is_sealed(dir.path()));
        let text = fs::read_to_string(dir.path().join(WRAPPING_KEY_SEALED_FILE)).unwrap();
        assert!(!text.contains(&b64url_encode(&original)));
        assert_eq!(unseal_wrapping_key(dir.path(), "correct horse").unwrap(), original);
        assert_eq!(
            unseal_wrapping_key(dir.path(), "wrong horse").unwrap_err().code,
            KEY_PASSPHRASE_INVALID
        );
    }

    #[test]
    fn changing_needs_the_current_passphrase_and_unsealing_restores_the_file() {
        let dir = data_dir();
        let original = read_or_create_wrapping_key(&dir.path().join(WRAPPING_KEY_FILE)).unwrap();
        seal_wrapping_key(dir.path(), None, "first passphrase").unwrap();

        assert_eq!(
            seal_wrapping_key(dir.path(), None, "second passphrase")
                .unwrap_err()
                .code,
            KEY_LOCKED
        );
        assert_eq!(
            seal_wrapping_key(dir.path(), Some("not it at all"), "second passphrase")
                .unwrap_err()
                .code,
            KEY_PASSPHRASE_INVALID
        );
        seal_wrapping_key(dir.path(), Some("first passphrase"), "second passphrase").unwrap();
        assert_eq!(unseal_wrapping_key(dir.path(), "second passphrase").unwrap(), original);

        unseal_to_file(dir.path(), "second passphrase").unwrap();
        assert!(!is_sealed(dir.path()));
        assert_eq!(
            read_wrapping_key_file_domain(&dir.path().join(WRAPPING_KEY_FILE)).unwrap(),
            original
        );
    }

    #[test]
    fn short_passphrases_and_tampered_files_are_refused() {
        let dir = data_dir();
        assert_eq!(
            seal_wrapping_key(dir.path(), None, "short").unwrap_err().code,
            "key_passphrase_too_short"
        );
        seal_wrapping_key(dir.path(), None, "long enough").unwrap();
        let path = dir.path().join(WRAPPING_KEY_SEALED_FILE);
        let mut document: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        document["m_cost"] = json!(4 * 1024 * 1024);
        fs::write(&path, document.to_string()).unwrap();
        assert_eq!(
            unseal_wrapping_key(dir.path(), "long enough").unwrap_err().code,
            "validation_failed"
        );
    }

    #[test]
    fn the_passphrase_comes_from_the_environment_or_a_file() {
        let dir = data_dir();
        let file = dir.path().join("passphrase");
        fs::write(&file, "from a file\n").unwrap();
        let mut env = HashMap::new();
        assert!(configured_passphrase(&env).unwrap().is_none());
        env.insert(KEY_PASSPHRASE_FILE_ENV.to_owned(), file.to_string_lossy().into_owned());
        assert_eq!(configured_passphrase(&env).unwrap().unwrap().as_str(), "from a file");
        env.insert(KEY_PASSPHRASE_ENV.to_owned(), "from the environment".to_owned());
        assert_eq!(
            configured_passphrase(&env).unwrap().unwrap().as_str(),
            "from the environment"
        );
    }
}
