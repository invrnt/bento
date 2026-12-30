use std::collections::BTreeMap;
use std::fmt;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::errors::DomainError;
use crate::str_enum;

str_enum! {
    pub enum EncryptionMode {
        None = "none",
        AesGcm = "aes_gcm",
        AesGcmStream = "aes_gcm_stream",
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EncryptionMetadata {
    pub mode: EncryptionMode,
    pub key_id: Option<String>,
    pub nonce: Option<String>,
    pub tag: Option<String>,
    pub key_epoch: Option<i64>,
    pub format_version: i64,
    /// Blob v2 only: b64url SHA-256 of the 36-byte ciphertext header, verified on every remote read.
    pub cipher_header_sha256: Option<String>,
}

impl EncryptionMetadata {
    pub fn new(mode: EncryptionMode) -> Self {
        Self {
            mode,
            key_id: None,
            nonce: None,
            tag: None,
            key_epoch: None,
            format_version: 1,
            cipher_header_sha256: None,
        }
    }
}

impl Default for EncryptionMetadata {
    /// `EncryptionMetadata(mode=EncryptionMode.NONE)`.
    fn default() -> Self {
        Self::new(EncryptionMode::None)
    }
}

/// The AAD purpose byte of sealed boxes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[repr(u8)]
pub enum SealPurpose {
    Sync = 1,
    Snapshot = 2,
    DeviceRecord = 3,
    Pairing = 4,
    /// Likes and comments of a shared space (`.bsoc`).
    Social = 5,
}

impl SealPurpose {
    pub fn value(self) -> u8 {
        self as u8
    }

    pub fn from_value(value: i64) -> Option<Self> {
        match value {
            1 => Some(Self::Sync),
            2 => Some(Self::Snapshot),
            3 => Some(Self::DeviceRecord),
            4 => Some(Self::Pairing),
            5 => Some(Self::Social),
            _ => None,
        }
    }
}

str_enum! {
    pub enum KeyPurpose {
        Blob = "blob",
        Sync = "sync",
        Snapshot = "snapshot",
        HeaderMac = "header-mac",
        DeviceRecord = "device-record",
    }
}

/// All master keys of a vault, one per key epoch. Never serialized outside the key store or a sealed box.
#[derive(Clone, PartialEq, Eq)]
pub struct VaultKeyring {
    pub vault_id: String,
    pub current_epoch: i64,
    pub keys: BTreeMap<i64, Vec<u8>>,
}

impl fmt::Debug for VaultKeyring {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("VaultKeyring")
            .field("vault_id", &self.vault_id)
            .field("current_epoch", &self.current_epoch)
            .finish_non_exhaustive()
    }
}

impl VaultKeyring {
    pub fn new(
        vault_id: impl Into<String>,
        current_epoch: i64,
        keys: BTreeMap<i64, Vec<u8>>,
    ) -> Result<Self, DomainError> {
        let keyring = Self {
            vault_id: vault_id.into(),
            current_epoch,
            keys,
        };
        keyring.validate()?;
        Ok(keyring)
    }

    pub fn validate(&self) -> Result<(), DomainError> {
        if self.vault_id.trim().is_empty() {
            return Err(DomainError::validation_failed("Vault id is required", None));
        }
        if !self.keys.contains_key(&self.current_epoch) {
            return Err(DomainError::validation_failed(
                "Keyring must contain its current epoch",
                None,
            ));
        }
        if self.keys.values().any(|key| key.len() != 32) {
            return Err(DomainError::validation_failed(
                "Vault master keys must be 32 bytes",
                None,
            ));
        }
        Ok(())
    }

    /// The master key of `epoch` (the current one when `None`).
    pub fn key(&self, epoch: Option<i64>) -> Result<&[u8], DomainError> {
        let selected = epoch.unwrap_or(self.current_epoch);
        self.keys.get(&selected).map(Vec::as_slice).ok_or_else(|| {
            let mut details = Map::new();
            details.insert("epoch".into(), Value::from(selected));
            DomainError::validation_failed("Unknown key epoch", Some(details))
        })
    }
}

/// Keyring wrapped with a recovery code, as stored in the vault header (base64url strings).
///
/// `confirmed_at` is set (MAC-covered, vault-wide) once someone proved they saved this code; every new wrap starts
/// without it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecoveryWrap {
    pub alg: String,
    pub nonce: String,
    pub wrapped_keyring: String,
    pub confirmed_at: Option<DateTime<Utc>>,
}

#[derive(Clone, PartialEq, Eq)]
pub struct DeviceIdentity {
    pub device_id: String,
    pub private_key: Vec<u8>,
    pub public_key: Vec<u8>,
}

impl fmt::Debug for DeviceIdentity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DeviceIdentity")
            .field("device_id", &self.device_id)
            .field("public_key", &self.public_key)
            .finish_non_exhaustive()
    }
}

