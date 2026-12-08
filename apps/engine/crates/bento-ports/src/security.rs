//! Port of `bento/ports/security.py`. Owner: see docs/architecture/rust-migration.md.

use std::path::Path;
use std::sync::Arc;

use async_trait::async_trait;
use futures::future::BoxFuture;
use serde_json::{Map, Value};

use bento_domain::errors::DomainError;
use bento_domain::security::{
    BlobCipherParams, BlobCipherResult, DeviceIdentity, EncryptionMetadata, RecoveryWrap, SealPurpose, VaultKeyring,
};

/// Default v2 segment size of `BlobCipherPort::ciphertext_size` (Python `segment_size = 1024 * 1024`).
pub const DEFAULT_SEGMENT_SIZE: i64 = 1024 * 1024;

#[async_trait]
pub trait EncryptionPort: Send + Sync {
    /// Returns `(encrypted_source_ref, metadata)`.
    async fn encrypt(&self, source_ref: &str) -> Result<(String, EncryptionMetadata), DomainError>;

    async fn decrypt(&self, source_ref: &str, metadata: &EncryptionMetadata) -> Result<String, DomainError>;
}

/// Async reader of `(offset, length)` from a remote ciphertext stream.
pub type ReadCiphertext = Arc<dyn Fn(i64, i64) -> BoxFuture<'static, Result<Vec<u8>, DomainError>> + Send + Sync>;

/// v2 streaming AEAD (see architecture/telegram-first.md § Blob format v2).
#[async_trait]
pub trait BlobCipherPort: Send + Sync {
    fn new_params(&self, keyring: &VaultKeyring) -> Result<BlobCipherParams, DomainError>;

    /// Python default: `segment_size = 1024 * 1024` ([`DEFAULT_SEGMENT_SIZE`]).
    fn ciphertext_size(&self, plaintext_size: i64, segment_size: i64) -> i64;

    /// Deterministic for identical inputs so resumed uploads produce identical ciphertext.
    async fn encrypt_file(
        &self,
        source: &Path,
        destination: &Path,
        keyring: &VaultKeyring,
        params: &BlobCipherParams,
    ) -> Result<BlobCipherResult, DomainError>;

    /// b64url SHA-256 of the v2 header these params produce (`cipher_header_sha256` of the blob ref).
    fn header_digest(&self, params: &BlobCipherParams) -> String;

    /// `header_digest` of the v2 header that starts the ciphertext file `source`; `None` for legacy v1.
    async fn read_header_digest(&self, source: &Path) -> Result<Option<String>, DomainError>;

    /// Decrypt a full v2 (or legacy v1) file; returns the plaintext sha256.
    ///
    /// With `expected_header_sha256`, a v2 header with another digest fails with `IntegrityError` before
    /// decrypting.
    async fn decrypt_file(
        &self,
        source: &Path,
        destination: &Path,
        keyring: &VaultKeyring,
        expected_header_sha256: Option<&str>,
    ) -> Result<String, DomainError>;

    /// Decrypt plaintext bytes `[start, start+length)` fetching only the needed segments (header digest as above).
    async fn decrypt_range(
        &self,
        read: ReadCiphertext,
        ciphertext_size: i64,
        start: i64,
        length: i64,
        keyring: &VaultKeyring,
        expected_header_sha256: Option<&str>,
    ) -> Result<Vec<u8>, DomainError>;
}

/// Synchronous vault cryptography. Python keyword `aad` defaults to `b""`: pass `&[]`.
pub trait VaultCryptoPort: Send + Sync {
    fn generate_keyring(&self, vault_id: &str) -> Result<VaultKeyring, DomainError>;

    fn rotate_keyring(&self, keyring: &VaultKeyring) -> Result<VaultKeyring, DomainError>;

    fn keyring_to_bytes(&self, keyring: &VaultKeyring) -> Result<Vec<u8>, DomainError>;

    fn keyring_from_bytes(&self, payload: &[u8]) -> Result<VaultKeyring, DomainError>;

    fn seal(
        &self,
        keyring: &VaultKeyring,
        purpose: SealPurpose,
        plaintext: &[u8],
        aad: &[u8],
    ) -> Result<Vec<u8>, DomainError>;

    /// Fails with `IntegrityError` on tampering or wrong purpose.
    fn open(
        &self,
        keyring: &VaultKeyring,
        purpose: SealPurpose,
        envelope: &[u8],
        aad: &[u8],
    ) -> Result<Vec<u8>, DomainError>;

    /// zlib-compressed canonical JSON, then `seal`.
    fn seal_json(
        &self,
        keyring: &VaultKeyring,
        purpose: SealPurpose,
        payload: &Value,
        aad: &[u8],
    ) -> Result<Vec<u8>, DomainError>;

    /// `open`, then inflate at most `max_json_bytes` (`None`: the adapter's limit); larger payloads fail closed.
    fn open_json(
        &self,
        keyring: &VaultKeyring,
        purpose: SealPurpose,
        envelope: &[u8],
        aad: &[u8],
        max_json_bytes: Option<i64>,
    ) -> Result<Value, DomainError>;

    fn header_mac(&self, keyring: &VaultKeyring, canonical_unsigned: &[u8]) -> Result<String, DomainError>;

