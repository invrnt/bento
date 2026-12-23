//! In-memory doubles for the shared-space tests: the `spaces` table, the member registry (which also applies signed
//! batches of `member`/`space` ops, like the SQLite applier) and a deterministic `SpaceCryptoPort`.
//!
//! [`FakeSpaceCrypto`] does not encrypt or really sign: a "public key" is SHA-256 of the private one, a signature is
//! SHA-256(public key | message) twice, and a sealed box is `box_pub | tag | plaintext`. It keeps the observable
//! contract: signatures only verify for the signer's public key, boxes only open with the recipient's keys and AAD.

use std::collections::BTreeMap;
use std::sync::Arc;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use parking_lot::Mutex;
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};

use bento_domain::errors::DomainError;
use bento_domain::security::{SealPurpose, VaultKeyring};
use bento_domain::space_crypto::{SignatureVerifier, safety_ikm, safety_indexes};
use bento_domain::space_membership::{MemberKeys, OwnerKeys};
use bento_domain::space_rules::{KeysEffect, MemberRecord, OpTarget, Registry, authorize_op};
use bento_domain::spaces::{SpaceGrant, SpaceKind, SpaceRole, SpaceRow, SpaceState};
use bento_domain::sync::{SyncEntity, SyncOperation};
use bento_domain::sync_codec::b64url_decode;
use bento_domain::vault::{VaultUsage, parse_aware_isoformat};
use bento_ports::security::{OpenedSigned, SpaceCryptoPort};
use bento_ports::spaces::{SpaceRegistryPort, SpaceRepositoryPort, StateWrite};
use bento_ports::sync::{EntityStateStream, PurgedEntry, SignedApply, SyncApplierPort, SyncApplyPort};

use super::{SharedSessionDeps, SpaceSessions};
use crate::vault::tests_support::{Cloud, MemoryKeyStore, TestDevice, ready_device, start};

/// A well-formed shared space id (`spc_` + 22 characters).
pub const SPACE_ID: &str = "spc_AAAAAAAAAAAAAAAAAAAAAA";
pub const OWNER_ID: i64 = 42;
pub const FILES_CHANNEL: i64 = -2001;
pub const SYNC_CHANNEL: i64 = -2002;

/// Member keys whose private halves are copies of `byte` (and `byte + 1`).
pub fn member_keys(key_version: i64, byte: u8) -> MemberKeys {
    MemberKeys {
        key_version,
        sign_priv: vec![byte; 32],
        box_priv: vec![byte.wrapping_add(1); 32],
    }
}

/// A space keyring holding `epochs`; the key of epoch `n` is always the same bytes, so copies merge.
pub fn space_keyring(epochs: &[i64]) -> VaultKeyring {
    VaultKeyring {
        vault_id: SPACE_ID.to_string(),
        current_epoch: epochs.iter().copied().max().unwrap_or(1),
        keys: epochs
            .iter()
            .map(|epoch| (*epoch, vec![(*epoch as u8).wrapping_mul(16); 32]))
            .collect(),
    }
}

pub fn owner_anchor() -> OwnerKeys {
    OwnerKeys {
        user_id: OWNER_ID,
        key_version: 1,
        keys: BTreeMap::from([(1, FakeSpaceCrypto.sign_public_key(&member_keys(1, 0x42)).unwrap())]),
    }
}

pub fn grant(user_id: i64, member: MemberKeys, keyring: VaultKeyring) -> SpaceGrant {
    SpaceGrant {
        space_id: SPACE_ID.to_string(),
        files_channel_id: FILES_CHANNEL,
        sync_channel_id: SYNC_CHANNEL,
        keyring,
        user_id,
        role: if user_id == OWNER_ID {
            SpaceRole::Owner
        } else {
            SpaceRole::Member
        },
        member,
        name: Some("Familia".into()),
        color: Some("green".into()),
        created_at: start(),
        joined_at: start(),
        owner: owner_anchor(),
    }
}

