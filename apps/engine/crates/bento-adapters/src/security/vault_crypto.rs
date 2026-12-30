//! Vault keyring, envelopes, header MAC, recovery code, device
//! identity and sealed boxes.
//!
//! Formats follow `docs/architecture/telegram-first.md` § Cryptography:
//!
//! ```txt
//! keyring  = canonical JSON {"current_epoch": int, "keys": {"<epoch>": b64url(VMK)}, "vault_id": str}
//! subkey   = HKDF-SHA256(ikm=VMK_e, salt=vault_id_utf8, info="bento/v1/<purpose>", length=32)
//! envelope = "BENV" | 0x01 | purpose u8 | epoch u32 BE | nonce 12B | AES-256-GCM(ct || tag)
//!            AAD = the 22-byte prefix (magic..nonce) || caller aad
//! sealed   = "BBOX" | 0x01 | eph_pub 32B | nonce 12B | AES-256-GCM(ct || tag)
//!            key = HKDF(X25519(eph, recipient), salt=eph_pub || recipient_pub, info="bento/v1/sealed-box")
//!            AAD = the 49-byte prefix (magic..nonce) || caller aad
//! grant    = HMAC-SHA256(HKDF(X25519(sender, recipient), salt=min(pub_a, pub_b) || max(pub_a, pub_b),
//!            info="bento/v1/keys-grant-auth"), payload), base64url without padding
//! recovery = Crockford Base32 of (160-bit secret || first 20 bits of SHA-256(secret)), 9 groups of 4
//! ```

use std::collections::BTreeMap;
use std::io::Write as _;

use flate2::{Decompress, FlushDecompress, Status};
use once_cell::sync::Lazy;
use regex::Regex;
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use x25519_dalek::{PublicKey, StaticSecret};
use zeroize::Zeroizing;

use bento_domain::errors::DomainError;
use bento_domain::pairing::CROCKFORD_ALPHABET;
use bento_domain::security::{DeviceIdentity, KeyPurpose, RecoveryWrap, SealPurpose, VaultKeyring};
use bento_domain::vault::canonical_json;

use crate::security::primitives::{
    KEY_BYTES, NONCE_BYTES, RandomBytes, TAG_BYTES, U32_MAX, aes_gcm_decrypt, aes_gcm_encrypt, b64url_decode,
    b64url_encode, bytes_eq, hkdf_sha256, hmac_sha256, integrity_error, new_device_identity, new_keyring, os_random,
    recovery_code_invalid, validation_failed, vault_subkey,
};

pub const ENVELOPE_MAGIC: &[u8] = b"BENV";
pub const ENVELOPE_VERSION: u8 = 1;
pub const SEALED_BOX_MAGIC: &[u8] = b"BBOX";
pub const SEALED_BOX_VERSION: u8 = 1;
pub const RECOVERY_ALG: &str = "hkdf-aesgcm-v1";
pub const RECOVERY_SECRET_BYTES: usize = 20;
pub const DEVICE_IDENTITY_VERSION: i64 = 1;
pub const DEFAULT_MAX_JSON_BYTES: i64 = 1024 * 1024 * 1024;

/// HKDF purpose label of each envelope purpose (pairing envelopes get their own `bento/v1/pairing` subkey).
pub fn seal_purpose_label(purpose: SealPurpose) -> &'static str {
    match purpose {
        SealPurpose::Sync => KeyPurpose::Sync.as_str(),
        SealPurpose::Snapshot => KeyPurpose::Snapshot.as_str(),
        SealPurpose::DeviceRecord => KeyPurpose::DeviceRecord.as_str(),
        SealPurpose::Pairing => "pairing",
        SealPurpose::Social => "space-social",
    }
}

const ENVELOPE_PREFIX_SIZE: usize = 4 + 1 + 1 + 4 + 12;
const SEALED_PREFIX_SIZE: usize = 4 + 1 + 32 + 12;
const SEALED_BOX_INFO: &[u8] = b"bento/v1/sealed-box";
const GRANT_AUTH_INFO: &[u8] = b"bento/v1/keys-grant-auth";
const RECOVERY_SALT: &[u8] = b"bento/v1/recovery";
const RECOVERY_CHARS: usize = 36;
const RECOVERY_CHECKSUM_BITS: u32 = 20;

static RECOVERY_SEPARATORS: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"[\s\-\x{2010}-\x{2015}\x{2212}]").expect("static regex"));
static EPOCH_KEY: Lazy<Regex> = Lazy::new(|| Regex::new(r"^[1-9][0-9]{0,9}$").expect("static regex"));

/// `VaultCryptoPort` implementation. `random_bytes` is injectable only for known-answer tests.
#[derive(Clone)]
pub struct VaultCrypto {
    random: RandomBytes,
    max_json_bytes: i64,
}

impl std::fmt::Debug for VaultCrypto {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("VaultCrypto()")
    }
}

impl Default for VaultCrypto {
    fn default() -> Self {
        Self::new(None, None)
    }
}

impl VaultCrypto {
    /// `VaultCrypto(random_bytes=os.urandom, max_json_bytes=DEFAULT_MAX_JSON_BYTES)`.
    pub fn new(random_bytes: Option<RandomBytes>, max_json_bytes: Option<i64>) -> Self {
        Self {
            random: random_bytes.unwrap_or_else(os_random),
            max_json_bytes: max_json_bytes.unwrap_or(DEFAULT_MAX_JSON_BYTES),
        }
    }

    // Keyring

    pub fn generate_keyring(&self, vault_id: &str) -> Result<VaultKeyring, DomainError> {
        let mut keys = BTreeMap::new();
        keys.insert(1, (self.random)(KEY_BYTES));
        new_keyring(vault_id.to_owned(), 1, keys)
    }

    pub fn rotate_keyring(&self, keyring: &VaultKeyring) -> Result<VaultKeyring, DomainError> {
        let epoch = keyring.keys.keys().copied().max().unwrap_or(0) + 1;
        if epoch > U32_MAX {
            return Err(validation_failed("Vault key epochs are exhausted"));
        }
        let mut keys: BTreeMap<i64, Vec<u8>> = keyring.keys.iter().map(|(k, v)| (*k, v.clone())).collect();
        keys.insert(epoch, (self.random)(KEY_BYTES));
        new_keyring(keyring.vault_id.clone(), epoch, keys)
    }

    pub fn keyring_to_bytes(&self, keyring: &VaultKeyring) -> Result<Vec<u8>, DomainError> {
        let keys: Map<String, Value> = keyring
            .keys
            .iter()
            .map(|(epoch, key)| (epoch.to_string(), Value::from(b64url_encode(key))))
            .collect();
        let mut payload = Map::new();
        payload.insert("vault_id".to_owned(), Value::from(keyring.vault_id.clone()));
        payload.insert("current_epoch".to_owned(), Value::from(keyring.current_epoch));
        payload.insert("keys".to_owned(), Value::Object(keys));
        Ok(canonical_json(&Value::Object(payload)))
    }

    pub fn keyring_from_bytes(&self, payload: &[u8]) -> Result<VaultKeyring, DomainError> {
        let invalid = || validation_failed("Invalid vault keyring");
        let data: Value = serde_json::from_slice(payload).map_err(|_| invalid())?;
        let Value::Object(data) = data else {
            return Err(invalid());
        };
        if data.len() != 3
            || !["vault_id", "current_epoch", "keys"]
                .iter()
                .all(|key| data.contains_key(*key))
        {
            return Err(invalid());
        }
        let (Some(vault_id), Some(current_epoch), Some(encoded_keys)) = (
            data["vault_id"].as_str(),
            epoch_value(&data["current_epoch"]),
            data["keys"].as_object(),
        ) else {
            return Err(invalid());
        };
        let mut keys = BTreeMap::new();
        for (epoch_text, encoded) in encoded_keys {
            if !EPOCH_KEY.is_match(epoch_text) {
                return Err(invalid());
            }
            let epoch: i64 = epoch_text.parse().map_err(|_| invalid())?;
            if !(1..=U32_MAX).contains(&epoch) {
                return Err(invalid());
            }
            let key = encoded
                .as_str()
                .ok_or_else(invalid)
                .and_then(|text| b64url_decode(text).map_err(|_| invalid()))?;
            if key.len() != KEY_BYTES {
                return Err(invalid());
            }
            keys.insert(epoch, key);
        }
        new_keyring(vault_id.to_owned(), current_epoch, keys)
    }

