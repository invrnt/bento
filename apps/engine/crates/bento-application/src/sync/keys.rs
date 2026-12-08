//! Port of `bento/application/sync/keys.py`.
//!
//! `keys` messages (architecture § Keys messages): rotated keyrings granted per device, authenticated by the sender.
//!
//! ```json
//! {"bento": "keys", "v": 2, "vault_id": "vlt_…", "epoch": 2, "sender_device_id": "dev_a",
//!  "removed_device_ids": ["dev_c"],
//!  "grants": {"dev_b": {"sealed": "<b64url seal_for_device(pub_b, keyring_bytes, aad=vault_id)>",
//!                       "auth": "<grant_auth(sender identity, pub_b, grant_auth_payload(...))>"}}}
//! ```
//!
//! Sealed boxes alone are anonymous: anyone holding a recipient's public key (every device of the account, including
//! a removed one whose Telegram session is still alive) can make one. A grant is accepted only from an active device
//! of the local registry, never from a device removed by an applied keys message, and only when its `auth` tag
//! (static X25519 between sender and recipient) covers the whole message context.
//!
//! Epochs move exactly one step: a grant for `current + 1` is merged, a grant for `current` must agree with the keys
//! already held, and anything else is rejected. A newer epoch from another active device that has no grant for this
//! device (or lists it as removed) means this device was removed (`removes_this_device`).

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::sync::Arc;

use serde_json::{Map, Value, json};

use bento_domain::devices::Device;
use bento_domain::errors::{DomainError, INTEGRITY_FAILED, VALIDATION_FAILED};
use bento_domain::security::{DeviceIdentity, VaultKeyring};
use bento_domain::sync_codec::{b64url_decode, b64url_encode};
use bento_domain::sync_state::REMOVED_DEVICES;
use bento_domain::vault::canonical_json;
use bento_ports::pairing::DeviceRepositoryPort;
use bento_ports::repositories::ClockPort;
use bento_ports::security::VaultCryptoPort;
use bento_ports::vault::VaultContext;

use crate::pairing::codec::decode_public_key;
use crate::sync::state::SyncStateValues;