impl DeviceIdentity {
    pub fn new(device_id: impl Into<String>, private_key: Vec<u8>, public_key: Vec<u8>) -> Result<Self, DomainError> {
        let identity = Self {
            device_id: device_id.into(),
            private_key,
            public_key,
        };
        identity.validate()?;
        Ok(identity)
    }

    pub fn validate(&self) -> Result<(), DomainError> {
        if !self.device_id.starts_with("dev_") {
            return Err(DomainError::validation_failed("Device id must start with dev_", None));
        }
        if self.private_key.len() != 32 || self.public_key.len() != 32 {
            return Err(DomainError::validation_failed(
                "Device keys must be 32-byte X25519 keys",
                None,
            ));
        }
        Ok(())
    }
}

pub const DEFAULT_BLOB_SEGMENT_SIZE: i64 = 1024 * 1024;

/// Deterministic inputs of a v2 streaming encryption so an interrupted upload can be resumed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlobCipherParams {
    pub epoch: i64,
    pub file_salt: Vec<u8>,
    pub nonce_prefix: Vec<u8>,
    pub segment_size: i64,
}

impl BlobCipherParams {
    pub fn new(epoch: i64, file_salt: Vec<u8>, nonce_prefix: Vec<u8>, segment_size: i64) -> Result<Self, DomainError> {
        let params = Self {
            epoch,
            file_salt,
            nonce_prefix,
            segment_size,
        };
        params.validate()?;
        Ok(params)
    }

    /// Params with the default 1 MiB segments.
    pub fn with_default_segments(epoch: i64, file_salt: Vec<u8>, nonce_prefix: Vec<u8>) -> Result<Self, DomainError> {
        Self::new(epoch, file_salt, nonce_prefix, DEFAULT_BLOB_SEGMENT_SIZE)
    }

    pub fn validate(&self) -> Result<(), DomainError> {
        if self.file_salt.len() != 16 {
            return Err(DomainError::validation_failed("Blob file salt must be 16 bytes", None));
        }
        if self.nonce_prefix.len() != 7 {
            return Err(DomainError::validation_failed(
                "Blob nonce prefix must be 7 bytes",
                None,
            ));
        }
        if self.segment_size < 4096 {
            return Err(DomainError::validation_failed("Blob segment size is too small", None));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlobCipherResult {
    pub params: BlobCipherParams,
    pub plaintext_size: i64,
    pub ciphertext_size: i64,
    pub plaintext_sha256: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keyring_validates_epochs_and_key_sizes() {
        let keys = BTreeMap::from([(1, vec![7u8; 32]), (2, vec![8u8; 32])]);
        let keyring = VaultKeyring::new("vlt_a", 2, keys.clone()).expect("valid");
        assert_eq!(keyring.key(None).unwrap(), &[8u8; 32][..]);
        assert_eq!(keyring.key(Some(1)).unwrap(), &[7u8; 32][..]);
        let unknown = keyring.key(Some(9)).unwrap_err();
        assert_eq!(unknown.details.get("epoch"), Some(&Value::from(9)));
        assert!(VaultKeyring::new(" ", 2, keys.clone()).is_err());
        assert!(VaultKeyring::new("vlt_a", 3, keys).is_err());
        assert!(VaultKeyring::new("vlt_a", 1, BTreeMap::from([(1, vec![0u8; 31])])).is_err());
        assert!(!format!("{keyring:?}").contains("keys"));
    }

    #[test]
    fn device_identity_and_cipher_params_validate() {
        assert!(DeviceIdentity::new("dev_a", vec![1; 32], vec![2; 32]).is_ok());
        assert!(DeviceIdentity::new("a", vec![1; 32], vec![2; 32]).is_err());
        assert!(DeviceIdentity::new("dev_a", vec![1; 32], Vec::new()).is_err());
        assert!(BlobCipherParams::with_default_segments(1, vec![0; 16], vec![0; 7]).is_ok());
        assert!(BlobCipherParams::new(1, vec![0; 15], vec![0; 7], 4096).is_err());
        assert!(BlobCipherParams::new(1, vec![0; 16], vec![0; 8], 4096).is_err());
        assert!(BlobCipherParams::new(1, vec![0; 16], vec![0; 7], 4095).is_err());
    }

    #[test]
    fn enums_keep_their_wire_values() {
        assert_eq!(KeyPurpose::HeaderMac.as_str(), "header-mac");
        assert_eq!(SealPurpose::DeviceRecord.value(), 3);
        assert_eq!(EncryptionMetadata::default().format_version, 1);
        assert_eq!(
            "aes_gcm_stream".parse::<EncryptionMode>(),
            Ok(EncryptionMode::AesGcmStream)
        );
    }
}