    // Envelopes

    pub fn seal(
        &self,
        keyring: &VaultKeyring,
        purpose: SealPurpose,
        plaintext: &[u8],
        aad: &[u8],
    ) -> Result<Vec<u8>, DomainError> {
        let epoch = keyring.current_epoch;
        let nonce = (self.random)(NONCE_BYTES);
        let mut prefix = Vec::with_capacity(ENVELOPE_PREFIX_SIZE);
        prefix.extend_from_slice(ENVELOPE_MAGIC);
        prefix.push(ENVELOPE_VERSION);
        prefix.push(purpose.value());
        prefix.extend_from_slice(&(epoch as u32).to_be_bytes());
        prefix.extend_from_slice(&nonce);
        let key = Zeroizing::new(vault_subkey(keyring, seal_purpose_label(purpose), Some(epoch))?);
        let sealed = aes_gcm_encrypt(&key, &nonce, plaintext, &[prefix.as_slice(), aad].concat())?;
        prefix.extend_from_slice(&sealed);
        Ok(prefix)
    }

    /// Fails with `IntegrityError` on tampering or wrong purpose.
    pub fn open(
        &self,
        keyring: &VaultKeyring,
        purpose: SealPurpose,
        envelope: &[u8],
        aad: &[u8],
    ) -> Result<Vec<u8>, DomainError> {
        if envelope.len() < ENVELOPE_PREFIX_SIZE + TAG_BYTES {
            return Err(integrity_error("envelope"));
        }
        if &envelope[..4] != ENVELOPE_MAGIC || envelope[4] != ENVELOPE_VERSION || envelope[5] != purpose.value() {
            return Err(integrity_error("envelope"));
        }
        let epoch = i64::from(u32::from_be_bytes(envelope[6..10].try_into().expect("4 bytes")));
        if !keyring.keys.contains_key(&epoch) {
            return Err(integrity_error("envelope_epoch"));
        }
        let prefix = &envelope[..ENVELOPE_PREFIX_SIZE];
        let nonce = &envelope[10..ENVELOPE_PREFIX_SIZE];
        let key = Zeroizing::new(vault_subkey(keyring, seal_purpose_label(purpose), Some(epoch))?);
        aes_gcm_decrypt(&key, nonce, &envelope[ENVELOPE_PREFIX_SIZE..], &[prefix, aad].concat())
            .ok_or_else(|| integrity_error("envelope"))
    }

    /// zlib-compressed (level 6) canonical JSON, then `seal`.
    pub fn seal_json(
        &self,
        keyring: &VaultKeyring,
        purpose: SealPurpose,
        payload: &Value,
        aad: &[u8],
    ) -> Result<Vec<u8>, DomainError> {
        let encoded = canonical_json(payload);
        let mut encoder = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::new(6));
        encoder
            .write_all(&encoded)
            .map_err(|_| validation_failed("Sealed payload must be JSON serializable"))?;
        let compressed = encoder
            .finish()
            .map_err(|_| validation_failed("Sealed payload must be JSON serializable"))?;
        self.seal(keyring, purpose, &compressed, aad)
    }

    /// `open`, then inflate at most `max_json_bytes` (`None`: the adapter's limit); larger payloads fail closed.
    pub fn open_json(
        &self,
        keyring: &VaultKeyring,
        purpose: SealPurpose,
        envelope: &[u8],
        aad: &[u8],
        max_json_bytes: Option<i64>,
    ) -> Result<Value, DomainError> {
        let compressed = self.open(keyring, purpose, envelope, aad)?;
        let limit = max_json_bytes
            .map_or(self.max_json_bytes, |value| value.min(self.max_json_bytes))
            .max(0) as usize;
        let encoded = inflate_limited(&compressed, limit).ok_or_else(|| integrity_error("envelope_payload"))?;
        serde_json::from_slice(&encoded).map_err(|_| integrity_error("envelope_payload"))
    }

    // Header MAC

    /// HMAC-SHA256 under the current epoch's `header-mac` subkey, base64url without padding.
    pub fn header_mac(&self, keyring: &VaultKeyring, canonical_unsigned: &[u8]) -> Result<String, DomainError> {
        let key = Zeroizing::new(vault_subkey(
            keyring,
            KeyPurpose::HeaderMac.as_str(),
            Some(keyring.current_epoch),
        )?);
        Ok(b64url_encode(&hmac_sha256(&key, canonical_unsigned)))
    }

    pub fn verify_header_mac(&self, keyring: &VaultKeyring, canonical_unsigned: &[u8], mac: Option<&str>) -> bool {
        let Some(mac) = mac.filter(|mac| !mac.is_empty() && mac.is_ascii()) else {
            return false;
        };
        match self.header_mac(keyring, canonical_unsigned) {
            Ok(expected) => bytes_eq(expected.as_bytes(), mac.as_bytes()),
            Err(_) => false,
        }
    }

    // Recovery

    pub fn generate_recovery_code(&self) -> String {
        format_recovery_code(&(self.random)(RECOVERY_SECRET_BYTES))
    }

    /// Fails with `RecoveryCodeInvalidError` on bad characters or checksum.
    pub fn normalize_recovery_code(&self, code: &str) -> Result<String, DomainError> {
        Ok(format_recovery_code(&parse_recovery_code(code)?))
    }

    pub fn wrap_for_recovery(&self, keyring: &VaultKeyring, recovery_code: &str) -> Result<RecoveryWrap, DomainError> {
        let secret = Zeroizing::new(parse_recovery_code(recovery_code)?);
        let key = Zeroizing::new(recovery_wrap_key(&secret, &keyring.vault_id));
        let nonce = (self.random)(NONCE_BYTES);
        let payload = Zeroizing::new(self.keyring_to_bytes(keyring)?);
        let wrapped = aes_gcm_encrypt(&key, &nonce, &payload, keyring.vault_id.as_bytes())?;
        Ok(RecoveryWrap {
            alg: RECOVERY_ALG.to_owned(),
            nonce: b64url_encode(&nonce),
            wrapped_keyring: b64url_encode(&wrapped),
            confirmed_at: None,
        })
    }

    /// Fails with `RecoveryCodeInvalidError` when the code does not open the wrap.
    pub fn unwrap_with_recovery(
        &self,
        wrap: &RecoveryWrap,
        recovery_code: &str,
        vault_id: &str,
    ) -> Result<VaultKeyring, DomainError> {
        let secret = Zeroizing::new(parse_recovery_code(recovery_code)?);
        if wrap.alg != RECOVERY_ALG {
            return Err(validation_failed("Unsupported recovery wrap algorithm"));
        }
        let nonce = b64url_decode(&wrap.nonce).map_err(|_| recovery_code_invalid())?;
        let wrapped = b64url_decode(&wrap.wrapped_keyring).map_err(|_| recovery_code_invalid())?;
        if nonce.len() != NONCE_BYTES || wrapped.len() < TAG_BYTES {
            return Err(recovery_code_invalid());
        }
        let key = Zeroizing::new(recovery_wrap_key(&secret, vault_id));
        let payload = Zeroizing::new(
            aes_gcm_decrypt(&key, &nonce, &wrapped, vault_id.as_bytes()).ok_or_else(recovery_code_invalid)?,
        );
        let keyring = self
            .keyring_from_bytes(&payload)
            .map_err(|_| integrity_error("recovery_wrap"))?;
        if keyring.vault_id != vault_id {
            return Err(integrity_error("recovery_wrap"));
        }
        Ok(keyring)
    }

    // Device identity and sealed boxes

    pub fn generate_device_identity(&self) -> DeviceIdentity {
        let private_key = (self.random)(KEY_BYTES);
        let mut uuid_bytes = [0u8; 16];
        uuid_bytes.copy_from_slice(&(self.random)(16));
        let device_id = format!(
            "dev_{}",
            uuid::Builder::from_random_bytes(uuid_bytes).into_uuid().simple()
        );
        identity(device_id, private_key).expect("generated device identities are well-formed")
    }

    pub fn device_identity_to_bytes(&self, identity: &DeviceIdentity) -> Result<Vec<u8>, DomainError> {
        let mut payload = Map::new();
        payload.insert("v".to_owned(), Value::from(DEVICE_IDENTITY_VERSION));
        payload.insert("device_id".to_owned(), Value::from(identity.device_id.clone()));
        payload.insert(
            "private_key".to_owned(),
            Value::from(b64url_encode(&identity.private_key)),
        );
        Ok(canonical_json(&Value::Object(payload)))
    }

    pub fn device_identity_from_bytes(&self, payload: &[u8]) -> Result<DeviceIdentity, DomainError> {
        let invalid = || validation_failed("Invalid device identity");
        let data: Value = serde_json::from_slice(payload).map_err(|_| invalid())?;
        let Value::Object(data) = data else {
            return Err(invalid());
        };
        if data.len() != 3
            || !["v", "device_id", "private_key"]
                .iter()
                .all(|key| data.contains_key(*key))
        {
            return Err(invalid());
        }
        // `1.0` and `true` also count as 1; JSON writers never produce those.
        let version_ok = match &data["v"] {
            Value::Number(number) => number.as_f64() == Some(1.0),
            Value::Bool(flag) => *flag,
            _ => false,
        };
        let Some(device_id) = data["device_id"].as_str().filter(|_| version_ok) else {
            return Err(invalid());
        };
        let private_key = data["private_key"]
            .as_str()
            .ok_or_else(invalid)
            .and_then(|text| b64url_decode(text).map_err(|_| invalid()))?;
        if private_key.len() != KEY_BYTES {
            return Err(invalid());
        }
        identity(device_id.to_owned(), private_key)
    }

    pub fn seal_for_device(
        &self,
        recipient_public_key: &[u8],
        plaintext: &[u8],
        aad: &[u8],
    ) -> Result<Vec<u8>, DomainError> {
        let recipient: [u8; 32] = recipient_public_key
            .try_into()
            .map_err(|_| validation_failed("Device public key must be 32 bytes"))?;
        let ephemeral =
            StaticSecret::from(<[u8; 32]>::try_from((self.random)(KEY_BYTES).as_slice()).expect("32 bytes"));
        let ephemeral_public = PublicKey::from(&ephemeral).to_bytes();
        let shared = ephemeral.diffie_hellman(&PublicKey::from(recipient));
        if !shared.was_contributory() {
            return Err(validation_failed("Invalid device public key"));
        }
        let key = Zeroizing::new(hkdf_sha256(
            shared.as_bytes(),
            Some(&[ephemeral_public.as_slice(), recipient.as_slice()].concat()),
            SEALED_BOX_INFO,
            KEY_BYTES,
        ));
        let nonce = (self.random)(NONCE_BYTES);
        let mut sealed = Vec::with_capacity(SEALED_PREFIX_SIZE + plaintext.len() + TAG_BYTES);
        sealed.extend_from_slice(SEALED_BOX_MAGIC);
        sealed.push(SEALED_BOX_VERSION);
        sealed.extend_from_slice(&ephemeral_public);
        sealed.extend_from_slice(&nonce);
        let body = aes_gcm_encrypt(&key, &nonce, plaintext, &[sealed.as_slice(), aad].concat())?;
        sealed.extend_from_slice(&body);
        Ok(sealed)
    }

    pub fn open_sealed(&self, identity: &DeviceIdentity, sealed: &[u8], aad: &[u8]) -> Result<Vec<u8>, DomainError> {
        if sealed.len() < SEALED_PREFIX_SIZE + TAG_BYTES {
            return Err(integrity_error("sealed_box"));
        }
        if &sealed[..4] != SEALED_BOX_MAGIC || sealed[4] != SEALED_BOX_VERSION {
            return Err(integrity_error("sealed_box"));
        }
        let ephemeral_public: [u8; 32] = sealed[5..37].try_into().expect("32 bytes");
        let nonce = &sealed[37..SEALED_PREFIX_SIZE];
        let private = static_secret(&identity.private_key).ok_or_else(|| integrity_error("sealed_box"))?;
        let shared = private.diffie_hellman(&PublicKey::from(ephemeral_public));
        if !shared.was_contributory() {
            return Err(integrity_error("sealed_box"));
        }
        let recipient_public = PublicKey::from(&private).to_bytes();
        let key = Zeroizing::new(hkdf_sha256(
            shared.as_bytes(),
            Some(&[ephemeral_public.as_slice(), recipient_public.as_slice()].concat()),
            SEALED_BOX_INFO,
            KEY_BYTES,
        ));
        let prefix = &sealed[..SEALED_PREFIX_SIZE];
        aes_gcm_decrypt(&key, nonce, &sealed[SEALED_PREFIX_SIZE..], &[prefix, aad].concat())
            .ok_or_else(|| integrity_error("sealed_box"))
    }

    pub fn grant_auth(
        &self,
        identity: &DeviceIdentity,
        recipient_public_key: &[u8],
        payload: &[u8],
    ) -> Result<String, DomainError> {
        let key = Zeroizing::new(grant_auth_key(identity, recipient_public_key)?);
        Ok(b64url_encode(&hmac_sha256(&key, payload)))
    }

    pub fn verify_grant_auth(
        &self,
        identity: &DeviceIdentity,
        sender_public_key: &[u8],
        payload: &[u8],
        tag: &str,
    ) -> bool {
        if tag.is_empty() || !tag.is_ascii() {
            return false;
        }
        match self.grant_auth(identity, sender_public_key, payload) {
            Ok(expected) => bytes_eq(expected.as_bytes(), tag.as_bytes()),
            Err(_) => false,
        }
    }
}