pub const KEYS_MARKER: &str = "keys";
pub const KEYS_VERSION: i64 = 2;
pub const GRANT_AUTH_MARKER: &str = "keys-grant";
const DEVICE_ID_PREFIX: &str = "dev_";
const MESSAGE_FIELDS: [&str; 7] = [
    "bento",
    "v",
    "vault_id",
    "epoch",
    "sender_device_id",
    "removed_device_ids",
    "grants",
];
const GRANT_FIELDS: [&str; 2] = ["sealed", "auth"];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeysGrant {
    pub sealed: String,
    pub auth: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeysMessage {
    pub vault_id: String,
    pub epoch: i64,
    pub sender_device_id: String,
    pub removed_device_ids: Vec<String>,
    pub grants: BTreeMap<String, KeysGrant>,
}

/// Canonical JSON every grant's `auth` tag covers: the whole message context plus this recipient's box.
pub fn grant_auth_payload(message: &KeysMessage, recipient_device_id: &str, sealed: &str) -> Vec<u8> {
    canonical_json(&json!({
        "bento": GRANT_AUTH_MARKER,
        "v": KEYS_VERSION,
        "vault_id": message.vault_id,
        "epoch": message.epoch,
        "sender_device_id": message.sender_device_id,
        "recipient_device_id": recipient_device_id,
        "removed_device_ids": message.removed_device_ids,
        "sealed": sealed,
    }))
}

/// Canonical JSON `.bkeys` document granting `keyring` to each `recipients` device id → X25519 public key.
///
/// Python default: `removed_device_ids = ()`.
pub fn build_keys_message(
    crypto: &dyn VaultCryptoPort,
    sender: &DeviceIdentity,
    keyring: &VaultKeyring,
    recipients: &BTreeMap<String, Vec<u8>>,
    removed_device_ids: &[String],
) -> Result<Vec<u8>, DomainError> {
    let removed: Vec<String> = removed_device_ids
        .iter()
        .cloned()
        .collect::<BTreeSet<String>>()
        .into_iter()
        .collect();
    let context = KeysMessage {
        vault_id: keyring.vault_id.clone(),
        epoch: keyring.current_epoch,
        sender_device_id: sender.device_id.clone(),
        removed_device_ids: removed.clone(),
        grants: BTreeMap::new(),
    };
    let all_ids = std::iter::once(&sender.device_id)
        .chain(removed.iter())
        .chain(recipients.keys());
    if !all_ids.into_iter().all(|device_id| is_device_id(device_id)) {
        return Err(DomainError::invalid("Invalid device id in a keys message"));
    }
    check_ids(&context, recipients.keys())?;
    let payload = crypto.keyring_to_bytes(keyring)?;
    let aad = keyring.vault_id.as_bytes();
    let mut grants = Map::new();
    for (device_id, public_key) in recipients {
        let sealed = b64url_encode(&crypto.seal_for_device(public_key, &payload, aad)?);
        let auth = crypto.grant_auth(sender, public_key, &grant_auth_payload(&context, device_id, &sealed))?;
        grants.insert(device_id.clone(), json!({"sealed": sealed, "auth": auth}));
    }
    Ok(canonical_json(&json!({
        "bento": KEYS_MARKER,
        "v": KEYS_VERSION,
        "vault_id": context.vault_id,
        "epoch": context.epoch,
        "sender_device_id": context.sender_device_id,
        "removed_device_ids": removed,
        "grants": Value::Object(grants),
    })))
}

fn invalid_message() -> DomainError {
    DomainError::invalid("Invalid keys message")
}

/// Strict v2 parsing; anything else (including v1 anonymous grants) fails with `ValidationFailedError`.
pub fn parse_keys_message(payload: &[u8]) -> Result<KeysMessage, DomainError> {
    let data: Value = serde_json::from_slice(payload).map_err(|_| invalid_message())?;
    let Some(data) = data.as_object() else {
        return Err(invalid_message());
    };
    if data.get("bento").and_then(Value::as_str) != Some(KEYS_MARKER) {
        return Err(invalid_message());
    }
    // `type(v) is int`: JSON integers only (no floats, no booleans).
    let version = data.get("v");
    if !version.is_some_and(|value| value.is_i64() || value.is_u64())
        || version.and_then(Value::as_i64) != Some(KEYS_VERSION)
    {
        return Err(DomainError::invalid("Unsupported keys message version"));
    }
    let keys: HashSet<&str> = data.keys().map(String::as_str).collect();
    if keys != MESSAGE_FIELDS.iter().copied().collect::<HashSet<&str>>() {
        return Err(invalid_message());
    }
    let vault_id = data["vault_id"]
        .as_str()
        .filter(|value| !value.is_empty())
        .ok_or_else(invalid_message)?;
    let epoch = epoch_of(&data["epoch"]).ok_or_else(invalid_message)?;
    let sender = data["sender_device_id"]
        .as_str()
        .filter(|value| is_device_id(value))
        .ok_or_else(invalid_message)?;
    let removed_items = data["removed_device_ids"].as_array().ok_or_else(invalid_message)?;
    let mut removed: Vec<String> = Vec::with_capacity(removed_items.len());
    for item in removed_items {
        let device_id = item
            .as_str()
            .filter(|value| is_device_id(value))
            .ok_or_else(invalid_message)?;
        if removed.iter().any(|known| known == device_id) {
            return Err(invalid_message());
        }
        removed.push(device_id.to_string());
    }
    let grants = data["grants"].as_object().ok_or_else(invalid_message)?;
    let mut parsed: BTreeMap<String, KeysGrant> = BTreeMap::new();
    for (device_id, grant) in grants {
        if !is_device_id(device_id) {
            return Err(invalid_message());
        }
        parsed.insert(device_id.clone(), grant_of(grant).ok_or_else(invalid_message)?);
    }
    let message = KeysMessage {
        vault_id: vault_id.to_string(),
        epoch,
        sender_device_id: sender.to_string(),
        removed_device_ids: removed,
        grants: parsed,
    };
    check_ids(&message, message.grants.keys())?;
    Ok(message)
}

/// Keyring to persist after a grant, or `None` when it brings nothing new.
///
/// The grant must be for this vault and epoch, and must agree with every key this device already holds; older
/// epochs this device knows but the grant lacks are kept.
pub fn merge_granted_keyring(
    current: &VaultKeyring,
    granted: &VaultKeyring,
    epoch: i64,
) -> Result<Option<VaultKeyring>, DomainError> {
    if granted.vault_id != current.vault_id || granted.current_epoch != epoch {
        return Err(DomainError::integrity("keys_grant"));
    }
    for (known_epoch, key) in current.keys.iter() {
        if granted
            .keys
            .get(known_epoch)
            .is_some_and(|granted_key| granted_key != key)
        {
            return Err(DomainError::integrity("keys_grant"));
        }
    }
    if epoch <= current.current_epoch && granted.keys.keys().all(|known| current.keys.contains_key(known)) {
        return Ok(None);
    }
    let mut keys = granted.keys.clone();
    for (known_epoch, key) in current.keys.iter() {
        keys.insert(*known_epoch, key.clone());
    }
    Ok(Some(VaultKeyring {
        vault_id: current.vault_id.clone(),
        current_epoch: epoch.max(current.current_epoch),
        keys,
    }))
}

/// Accepts the grant addressed to this device in a keys message, or rejects it with `IntegrityError`.
///
/// Trust anchors: this device's own identity and the X25519 public keys in the local device registry. Device ids
/// listed in `removed_device_ids` of an accepted message are remembered in `sync_state` (`removed_device_ids`) and
/// marked removed in the registry, so their later grants are rejected even when the removal op arrives later or a
/// stale op re-activates the registry row.
pub struct KeysGrantApplier {
    crypto: Arc<dyn VaultCryptoPort>,
    devices: Arc<dyn DeviceRepositoryPort>,
    values: SyncStateValues,
    clock: Arc<dyn ClockPort>,
}

impl KeysGrantApplier {
    pub fn new(
        crypto: Arc<dyn VaultCryptoPort>,
        devices: Arc<dyn DeviceRepositoryPort>,
        values: SyncStateValues,
        clock: Arc<dyn ClockPort>,
    ) -> Self {
        Self {
            crypto,
            devices,
            values,
            clock,
        }
    }

    pub async fn removed_device_ids(&self) -> Result<HashSet<String>, DomainError> {
        Ok(match self.values.get_json(REMOVED_DEVICES).await? {
            Some(Value::Array(items)) => items
                .iter()
                .filter_map(|item| item.as_str().map(str::to_string))
                .collect(),
            _ => HashSet::new(),
        })
    }

    /// Keyring to persist, or `None` when nothing is addressed to this device or the grant brings nothing new.
    pub async fn apply(
        &self,
        message: &KeysMessage,
        context: &VaultContext,
    ) -> Result<Option<VaultKeyring>, DomainError> {
        let identity = &context.device;
        let Some(grant) = message.grants.get(&identity.device_id) else {
            return Ok(None);
        };
        if message.vault_id != context.layout.vault_id {
            return Ok(None);
        }
        let current = context.keyring.current_epoch;
        if message.epoch > current + 1 {
            return Err(DomainError::integrity("keys_epoch_gap"));
        }
        if message.epoch < current {
            return Err(DomainError::integrity("keys_epoch_stale"));
        }
        let removed = self.removed_device_ids().await?;
        let sender_key = self
            .sender_public_key(&message.sender_device_id, identity, &removed)
            .await?;
        let auth_payload = grant_auth_payload(message, &identity.device_id, &grant.sealed);
        if !self
            .crypto
            .verify_grant_auth(identity, &sender_key, &auth_payload, &grant.auth)
        {
            return Err(DomainError::integrity("keys_grant_auth"));
        }
        let granted = self.open_grant(identity, &grant.sealed, &message.vault_id)?;
        let merged = merge_granted_keyring(&context.keyring, &granted, message.epoch)?;
        self.record_removals(&message.removed_device_ids, &removed).await?;
        Ok(merged)
    }

    fn open_grant(&self, identity: &DeviceIdentity, sealed: &str, vault_id: &str) -> Result<VaultKeyring, DomainError> {
        let opened = b64url_decode(sealed)
            .and_then(|sealed| self.crypto.open_sealed(identity, &sealed, vault_id.as_bytes()))
            .and_then(|opened| self.crypto.keyring_from_bytes(&opened));
        opened.map_err(|error| {
            if error.code == VALIDATION_FAILED {
                DomainError::integrity("keys_grant")
            } else {
                error
            }
        })
    }

    /// A rotation past this device's epoch, by another active registry device, that leaves this device out.
    ///
    /// No tag in such a message is addressed to this device, so only the sender rules can be checked; anyone able to
    /// post to the Sync channel can already deny service by deleting it, so a forged removal costs nothing more than
    /// a re-pairing.
    pub async fn removes_this_device(
        &self,
        message: &KeysMessage,
        context: &VaultContext,
    ) -> Result<bool, DomainError> {
        let identity = &context.device;
        if message.vault_id != context.layout.vault_id || message.sender_device_id == identity.device_id {
            return Ok(false);
        }
        if message.epoch <= context.keyring.current_epoch {
            return Ok(false);
        }
        if message.grants.contains_key(&identity.device_id) && !message.removed_device_ids.contains(&identity.device_id)
        {
            return Ok(false);
        }
        let removed = self.removed_device_ids().await?;
        match self
            .sender_public_key(&message.sender_device_id, identity, &removed)
            .await
        {
            Ok(_) => Ok(true),
            Err(error) if error.code == INTEGRITY_FAILED => Ok(false),
            Err(error) => Err(error),
        }
    }

    async fn sender_public_key(
        &self,
        sender_id: &str,
        identity: &DeviceIdentity,
        removed: &HashSet<String>,
    ) -> Result<Vec<u8>, DomainError> {
        if removed.contains(sender_id) {
            return Err(DomainError::integrity("keys_sender_removed"));
        }
        if sender_id == identity.device_id {
            return Ok(identity.public_key.clone());
        }
        let Some(sender) = self.devices.get(sender_id).await? else {
            return Err(DomainError::integrity("keys_sender_unknown"));
        };
        if !sender.active() {
            return Err(DomainError::integrity("keys_sender_removed"));
        }
        decode_public_key(&sender.public_key).map_err(|error| {
            if error.code == VALIDATION_FAILED {
                DomainError::integrity("keys_sender_unknown")
            } else {
                error
            }
        })
    }

    async fn record_removals(&self, device_ids: &[String], known: &HashSet<String>) -> Result<(), DomainError> {
        if device_ids.is_empty() {
            return Ok(());
        }
        if !device_ids.iter().all(|device_id| known.contains(device_id)) {
            let all: BTreeSet<String> = known.iter().cloned().chain(device_ids.iter().cloned()).collect();
            let sorted: Vec<String> = all.into_iter().collect();
            self.values.set_json(REMOVED_DEVICES, &json!(sorted)).await?;
        }
        let now = self.clock.now();
        for device_id in device_ids {
            if let Some(device) = self.devices.get(device_id).await? {
                if device.removed_at.is_none() && !device.current {
                    self.devices
                        .save(&Device {
                            removed_at: Some(now),
                            ..device
                        })
                        .await?;
                }
            }
        }
        Ok(())
    }
}

fn check_ids<'a>(message: &KeysMessage, recipients: impl IntoIterator<Item = &'a String>) -> Result<(), DomainError> {
    let removed: HashSet<&String> = message.removed_device_ids.iter().collect();
    let conflict = removed.contains(&message.sender_device_id)
        || recipients.into_iter().any(|recipient| removed.contains(recipient));
    if conflict {
        return Err(DomainError::invalid(
            "A keys message cannot grant keys to or come from a removed device",
        ));
    }
    Ok(())
}