/// A ready personal vault plus the shared-space doubles, wired into `SpaceSessions::with_shared`.
pub struct SharedDevice {
    pub device: TestDevice,
    pub sessions: Arc<SpaceSessions>,
    pub spaces: Arc<MemorySpaces>,
    pub registry: Arc<MemoryRegistry>,
    pub key_store: Arc<MemoryKeyStore>,
}

impl SharedDevice {
    pub async fn user_id(&self) -> i64 {
        self.sessions
            .require(bento_domain::spaces::PERSONAL_SPACE_ID)
            .await
            .unwrap()
            .account
            .user_id
    }
}

pub async fn shared_device() -> SharedDevice {
    let cloud = Cloud::new();
    let device = ready_device(&cloud, "desk").await;
    let spaces = Arc::new(MemorySpaces::default());
    let registry = Arc::new(MemoryRegistry::default());
    let key_store = device.key_store.clone();
    let sessions = Arc::new(SpaceSessions::with_shared(
        device.vault.clone(),
        SharedSessionDeps {
            key_store: key_store.clone(),
            spaces: spaces.clone(),
            registry: registry.clone(),
            clock: device.clock.clone(),
        },
    ));
    SharedDevice {
        device,
        sessions,
        spaces,
        registry,
        key_store,
    }
}

// The `spaces` table ---------------------------------------------------------------------------------------------

#[derive(Default)]
pub struct MemorySpaces {
    pub rows: Mutex<BTreeMap<String, SpaceRow>>,
}

#[async_trait]
impl SpaceRepositoryPort for MemorySpaces {
    async fn get(&self, space_id: &str) -> Result<Option<SpaceRow>, DomainError> {
        Ok(self.rows.lock().get(space_id).cloned())
    }

    async fn list(&self) -> Result<Vec<SpaceRow>, DomainError> {
        let mut rows: Vec<SpaceRow> = self.rows.lock().values().cloned().collect();
        rows.sort_by_key(|row| (row.kind != SpaceKind::Personal, row.joined_at));
        Ok(rows)
    }

    async fn upsert(&self, row: &SpaceRow) -> Result<(), DomainError> {
        let mut rows = self.rows.lock();
        let notify = rows.get(&row.space_id).map_or(row.notify, |existing| existing.notify);
        rows.insert(row.space_id.clone(), SpaceRow { notify, ..row.clone() });
        Ok(())
    }

    async fn set_state(
        &self,
        space_id: &str,
        state: SpaceState,
        ended_at: Option<DateTime<Utc>>,
    ) -> Result<(), DomainError> {
        let mut rows = self.rows.lock();
        let row = rows
            .get_mut(space_id)
            .ok_or_else(|| DomainError::space_not_found(space_id))?;
        row.state = state;
        row.ended_at = ended_at;
        Ok(())
    }

    async fn set_notify(&self, space_id: &str, notify: bool) -> Result<(), DomainError> {
        let mut rows = self.rows.lock();
        let row = rows
            .get_mut(space_id)
            .ok_or_else(|| DomainError::space_not_found(space_id))?;
        row.notify = notify;
        Ok(())
    }

    async fn usage(&self, _space_id: &str) -> Result<VaultUsage, DomainError> {
        Ok(VaultUsage::default())
    }

    async fn delete(&self, space_id: &str) -> Result<(), DomainError> {
        self.rows.lock().remove(space_id);
        Ok(())
    }
}

// The member registry and signed batches -------------------------------------------------------------------------

#[derive(Default)]
pub struct MemoryRegistry {
    pub members: Mutex<BTreeMap<(String, i64), MemberRecord>>,
    pub anchors: Mutex<BTreeMap<String, OwnerKeys>>,
    /// Applied `space` entity fields by space id.
    pub space_fields: Mutex<BTreeMap<String, Map<String, Value>>>,
    /// `(batch_id, signer, ops)` of every signed batch applied.
    pub signed_batches: Mutex<Vec<(String, i64, Vec<SyncOperation>)>>,
}

fn bytes_field(fields: &Map<String, Value>, key: &str) -> Option<Vec<u8>> {
    fields
        .get(key)
        .and_then(Value::as_str)
        .and_then(|text| b64url_decode(text).ok())
}