impl bento_ports::security::VaultCryptoPort for VaultCrypto {
    fn generate_keyring(&self, vault_id: &str) -> Result<VaultKeyring, DomainError> {
        VaultCrypto::generate_keyring(self, vault_id)
    }
    fn rotate_keyring(&self, keyring: &VaultKeyring) -> Result<VaultKeyring, DomainError> {
        VaultCrypto::rotate_keyring(self, keyring)
    }
    fn keyring_to_bytes(&self, keyring: &VaultKeyring) -> Result<Vec<u8>, DomainError> {
        VaultCrypto::keyring_to_bytes(self, keyring)
    }
    fn keyring_from_bytes(&self, payload: &[u8]) -> Result<VaultKeyring, DomainError> {
        VaultCrypto::keyring_from_bytes(self, payload)
    }
    fn seal(
        &self,
        keyring: &VaultKeyring,
        purpose: SealPurpose,
        plaintext: &[u8],
        aad: &[u8],
    ) -> Result<Vec<u8>, DomainError> {
        VaultCrypto::seal(self, keyring, purpose, plaintext, aad)
    }
    fn open(
        &self,
        keyring: &VaultKeyring,
        purpose: SealPurpose,
        envelope: &[u8],
        aad: &[u8],
    ) -> Result<Vec<u8>, DomainError> {
        VaultCrypto::open(self, keyring, purpose, envelope, aad)
    }
    fn seal_json(
        &self,
        keyring: &VaultKeyring,
        purpose: SealPurpose,
        payload: &Value,
        aad: &[u8],
    ) -> Result<Vec<u8>, DomainError> {
        VaultCrypto::seal_json(self, keyring, purpose, payload, aad)
    }
    fn open_json(
        &self,
        keyring: &VaultKeyring,
        purpose: SealPurpose,
        envelope: &[u8],
        aad: &[u8],
        max_json_bytes: Option<i64>,
    ) -> Result<Value, DomainError> {
        VaultCrypto::open_json(self, keyring, purpose, envelope, aad, max_json_bytes)
    }
    fn header_mac(&self, keyring: &VaultKeyring, canonical_unsigned: &[u8]) -> Result<String, DomainError> {
        VaultCrypto::header_mac(self, keyring, canonical_unsigned)
    }
    fn verify_header_mac(&self, keyring: &VaultKeyring, canonical_unsigned: &[u8], mac: Option<&str>) -> bool {
        VaultCrypto::verify_header_mac(self, keyring, canonical_unsigned, mac)
    }
    fn generate_recovery_code(&self) -> String {
        VaultCrypto::generate_recovery_code(self)
    }
    fn normalize_recovery_code(&self, code: &str) -> Result<String, DomainError> {
        VaultCrypto::normalize_recovery_code(self, code)
    }
    fn wrap_for_recovery(&self, keyring: &VaultKeyring, recovery_code: &str) -> Result<RecoveryWrap, DomainError> {
        VaultCrypto::wrap_for_recovery(self, keyring, recovery_code)
    }
    fn unwrap_with_recovery(
        &self,
        wrap: &RecoveryWrap,
        recovery_code: &str,
        vault_id: &str,
    ) -> Result<VaultKeyring, DomainError> {
        VaultCrypto::unwrap_with_recovery(self, wrap, recovery_code, vault_id)
    }
    fn generate_device_identity(&self) -> DeviceIdentity {
        VaultCrypto::generate_device_identity(self)
    }
    fn device_identity_to_bytes(&self, identity: &DeviceIdentity) -> Result<Vec<u8>, DomainError> {
        VaultCrypto::device_identity_to_bytes(self, identity)
    }
    fn device_identity_from_bytes(&self, payload: &[u8]) -> Result<DeviceIdentity, DomainError> {
        VaultCrypto::device_identity_from_bytes(self, payload)
    }
    fn seal_for_device(
        &self,
        recipient_public_key: &[u8],
        plaintext: &[u8],
        aad: &[u8],
    ) -> Result<Vec<u8>, DomainError> {
        VaultCrypto::seal_for_device(self, recipient_public_key, plaintext, aad)
    }
    fn open_sealed(&self, identity: &DeviceIdentity, sealed: &[u8], aad: &[u8]) -> Result<Vec<u8>, DomainError> {
        VaultCrypto::open_sealed(self, identity, sealed, aad)
    }
    fn grant_auth(
        &self,
        identity: &DeviceIdentity,
        recipient_public_key: &[u8],
        payload: &[u8],
    ) -> Result<String, DomainError> {
        VaultCrypto::grant_auth(self, identity, recipient_public_key, payload)
    }
    fn verify_grant_auth(
        &self,
        identity: &DeviceIdentity,
        sender_public_key: &[u8],
        payload: &[u8],
        tag: &str,
    ) -> bool {
        VaultCrypto::verify_grant_auth(self, identity, sender_public_key, payload, tag)
    }
}