    fn verify_header_mac(&self, keyring: &VaultKeyring, canonical_unsigned: &[u8], mac: Option<&str>) -> bool;

    fn generate_recovery_code(&self) -> String;

    /// Fails with `RecoveryCodeInvalidError` on bad characters or checksum.
    fn normalize_recovery_code(&self, code: &str) -> Result<String, DomainError>;

    fn wrap_for_recovery(&self, keyring: &VaultKeyring, recovery_code: &str) -> Result<RecoveryWrap, DomainError>;

    /// Fails with `RecoveryCodeInvalidError` when the code does not open the wrap.
    fn unwrap_with_recovery(
        &self,
        wrap: &RecoveryWrap,
        recovery_code: &str,
        vault_id: &str,
    ) -> Result<VaultKeyring, DomainError>;

    fn generate_device_identity(&self) -> DeviceIdentity;

    fn device_identity_to_bytes(&self, identity: &DeviceIdentity) -> Result<Vec<u8>, DomainError>;

    fn device_identity_from_bytes(&self, payload: &[u8]) -> Result<DeviceIdentity, DomainError>;

    fn seal_for_device(
        &self,
        recipient_public_key: &[u8],
        plaintext: &[u8],
        aad: &[u8],
    ) -> Result<Vec<u8>, DomainError>;

    fn open_sealed(&self, identity: &DeviceIdentity, sealed: &[u8], aad: &[u8]) -> Result<Vec<u8>, DomainError>;

    /// b64url `HMAC-SHA256(HKDF(X25519(identity, recipient), salt = sorted public keys,
    /// info="bento/v1/keys-grant-auth"), payload)`: proves the grant comes from `identity`'s device.
    ///
    /// Fails with `ValidationFailedError` for an unusable recipient key.
    fn grant_auth(
        &self,
        identity: &DeviceIdentity,
        recipient_public_key: &[u8],
        payload: &[u8],
    ) -> Result<String, DomainError>;

    /// Constant-time check of a `grant_auth` tag the sender computed for `identity`'s device.
    fn verify_grant_auth(&self, identity: &DeviceIdentity, sender_public_key: &[u8], payload: &[u8], tag: &str)
        -> bool;
}

/// SPAKE2 session for one side of a relay pairing. Methods take `&self`; adapters keep the protocol state behind
/// a lock so the session can be shared.
pub trait PairingCryptoSessionPort: Send + Sync {
    fn start(&self) -> Result<Vec<u8>, DomainError>;

    fn finish(&self, peer_message: &[u8]) -> Result<(), DomainError>;

    fn confirmation(&self) -> Result<Vec<u8>, DomainError>;

    /// Fails with `IntegrityError` when the peer used a different code.
    fn verify_peer_confirmation(&self, confirmation: &[u8]) -> Result<(), DomainError>;

    fn sas(&self) -> Result<(String, String, String, String), DomainError>;

    fn encrypt_message(&self, payload: &Map<String, Value>) -> Result<Vec<u8>, DomainError>;

    fn decrypt_message(&self, frame: &[u8]) -> Result<Map<String, Value>, DomainError>;
}

/// The keyword-only transcript arguments shared by the `FallbackPairingKeysPort` derivations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FallbackTranscript {
    pub request_id: String,
    pub guest_device_public_key: Vec<u8>,
    pub guest_ephemeral_public_key: Vec<u8>,
    pub host_ephemeral_public_key: Vec<u8>,
}

/// Ephemeral X25519 exchange used by Sync-channel pairing (commit-then-reveal, see architecture doc).
pub trait FallbackPairingKeysPort: Send + Sync {
    fn public_key(&self) -> Vec<u8>;

    /// Guest side: b64url SHA-256 commitment to this ephemeral key.
    fn commitment(&self, device_public_key: &[u8], request_id: &str) -> String;

    fn sas_with(
        &self,
        peer_public_key: &[u8],
        transcript: &FallbackTranscript,
    ) -> Result<(String, String, String, String), DomainError>;

    /// 32-byte `HKDF(X25519, salt = SAS transcript hash, info="bento/v1/pairing/fallback-grant")`.
    fn grant_key_with(&self, peer_public_key: &[u8], transcript: &FallbackTranscript) -> Result<Vec<u8>, DomainError>;

    /// Host: `nonce 12B || AES-256-GCM(grant_key, nonce, sealed_keyring, aad=request_id)`.
    fn seal_grant(
        &self,
        peer_public_key: &[u8],
        sealed_keyring: &[u8],
        transcript: &FallbackTranscript,
    ) -> Result<Vec<u8>, DomainError>;

    /// Guest: the sealed keyring inside `grant`. Fails with `IntegrityError` unless the SAS-verified host made it.
    fn open_grant(
        &self,
        peer_public_key: &[u8],
        grant: &[u8],
        transcript: &FallbackTranscript,
    ) -> Result<Vec<u8>, DomainError>;
}

pub trait PairingCryptoFactoryPort: Send + Sync {
    fn host_session(&self, password: &[u8]) -> Box<dyn PairingCryptoSessionPort>;

    fn guest_session(&self, password: &[u8]) -> Box<dyn PairingCryptoSessionPort>;

    fn fallback_keys(&self) -> Box<dyn FallbackPairingKeysPort>;
}