fn time_field(fields: &Map<String, Value>, key: &str) -> Option<DateTime<Utc>> {
    fields.get(key).and_then(Value::as_str).and_then(parse_aware_isoformat)
}

fn apply_member(
    record: Option<MemberRecord>,
    space_id: &str,
    user_id: i64,
    fields: &Map<String, Value>,
) -> MemberRecord {
    let mut record = record.unwrap_or_else(|| MemberRecord {
        space_id: space_id.to_string(),
        user_id,
        name: String::new(),
        username: None,
        role: SpaceRole::Member,
        sign_pub: Vec::new(),
        box_pub: Vec::new(),
        key_version: 1,
        added_at: start(),
        removed_at: None,
        left_at: None,
        verified_fingerprint: None,
    });
    for (key, value) in fields {
        match key.as_str() {
            "name" => record.name = value.as_str().unwrap_or_default().to_string(),
            "username" => record.username = value.as_str().map(str::to_string),
            "role" => {
                record.role = value
                    .as_str()
                    .and_then(|role| role.parse().ok())
                    .unwrap_or(SpaceRole::Member)
            }
            "sign_pub" => record.sign_pub = bytes_field(fields, key).unwrap_or_default(),
            "box_pub" => record.box_pub = bytes_field(fields, key).unwrap_or_default(),
            "key_version" => record.key_version = value.as_i64().unwrap_or(1),
            "added_at" => record.added_at = time_field(fields, key).unwrap_or(record.added_at),
            "removed_at" => record.removed_at = time_field(fields, key),
            "left_at" => record.left_at = time_field(fields, key),
            _ => {}
        }
    }
    record
}

#[async_trait]
impl SpaceRegistryPort for MemoryRegistry {
    async fn registry(&self, space_id: &str) -> Result<Registry, DomainError> {
        let anchor = self.anchors.lock().get(space_id).cloned();
        Ok(Registry {
            space_id: space_id.to_string(),
            owner_user_id: anchor.as_ref().map_or(0, |anchor| anchor.user_id),
            members: self
                .members
                .lock()
                .values()
                .filter(|record| record.space_id == space_id)
                .map(|record| (record.user_id, record.entry()))
                .collect(),
            owner_keys: anchor.map(|anchor| anchor.keys).unwrap_or_default(),
        })
    }

    async fn member(&self, space_id: &str, user_id: i64) -> Result<Option<MemberRecord>, DomainError> {
        Ok(self.members.lock().get(&(space_id.to_string(), user_id)).cloned())
    }

    async fn members(&self, space_id: &str, include_former: bool) -> Result<Vec<MemberRecord>, DomainError> {
        Ok(self
            .members
            .lock()
            .values()
            .filter(|record| record.space_id == space_id)
            .filter(|record| include_former || (record.removed_at.is_none() && record.left_at.is_none()))
            .cloned()
            .collect())
    }

    async fn owner(&self, space_id: &str) -> Result<MemberRecord, DomainError> {
        let owner = self.anchors.lock().get(space_id).map(|anchor| anchor.user_id);
        owner
            .and_then(|user_id| self.members.lock().get(&(space_id.to_string(), user_id)).cloned())
            .ok_or_else(|| DomainError::simple("space_member_not_found", "Member not found"))
    }

    async fn set_verified(&self, space_id: &str, user_id: i64, fingerprint: Option<&str>) -> Result<(), DomainError> {
        let mut members = self.members.lock();
        let record = members
            .get_mut(&(space_id.to_string(), user_id))
            .ok_or_else(|| DomainError::simple("space_member_not_found", "Member not found"))?;
        record.verified_fingerprint = fingerprint.map(str::to_string);
        Ok(())
    }