/// Static-static key of two devices (the same in both directions).
pub fn grant_auth_key(identity: &DeviceIdentity, peer_public_key: &[u8]) -> Result<Vec<u8>, DomainError> {
    let peer: [u8; 32] = peer_public_key
        .try_into()
        .map_err(|_| validation_failed("Device public key must be 32 bytes"))?;
    let private = static_secret(&identity.private_key).ok_or_else(|| validation_failed("Invalid device identity"))?;
    let shared = private.diffie_hellman(&PublicKey::from(peer));
    if !shared.was_contributory() {
        return Err(validation_failed("Invalid device public key"));
    }
    let own = PublicKey::from(&private).to_bytes();
    let salt = if own <= peer {
        [own, peer].concat()
    } else {
        [peer, own].concat()
    };
    Ok(hkdf_sha256(shared.as_bytes(), Some(&salt), GRANT_AUTH_INFO, KEY_BYTES))
}

/// `HKDF-SHA256(ikm=secret, salt="bento/v1/recovery", info=vault_id, length=32)`.
pub fn recovery_wrap_key(secret: &[u8], vault_id: &str) -> Vec<u8> {
    hkdf_sha256(secret, Some(RECOVERY_SALT), vault_id.as_bytes(), KEY_BYTES)
}

/// X25519 public key of a 32-byte private key (`X25519PrivateKey.public_key().public_bytes_raw()`).
pub fn x25519_public_key(private_key: &[u8]) -> Option<[u8; 32]> {
    static_secret(private_key).map(|secret| PublicKey::from(&secret).to_bytes())
}

fn static_secret(private_key: &[u8]) -> Option<StaticSecret> {
    <[u8; 32]>::try_from(private_key).ok().map(StaticSecret::from)
}

fn identity(device_id: String, private_key: Vec<u8>) -> Result<DeviceIdentity, DomainError> {
    let public_key = x25519_public_key(&private_key)
        .ok_or_else(|| validation_failed("Device keys must be 32-byte X25519 keys"))?
        .to_vec();
    new_device_identity(device_id, private_key, public_key)
}

/// An epoch: an int (not bool, not float) in `1..=U32_MAX`.
fn epoch_value(value: &Value) -> Option<i64> {
    let Value::Number(number) = value else { return None };
    let epoch = number.as_i64()?;
    (1..=U32_MAX).contains(&epoch).then_some(epoch)
}

/// zlib inflate of a complete stream into at most `limit` bytes; `None` if larger, truncated, corrupt, or followed
/// by trailing bytes (bounded decompression plus the tail/eof/unused checks).
pub(crate) fn inflate_limited(compressed: &[u8], limit: usize) -> Option<Vec<u8>> {
    let mut inflater = Decompress::new(true);
    let mut output = Vec::with_capacity(limit.min(64 * 1024));
    loop {
        if output.len() == output.capacity() {
            if output.len() > limit {
                return None;
            }
            let room = (limit + 1 - output.len()).min(1024 * 1024).max(1);
            output.reserve_exact(room);
        }
        let consumed = inflater.total_in() as usize;
        let produced = inflater.total_out();
        let status = inflater
            .decompress_vec(&compressed[consumed..], &mut output, FlushDecompress::None)
            .ok()?;
        if output.len() > limit {
            return None;
        }
        match status {
            Status::StreamEnd => break,
            Status::Ok | Status::BufError => {
                let progressed = inflater.total_in() as usize != consumed || inflater.total_out() != produced;
                if !progressed && output.len() < output.capacity() {
                    return None; // truncated stream
                }
            }
        }
    }
    (inflater.total_in() as usize == compressed.len()).then_some(output)
}

fn recovery_checksum(secret: &[u8]) -> u32 {
    let digest = Sha256::digest(secret);
    (u32::from(digest[0]) << 16 | u32::from(digest[1]) << 8 | u32::from(digest[2])) >> (24 - RECOVERY_CHECKSUM_BITS)
}

fn format_recovery_code(secret: &[u8]) -> String {
    // 180-bit value = secret (160 bits) || checksum (20 bits), read 5 bits at a time from the most significant end.
    let mut bits: Vec<u8> = Vec::with_capacity(RECOVERY_CHARS * 5);
    for byte in secret {
        bits.extend((0..8).rev().map(|shift| (byte >> shift) & 1));
    }
    let checksum = recovery_checksum(secret);
    bits.extend(
        (0..RECOVERY_CHECKSUM_BITS)
            .rev()
            .map(|shift| ((checksum >> shift) & 1) as u8),
    );
    let alphabet = CROCKFORD_ALPHABET.as_bytes();
    let chars: Vec<char> = bits
        .chunks(5)
        .map(|group| alphabet[group.iter().fold(0usize, |acc, bit| acc << 1 | usize::from(*bit))] as char)
        .collect();
    chars
        .chunks(4)
        .map(|group| group.iter().collect::<String>())
        .collect::<Vec<_>>()
        .join("-")
}