/// A JSON integer (not a boolean, not a float) of at least 1.
fn epoch_of(value: &Value) -> Option<i64> {
    value.as_i64().filter(|epoch| *epoch >= 1)
}

/// `dev_<suffix>`, the only device ids a keys message may name.
pub fn is_device_id(value: &str) -> bool {
    value.starts_with(DEVICE_ID_PREFIX) && value.len() > DEVICE_ID_PREFIX.len()
}

fn grant_of(value: &Value) -> Option<KeysGrant> {
    let map = value.as_object()?;
    let keys: HashSet<&str> = map.keys().map(String::as_str).collect();
    if keys != GRANT_FIELDS.iter().copied().collect::<HashSet<&str>>() {
        return None;
    }
    let sealed = map["sealed"].as_str().filter(|text| !text.is_empty())?;
    let auth = map["auth"].as_str().filter(|text| !text.is_empty())?;
    Some(KeysGrant {
        sealed: sealed.to_string(),
        auth: auth.to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sync::test_support::{
        FakeCrypto, FixedClock, MemoryDeviceRegistry, MemorySyncState, account, at, layout, test_keyring,
    };
    use bento_domain::devices::DevicePlatform;
    use chrono::{DateTime, Utc};

    // test_sync_rules.py: strict parsing, grant payloads, keyring merges

    fn keys_json(overrides: &[(&str, Value)]) -> Vec<u8> {
        let mut message = json!({
            "bento": "keys",
            "v": 2,
            "vault_id": "vlt_1",
            "epoch": 2,
            "sender_device_id": "dev_a",
            "removed_device_ids": ["dev_c"],
            "grants": {"dev_b": {"sealed": "c2VhbGVk", "auth": "YXV0aA"}},
        });
        for (key, value) in overrides {
            message[*key] = value.clone();
        }
        serde_json::to_vec(&message).unwrap()
    }

    #[test]
    fn keys_messages_parse_strictly() {
        let message = parse_keys_message(&keys_json(&[])).unwrap();
        assert_eq!(
            (
                message.vault_id.as_str(),
                message.epoch,
                message.sender_device_id.as_str()
            ),
            ("vlt_1", 2, "dev_a")
        );
        assert_eq!(message.removed_device_ids, vec!["dev_c".to_string()]);
        assert_eq!(
            message.grants,
            [(
                "dev_b".to_string(),
                KeysGrant {
                    sealed: "c2VhbGVk".into(),
                    auth: "YXV0aA".into()
                }
            )]
            .into_iter()
            .collect()
        );
        let empty =
            parse_keys_message(&keys_json(&[("removed_device_ids", json!([])), ("grants", json!({}))])).unwrap();
        assert!(empty.grants.is_empty());
        let v1 = serde_json::to_vec(
            &json!({"bento": "keys", "v": 1, "vault_id": "vlt_1", "epoch": 2, "grants": {"dev_b": "c2VhbGVk"}}),
        )
        .unwrap();
        let bad: Vec<Vec<u8>> = vec![
            b"not json".to_vec(),
            b"[]".to_vec(),
            v1,
            keys_json(&[("v", json!(2.0))]),
            keys_json(&[("v", json!(true))]),
            keys_json(&[("v", json!(3))]),
            keys_json(&[("bento", json!("vault-header"))]),
            keys_json(&[("epoch", json!(true))]),
            keys_json(&[("epoch", json!(0))]),
            keys_json(&[("epoch", json!("2"))]),
            keys_json(&[("vault_id", json!(""))]),
            keys_json(&[("extra", json!(1))]),
            keys_json(&[("sender_device_id", json!("laptop"))]),
            keys_json(&[("sender_device_id", json!("dev_"))]),
            keys_json(&[("removed_device_ids", json!("dev_c"))]),
            keys_json(&[("removed_device_ids", json!(["dev_c", "dev_c"]))]),
            keys_json(&[("removed_device_ids", json!([3]))]),
            keys_json(&[("grants", json!({"dev_b": "c2VhbGVk"}))]),
            keys_json(&[("grants", json!({"dev_b": {"sealed": "c2VhbGVk"}}))]),
            keys_json(&[("grants", json!({"dev_b": {"sealed": "c2VhbGVk", "auth": ""}}))]),
            keys_json(&[(
                "grants",
                json!({"dev_b": {"sealed": "c2VhbGVk", "auth": "YXV0aA", "extra": "x"}}),
            )]),
            keys_json(&[("grants", json!({"bob": {"sealed": "c2VhbGVk", "auth": "YXV0aA"}}))]),
            keys_json(&[("removed_device_ids", json!(["dev_a"]))]),
            keys_json(&[("removed_device_ids", json!(["dev_b"]))]),
        ];
        for payload in bad {
            let error = parse_keys_message(&payload).unwrap_err();
            assert_eq!(error.code, VALIDATION_FAILED, "{}", String::from_utf8_lossy(&payload));
        }
    }

    #[test]
    fn grant_auth_payload_covers_the_whole_message_context() {
        let message = parse_keys_message(&keys_json(&[])).unwrap();
        let payload = grant_auth_payload(&message, "dev_b", "c2VhbGVk");
        assert_eq!(
            payload,
            br#"{"bento":"keys-grant","epoch":2,"recipient_device_id":"dev_b","removed_device_ids":["dev_c"],"sealed":"c2VhbGVk","sender_device_id":"dev_a","v":2,"vault_id":"vlt_1"}"#
                .to_vec()
        );
        let mut variants: HashSet<Vec<u8>> = [
            ("vault_id", json!("vlt_2")),
            ("epoch", json!(3)),
            ("sender_device_id", json!("dev_d")),
            ("removed_device_ids", json!([])),
        ]
        .into_iter()
        .map(|change| grant_auth_payload(&parse_keys_message(&keys_json(&[change])).unwrap(), "dev_b", "c2VhbGVk"))
        .collect();
        variants.insert(grant_auth_payload(&message, "dev_d", "c2VhbGVk"));
        variants.insert(grant_auth_payload(&message, "dev_b", "b3RoZXI"));
        assert!(!variants.contains(&payload));
        assert_eq!(variants.len(), 6);
    }

    #[test]
    fn built_keys_messages_are_canonical_and_parse() {
        let crypto = FakeCrypto::new();
        let sender = crypto.generate_device_identity();
        let recipient = crypto.generate_device_identity();
        let keyring = test_keyring("vlt_1", &[(1, b'a'), (2, b'b')], 2);
        let raw = build_keys_message(
            &crypto,
            &sender,
            &keyring,
            &[(recipient.device_id.clone(), recipient.public_key.clone())]
                .into_iter()
                .collect(),
            &["dev_z".to_string(), "dev_c".to_string(), "dev_z".to_string()],
        )
        .unwrap();
        let data: Value = serde_json::from_slice(&raw).unwrap();
        assert_eq!(raw, canonical_json(&data));
        let message = parse_keys_message(&raw).unwrap();
        assert_eq!(
            message.removed_device_ids,
            vec!["dev_c".to_string(), "dev_z".to_string()]
        );
        assert_eq!(message.sender_device_id, sender.device_id);
        let grant = &message.grants[&recipient.device_id];
        assert!(crypto.verify_grant_auth(
            &recipient,
            &sender.public_key,
            &grant_auth_payload(&message, &recipient.device_id, &grant.sealed),
            &grant.auth,
        ));
        let cases: Vec<(Vec<String>, BTreeMap<String, Vec<u8>>)> = vec![
            (
                vec!["dev_c".into()],
                [("dev_c".to_string(), recipient.public_key.clone())]
                    .into_iter()
                    .collect(),
            ),
            (vec![sender.device_id.clone()], BTreeMap::new()),
            (vec!["evil".into()], BTreeMap::new()),
        ];
        for (removed, recipients) in cases {
            let error = build_keys_message(&crypto, &sender, &keyring, &recipients, &removed).unwrap_err();
            assert_eq!(error.code, VALIDATION_FAILED);
        }
    }

    #[test]
    fn granted_keyrings_must_extend_the_local_one() {
        let current = test_keyring("vlt_1", &[(1, b'a')], 1);
        let granted = test_keyring("vlt_1", &[(1, b'a'), (2, b'b')], 2);

        let merged = merge_granted_keyring(&current, &granted, 2).unwrap().unwrap();
        assert_eq!(merged.current_epoch, 2);
        assert_eq!(merged.keys, granted.keys);
        assert_eq!(merge_granted_keyring(&merged, &granted, 2).unwrap(), None);
        let without_old = test_keyring("vlt_1", &[(2, b'b')], 2);
        assert_eq!(
            merge_granted_keyring(&current, &without_old, 2).unwrap().unwrap().keys,
            granted.keys
        );
        let conflicting = test_keyring("vlt_1", &[(1, b'c'), (2, b'b')], 2);
        assert_eq!(
            merge_granted_keyring(&current, &conflicting, 2).unwrap_err().code,
            INTEGRITY_FAILED
        );
        let other = test_keyring("vlt_other", &[(2, b'b')], 2);
        assert_eq!(
            merge_granted_keyring(&current, &other, 2).unwrap_err().code,
            INTEGRITY_FAILED
        );
        assert_eq!(
            merge_granted_keyring(&current, &granted, 3).unwrap_err().code,
            INTEGRITY_FAILED
        );
    }

    // test_keys_grants.py: sender-authenticated grants with in-memory doubles

    fn now() -> DateTime<Utc> {
        at(2026, 10, 31, 12, 0, 0)
    }

    struct World {
        crypto: Arc<FakeCrypto>,
        applier: KeysGrantApplier,
        devices: Arc<MemoryDeviceRegistry>,
        state: Arc<MemorySyncState>,
        keyring: VaultKeyring,
        me: DeviceIdentity,
        laptop: DeviceIdentity,
        phone: DeviceIdentity,
    }

    impl World {
        fn new() -> Self {
            let crypto = Arc::new(FakeCrypto::new());
            let (me, laptop, phone) = (
                crypto.generate_device_identity(),
                crypto.generate_device_identity(),
                crypto.generate_device_identity(),
            );
            let devices = MemoryDeviceRegistry::new();
            let state = MemorySyncState::new();
            let applier = KeysGrantApplier::new(
                crypto.clone(),
                devices.clone(),
                SyncStateValues::new(state.clone()),
                Arc::new(FixedClock(now())),
            );
            let keyring = crypto.generate_keyring("vlt_keys").unwrap();
            let world = Self {
                crypto,
                applier,
                devices,
                state,
                keyring,
                me,
                laptop,
                phone,
            };
            world.register(&world.me.clone(), None, true);
            world.register(&world.laptop.clone(), None, false);
            world.register(&world.phone.clone(), None, false);
            world.devices.saves.lock().clear();
            world
        }

        fn context(&self, keyring: &VaultKeyring) -> VaultContext {
            VaultContext::personal(layout("vlt_keys"), keyring.clone(), self.me.clone(), account())
        }

        fn register(&self, identity: &DeviceIdentity, removed_at: Option<DateTime<Utc>>, current: bool) {
            let mut device = Device::new(
                &identity.device_id,
                "Equipo",
                DevicePlatform::Linux,
                b64url_encode(&identity.public_key),
                now(),
            );
            device.removed_at = removed_at;
            device.current = current;
            self.devices.put(device);
        }

        fn removed(&self) -> Vec<String> {
            serde_json::from_str(&self.state.value(REMOVED_DEVICES).unwrap_or_else(|| "[]".into())).unwrap()
        }

        fn grant(
            &self,
            sender: &DeviceIdentity,
            keyring: &VaultKeyring,
            recipients: &[&DeviceIdentity],
            removed: &[&str],
        ) -> KeysMessage {
            let recipients: BTreeMap<String, Vec<u8>> = recipients
                .iter()
                .map(|item| (item.device_id.clone(), item.public_key.clone()))
                .collect();
            let removed: Vec<String> = removed.iter().map(|item| item.to_string()).collect();
            parse_keys_message(&build_keys_message(&*self.crypto, sender, keyring, &recipients, &removed).unwrap())
                .unwrap()
        }

        /// Keeps the epoch-1 key (a removed device knows it) and adds an attacker-chosen epoch 2.
        fn attacker_keyring(&self) -> VaultKeyring {
            let mut keys = self.keyring.keys.clone();
            keys.insert(2, vec![b'x'; 32]);
            VaultKeyring {
                vault_id: "vlt_keys".into(),
                current_epoch: 2,
                keys,
            }
        }

        async fn rejected(&self, message: &KeysMessage, what: &str, keyring: &VaultKeyring) {
            let error = self.applier.apply(message, &self.context(keyring)).await.unwrap_err();
            assert_eq!(error.code, INTEGRITY_FAILED);
            assert_eq!(error.details.get("what"), Some(&json!(what)));
        }

        fn rotate(&self, keyring: &VaultKeyring) -> VaultKeyring {
            self.crypto.rotate_keyring(keyring).unwrap()
        }
    }

    #[tokio::test]
    async fn grant_from_an_active_device_applies_and_records_its_removals() {
        let w = World::new();
        let rotated = w.rotate(&w.keyring);
        let message = w.grant(&w.laptop, &rotated, &[&w.me, &w.laptop], &[&w.phone.device_id]);

        let merged = w.applier.apply(&message, &w.context(&w.keyring)).await.unwrap();

        assert_eq!(merged, Some(rotated.clone()));
        assert_eq!(w.removed(), vec![w.phone.device_id.clone()]);
        let saves: Vec<(String, Option<DateTime<Utc>>)> = w
            .devices
            .saves
            .lock()
            .iter()
            .map(|item| (item.id.clone(), item.removed_at))
            .collect();
        assert_eq!(saves, vec![(w.phone.device_id.clone(), Some(now()))]);
        // Replays bring nothing new and emit no duplicate removal.
        assert_eq!(w.applier.apply(&message, &w.context(&rotated)).await.unwrap(), None);
        assert_eq!(w.devices.saves.lock().len(), 1);
        assert_eq!(w.removed(), vec![w.phone.device_id.clone()]);
    }

    #[tokio::test]
    async fn removal_already_known_locally_is_not_saved_again() {
        let w = World::new();
        let earlier = at(2026, 10, 30, 0, 0, 0);
        w.register(&w.phone, Some(earlier), false);
        w.devices.saves.lock().clear();
        let rotated = w.rotate(&w.keyring);
        w.applier
            .apply(
                &w.grant(&w.laptop, &rotated, &[&w.me], &[&w.phone.device_id]),
                &w.context(&w.keyring),
            )
            .await
            .unwrap();
        assert!(w.devices.saves.lock().is_empty());
        assert_eq!(w.removed(), vec![w.phone.device_id.clone()]);
        assert_eq!(
            w.devices.get_item(&w.phone.device_id).unwrap().removed_at,
            Some(earlier)
        );
    }

    #[tokio::test]
    async fn grant_from_an_unknown_device_is_rejected() {
        let w = World::new();
        let stranger = w.crypto.generate_device_identity();
        let message = w.grant(&stranger, &w.attacker_keyring(), &[&w.me], &[&w.laptop.device_id]);
        w.rejected(&message, "keys_sender_unknown", &w.keyring).await;
        assert!(w.devices.saves.lock().is_empty());
        assert_eq!(w.state.value(REMOVED_DEVICES), None);
    }

    #[tokio::test]
    async fn grant_from_a_device_removed_in_the_registry_is_rejected() {
        let w = World::new();
        w.register(&w.phone, Some(now()), false);
        let message = w.grant(&w.phone, &w.attacker_keyring(), &[&w.me], &[]);
        w.rejected(&message, "keys_sender_removed", &w.keyring).await;
    }

    #[tokio::test]
    async fn device_removed_by_an_applied_message_stays_rejected_when_its_row_is_reactivated() {
        let w = World::new();
        let rotated = w.rotate(&w.keyring);
        w.applier
            .apply(
                &w.grant(&w.laptop, &rotated, &[&w.me], &[&w.phone.device_id]),
                &w.context(&w.keyring),
            )
            .await
            .unwrap();
        // A stale or forged-HLC `device` op could bring the row back; the remembered removal still wins.
        w.register(&w.phone, None, false);
        let mut keys = BTreeMap::new();
        keys.insert(1_i64, w.keyring.keys[&1].clone());
        keys.insert(3_i64, vec![b'x'; 32]);
        let forged = VaultKeyring {
            vault_id: "vlt_keys".into(),
            current_epoch: 3,
            keys: keys.into_iter().collect(),
        };
        let message = w.grant(&w.phone, &forged, &[&w.me], &[&w.laptop.device_id]);
        w.rejected(&message, "keys_sender_removed", &rotated).await;
        assert_eq!(w.removed(), vec![w.phone.device_id.clone()]);
        assert_eq!(w.devices.get_item(&w.laptop.device_id).unwrap().removed_at, None);
    }

    #[tokio::test]
    async fn tampered_grants_are_rejected_before_anything_is_recorded() {
        let w = World::new();
        let rotated = w.rotate(&w.keyring);
        let message = w.grant(&w.laptop, &rotated, &[&w.me, &w.laptop], &[&w.phone.device_id]);
        let mine = message.grants[&w.me.device_id].clone();
        let other_box = w.grant(&w.laptop, &w.attacker_keyring(), &[&w.me], &[]).grants[&w.me.device_id]
            .sealed
            .clone();
        let mut flipped: Vec<char> = mine.auth.chars().collect();
        let index = flipped.len() - 2;
        flipped[index] = if flipped[index] != 'A' { 'A' } else { 'B' };
        let flipped: String = flipped.into_iter().collect();

        let with_grant = |grant: KeysGrant| {
            let mut changed = message.clone();
            changed.grants.insert(w.me.device_id.clone(), grant);
            changed
        };
        let tampered = vec![
            with_grant(KeysGrant {
                auth: flipped,
                ..mine.clone()
            }),
            with_grant(KeysGrant {
                sealed: other_box,
                ..mine.clone()
            }),
            with_grant(message.grants[&w.laptop.device_id].clone()),
            KeysMessage {
                removed_device_ids: vec![w.phone.device_id.clone(), "dev_victim".into()],
                ..message.clone()
            },
            KeysMessage {
                removed_device_ids: vec![],
                ..message.clone()
            },
            KeysMessage {
                sender_device_id: w.phone.device_id.clone(),
                ..message.clone()
            },
        ];
        for item in &tampered {
            w.rejected(item, "keys_grant_auth", &w.keyring).await;
        }
        // Epochs move one step at a time: a skipped epoch is refused before any tag is checked.
        w.rejected(
            &KeysMessage {
                epoch: 3,
                ..message.clone()
            },
            "keys_epoch_gap",
            &w.keyring,
        )
        .await;
        assert!(w.devices.saves.lock().is_empty());
        assert_eq!(w.state.value(REMOVED_DEVICES), None);
        assert_eq!(
            w.applier.apply(&message, &w.context(&w.keyring)).await.unwrap(),
            Some(rotated)
        );
    }

    #[tokio::test]
    async fn authentic_grant_that_conflicts_with_held_keys_is_still_rejected() {
        let w = World::new();
        let conflicting = test_keyring("vlt_keys", &[(1, b'z'), (2, b'y')], 2);
        let message = w.grant(&w.laptop, &conflicting, &[&w.me], &[&w.phone.device_id]);
        w.rejected(&message, "keys_grant", &w.keyring).await;
        assert!(w.devices.saves.lock().is_empty());
        assert_eq!(w.state.value(REMOVED_DEVICES), None);
    }

    #[tokio::test]
    async fn own_messages_are_checked_against_this_device_identity() {
        let w = World::new();
        w.devices.forget(&w.me.device_id);
        let rotated = w.rotate(&w.keyring);
        let own = w.grant(&w.me, &rotated, &[&w.me], &[&w.phone.device_id]);
        assert_eq!(
            w.applier.apply(&own, &w.context(&w.keyring)).await.unwrap(),
            Some(rotated)
        );
        let impostor = w.grant(&w.laptop, &w.attacker_keyring(), &[&w.me], &[]);
        let impostor = KeysMessage {
            sender_device_id: w.me.device_id.clone(),
            ..impostor
        };
        w.rejected(&impostor, "keys_grant_auth", &w.keyring).await;
    }

    #[tokio::test]
    async fn messages_without_a_grant_here_or_for_another_vault_change_nothing() {
        let w = World::new();
        let rotated = w.rotate(&w.keyring);
        let elsewhere = w.grant(&w.laptop, &rotated, &[&w.laptop], &[&w.phone.device_id]);
        assert_eq!(w.applier.apply(&elsewhere, &w.context(&w.keyring)).await.unwrap(), None);
        let other_vault = KeysMessage {
            vault_id: "vlt_other".into(),
            ..w.grant(&w.laptop, &rotated, &[&w.me], &[])
        };
        assert_eq!(
            w.applier.apply(&other_vault, &w.context(&w.keyring)).await.unwrap(),
            None
        );
        assert!(w.devices.saves.lock().is_empty());
        assert_eq!(w.state.value(REMOVED_DEVICES), None);
    }

    #[tokio::test]
    async fn unreadable_sealed_box_with_a_valid_tag_is_rejected() {
        let w = World::new();
        let message = w.grant(&w.laptop, &w.rotate(&w.keyring), &[&w.me], &[]);
        let sealed = "not-base64!";
        let auth = w
            .crypto
            .grant_auth(
                &w.laptop,
                &w.me.public_key,
                &grant_auth_payload(&message, &w.me.device_id, sealed),
            )
            .unwrap();
        let mut grants = BTreeMap::new();
        grants.insert(
            w.me.device_id.clone(),
            KeysGrant {
                sealed: sealed.into(),
                auth,
            },
        );
        w.rejected(&KeysMessage { grants, ..message }, "keys_grant", &w.keyring)
            .await;
    }

    #[tokio::test]
    async fn stale_epochs_are_rejected_and_the_current_one_brings_nothing_new() {
        let w = World::new();
        let rotated = w.rotate(&w.keyring);
        let current = w.grant(&w.laptop, &rotated, &[&w.me], &[]);
        assert_eq!(w.applier.apply(&current, &w.context(&rotated)).await.unwrap(), None);
        let stale = w.grant(&w.laptop, &w.keyring, &[&w.me], &[]);
        w.rejected(&stale, "keys_epoch_stale", &rotated).await;
    }

    #[tokio::test]
    async fn a_rotation_without_this_device_from_an_active_peer_means_it_was_removed() {
        let w = World::new();
        let rotated = w.rotate(&w.keyring);
        let stranger = w.crypto.generate_device_identity();
        let removes = |message: KeysMessage, keyring: VaultKeyring| {
            let context = w.context(&keyring);
            let applier = &w.applier;
            async move { applier.removes_this_device(&message, &context).await.unwrap() }
        };
        assert!(removes(w.grant(&w.laptop, &rotated, &[&w.laptop], &[]), w.keyring.clone()).await);
        assert!(
            removes(
                w.grant(&w.laptop, &rotated, &[&w.laptop], &[&w.me.device_id]),
                w.keyring.clone()
            )
            .await
        );
        assert!(
            !removes(
                w.grant(&w.laptop, &rotated, &[&w.me, &w.laptop], &[]),
                w.keyring.clone()
            )
            .await
        );
        assert!(
            !removes(w.grant(&stranger, &rotated, &[&w.laptop], &[]), w.keyring.clone()).await,
            "unknown senders remove nobody"
        );
        assert!(
            !removes(w.grant(&w.me, &rotated, &[&w.laptop], &[]), w.keyring.clone()).await,
            "never this device's own message"
        );
        assert!(
            !removes(w.grant(&w.laptop, &rotated, &[&w.laptop], &[]), rotated.clone()).await,
            "only a newer epoch"
        );
        w.applier
            .apply(
                &w.grant(&w.laptop, &rotated, &[&w.me], &[&w.phone.device_id]),
                &w.context(&w.keyring),
            )
            .await
            .unwrap();
        let next = w.rotate(&rotated);
        assert!(
            !removes(w.grant(&w.phone, &next, &[&w.laptop], &[]), rotated.clone()).await,
            "removed senders remove nobody"
        );
    }
}