    async fn apply_keys_effect(
        &self,
        space_id: &str,
        effect: &KeysEffect,
        at: DateTime<Utc>,
        _state: &[StateWrite],
    ) -> Result<(), DomainError> {
        let mut members = self.members.lock();
        if let Some(rekey) = &effect.rekey {
            if let Some(record) = members.get_mut(&(space_id.to_string(), effect.sender_user_id)) {
                record.key_version = rekey.key_version;
                record.sign_pub = rekey.sign_pub.clone();
                record.box_pub = rekey.box_pub.clone();
            }
        }
        if let Some(readmission) = &effect.readmission
            && let Some(record) = members.get_mut(&(space_id.to_string(), readmission.user_id))
        {
            record.key_version = readmission.key_version;
            record.sign_pub = readmission.sign_pub.clone();
            record.box_pub = readmission.box_pub.clone();
        }
        for user_id in &effect.removed_user_ids {
            if let Some(record) = members.get_mut(&(space_id.to_string(), *user_id)) {
                record.removed_at = Some(at);
            }
        }
        Ok(())
    }

    async fn owner_keys(&self, space_id: &str) -> Result<Option<OwnerKeys>, DomainError> {
        Ok(self.anchors.lock().get(space_id).cloned())
    }

    async fn anchor_owner_keys(&self, space_id: &str, owner: &OwnerKeys) -> Result<OwnerKeys, DomainError> {
        let mut anchors = self.anchors.lock();
        let merged = match anchors.get(space_id) {
            Some(existing) => existing.merge(owner)?,
            None => owner.clone(),
        };
        anchors.insert(space_id.to_string(), merged.clone());
        Ok(merged)
    }
}

#[async_trait]
impl SyncApplyPort for MemoryRegistry {
    async fn apply_batch(&self, _: &str, _: i64, _: &[SyncOperation]) -> Result<i64, DomainError> {
        Ok(0)
    }

    async fn apply_snapshot(
        &self,
        _: EntityStateStream<'_>,
        _: &[PurgedEntry],
        _: Option<&str>,
    ) -> Result<i64, DomainError> {
        Ok(0)
    }
}

#[async_trait]
impl SyncApplierPort for MemoryRegistry {
    async fn apply_batch_from(
        &self,
        _: &str,
        _: i64,
        _: &[SyncOperation],
        _: Option<&str>,
        _: Option<DateTime<Utc>>,
    ) -> Result<i64, DomainError> {
        Ok(0)
    }

    async fn apply_signed_batch(
        &self,
        batch_id: &str,
        _message_id: i64,
        operations: &[SyncOperation],
        signer: i64,
        registry: &Registry,
    ) -> Result<SignedApply, DomainError> {
        let space_id = registry.space_id.clone();
        let mut result = SignedApply::default();
        for op in operations {
            let exists = match op.entity {
                SyncEntity::Member => op
                    .entity_id
                    .parse::<i64>()
                    .is_ok_and(|user_id| self.members.lock().contains_key(&(space_id.clone(), user_id))),
                SyncEntity::Space => self.space_fields.lock().contains_key(&op.entity_id),
                _ => true,
            };
            let target = OpTarget {
                exists,
                ..OpTarget::default()
            };
            if let Err(reason) = authorize_op(op, signer, registry, &target) {
                result.refused.push((op.op_id.clone(), reason));
                continue;
            }
            match op.entity {
                SyncEntity::Member => {
                    let user_id: i64 = op.entity_id.parse().unwrap_or_default();
                    let key = (space_id.clone(), user_id);
                    let mut members = self.members.lock();
                    let record = apply_member(members.get(&key).cloned(), &space_id, user_id, &op.fields);
                    members.insert(key, record);
                }
                SyncEntity::Space => {
                    let mut spaces = self.space_fields.lock();
                    let fields = spaces.entry(op.entity_id.clone()).or_default();
                    fields.extend(op.fields.clone());
                }
                _ => {}
            }
            result.applied += op.fields.len() as i64;
        }
        self.signed_batches
            .lock()
            .push((batch_id.to_string(), signer, operations.to_vec()));
        Ok(result)
    }
}

// Crypto ---------------------------------------------------------------------------------------------------------

fn digest(parts: &[&[u8]]) -> Vec<u8> {
    let mut hasher = Sha256::new();
    for part in parts {
        hasher.update((part.len() as u64).to_be_bytes());
        hasher.update(part);
    }
    hasher.finalize().to_vec()
}