fn parse_recovery_code(code: &str) -> Result<Vec<u8>, DomainError> {
    let stripped = RECOVERY_SEPARATORS.replace_all(code, "");
    if !stripped.is_ascii() {
        return Err(recovery_code_invalid());
    }
    let cleaned: String = stripped
        .to_ascii_uppercase()
        .chars()
        .map(|char| match char {
            'O' => '0',
            'I' | 'L' => '1',
            other => other,
        })
        .collect();
    if cleaned.len() != RECOVERY_CHARS {
        return Err(recovery_code_invalid());
    }
    let mut bits: Vec<u8> = Vec::with_capacity(RECOVERY_CHARS * 5);
    for char in cleaned.chars() {
        let index = CROCKFORD_ALPHABET.find(char).ok_or_else(recovery_code_invalid)?;
        bits.extend((0..5).rev().map(|shift| ((index >> shift) & 1) as u8));
    }
    let secret: Vec<u8> = bits[..RECOVERY_SECRET_BYTES * 8]
        .chunks(8)
        .map(|group| group.iter().fold(0u8, |acc, bit| acc << 1 | bit))
        .collect();
    let checksum = bits[RECOVERY_SECRET_BYTES * 8..]
        .iter()
        .fold(0u32, |acc, bit| acc << 1 | u32::from(*bit));
    if !bytes_eq(&checksum.to_be_bytes(), &recovery_checksum(&secret).to_be_bytes()) {
        return Err(recovery_code_invalid());
    }
    Ok(secret)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::security::test_support::{deterministic_random, flip_bit, load, unhex};

    fn crypto() -> VaultCrypto {
        VaultCrypto::default()
    }

    fn seeded(seed: &str) -> VaultCrypto {
        VaultCrypto::new(Some(deterministic_random(seed.as_bytes())), None)
    }

    fn keyring() -> VaultKeyring {
        let mut keys = BTreeMap::new();
        keys.insert(1, vec![1u8; 32]);
        keys.insert(2, vec![2u8; 32]);
        new_keyring("vlt_alpha".to_owned(), 2, keys).unwrap()
    }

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

    fn purpose(code: i64) -> SealPurpose {
        SealPurpose::from_value(code).unwrap()
    }

    #[test]
    fn keyring_and_envelopes_match_reference_vectors() {
        let vectors = load("vault_crypto.json");
        let ring = keyring_from_json(&vectors["keyring"]);
        let fixed = crypto();
        assert_eq!(
            fixed.keyring_to_bytes(&ring).unwrap(),
            vectors["keyring_json"].as_str().unwrap().as_bytes()
        );
        assert_eq!(
            fixed
                .keyring_from_bytes(vectors["keyring_json"].as_str().unwrap().as_bytes())
                .unwrap(),
            ring
        );

        let generated = &vectors["generated"];
        let generator = seeded(generated["seed"].as_str().unwrap());
        let first = generator
            .generate_keyring(generated["vault_id"].as_str().unwrap())
            .unwrap();
        assert_eq!(first, keyring_from_json(&generated["keyring"]));
        let rotated = generator.rotate_keyring(&first).unwrap();
        assert_eq!(rotated, keyring_from_json(&generated["rotated"]));
        assert_eq!(
            generator.keyring_to_bytes(&rotated).unwrap(),
            generated["keyring_json"].as_str().unwrap().as_bytes()
        );

        for case in vectors["envelopes"].as_array().unwrap() {
            let purpose = purpose(case["purpose"].as_i64().unwrap());
            let plaintext = unhex(&case["plaintext"]);
            let aad = unhex(&case["aad"]);
            let envelope = seeded(case["seed"].as_str().unwrap())
                .seal(&ring, purpose, &plaintext, &aad)
                .unwrap();
            assert_eq!(hex::encode(&envelope), case["envelope"].as_str().unwrap());
            assert_eq!(fixed.open(&ring, purpose, &envelope, &aad).unwrap(), plaintext);
        }
        let old = &vectors["old_epoch_envelope"];
        assert_eq!(
            fixed
                .open(&ring, SealPurpose::Sync, &unhex(&old["envelope"]), b"")
                .unwrap(),
            unhex(&old["plaintext"])
        );

        let json = &vectors["seal_json"];
        let envelope = unhex(&json["envelope"]);
        let aad = unhex(&json["aad"]);
        assert_eq!(
            fixed
                .open_json(&ring, SealPurpose::Sync, &envelope, &aad, None)
                .unwrap(),
            json["payload"]
        );
        assert_eq!(
            canonical_json(&json["payload"]),
            json["canonical"].as_str().unwrap().as_bytes()
        );
        assert_eq!(
            hex::encode(fixed.open(&ring, SealPurpose::Sync, &envelope, &aad).unwrap()),
            json["compressed"].as_str().unwrap()
        );
        // Rust's deflate may emit other (equally valid) bytes than zlib, so compare what opens, not the envelope.
        let resealed = seeded(json["seed"].as_str().unwrap())
            .seal_json(&ring, SealPurpose::Sync, &json["payload"], &aad)
            .unwrap();
        assert_eq!(
            fixed
                .open_json(&ring, SealPurpose::Sync, &resealed, &aad, None)
                .unwrap(),
            json["payload"]
        );
        assert_eq!(resealed[..22], envelope[..22]);

        let bomb = &vectors["open_json_bomb"];
        let small = VaultCrypto::new(None, bomb["small_limit"].as_i64());
        assert!(
            small
                .open_json(&ring, SealPurpose::Snapshot, &unhex(&bomb["envelope"]), b"", None)
                .is_err()
        );
        let items = fixed
            .open_json(&ring, SealPurpose::Snapshot, &unhex(&bomb["envelope"]), b"", None)
            .unwrap();
        assert_eq!(items.as_array().unwrap().len() as u64, bomb["items"].as_u64().unwrap());
        for envelope in vectors["open_json_invalid"].as_array().unwrap() {
            let error = fixed
                .open_json(&ring, SealPurpose::Snapshot, &unhex(envelope), b"", None)
                .unwrap_err();
            assert_eq!(error.details["what"], Value::from("envelope_payload"));
        }

        let mac = &vectors["header_mac"];
        let unsigned = mac["unsigned"].as_str().unwrap().as_bytes();
        assert_eq!(fixed.header_mac(&ring, unsigned).unwrap(), mac["mac"].as_str().unwrap());
        assert!(fixed.verify_header_mac(&ring, unsigned, mac["mac"].as_str()));
    }

    #[test]
    fn recovery_and_identities_match_reference_vectors() {
        let vectors = load("vault_crypto.json");
        let ring = keyring_from_json(&vectors["keyring"]);
        let fixed = crypto();

        let recovery = &vectors["recovery"];
        let generator = seeded(recovery["seed"].as_str().unwrap());
        let code = generator.generate_recovery_code();
        assert_eq!(code, recovery["code"].as_str().unwrap());
        assert_eq!(
            hex::encode(parse_recovery_code(&code).unwrap()),
            recovery["secret"].as_str().unwrap()
        );
        assert_eq!(
            hex::encode(recovery_wrap_key(&unhex(&recovery["secret"]), &ring.vault_id)),
            recovery["wrap_key"].as_str().unwrap()
        );
        let wrap = generator.wrap_for_recovery(&ring, &code).unwrap();
        assert_eq!(wrap.alg, recovery["wrap"]["alg"].as_str().unwrap());
        assert_eq!(wrap.nonce, recovery["wrap"]["nonce"].as_str().unwrap());
        assert_eq!(
            wrap.wrapped_keyring,
            recovery["wrap"]["wrapped_keyring"].as_str().unwrap()
        );
        assert_eq!(fixed.unwrap_with_recovery(&wrap, &code, &ring.vault_id).unwrap(), ring);

        for case in vectors["recovery_normalize"].as_array().unwrap() {
            let input = case["input"].as_str().unwrap();
            match (fixed.normalize_recovery_code(input), case.get("ok")) {
                (Ok(code), Some(expected)) => assert_eq!(code, expected.as_str().unwrap(), "{input:?}"),
                (Err(error), None) => assert_eq!(error.code, case["error"].as_str().unwrap(), "{input:?}"),
                (result, expected) => panic!("{input:?}: got {result:?}, expected {expected:?}"),
            }
        }

        let device = &vectors["device_identity"];
        let identity = seeded(device["seed"].as_str().unwrap()).generate_device_identity();
        assert_eq!(identity.device_id, device["device_id"].as_str().unwrap());
        assert_eq!(
            hex::encode(&identity.private_key),
            device["private_key"].as_str().unwrap()
        );
        assert_eq!(
            hex::encode(&identity.public_key),
            device["public_key"].as_str().unwrap()
        );
        assert_eq!(
            fixed.device_identity_to_bytes(&identity).unwrap(),
            device["serialized"].as_str().unwrap().as_bytes()
        );
        assert_eq!(
            fixed
                .device_identity_from_bytes(device["serialized"].as_str().unwrap().as_bytes())
                .unwrap(),
            identity
        );

        let sealed_case = &vectors["sealed_box"];
        let aad = unhex(&sealed_case["aad"]);
        let sealed = seeded(sealed_case["seed"].as_str().unwrap())
            .seal_for_device(&identity.public_key, &unhex(&sealed_case["plaintext"]), &aad)
            .unwrap();
        assert_eq!(hex::encode(&sealed), sealed_case["sealed"].as_str().unwrap());
        assert_eq!(
            fixed.open_sealed(&identity, &sealed, &aad).unwrap(),
            unhex(&sealed_case["plaintext"])
        );

        let grant = &vectors["grant_auth"];
        let grants = seeded(grant["seed"].as_str().unwrap());
        let (sender, recipient) = (grants.generate_device_identity(), grants.generate_device_identity());
        assert_eq!(
            fixed.device_identity_to_bytes(&sender).unwrap(),
            grant["sender"].as_str().unwrap().as_bytes()
        );
        assert_eq!(
            fixed.device_identity_to_bytes(&recipient).unwrap(),
            grant["recipient"].as_str().unwrap().as_bytes()
        );
        let payload = unhex(&grant["payload"]);
        assert_eq!(
            hex::encode(grant_auth_key(&sender, &recipient.public_key).unwrap()),
            grant["key"].as_str().unwrap()
        );
        let auth = fixed.grant_auth(&sender, &recipient.public_key, &payload).unwrap();
        assert_eq!(auth, grant["auth"].as_str().unwrap());
        assert!(fixed.verify_grant_auth(&recipient, &sender.public_key, &payload, &auth));

        for payload in vectors["invalid_keyrings"].as_array().unwrap() {
            assert_eq!(
                fixed.keyring_from_bytes(&unhex(payload)).unwrap_err().code,
                "validation_failed"
            );
        }
        for payload in vectors["invalid_device_identities"].as_array().unwrap() {
            assert_eq!(
                fixed.device_identity_from_bytes(&unhex(payload)).unwrap_err().code,
                "validation_failed"
            );
        }

        let x25519 = &vectors["x25519"];
        let keys = x25519["keys"].as_array().unwrap();
        for key in keys {
            assert_eq!(
                hex::encode(x25519_public_key(&unhex(&key["private"])).unwrap()),
                key["public"].as_str().unwrap()
            );
        }
        let first = static_secret(&unhex(&keys[0]["private"])).unwrap();
        let peer: [u8; 32] = unhex(&keys[1]["public"]).try_into().unwrap();
        assert_eq!(
            hex::encode(first.diffie_hellman(&PublicKey::from(peer)).as_bytes()),
            x25519["shared_0_1"].as_str().unwrap()
        );
    }

    #[test]
    fn generate_and_rotate_keyring() {
        let crypto = crypto();
        let keyring = crypto.generate_keyring("vlt_new").unwrap();
        assert_eq!(keyring.vault_id, "vlt_new");
        assert_eq!(keyring.current_epoch, 1);
        let rotated = crypto.rotate_keyring(&keyring).unwrap();
        assert_eq!(rotated.current_epoch, 2);
        assert_eq!(rotated.keys[&1], keyring.keys[&1]);
        assert_ne!(rotated.keys[&2], keyring.keys[&1]);
        assert_eq!(crypto.rotate_keyring(&rotated).unwrap().current_epoch, 3);
        assert_ne!(crypto.generate_keyring("vlt_new").unwrap().keys[&1], keyring.keys[&1]);
    }

    #[test]
    fn keyring_serialization_is_canonical_json() {
        let payload = crypto().keyring_to_bytes(&keyring()).unwrap();
        let expected = format!(
            "{{\"current_epoch\":2,\"keys\":{{\"1\":\"{}\",\"2\":\"{}\"}},\"vault_id\":\"vlt_alpha\"}}",
            b64url_encode(&[1u8; 32]),
            b64url_encode(&[2u8; 32])
        );
        assert_eq!(payload, expected.as_bytes());
        assert_eq!(crypto().keyring_from_bytes(&payload).unwrap(), keyring());
    }

    #[test]
    fn envelope_round_trip_layout_and_aad() {
        let crypto = crypto();
        let ring = keyring();
        let envelope = crypto
            .seal(&ring, SealPurpose::Snapshot, b"snapshot bytes", b"context")
            .unwrap();
        assert_eq!(&envelope[..4], b"BENV");
        assert_eq!((envelope[4], envelope[5]), (1, 2));
        assert_eq!(&envelope[6..10], &2u32.to_be_bytes());
        assert_eq!(envelope.len(), 22 + 14 + 16);
        assert_eq!(
            crypto
                .open(&ring, SealPurpose::Snapshot, &envelope, b"context")
                .unwrap(),
            b"snapshot bytes"
        );
        assert_ne!(
            crypto.seal(&ring, SealPurpose::Snapshot, b"x", b"").unwrap(),
            crypto.seal(&ring, SealPurpose::Snapshot, b"x", b"").unwrap()
        );
        assert!(crypto.open(&ring, SealPurpose::Snapshot, &envelope, b"").is_err());
        assert!(crypto.open(&ring, SealPurpose::Snapshot, &envelope, b"other").is_err());
        for other in [SealPurpose::Sync, SealPurpose::DeviceRecord, SealPurpose::Pairing] {
            assert_eq!(
                crypto.open(&ring, other, &envelope, b"context").unwrap_err().code,
                "integrity_failed"
            );
        }
    }

    #[test]
    fn envelope_epoch_mismatch_fails_and_old_epochs_open() {
        let crypto = crypto();
        let envelope = crypto.seal(&keyring(), SealPurpose::Sync, b"ops", b"").unwrap();
        let mut relabelled = envelope.clone();
        relabelled[6..10].copy_from_slice(&1u32.to_be_bytes());
        assert!(crypto.open(&keyring(), SealPurpose::Sync, &relabelled, b"").is_err());
        let mut keys = BTreeMap::new();
        keys.insert(1, vec![1u8; 32]);
        let only_epoch_one = new_keyring("vlt_alpha".to_owned(), 1, keys).unwrap();
        let missing = crypto
            .open(&only_epoch_one, SealPurpose::Sync, &envelope, b"")
            .unwrap_err();
        assert_eq!(missing.details["what"], Value::from("envelope_epoch"));
        let old = crypto
            .seal(&only_epoch_one, SealPurpose::Sync, b"old ops", b"")
            .unwrap();
        let rotated = crypto.rotate_keyring(&keyring()).unwrap();
        assert_eq!(crypto.open(&rotated, SealPurpose::Sync, &old, b"").unwrap(), b"old ops");
    }

    #[test]
    fn every_envelope_bit_flip_and_truncation_fails() {
        let crypto = crypto();
        let ring = keyring();
        let envelope = crypto
            .seal(&ring, SealPurpose::DeviceRecord, b"device record payload", b"dev_1")
            .unwrap();
        for bit in 0..envelope.len() * 8 {
            assert!(
                crypto
                    .open(&ring, SealPurpose::DeviceRecord, &flip_bit(&envelope, bit), b"dev_1")
                    .is_err()
            );
        }
        for length in 0..envelope.len() {
            assert!(
                crypto
                    .open(&ring, SealPurpose::DeviceRecord, &envelope[..length], b"dev_1")
                    .is_err()
            );
        }
        assert!(
            crypto
                .open(
                    &ring,
                    SealPurpose::DeviceRecord,
                    &[envelope.as_slice(), &[0]].concat(),
                    b"dev_1"
                )
                .is_err()
        );
    }

    #[test]
    fn header_mac_verifies_and_rejects_edits() {
        let crypto = crypto();
        let ring = keyring();
        let unsigned = br#"{"bento":"vault-header","current_epoch":2,"v":1,"vault_id":"vlt_alpha"}"#;
        let mac = crypto.header_mac(&ring, unsigned).unwrap();
        assert_eq!(mac.len(), 43);
        assert!(crypto.verify_header_mac(&ring, unsigned, Some(&mac)));
        let edited = br#"{"bento":"vault-header","current_epoch":3,"v":1,"vault_id":"vlt_alpha"}"#;
        assert!(!crypto.verify_header_mac(&ring, edited, Some(&mac)));
        assert!(!crypto.verify_header_mac(&ring, unsigned, None));
        assert!(!crypto.verify_header_mac(&ring, unsigned, Some("")));
        assert!(!crypto.verify_header_mac(&ring, unsigned, Some(&format!("{mac}="))));
        assert!(!crypto.verify_header_mac(&ring, unsigned, Some(&"ñ".repeat(43))));
        assert!(!crypto.verify_header_mac(&crypto.rotate_keyring(&ring).unwrap(), unsigned, Some(&mac)));
    }

    #[test]
    fn recovery_code_format_and_round_trip() {
        let crypto = crypto();
        let format = Regex::new(r"^(?:[0-9A-HJKMNP-TV-Z]{4}-){8}[0-9A-HJKMNP-TV-Z]{4}$").unwrap();
        let mut codes = std::collections::HashSet::new();
        for _ in 0..50 {
            let code = crypto.generate_recovery_code();
            assert!(format.is_match(&code), "{code}");
            assert_eq!(crypto.normalize_recovery_code(&code).unwrap(), code);
            codes.insert(code);
        }
        assert_eq!(codes.len(), 50);

        let ring = keyring();
        let code = crypto.generate_recovery_code();
        let wrap = crypto.wrap_for_recovery(&ring, &code).unwrap();
        assert_eq!(wrap.alg, "hkdf-aesgcm-v1");
        let typed = code.to_lowercase().replace('-', " ");
        assert_eq!(crypto.unwrap_with_recovery(&wrap, &typed, "vlt_alpha").unwrap(), ring);
        let other = crypto.generate_recovery_code();
        assert_eq!(
            crypto
                .unwrap_with_recovery(&wrap, &other, "vlt_alpha")
                .unwrap_err()
                .code,
            "recovery_code_invalid"
        );
        assert_eq!(
            crypto.unwrap_with_recovery(&wrap, &code, "vlt_other").unwrap_err().code,
            "recovery_code_invalid"
        );
        let mut broken = wrap.clone();
        broken.nonce = "***".to_owned();
        assert_eq!(
            crypto
                .unwrap_with_recovery(&broken, &code, "vlt_alpha")
                .unwrap_err()
                .code,
            "recovery_code_invalid"
        );
        let mut broken = wrap.clone();
        broken.wrapped_keyring = String::new();
        assert_eq!(
            crypto
                .unwrap_with_recovery(&broken, &code, "vlt_alpha")
                .unwrap_err()
                .code,
            "recovery_code_invalid"
        );
        let mut other_alg = wrap.clone();
        other_alg.alg = "other".to_owned();
        assert_eq!(
            crypto
                .unwrap_with_recovery(&other_alg, &code, "vlt_alpha")
                .unwrap_err()
                .code,
            "validation_failed"
        );
        assert!(crypto.wrap_for_recovery(&ring, "not a code").is_err());
    }

    #[test]
    fn sealed_boxes_and_grant_auth() {
        let crypto = crypto();
        let recipient = crypto.generate_device_identity();
        let stranger = crypto.generate_device_identity();
        assert!(
            Regex::new(r"^dev_[0-9a-f]{32}$")
                .unwrap()
                .is_match(&recipient.device_id)
        );
        let sealed = crypto
            .seal_for_device(&recipient.public_key, b"keyring json", b"vlt_alpha")
            .unwrap();
        assert_eq!(&sealed[..5], b"BBOX\x01");
        assert_eq!(sealed.len(), 4 + 1 + 32 + 12 + 12 + 16);
        assert_eq!(
            crypto.open_sealed(&recipient, &sealed, b"vlt_alpha").unwrap(),
            b"keyring json"
        );
        assert!(crypto.open_sealed(&stranger, &sealed, b"vlt_alpha").is_err());
        assert!(crypto.open_sealed(&recipient, &sealed, b"vlt_beta").is_err());
        for bit in (0..sealed.len() * 8).step_by(3) {
            assert!(
                crypto
                    .open_sealed(&recipient, &flip_bit(&sealed, bit), b"vlt_alpha")
                    .is_err()
            );
        }
        assert!(crypto.seal_for_device(b"short", b"x", b"").is_err());
        assert_eq!(
            crypto.seal_for_device(&[0u8; 32], b"x", b"").unwrap_err().code,
            "validation_failed"
        );
        let mut low_order = sealed.clone();
        low_order[5..37].fill(0);
        assert_eq!(
            crypto
                .open_sealed(&recipient, &low_order, b"vlt_alpha")
                .unwrap_err()
                .code,
            "integrity_failed"
        );

        let sender = crypto.generate_device_identity();
        let tag = crypto
            .grant_auth(&sender, &recipient.public_key, b"grant payload")
            .unwrap();
        assert_eq!(tag.len(), 43);
        assert!(crypto.verify_grant_auth(&recipient, &sender.public_key, b"grant payload", &tag));
        assert!(crypto.verify_grant_auth(&sender, &recipient.public_key, b"grant payload", &tag));
        assert!(!crypto.verify_grant_auth(&recipient, &sender.public_key, b"grant payloaD", &tag));
        assert!(!crypto.verify_grant_auth(&stranger, &sender.public_key, b"grant payload", &tag));
        for bad in ["", &format!("{tag}="), &tag[..42], &"ñ".repeat(43)] {
            assert!(!crypto.verify_grant_auth(&recipient, &sender.public_key, b"grant payload", bad));
        }
        assert!(crypto.grant_auth(&sender, b"short", b"x").is_err());
        assert!(crypto.grant_auth(&sender, &[0u8; 32], b"x").is_err());
        assert!(!crypto.verify_grant_auth(&recipient, &[0u8; 32], b"x", &tag));
    }

    #[test]
    fn deterministic_random_makes_outputs_reproducible() {
        let (first, second) = (seeded("seed"), seeded("seed"));
        assert_eq!(
            first.generate_keyring("v").unwrap(),
            second.generate_keyring("v").unwrap()
        );
        assert_eq!(first.generate_recovery_code(), second.generate_recovery_code());
        assert_eq!(first.generate_device_identity(), second.generate_device_identity());
        assert_eq!(format!("{first:?}"), "VaultCrypto()");
    }

    #[test]
    fn keyring_parsing_rejects_malformed_input() {
        let key = b64url_encode(&[0u8; 32]);
        let payloads: Vec<Vec<u8>> = vec![
            b"".to_vec(),
            b"not json".to_vec(),
            b"\xff\xfe".to_vec(),
            b"[]".to_vec(),
            br#"{"vault_id":"v","current_epoch":1}"#.to_vec(),
            br#"{"vault_id":"v","current_epoch":1,"keys":{"1":"AAAA"}}"#.to_vec(),
            format!(r#"{{"vault_id":"v","current_epoch":true,"keys":{{"1":"{key}"}}}}"#).into_bytes(),
            format!(r#"{{"vault_id":"v","current_epoch":2,"keys":{{"1":"{key}"}}}}"#).into_bytes(),
            format!(r#"{{"vault_id":"v","current_epoch":1,"keys":{{"01":"{key}"}}}}"#).into_bytes(),
            format!(r#"{{"vault_id":"v","current_epoch":1,"keys":{{"1":"{key}*"}}}}"#).into_bytes(),
            format!(r#"{{"vault_id":"","current_epoch":1,"keys":{{"1":"{key}"}}}}"#).into_bytes(),
            format!(r#"{{"vault_id":"v","current_epoch":1,"keys":{{"1":"{key}"}},"x":1}}"#).into_bytes(),
        ];
        for payload in payloads {
            assert_eq!(
                crypto().keyring_from_bytes(&payload).unwrap_err().code,
                "validation_failed",
                "{}",
                String::from_utf8_lossy(&payload)
            );
        }
    }

    #[test]
    fn seal_json_round_trip_uses_zlib_canonical_json() {
        use std::io::Read as _;
        let crypto = crypto();
        let ring = keyring();
        let payload =
            serde_json::json!({"bento": "sync-batch", "v": 1, "ops": [{"filename": "café ✓.jpg", "favorite": true}]});
        let envelope = crypto.seal_json(&ring, SealPurpose::Sync, &payload, b"batch").unwrap();
        assert_eq!(
            crypto
                .open_json(&ring, SealPurpose::Sync, &envelope, b"batch", None)
                .unwrap(),
            payload
        );
        let inner = crypto.open(&ring, SealPurpose::Sync, &envelope, b"batch").unwrap();
        let mut decoded = Vec::new();
        flate2::read::ZlibDecoder::new(inner.as_slice())
            .read_to_end(&mut decoded)
            .unwrap();
        assert_eq!(decoded, canonical_json(&payload));
        assert!(
            crypto
                .open_json(&ring, SealPurpose::Sync, &envelope, b"", None)
                .is_err()
        );
    }

    #[test]
    fn open_json_rejects_bad_payloads_and_decompression_bombs() {
        use std::io::Write as _;
        let zlib = |data: &[u8]| {
            let mut encoder = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::new(6));
            encoder.write_all(data).unwrap();
            encoder.finish().unwrap()
        };
        let crypto = crypto();
        let ring = keyring();
        let mut big = b"[".to_vec();
        big.extend(b"0,".repeat(10_000));
        big.extend(b"0]");
        let bomb = crypto.seal(&ring, SealPurpose::Snapshot, &zlib(&big), b"").unwrap();
        let small = VaultCrypto::new(None, Some(1024));
        assert_eq!(
            small
                .open_json(&ring, SealPurpose::Snapshot, &bomb, b"", None)
                .unwrap_err()
                .code,
            "integrity_failed"
        );
        assert_eq!(
            crypto
                .open_json(&ring, SealPurpose::Snapshot, &bomb, b"", Some(1024))
                .unwrap_err()
                .code,
            "integrity_failed"
        );
        let items = crypto
            .open_json(&ring, SealPurpose::Snapshot, &bomb, b"", None)
            .unwrap();
        assert_eq!(items.as_array().unwrap().len(), 10_001);
        for raw in [
            b"not zlib".to_vec(),
            zlib(b"{not json"),
            [zlib(b"{}"), b"trailing".to_vec()].concat(),
        ] {
            let envelope = crypto.seal(&ring, SealPurpose::Snapshot, &raw, b"").unwrap();
            assert_eq!(
                crypto
                    .open_json(&ring, SealPurpose::Snapshot, &envelope, b"", None)
                    .unwrap_err()
                    .code,
                "integrity_failed"
            );
        }
    }

    fn code_with_aliasable_chars(crypto: &VaultCrypto) -> String {
        for _ in 0..10_000 {
            let code = crypto.generate_recovery_code();
            if code.contains('0') && code.contains('1') {
                return code;
            }
        }
        panic!("could not generate a code with 0 and 1");
    }

    #[test]
    fn recovery_code_normalization_aliases() {
        let crypto = crypto();
        let code = code_with_aliasable_chars(&crypto);
        let canonical = crypto.normalize_recovery_code(&code).unwrap();
        assert_eq!(canonical, code);
        let variants = [
            code.to_lowercase(),
            code.replace('-', ""),
            code.replace('-', " "),
            format!("  {}\n", code.replace('-', "  -  ")),
            code.replace('0', "O"),
            code.replace('0', "o"),
            code.replace('1', "I"),
            code.replace('1', "l"),
            code.replace('1', "L"),
            code.replace('-', "\u{2011}"),
        ];
        for variant in variants {
            assert_eq!(
                crypto.normalize_recovery_code(&variant).unwrap(),
                canonical,
                "{variant:?}"
            );
        }
    }

    #[test]
    fn recovery_code_rejects_invalid_input() {
        let crypto = crypto();
        let code = seeded("recovery").generate_recovery_code();
        let invalid = |candidate: &str| {
            assert_eq!(
                crypto.normalize_recovery_code(candidate).unwrap_err().code,
                "recovery_code_invalid",
                "{candidate:?}"
            );
        };
        // checksum
        let last = code.chars().last().unwrap();
        for replacement in "0123456789ABCDEFGHJKMNPQRSTVWXYZ".chars().filter(|char| *char != last) {
            invalid(&format!("{}{replacement}", &code[..code.len() - 1]));
        }
        let first = if code.starts_with('1') { '2' } else { '1' };
        invalid(&format!("{first}{}", &code[1..]));
        // length
        let compact = code.replace('-', "");
        for candidate in [
            code[..code.len() - 1].to_owned(),
            format!("{code}0"),
            String::new(),
            compact[..35].to_owned(),
        ] {
            invalid(&candidate);
        }
        // characters
        for bad in ["U", "*", "é", "З", "ß"] {
            invalid(&format!("{bad}{}", &code[1..]));
        }
    }

    #[test]
    fn device_identity_parsing_rejects_malformed_input() {
        let crypto = crypto();
        let identity = crypto.generate_device_identity();
        assert!(Regex::new(r"^dev_[0-9a-f]{32}$").unwrap().is_match(&identity.device_id));
        assert_eq!((identity.private_key.len(), identity.public_key.len()), (32, 32));
        assert_ne!(crypto.generate_device_identity().device_id, identity.device_id);
        let payload = crypto.device_identity_to_bytes(&identity).unwrap();
        let parsed: Value = serde_json::from_slice(&payload).unwrap();
        assert_eq!(parsed["device_id"], Value::from(identity.device_id.clone()));
        assert_eq!(crypto.device_identity_from_bytes(&payload).unwrap(), identity);

        let key = b64url_encode(&(0u8..32).collect::<Vec<_>>());
        let short = b64url_encode(&[0u8; 31]);
        let payloads: Vec<Vec<u8>> = vec![
            b"".to_vec(),
            b"{}".to_vec(),
            format!(r#"{{"v":2,"device_id":"dev_1","private_key":"{key}"}}"#).into_bytes(),
            format!(r#"{{"v":1,"device_id":"bad","private_key":"{key}"}}"#).into_bytes(),
            format!(r#"{{"v":1,"device_id":"dev_1","private_key":"{short}"}}"#).into_bytes(),
            br#"{"v":1,"device_id":"dev_1","private_key":"!!"}"#.to_vec(),
            format!(r#"{{"v":1,"device_id":7,"private_key":"{key}"}}"#).into_bytes(),
        ];
        for payload in payloads {
            assert_eq!(
                crypto.device_identity_from_bytes(&payload).unwrap_err().code,
                "validation_failed",
                "{}",
                String::from_utf8_lossy(&payload)
            );
        }
    }

    #[test]
    fn sealed_box_fails_closed_on_every_bit_flip_truncation_and_missing_aad() {
        let crypto = crypto();
        let recipient = crypto.generate_device_identity();
        let sealed = crypto
            .seal_for_device(&recipient.public_key, b"keyring json", b"vlt_alpha")
            .unwrap();
        assert_eq!(
            crypto.open_sealed(&recipient, &sealed, b"").unwrap_err().code,
            "integrity_failed"
        );
        for bit in 0..sealed.len() * 8 {
            assert_eq!(
                crypto
                    .open_sealed(&recipient, &flip_bit(&sealed, bit), b"vlt_alpha")
                    .unwrap_err()
                    .code,
                "integrity_failed"
            );
        }
        for length in 0..sealed.len() {
            assert_eq!(
                crypto
                    .open_sealed(&recipient, &sealed[..length], b"vlt_alpha")
                    .unwrap_err()
                    .code,
                "integrity_failed"
            );
        }
        assert_ne!(
            crypto.seal_for_device(&recipient.public_key, b"x", b"").unwrap(),
            crypto.seal_for_device(&recipient.public_key, b"x", b"").unwrap()
        );
        assert_eq!(
            crypto.seal_for_device(b"short", b"x", b"").unwrap_err().code,
            "validation_failed"
        );
    }

    #[test]
    fn grant_auth_is_deterministic_and_rejects_forgeries_and_flips() {
        let crypto = crypto();
        let (sender, recipient, stranger) = (
            crypto.generate_device_identity(),
            crypto.generate_device_identity(),
            crypto.generate_device_identity(),
        );
        let tag = crypto
            .grant_auth(&sender, &recipient.public_key, b"grant payload")
            .unwrap();
        assert!(Regex::new(r"^[A-Za-z0-9_-]{43}$").unwrap().is_match(&tag));
        assert_eq!(
            crypto
                .grant_auth(&sender, &recipient.public_key, b"grant payload")
                .unwrap(),
            tag
        );
        assert!(!crypto.verify_grant_auth(&recipient, &stranger.public_key, b"grant payload", &tag));
        let forged = crypto
            .grant_auth(&stranger, &recipient.public_key, b"grant payload")
            .unwrap();
        assert!(!crypto.verify_grant_auth(&recipient, &sender.public_key, b"grant payload", &forged));
        let raw = b64url_decode(&tag).unwrap();
        for bit in 0..raw.len() * 8 {
            let flipped = b64url_encode(&flip_bit(&raw, bit));
            assert!(!crypto.verify_grant_auth(&recipient, &sender.public_key, b"grant payload", &flipped));
        }
        assert_eq!(
            crypto.grant_auth(&sender, b"short", b"x").unwrap_err().code,
            "validation_failed"
        );
        assert_eq!(
            crypto.grant_auth(&sender, &[0u8; 32], b"x").unwrap_err().code,
            "validation_failed"
        );
        assert!(!crypto.verify_grant_auth(&recipient, b"short", b"x", &tag));
    }

    #[test]
    fn debug_output_and_errors_hide_secrets() {
        let crypto = crypto();
        let ring = keyring();
        let identity = crypto.generate_device_identity();
        assert!(!format!("{ring:?}").contains("keys"));
        let identity_text = format!("{identity:?}");
        assert!(!identity_text.contains(&format!("{:?}", identity.private_key)));
        assert!(!identity_text.contains("private"));
        assert_eq!(format!("{crypto:?}"), "VaultCrypto()");
        let secret_json = crypto.keyring_to_bytes(&ring).unwrap();
        let error = crypto
            .keyring_from_bytes(&secret_json[..secret_json.len() - 1])
            .unwrap_err();
        assert_eq!(error.code, "validation_failed");
        let secret = b64url_encode(&[1u8; 32]);
        assert!(!error.message.contains(&secret));
        assert!(!format!("{error:?}").contains(&secret));
        assert!(error.details.is_empty());
    }
}