fn fake_signature(public_key: &[u8], message: &[u8]) -> Vec<u8> {
    let half = digest(&[b"sig", public_key, message]);
    [half.as_slice(), half.as_slice()].concat()
}

fn random_32() -> Vec<u8> {
    [*uuid::Uuid::new_v4().as_bytes(), *uuid::Uuid::new_v4().as_bytes()].concat()
}

#[derive(Default, Clone, Copy)]
pub struct FakeSpaceCrypto;

impl SignatureVerifier for FakeSpaceCrypto {
    fn verify(&self, public_key: &[u8], message: &[u8], signature: &[u8]) -> bool {
        public_key.len() == 32 && fake_signature(public_key, message) == signature
    }
}

fn unsupported() -> DomainError {
    DomainError::simple("not_supported", "Not supported by the test fake")
}

impl SpaceCryptoPort for FakeSpaceCrypto {
    fn random_secret(&self) -> Vec<u8> {
        random_32()
    }

    fn invite_tag(&self, secret: &[u8], invite_id: &str, message: &[u8]) -> Result<Vec<u8>, DomainError> {
        Ok(digest(&[b"tag", secret, invite_id.as_bytes(), message]))
    }

    fn generate_member_keys(&self, key_version: i64) -> MemberKeys {
        MemberKeys {
            key_version,
            sign_priv: random_32(),
            box_priv: random_32(),
        }
    }

    fn sign_public_key(&self, keys: &MemberKeys) -> Result<Vec<u8>, DomainError> {
        Ok(digest(&[b"sign", &keys.sign_priv]))
    }

    fn box_public_key(&self, keys: &MemberKeys) -> Result<Vec<u8>, DomainError> {
        Ok(digest(&[b"box", &keys.box_priv]))
    }

    fn sign(&self, keys: &MemberKeys, message: &[u8]) -> Result<Vec<u8>, DomainError> {
        Ok(fake_signature(&self.sign_public_key(keys)?, message))
    }

    fn verify(&self, public_key: &[u8], message: &[u8], signature: &[u8]) -> bool {
        SignatureVerifier::verify(self, public_key, message, signature)
    }

    fn verifier(&self) -> &dyn SignatureVerifier {
        self
    }

    fn seal_signed_json(
        &self,
        _: &VaultKeyring,
        _: SealPurpose,
        _: &Value,
        _: &[u8],
        _: &str,
        _: i64,
        _: &MemberKeys,
    ) -> Result<Vec<u8>, DomainError> {
        Err(unsupported())
    }

    fn open_signed_json(
        &self,
        _: &VaultKeyring,
        _: SealPurpose,
        _: &[u8],
        _: &[u8],
        _: Option<i64>,
    ) -> Result<OpenedSigned, DomainError> {
        Err(unsupported())
    }

    fn seal_for_member(&self, box_pub: &[u8], plaintext: &[u8], aad: &[u8]) -> Result<Vec<u8>, DomainError> {
        if box_pub.len() != 32 {
            return Err(DomainError::validation_failed("Invalid box key", None));
        }
        Ok([box_pub, &digest(&[b"box", box_pub, aad, plaintext]), plaintext].concat())
    }

    fn open_for_member(&self, keys: &MemberKeys, sealed: &[u8], aad: &[u8]) -> Result<Vec<u8>, DomainError> {
        let box_pub = self.box_public_key(keys)?;
        if sealed.len() < 64 || sealed[..32] != box_pub[..] {
            return Err(DomainError::integrity("sealed_box"));
        }
        let plaintext = &sealed[64..];
        if sealed[32..64] != digest(&[b"box", &box_pub, aad, plaintext])[..] {
            return Err(DomainError::integrity("sealed_box"));
        }
        Ok(plaintext.to_vec())
    }

    fn safety_emojis(&self, space_id: &str, sign_pub_a: &[u8], sign_pub_b: &[u8]) -> Result<Vec<String>, DomainError> {
        let ikm = safety_ikm(space_id, sign_pub_a, sign_pub_b);
        Ok(safety_indexes(&ikm)?.iter().map(|index| format!("e{index}")).collect())
    }
}
