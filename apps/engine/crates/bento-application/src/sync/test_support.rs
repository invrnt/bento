//! In-memory doubles of every port the sync services use, for unit tests (no SQLite, no Telegram).
//!
//! Covers the sync engine plus the small doubles of the status, keys and asset index tests. The application crate
//! cannot depend on the adapters' real `VaultCrypto`, so [`FakeCrypto`] is a deterministic stand-in with the same
//! observable contract: `"BENV" | version | purpose | epoch u32 BE` envelopes whose keyed tag fails for a foreign key,
//! purpose or AAD, header MACs keyed by the epoch key, sealed boxes that only the recipient opens and grant tags bound
//! to both device keys. It does not encrypt.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering};

use async_trait::async_trait;
use chrono::{DateTime, Duration, TimeZone, Utc};
use futures::future::BoxFuture;
use futures::stream::{self, StreamExt};
use parking_lot::Mutex;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use bento_domain::account::TelegramAccount;
use bento_domain::devices::{Device, DevicePlatform};
use bento_domain::errors::{DomainError, TELEGRAM_NETWORK};
use bento_domain::security::{DeviceIdentity, RecoveryWrap, SealPurpose, VaultKeyring};
use bento_domain::space_crypto::{SignatureVerifier, frame_signed, parse_signed, payload_signing_message};
use bento_domain::space_invites::INVITE_AUTH_INFO;
use bento_domain::space_membership::MemberKeys;
use bento_domain::space_membership::OwnerKeys;
use bento_domain::space_membership::PendingMemberKeys;
use bento_domain::space_rules::{
    KeysEffect, MemberEntry, MemberRecord, OpTarget, Registry, apply_keys_effect, authorize_op,
};
use bento_domain::spaces::{SpaceEndReason, SpaceInfo, SpaceKind, SpaceRole, SpaceRow, SpaceState};
use bento_domain::sync::{
    SYNC_MESSAGE_EDITED, SyncBatch, SyncEntity, SyncMessageKind, SyncMessageRef, SyncOpKind, SyncOperation,
    sync_message_missing,
};
use bento_domain::sync_codec::{b64url_decode, b64url_encode};
use bento_domain::telegram::InboxItem;
use bento_domain::vault::{
    SnapshotPointer, VaultHeader, VaultLayout, VaultState, VaultStatus, VaultUsage, canonical_json,
};
use bento_ports::device::{NotifierEvent, NotifierPort};
use bento_ports::pairing::DeviceRepositoryPort;
use bento_ports::repositories::ClockPort;
use bento_ports::security::{OpenedSigned, SpaceCryptoPort, VaultCryptoPort};
use bento_ports::spaces::{
    LoadedSpaceMember, SecretEntitiesPort, SpaceContext, SpaceRegistryPort, SpaceRepositoryPort, SpaceSessionPort,
    StateWrite,
};
use bento_ports::sync::{
    AssetHoldState, AttributionRow, EntityState, EntityStateStream, HlcSourcePort, OutboxBacklog, OutboxEntry,
    PurgedEntry, SignedApply, SnapshotSourcePort, SyncApplyPort, SyncOutboxPort, SyncStateRepositoryPort,
};
use bento_ports::telegram::{OnChannel, VaultTransportPort};
use bento_ports::vault::{HeaderMutation, VaultContext, VaultSessionPort};

use crate::sync::batching::op_size;
use crate::sync::engine::{DeviceRemovalPort, SyncEngine, SyncEngineDeps, SyncEngineOptions, SyncPolicy};
use crate::sync::envelope::envelope_epoch;
use crate::sync::ports::{
    FullStatePublisherPort, HoldStatePort, SyncApplierPort, SyncOutboxStorePort, SyncStateStorePort,
};
use crate::sync::shared::{MembershipChangedPort, SharedSpaceSync};
use crate::sync::state::compact_json;
use crate::work_budget::{MonotonicFn, SleepFn};

// Small helpers ------------------------------------------------------------------------------------------------

pub fn at(year: i32, month: u32, day: u32, hour: u32, minute: u32, second: u32) -> DateTime<Utc> {
    Utc.with_ymd_and_hms(year, month, day, hour, minute, second).unwrap()
}

/// What `SyncStateValues.set_json` stores.
pub fn json_text(value: &Value) -> String {
    compact_json(value)
}

pub fn layout(vault_id: &str) -> VaultLayout {
    VaultLayout {
        vault_id: vault_id.to_string(),
        files_channel_id: -1001,
        sync_channel_id: -1002,
        inbox_channel_id: -1003,
    }
}

pub fn account() -> TelegramAccount {
    TelegramAccount::new(1, "Ana")
}

/// A keyring whose epoch keys are 32 copies of the given byte.
pub fn test_keyring(vault_id: &str, keys: &[(i64, u8)], current_epoch: i64) -> VaultKeyring {
    VaultKeyring {
        vault_id: vault_id.to_string(),
        current_epoch,
        keys: keys.iter().map(|(epoch, byte)| (*epoch, vec![*byte; 32])).collect(),
    }
}

fn random_bytes() -> Vec<u8> {
    let mut bytes = [0u8; 32];
    rand::fill(&mut bytes[..]);
    bytes.to_vec()
}

fn to_hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn sha256(parts: &[&[u8]]) -> Vec<u8> {
    let mut hasher = Sha256::new();
    for part in parts {
        hasher.update((part.len() as u64).to_be_bytes());
        hasher.update(part);
    }
    hasher.finalize().to_vec()
}

// Clocks -------------------------------------------------------------------------------------------------------

/// `ClockPort` at a fixed instant.
pub struct FixedClock(pub DateTime<Utc>);

impl ClockPort for FixedClock {
    fn now(&self) -> DateTime<Utc> {
        self.0
    }
}

/// `ClockPort` whose time only moves when a test says so.
pub struct MutableClock {
    current: Mutex<DateTime<Utc>>,
}

impl MutableClock {
    pub fn new(current: DateTime<Utc>) -> Arc<Self> {
        Arc::new(Self {
            current: Mutex::new(current),
        })
    }

    pub fn now_ms(&self) -> i64 {
        self.current.lock().timestamp_millis()
    }

    pub fn advance(&self, seconds: f64) {
        *self.current.lock() += Duration::milliseconds((seconds * 1000.0) as i64);
    }

    pub fn set(&self, value: DateTime<Utc>) {
        *self.current.lock() = value;
    }
}

impl ClockPort for MutableClock {
    fn now(&self) -> DateTime<Utc> {
        *self.current.lock()
    }
}

/// Monotonic clock plus the `sleep` the engine paces with: sleeping advances time instead of waiting.
pub struct FakeMonotonic {
    pub value: Mutex<f64>,
    pub sleeps: Mutex<Vec<f64>>,
}

impl FakeMonotonic {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            value: Mutex::new(1_000.0),
            sleeps: Mutex::new(Vec::new()),
        })
    }

    pub fn add(&self, seconds: f64) {
        *self.value.lock() += seconds;
    }

    pub fn monotonic_fn(self: &Arc<Self>) -> MonotonicFn {
        let this = self.clone();
        Arc::new(move || *this.value.lock())
    }

    pub fn sleep_fn(self: &Arc<Self>) -> SleepFn {
        let this = self.clone();
        Arc::new(move |seconds: f64| -> BoxFuture<'static, ()> {
            this.sleeps.lock().push(seconds);
            *this.value.lock() += seconds;
            Box::pin(async {})
        })
    }
}

// Sync state ---------------------------------------------------------------------------------------------------

/// Fails one write of the doubles that share it (sync state, [`MemorySpaces`]): a crash at that boundary.
#[derive(Default)]
pub struct Faults {
    writes_left: Mutex<Option<i64>>,
}

impl Faults {
    /// Let `writes` more writes through, then fail the next one (once).
    pub fn crash_after(&self, writes: i64) {
        *self.writes_left.lock() = Some(writes);
    }

    /// Disarm; `true` when the crash never happened.
    pub fn disarm(&self) -> bool {
        self.writes_left.lock().take().is_some()
    }

    fn write(&self) -> Result<(), DomainError> {
        let mut left = self.writes_left.lock();
        match left.as_mut() {
            Some(0) => {
                *left = None;
                Err(DomainError::simple("crashed", "injected"))
            }
            Some(count) => {
                *count -= 1;
                Ok(())
            }
            None => Ok(()),
        }
    }
}

/// `SyncStateStorePort`; `applied_batches` is shared with [`RecordingApplier`] like the SQLite tables, and every
/// `loop` value written is remembered in `loop_states` (the loop tests read them).
#[derive(Default)]
pub struct MemorySyncState {
    pub values: Mutex<HashMap<String, String>>,
    pub applied_batches: Mutex<HashSet<String>>,
    pub loop_states: Mutex<Vec<String>>,
    pub faults: Faults,
}

impl MemorySyncState {
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    pub fn put(&self, key: &str, value: &str) {
        self.values.lock().insert(key.to_string(), value.to_string());
    }

    pub fn value(&self, key: &str) -> Option<String> {
        self.values.lock().get(key).cloned()
    }

    pub fn remove(&self, key: &str) {
        self.values.lock().remove(key);
    }

    pub fn json(&self, key: &str) -> Option<Value> {
        self.value(key).map(|raw| serde_json::from_str(&raw).unwrap())
    }

    pub fn loop_states(&self) -> Vec<String> {
        self.loop_states.lock().clone()
    }
}

#[async_trait]
impl SyncStateRepositoryPort for MemorySyncState {
    async fn get_value(&self, key: &str) -> Result<Option<String>, DomainError> {
        Ok(self.value(key))
    }

    async fn set_value(&self, key: &str, value: &str) -> Result<(), DomainError> {
        self.faults.write()?;
        if key == "loop" {
            let parsed: Value = serde_json::from_str(value).unwrap_or(Value::Null);
            if let Some(state) = parsed.get("state").and_then(Value::as_str) {
                self.loop_states.lock().push(state.to_string());
            }
        }
        self.put(key, value);
        Ok(())
    }

    async fn is_batch_applied(&self, batch_id: &str) -> Result<bool, DomainError> {
        Ok(self.applied_batches.lock().contains(batch_id))
    }
}

#[async_trait]
impl SyncStateStorePort for MemorySyncState {
    async fn delete_value(&self, key: &str) -> Result<(), DomainError> {
        self.faults.write()?;
        self.remove(key);
        Ok(())
    }
}

// Outbox -------------------------------------------------------------------------------------------------------

#[derive(Default)]
struct OutboxRows {
    rows: BTreeMap<i64, (OutboxEntry, i64)>,
    next_seq: i64,
    recorded: Vec<SyncOperation>,
    cleared: i64,
}

/// `SyncOutboxStorePort`: seqs ascend, ages come from the test clock (zero without one).
pub struct MemoryOutbox {
    clock: Option<Arc<dyn ClockPort>>,
    inner: Mutex<OutboxRows>,
}

impl MemoryOutbox {
    pub fn new(clock: Arc<dyn ClockPort>) -> Arc<Self> {
        Arc::new(Self {
            clock: Some(clock),
            inner: Mutex::new(OutboxRows {
                next_seq: 1,
                ..OutboxRows::default()
            }),
        })
    }

    pub fn new_unclocked() -> Arc<Self> {
        Arc::new(Self {
            clock: None,
            inner: Mutex::new(OutboxRows {
                next_seq: 1,
                ..OutboxRows::default()
            }),
        })
    }

    /// An unclocked outbox holding `count` folder upserts.
    pub fn with_count(count: i64) -> Arc<Self> {
        let outbox = Self::new_unclocked();
        for index in 0..count {
            outbox.add(upsert(&format!("fld_{index}"), &hlc_at(0, index, PEER)), None);
        }
        outbox
    }

    fn now_ms(&self) -> i64 {
        self.clock
            .as_ref()
            .map(|clock| clock.now().timestamp_millis())
            .unwrap_or(0)
    }

    pub fn add(&self, operation: SyncOperation, size_bytes: Option<i64>) -> i64 {
        let size = size_bytes.unwrap_or_else(|| op_size(&operation));
        let now = self.now_ms();
        let mut inner = self.inner.lock();
        let seq = inner.next_seq;
        inner.next_seq += 1;
        inner.rows.insert(
            seq,
            (
                OutboxEntry {
                    seq,
                    operation,
                    size_bytes: size,
                },
                now,
            ),
        );
        seq
    }

    pub fn seqs(&self) -> Vec<i64> {
        self.inner.lock().rows.keys().copied().collect()
    }

    pub fn is_empty(&self) -> bool {
        self.inner.lock().rows.is_empty()
    }

    pub fn clear_rows(&self) {
        self.inner.lock().rows.clear();
    }

    pub fn recorded(&self) -> Vec<SyncOperation> {
        self.inner.lock().recorded.clone()
    }

    pub fn cleared(&self) -> i64 {
        self.inner.lock().cleared
    }
}

#[async_trait]
impl SyncOutboxPort for MemoryOutbox {
    async fn pending(&self, limit: i64) -> Result<Vec<OutboxEntry>, DomainError> {
        self.page(0, limit).await
    }

    async fn remove(&self, seqs: &[i64]) -> Result<(), DomainError> {
        let mut inner = self.inner.lock();
        for seq in seqs {
            inner.rows.remove(seq);
        }
        Ok(())
    }

    async fn stats(&self) -> Result<(i64, i64), DomainError> {
        let backlog = self.backlog(0).await?;
        Ok((backlog.count, backlog.oldest_age_ms))
    }

    async fn record(&self, operation: &SyncOperation) -> Result<(), DomainError> {
        self.inner.lock().recorded.push(operation.clone());
        self.add(operation.clone(), None);
        Ok(())
    }
}

#[async_trait]
impl SyncOutboxStorePort for MemoryOutbox {
    async fn page(&self, after_seq: i64, limit: i64) -> Result<Vec<OutboxEntry>, DomainError> {
        let inner = self.inner.lock();
        Ok(inner
            .rows
            .range(after_seq + 1..)
            .take(limit.max(0) as usize)
            .map(|(_, (entry, _))| entry.clone())
            .collect())
    }

    async fn backlog(&self, after_seq: i64) -> Result<OutboxBacklog, DomainError> {
        let now = self.now_ms();
        let inner = self.inner.lock();
        let rows: Vec<&(OutboxEntry, i64)> = inner.rows.range(after_seq + 1..).map(|(_, row)| row).collect();
        let Some(last) = rows.last() else {
            return Ok(OutboxBacklog::default());
        };
        let oldest = rows.iter().map(|(_, created)| *created).min().unwrap_or(now);
        Ok(OutboxBacklog {
            count: rows.len() as i64,
            oldest_age_ms: (now - oldest).max(0),
            total_bytes: rows.iter().map(|(entry, _)| entry.size_bytes).sum(),
            max_seq: last.0.seq,
        })
    }

    async fn clear(&self) -> Result<(), DomainError> {
        let mut inner = self.inner.lock();
        inner.cleared += 1;
        inner.rows.clear();
        Ok(())
    }
}

// HLC ----------------------------------------------------------------------------------------------------------

pub struct MemoryHlc {
    pub device_id: String,
    counter: AtomicI64,
    pub observed: Mutex<Vec<String>>,
}

impl MemoryHlc {
    pub fn new(device_id: &str) -> Self {
        Self {
            device_id: device_id.to_string(),
            counter: AtomicI64::new(0),
            observed: Mutex::new(Vec::new()),
        }
    }
}

#[async_trait]
impl HlcSourcePort for MemoryHlc {
    async fn next(&self) -> Result<String, DomainError> {
        let counter = self.counter.fetch_add(1, Ordering::SeqCst) + 1;
        Ok(hlc_at(0, counter, &self.device_id))
    }

    async fn observe(&self, remote_hlc: &str) -> Result<(), DomainError> {
        self.observed.lock().push(remote_hlc.to_string());
        Ok(())
    }
}

// Crypto -------------------------------------------------------------------------------------------------------

const MAGIC: &[u8; 4] = b"BENV";
const VERSION: u8 = 1;
const PREFIX: usize = 10;
const TAG: usize = 32;

/// Deterministic `VaultCryptoPort` stand-in (see the module docs). Records every envelope `open_json` is given.
#[derive(Default)]
pub struct FakeCrypto {
    pub opened: Mutex<Vec<Vec<u8>>>,
}

impl FakeCrypto {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn opened(&self) -> Vec<Vec<u8>> {
        self.opened.lock().clone()
    }

    fn tag(key: &[u8], purpose: SealPurpose, aad: &[u8], plaintext: &[u8]) -> Vec<u8> {
        sha256(&[b"seal", key, &[purpose.value()], aad, plaintext])
    }

    fn grant_tag(left: &[u8], right: &[u8], payload: &[u8]) -> String {
        let mut keys = [left, right];
        keys.sort();
        b64url_encode(&sha256(&[b"grant", keys[0], keys[1], payload]))
    }
}

fn envelope_error() -> DomainError {
    DomainError::integrity("envelope")
}

impl VaultCryptoPort for FakeCrypto {
    fn generate_keyring(&self, vault_id: &str) -> Result<VaultKeyring, DomainError> {
        Ok(VaultKeyring {
            vault_id: vault_id.to_string(),
            current_epoch: 1,
            keys: BTreeMap::from([(1, random_bytes())]),
        })
    }

    fn rotate_keyring(&self, keyring: &VaultKeyring) -> Result<VaultKeyring, DomainError> {
        let epoch = keyring.current_epoch + 1;
        let mut keys = keyring.keys.clone();
        keys.insert(epoch, random_bytes());
        Ok(VaultKeyring {
            vault_id: keyring.vault_id.clone(),
            current_epoch: epoch,
            keys,
        })
    }

    fn keyring_to_bytes(&self, keyring: &VaultKeyring) -> Result<Vec<u8>, DomainError> {
        let keys: Map<String, Value> = keyring
            .keys
            .iter()
            .map(|(epoch, key)| (epoch.to_string(), Value::from(b64url_encode(key))))
            .collect();
        Ok(serde_json::to_vec(&json!({
            "vault_id": keyring.vault_id,
            "current_epoch": keyring.current_epoch,
            "keys": keys,
        }))
        .expect("json"))
    }

    fn keyring_from_bytes(&self, payload: &[u8]) -> Result<VaultKeyring, DomainError> {
        let invalid = || DomainError::invalid("Invalid keyring");
        let value: Value = serde_json::from_slice(payload).map_err(|_| invalid())?;
        let mut keys = BTreeMap::new();
        for (epoch, key) in value.get("keys").and_then(Value::as_object).ok_or_else(invalid)? {
            let epoch: i64 = epoch.parse().map_err(|_| invalid())?;
            keys.insert(
                epoch,
                b64url_decode(key.as_str().ok_or_else(invalid)?).map_err(|_| invalid())?,
            );
        }
        Ok(VaultKeyring {
            vault_id: value
                .get("vault_id")
                .and_then(Value::as_str)
                .ok_or_else(invalid)?
                .to_string(),
            current_epoch: value.get("current_epoch").and_then(Value::as_i64).ok_or_else(invalid)?,
            keys,
        })
    }

    fn seal(
        &self,
        keyring: &VaultKeyring,
        purpose: SealPurpose,
        plaintext: &[u8],
        aad: &[u8],
    ) -> Result<Vec<u8>, DomainError> {
        let key = keyring
            .keys
            .get(&keyring.current_epoch)
            .ok_or_else(|| DomainError::invalid("No current key"))?;
        let mut envelope = MAGIC.to_vec();
        envelope.push(VERSION);
        envelope.push(purpose.value());
        envelope.extend_from_slice(&(keyring.current_epoch as u32).to_be_bytes());
        envelope.extend_from_slice(&Self::tag(key, purpose, aad, plaintext));
        envelope.extend_from_slice(plaintext);
        Ok(envelope)
    }

    fn open(
        &self,
        keyring: &VaultKeyring,
        purpose: SealPurpose,
        envelope: &[u8],
        aad: &[u8],
    ) -> Result<Vec<u8>, DomainError> {
        if envelope.len() < PREFIX + TAG || &envelope[..4] != MAGIC || envelope[4] != VERSION {
            return Err(envelope_error());
        }
        if envelope[5] != purpose.value() {
            return Err(envelope_error());
        }
        let epoch = i64::from(u32::from_be_bytes([envelope[6], envelope[7], envelope[8], envelope[9]]));
        let key = keyring.keys.get(&epoch).ok_or_else(envelope_error)?;
        let plaintext = &envelope[PREFIX + TAG..];
        if Self::tag(key, purpose, aad, plaintext) != envelope[PREFIX..PREFIX + TAG] {
            return Err(envelope_error());
        }
        Ok(plaintext.to_vec())
    }

    fn seal_json(
        &self,
        keyring: &VaultKeyring,
        purpose: SealPurpose,
        payload: &Value,
        aad: &[u8],
    ) -> Result<Vec<u8>, DomainError> {
        self.seal(keyring, purpose, &bento_domain::vault::canonical_json(payload), aad)
    }

    fn open_json(
        &self,
        keyring: &VaultKeyring,
        purpose: SealPurpose,
        envelope: &[u8],
        aad: &[u8],
        max_json_bytes: Option<i64>,
    ) -> Result<Value, DomainError> {
        self.opened.lock().push(envelope.to_vec());
        let plaintext = self.open(keyring, purpose, envelope, aad)?;
        if max_json_bytes.is_some_and(|max| plaintext.len() as i64 > max) {
            return Err(DomainError::invalid("Sealed JSON is too large"));
        }
        serde_json::from_slice(&plaintext).map_err(|_| DomainError::integrity("json"))
    }

    fn header_mac(&self, keyring: &VaultKeyring, canonical_unsigned: &[u8]) -> Result<String, DomainError> {
        let key = keyring
            .keys
            .get(&keyring.current_epoch)
            .ok_or_else(|| DomainError::invalid("No current key"))?;
        Ok(b64url_encode(&sha256(&[b"header", key, canonical_unsigned])))
    }

    fn verify_header_mac(&self, keyring: &VaultKeyring, canonical_unsigned: &[u8], mac: Option<&str>) -> bool {
        mac.is_some_and(|mac| {
            self.header_mac(keyring, canonical_unsigned)
                .is_ok_and(|expected| expected == mac)
        })
    }

    fn generate_recovery_code(&self) -> String {
        to_hex(&random_bytes()[..10])
    }

    fn normalize_recovery_code(&self, code: &str) -> Result<String, DomainError> {
        Ok(code.trim().to_lowercase())
    }

    fn wrap_for_recovery(&self, keyring: &VaultKeyring, recovery_code: &str) -> Result<RecoveryWrap, DomainError> {
        Ok(RecoveryWrap {
            alg: "test".to_string(),
            nonce: b64url_encode(recovery_code.as_bytes()),
            wrapped_keyring: b64url_encode(&self.keyring_to_bytes(keyring)?),
            confirmed_at: None,
        })
    }

    fn unwrap_with_recovery(
        &self,
        wrap: &RecoveryWrap,
        recovery_code: &str,
        vault_id: &str,
    ) -> Result<VaultKeyring, DomainError> {
        if wrap.nonce != b64url_encode(recovery_code.as_bytes()) {
            return Err(DomainError::recovery_code_invalid());
        }
        let keyring = self.keyring_from_bytes(&b64url_decode(&wrap.wrapped_keyring)?)?;
        if keyring.vault_id != vault_id {
            return Err(DomainError::recovery_code_invalid());
        }
        Ok(keyring)
    }

    fn generate_device_identity(&self) -> DeviceIdentity {
        let private_key = random_bytes();
        let public_key = sha256(&[b"public", &private_key]);
        DeviceIdentity::new(
            format!("dev_{}", to_hex(&random_bytes()[..16])),
            private_key,
            public_key,
        )
        .expect("valid identity")
    }

    fn device_identity_to_bytes(&self, identity: &DeviceIdentity) -> Result<Vec<u8>, DomainError> {
        Ok(serde_json::to_vec(&json!({
            "device_id": identity.device_id,
            "private_key": b64url_encode(&identity.private_key),
            "public_key": b64url_encode(&identity.public_key),
        }))
        .expect("json"))
    }

    fn device_identity_from_bytes(&self, payload: &[u8]) -> Result<DeviceIdentity, DomainError> {
        let invalid = || DomainError::invalid("Invalid device identity");
        let value: Value = serde_json::from_slice(payload).map_err(|_| invalid())?;
        let field = |name: &str| value.get(name).and_then(Value::as_str).ok_or_else(invalid);
        DeviceIdentity::new(
            field("device_id")?,
            b64url_decode(field("private_key")?)?,
            b64url_decode(field("public_key")?)?,
        )
    }

    fn seal_for_device(
        &self,
        recipient_public_key: &[u8],
        plaintext: &[u8],
        aad: &[u8],
    ) -> Result<Vec<u8>, DomainError> {
        if recipient_public_key.len() != 32 {
            return Err(DomainError::invalid("Invalid device public key"));
        }
        let mut sealed = sha256(&[b"box", recipient_public_key, aad]);
        sealed.extend_from_slice(plaintext);
        Ok(sealed)
    }

    fn open_sealed(&self, identity: &DeviceIdentity, sealed: &[u8], aad: &[u8]) -> Result<Vec<u8>, DomainError> {
        if sealed.len() < TAG || sealed[..TAG] != sha256(&[b"box", &identity.public_key, aad])[..] {
            return Err(DomainError::invalid("Sealed box does not open"));
        }
        Ok(sealed[TAG..].to_vec())
    }

    fn grant_auth(
        &self,
        identity: &DeviceIdentity,
        recipient_public_key: &[u8],
        payload: &[u8],
    ) -> Result<String, DomainError> {
        if recipient_public_key.len() != 32 {
            return Err(DomainError::invalid("Invalid device public key"));
        }
        Ok(Self::grant_tag(&identity.public_key, recipient_public_key, payload))
    }

    fn verify_grant_auth(
        &self,
        identity: &DeviceIdentity,
        sender_public_key: &[u8],
        payload: &[u8],
        tag: &str,
    ) -> bool {
        let expected = Self::grant_tag(&identity.public_key, sender_public_key, payload);
        expected.len() == tag.len() && expected.bytes().zip(tag.bytes()).fold(0u8, |acc, (a, b)| acc | (a ^ b)) == 0
    }
}

// Devices ------------------------------------------------------------------------------------------------------

/// `DeviceRepositoryPort` double; `saves` lists every `save` call (`put` does not count).
#[derive(Default)]
pub struct MemoryDeviceRegistry {
    pub items: Mutex<BTreeMap<String, Device>>,
    pub saves: Mutex<Vec<Device>>,
}

impl MemoryDeviceRegistry {
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    pub fn put(&self, device: Device) {
        self.items.lock().insert(device.id.clone(), device);
    }

    pub fn get_item(&self, device_id: &str) -> Option<Device> {
        self.items.lock().get(device_id).cloned()
    }

    pub fn forget(&self, device_id: &str) {
        self.items.lock().remove(device_id);
    }
}

#[async_trait]
impl DeviceRepositoryPort for MemoryDeviceRegistry {
    async fn list(&self, include_removed: bool) -> Result<Vec<Device>, DomainError> {
        Ok(self
            .items
            .lock()
            .values()
            .filter(|item| include_removed || item.active())
            .cloned()
            .collect())
    }

    async fn get(&self, device_id: &str) -> Result<Option<Device>, DomainError> {
        Ok(self.get_item(device_id))
    }

    async fn save(&self, device: &Device) -> Result<(), DomainError> {
        self.saves.lock().push(device.clone());
        self.put(device.clone());
        Ok(())
    }
}

// Sync channel -------------------------------------------------------------------------------------------------

pub const VAULT_ID: &str = "vlt_engine";
pub const PEER: &str = "dev_peer";

pub fn start() -> DateTime<Utc> {
    at(2026, 3, 1, 12, 0, 0)
}

pub fn start_ms() -> i64 {
    start().timestamp_millis()
}

#[derive(Clone)]
pub struct StoredMessage {
    pub reference: SyncMessageRef,
    pub document: Option<Vec<u8>>,
}

/// How a message another device (or an attacker with channel access) posted looks.
#[derive(Clone, Default)]
pub struct AddOptions {
    pub edited: bool,
    pub created_at: Option<DateTime<Utc>>,
    pub size_bytes: Option<i64>,
}

#[derive(Default)]
struct ChannelState {
    messages: BTreeMap<i64, StoredMessage>,
    next_id: i64,
    header_id: Option<i64>,
    date_offset_ms: i64,
    fail_posts: i64,
    lost_replies: i64,
    downloads: Vec<i64>,
    posted: Vec<(SyncMessageKind, Vec<u8>)>,
}

/// The Sync channel of `VaultTransportPort`: ids ascend, dates come from the test clock plus the date offset (how far
/// Telegram's clock runs ahead of the device's; negative: the device runs ahead).
pub struct MemorySyncTransport {
    clock: Arc<MutableClock>,
    inner: Mutex<ChannelState>,
}

impl MemorySyncTransport {
    pub fn new(clock: Arc<MutableClock>) -> Arc<Self> {
        Arc::new(Self {
            clock,
            inner: Mutex::new(ChannelState {
                next_id: 1,
                ..ChannelState::default()
            }),
        })
    }

    fn add(&self, kind: SyncMessageKind, document: Option<Vec<u8>>, text: Option<String>, options: AddOptions) -> i64 {
        let now = self.clock.now();
        let mut inner = self.inner.lock();
        let message_id = inner.next_id;
        inner.next_id += 1;
        let size = document.as_ref().map_or(0, |document| document.len() as i64);
        let reference = SyncMessageRef {
            message_id,
            kind,
            filename: if document.is_some() {
                format!("{}{}", uuid::Uuid::new_v4(), kind.suffix())
            } else {
                String::new()
            },
            size_bytes: options.size_bytes.unwrap_or(size),
            created_at: options
                .created_at
                .unwrap_or(now + Duration::milliseconds(inner.date_offset_ms)),
            text,
            edited: options.edited,
        };
        inner.messages.insert(message_id, StoredMessage { reference, document });
        message_id
    }

    pub fn add_document(&self, kind: SyncMessageKind, document: Vec<u8>, options: AddOptions) -> i64 {
        self.add(kind, Some(document), None, options)
    }

    /// Somebody who controls the channel puts another document in the place of a posted one, without marking it edited.
    pub fn replace_document(&self, message_id: i64, document: Vec<u8>) {
        let mut inner = self.inner.lock();
        let message = inner.messages.get_mut(&message_id).expect("posted message");
        message.reference.size_bytes = document.len() as i64;
        message.document = Some(document);
    }

    pub fn add_text(&self, kind: SyncMessageKind, text: &str, edited: bool) -> i64 {
        self.add(
            kind,
            None,
            Some(text.to_string()),
            AddOptions {
                edited,
                ..AddOptions::default()
            },
        )
    }

    pub fn edit(&self, message_id: i64, document: Option<Vec<u8>>) {
        let mut inner = self.inner.lock();
        let stored = inner.messages.get_mut(&message_id).expect("message");
        stored.reference.edited = true;
        if document.is_some() {
            stored.document = document;
        }
    }

    pub fn set_header_id(&self, message_id: i64) {
        self.inner.lock().header_id = Some(message_id);
    }

    pub fn set_date_offset(&self, offset: Duration) {
        self.inner.lock().date_offset_ms = offset.num_milliseconds();
    }

    pub fn fail_next_posts(&self, count: i64) {
        self.inner.lock().fail_posts = count;
    }

    /// Store the next `count` documents but answer with a network error: Telegram accepted them, the reply was lost.
    pub fn lose_next_replies(&self, count: i64) {
        self.inner.lock().lost_replies = count;
    }

    pub fn message(&self, message_id: i64) -> StoredMessage {
        self.inner.lock().messages[&message_id].clone()
    }

    pub fn max_message_id(&self) -> i64 {
        self.inner.lock().messages.keys().max().copied().unwrap_or(0)
    }

    pub fn downloads(&self) -> Vec<i64> {
        self.inner.lock().downloads.clone()
    }

    pub fn posted(&self) -> Vec<(SyncMessageKind, Vec<u8>)> {
        self.inner.lock().posted.clone()
    }
}

#[async_trait]
impl VaultTransportPort for MemorySyncTransport {
    async fn find_vaults(&self) -> Result<Vec<VaultLayout>, DomainError> {
        Ok(vec![layout(VAULT_ID)])
    }

    async fn create_vault(&self, vault_id: &str, _on_channel: Option<OnChannel>) -> Result<VaultLayout, DomainError> {
        Ok(layout(vault_id))
    }

    async fn read_header_text(&self, _layout: &VaultLayout) -> Result<Option<String>, DomainError> {
        let inner = self.inner.lock();
        let Some(header_id) = inner.header_id else {
            return Ok(None);
        };
        let stored = &inner.messages[&header_id];
        Ok(if stored.reference.edited {
            None
        } else {
            stored.reference.text.clone()
        })
    }

    async fn publish_header_text(&self, _layout: &VaultLayout, text: &str) -> Result<i64, DomainError> {
        let header_id = self.add_text(SyncMessageKind::Header, text, false);
        self.set_header_id(header_id);
        Ok(header_id)
    }

    async fn post_sync_document(
        &self,
        _layout: &VaultLayout,
        kind: SyncMessageKind,
        payload: &[u8],
    ) -> Result<SyncMessageRef, DomainError> {
        {
            let mut inner = self.inner.lock();
            if inner.fail_posts > 0 {
                inner.fail_posts -= 1;
                return Err(DomainError::telegram_account(TELEGRAM_NETWORK, "network down", None));
            }
            inner.posted.push((kind, payload.to_vec()));
        }
        let message_id = self.add_document(kind, payload.to_vec(), AddOptions::default());
        {
            let mut inner = self.inner.lock();
            if inner.lost_replies > 0 {
                inner.lost_replies -= 1;
                return Err(DomainError::telegram_account(TELEGRAM_NETWORK, "reply lost", None));
            }
        }
        Ok(self.message(message_id).reference)
    }

    async fn post_sync_text(
        &self,
        _layout: &VaultLayout,
        kind: SyncMessageKind,
        text: &str,
    ) -> Result<SyncMessageRef, DomainError> {
        let message_id = self.add_text(kind, text, false);
        Ok(self.message(message_id).reference)
    }

    async fn list_sync_messages(
        &self,
        _layout: &VaultLayout,
        after_message_id: i64,
        limit: i64,
    ) -> Result<Vec<SyncMessageRef>, DomainError> {
        let inner = self.inner.lock();
        Ok(inner
            .messages
            .range(after_message_id + 1..)
            .take(limit.max(0) as usize)
            .map(|(_, stored)| stored.reference.clone())
            .collect())
    }

    async fn download_sync_document(
        &self,
        _layout: &VaultLayout,
        message_id: i64,
        max_bytes: Option<i64>,
    ) -> Result<Vec<u8>, DomainError> {
        let mut inner = self.inner.lock();
        let stored = inner
            .messages
            .get(&message_id)
            .cloned()
            .ok_or_else(sync_message_missing)?;
        if stored.reference.edited {
            return Err(DomainError::integrity(SYNC_MESSAGE_EDITED));
        }
        let document = stored.document.ok_or_else(sync_message_missing)?;
        if max_bytes.is_some_and(|max| document.len() as i64 > max) {
            return Err(DomainError::invalid("Sync document is too large"));
        }
        inner.downloads.push(message_id);
        Ok(document)
    }

    async fn delete_sync_messages(&self, _layout: &VaultLayout, message_ids: &[i64]) -> Result<(), DomainError> {
        let mut inner = self.inner.lock();
        for message_id in message_ids {
            inner.messages.remove(message_id);
        }
        Ok(())
    }

    async fn wait_for_activity(&self, _layout: &VaultLayout, timeout_seconds: f64) -> Result<bool, DomainError> {
        tokio::time::sleep(std::time::Duration::from_secs_f64(timeout_seconds.max(0.0))).await;
        Ok(false)
    }

    async fn list_inbox(
        &self,
        _layout: &VaultLayout,
        _after_message_id: i64,
        _limit: i64,
    ) -> Result<Vec<InboxItem>, DomainError> {
        Ok(Vec::new())
    }

    async fn download_inbox_item(
        &self,
        _layout: &VaultLayout,
        _message_id: i64,
        destination: &Path,
    ) -> Result<PathBuf, DomainError> {
        Ok(destination.to_path_buf())
    }

    async fn react_inbox_item(&self, _layout: &VaultLayout, _message_id: i64, _emoji: &str) -> Result<(), DomainError> {
        Ok(())
    }

    async fn delete_inbox_items(&self, _layout: &VaultLayout, _message_ids: &[i64]) -> Result<(), DomainError> {
        Ok(())
    }
}

// Applier, snapshot source, holds, publisher, notifier ------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
pub struct AppliedBatch {
    pub batch_id: String,
    pub message_id: i64,
    pub operations: Vec<SyncOperation>,
    pub sender: Option<String>,
    pub sent_at: Option<DateTime<Utc>>,
}

pub type AppliedSnapshot = (Vec<EntityState>, Vec<PurgedEntry>, Option<String>);

/// `SyncApplierPort` that records what the engine hands it; returns the number of fields it was given. With
/// `introduce`, each batch first saves a `dev_new` device row introduced by its sender.
pub struct RecordingApplier {
    state: Arc<MemorySyncState>,
    introduce: Option<Arc<MemoryDeviceRegistry>>,
    pub batches: Mutex<Vec<AppliedBatch>>,
    pub snapshots: Mutex<Vec<AppliedSnapshot>>,
    /// Attribution rows handed over by shared-space snapshots.
    pub attribution: Mutex<Vec<AttributionRow>>,
    /// `(person, entity id)` of each op of an own batch met in the channel.
    pub own_creations: Mutex<Vec<(i64, String)>>,
}

impl RecordingApplier {
    pub fn new(state: Arc<MemorySyncState>, introduce: Option<Arc<MemoryDeviceRegistry>>) -> Arc<Self> {
        Arc::new(Self {
            state,
            introduce,
            batches: Mutex::new(Vec::new()),
            snapshots: Mutex::new(Vec::new()),
            attribution: Mutex::new(Vec::new()),
            own_creations: Mutex::new(Vec::new()),
        })
    }

    pub fn batches(&self) -> Vec<AppliedBatch> {
        self.batches.lock().clone()
    }

    pub fn snapshots(&self) -> Vec<AppliedSnapshot> {
        self.snapshots.lock().clone()
    }
}

#[async_trait]
impl SyncApplyPort for RecordingApplier {
    async fn apply_batch(
        &self,
        batch_id: &str,
        message_id: i64,
        operations: &[SyncOperation],
    ) -> Result<i64, DomainError> {
        self.apply_batch_from(batch_id, message_id, operations, None, None)
            .await
    }

    async fn apply_snapshot(
        &self,
        states: EntityStateStream<'_>,
        purged: &[PurgedEntry],
        source: Option<&str>,
    ) -> Result<i64, DomainError> {
        let received: Vec<EntityState> = futures::TryStreamExt::try_collect(states).await?;
        let fields = received.iter().map(|state| state.fields.len() as i64).sum();
        self.snapshots
            .lock()
            .push((received, purged.to_vec(), source.map(str::to_string)));
        Ok(fields)
    }
}

#[async_trait]
impl SyncApplierPort for RecordingApplier {
    async fn apply_batch_from(
        &self,
        batch_id: &str,
        message_id: i64,
        operations: &[SyncOperation],
        sender: Option<&str>,
        sent_at: Option<DateTime<Utc>>,
    ) -> Result<i64, DomainError> {
        if let Some(devices) = &self.introduce {
            let mut device = Device::new("dev_new", "Phone", DevicePlatform::Android, "key", start());
            device.introduced_by = sender.map(str::to_string);
            device.first_seen_at = Some(start());
            devices.save(&device).await?;
        }
        self.batches.lock().push(AppliedBatch {
            batch_id: batch_id.to_string(),
            message_id,
            operations: operations.to_vec(),
            sender: sender.map(str::to_string),
            sent_at,
        });
        self.state.applied_batches.lock().insert(batch_id.to_string());
        Ok(operations.iter().map(|operation| operation.fields.len() as i64).sum())
    }

    /// Records the batch with `sender = Some(signer)`; refuses ops `authorize_op` refuses for a target that does not
    /// exist yet (no creator known).
    async fn apply_signed_batch(
        &self,
        batch_id: &str,
        message_id: i64,
        operations: &[SyncOperation],
        signer: i64,
        registry: &Registry,
    ) -> Result<SignedApply, DomainError> {
        let target = OpTarget {
            exists: false,
            creator: None,
            ..OpTarget::default()
        };
        let mut refused = Vec::new();
        let mut accepted = Vec::new();
        for operation in operations {
            match authorize_op(operation, signer, registry, &target) {
                Ok(()) => accepted.push(operation.clone()),
                Err(refusal) => refused.push((operation.op_id.clone(), refusal)),
            }
        }
        let sender = signer.to_string();
        let applied = self
            .apply_batch_from(batch_id, message_id, &accepted, Some(sender.as_str()), None)
            .await?;
        Ok(SignedApply { applied, refused })
    }

    async fn apply_attribution(&self, rows: &[AttributionRow]) -> Result<(), DomainError> {
        self.attribution.lock().extend(rows.iter().cloned());
        Ok(())
    }

    async fn record_own_creations(&self, operations: &[SyncOperation], user_id: i64) -> Result<(), DomainError> {
        let ids = operations.iter().map(|op| (user_id, op.entity_id.clone()));
        self.own_creations.lock().extend(ids);
        Ok(())
    }
}

#[derive(Default)]
pub struct MemorySnapshotSource {
    pub states: Mutex<Vec<EntityState>>,
    pub purge_records: Mutex<Vec<PurgedEntry>>,
    pub attribution_rows: Mutex<Vec<AttributionRow>>,
}

#[async_trait]
impl SnapshotSourcePort for MemorySnapshotSource {
    fn iter_states(&self) -> EntityStateStream<'_> {
        let states = self.states.lock().clone();
        stream::iter(states.into_iter().map(Ok)).boxed()
    }

    async fn purged(&self) -> Result<Vec<PurgedEntry>, DomainError> {
        Ok(self.purge_records.lock().clone())
    }

    async fn attribution(&self) -> Result<Vec<AttributionRow>, DomainError> {
        Ok(self.attribution_rows.lock().clone())
    }
}

/// `HoldStatePort`: assets not listed are `Missing`, like rows that do not exist.
#[derive(Default)]
pub struct MemoryHolds {
    pub states: Mutex<HashMap<String, AssetHoldState>>,
    pub calls: Mutex<Vec<HashSet<String>>>,
}

impl MemoryHolds {
    pub fn set(&self, asset_id: &str, state: AssetHoldState) {
        self.states.lock().insert(asset_id.to_string(), state);
    }
}

#[async_trait]
impl HoldStatePort for MemoryHolds {
    async fn asset_states(&self, asset_ids: &HashSet<String>) -> Result<HashMap<String, AssetHoldState>, DomainError> {
        self.calls.lock().push(asset_ids.clone());
        let states = self.states.lock();
        Ok(asset_ids
            .iter()
            .map(|asset_id| {
                (
                    asset_id.clone(),
                    states.get(asset_id).copied().unwrap_or(AssetHoldState::Missing),
                )
            })
            .collect())
    }
}

#[derive(Default)]
pub struct CountingPublisher {
    pub count: AtomicI64,
    pub calls: AtomicI64,
}

impl CountingPublisher {
    pub fn calls(&self) -> i64 {
        self.calls.load(Ordering::SeqCst)
    }
}

#[async_trait]
impl FullStatePublisherPort for CountingPublisher {
    async fn publish_full_state(&self) -> Result<i64, DomainError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Ok(self.count.load(Ordering::SeqCst))
    }
}

#[derive(Default)]
pub struct RecordingNotifier {
    pub events: Mutex<Vec<NotifierEvent>>,
}

impl NotifierPort for RecordingNotifier {
    fn emit(&self, event: NotifierEvent) {
        self.events.lock().push(event);
    }
}

// Vault session ------------------------------------------------------------------------------------------------

/// Header recovery wraps are opaque to the engine; a placeholder keeps the tests off the KDF.
pub fn dummy_recovery() -> RecoveryWrap {
    RecoveryWrap {
        alg: "test".to_string(),
        nonce: "bm9uY2U".to_string(),
        wrapped_keyring: "d3JhcHBlZA".to_string(),
        confirmed_at: None,
    }
}

pub fn sign_header(header: VaultHeader, keyring: &VaultKeyring) -> VaultHeader {
    let mac = FakeCrypto::new()
        .header_mac(keyring, &header.canonical_unsigned_bytes())
        .unwrap();
    VaultHeader {
        mac: Some(mac),
        ..header
    }
}

pub fn make_header(keyring: &VaultKeyring, snapshot: Option<SnapshotPointer>) -> VaultHeader {
    let header = VaultHeader {
        vault_id: keyring.vault_id.clone(),
        created_at: start(),
        layout: layout(VAULT_ID),
        current_epoch: keyring.current_epoch,
        recovery: dummy_recovery(),
        snapshot,
        mac: None,
    };
    sign_header(header, keyring)
}

/// `VaultSessionPort` (and `DeviceRemovalPort`) over [`MemorySyncTransport`] with checked header MACs.
pub struct MemoryVaultSession {
    transport: Arc<MemorySyncTransport>,
    pub identity: DeviceIdentity,
    pub keyring: Mutex<Option<VaultKeyring>>,
    pub keyring_updates: Mutex<Vec<VaultKeyring>>,
    pub forgot_keys: AtomicI64,
}

impl MemoryVaultSession {
    pub fn new(transport: Arc<MemorySyncTransport>, identity: DeviceIdentity, keyring: VaultKeyring) -> Arc<Self> {
        Arc::new(Self {
            transport,
            identity,
            keyring: Mutex::new(Some(keyring)),
            keyring_updates: Mutex::new(Vec::new()),
            forgot_keys: AtomicI64::new(0),
        })
    }

    pub fn keyring(&self) -> Option<VaultKeyring> {
        self.keyring.lock().clone()
    }

    pub fn keyring_updates(&self) -> Vec<VaultKeyring> {
        self.keyring_updates.lock().clone()
    }

    pub fn forgot_keys(&self) -> i64 {
        self.forgot_keys.load(Ordering::SeqCst)
    }
}

#[async_trait]
impl VaultSessionPort for MemoryVaultSession {
    async fn status(&self) -> Result<VaultStatus, DomainError> {
        let state = if self.keyring().is_some() {
            VaultState::Ready
        } else {
            VaultState::Locked
        };
        Ok(VaultStatus {
            vault_id: Some(VAULT_ID.to_string()),
            ..VaultStatus::new(state)
        })
    }

    async fn current(&self) -> Result<Option<VaultContext>, DomainError> {
        Ok(self
            .keyring()
            .map(|keyring| VaultContext::personal(layout(VAULT_ID), keyring, self.identity.clone(), account())))
    }

    async fn require(&self) -> Result<VaultContext, DomainError> {
        self.current().await?.ok_or_else(DomainError::vault_locked)
    }

    async fn device_identity(&self) -> Result<DeviceIdentity, DomainError> {
        Ok(self.identity.clone())
    }

    async fn install(&self, _layout: &VaultLayout, keyring: &VaultKeyring) -> Result<VaultStatus, DomainError> {
        *self.keyring.lock() = Some(keyring.clone());
        self.status().await
    }

    async fn update_keyring(&self, keyring: &VaultKeyring) -> Result<(), DomainError> {
        *self.keyring.lock() = Some(keyring.clone());
        self.keyring_updates.lock().push(keyring.clone());
        Ok(())
    }

    async fn read_header(&self) -> Result<Option<VaultHeader>, DomainError> {
        let keyring = self.keyring().ok_or_else(DomainError::vault_locked)?;
        let Some(text) = self.transport.read_header_text(&layout(VAULT_ID)).await? else {
            return Ok(None);
        };
        let header = VaultHeader::from_json(&text)?;
        if !keyring.keys.contains_key(&header.current_epoch) {
            return Ok(None);
        }
        let at_epoch = VaultKeyring {
            current_epoch: header.current_epoch,
            ..keyring
        };
        if !FakeCrypto::new().verify_header_mac(&at_epoch, &header.canonical_unsigned_bytes(), header.mac.as_deref()) {
            return Ok(None);
        }
        Ok(Some(header))
    }

    async fn update_header(&self, mutate: HeaderMutation<'_>) -> Result<VaultHeader, DomainError> {
        let keyring = self.keyring().ok_or_else(DomainError::vault_locked)?;
        let current = self
            .read_header()
            .await?
            .ok_or_else(|| DomainError::integrity("header"))?;
        let signed = sign_header(mutate(current), &keyring);
        self.transport
            .publish_header_text(&layout(VAULT_ID), &signed.to_json())
            .await?;
        Ok(signed)
    }
}

#[async_trait]
impl DeviceRemovalPort for MemoryVaultSession {
    async fn forget_keys_after_removal(&self) -> Result<(), DomainError> {
        self.forgot_keys.fetch_add(1, Ordering::SeqCst);
        *self.keyring.lock() = None;
        Ok(())
    }
}

// Operations ---------------------------------------------------------------------------------------------------

pub fn hlc_at(ms: i64, counter: i64, device: &str) -> String {
    format!("{ms:016}-{counter:06}-{device}")
}

/// A peer's upsert of `entity` with the given fields.
pub fn upsert_of(entity: SyncEntity, entity_id: &str, hlc: &str, fields: Value, device: &str) -> SyncOperation {
    SyncOperation {
        op_id: uuid::Uuid::new_v4().to_string(),
        hlc: hlc.to_string(),
        device_id: device.to_string(),
        entity,
        entity_id: entity_id.to_string(),
        kind: SyncOpKind::Upsert,
        fields: fields.as_object().cloned().unwrap_or_default(),
    }
}

/// A peer's folder upsert named after its id.
pub fn upsert(entity_id: &str, hlc: &str) -> SyncOperation {
    upsert_of(SyncEntity::Folder, entity_id, hlc, json!({"name": entity_id}), PEER)
}

pub fn purge(entity: SyncEntity, entity_id: &str, hlc: &str) -> SyncOperation {
    SyncOperation {
        op_id: uuid::Uuid::new_v4().to_string(),
        hlc: hlc.to_string(),
        device_id: PEER.to_string(),
        entity,
        entity_id: entity_id.to_string(),
        kind: SyncOpKind::Purge,
        fields: Map::new(),
    }
}

pub fn entity_state(entity_id: &str, fields: Value, clocks: &[(&str, &str)]) -> EntityState {
    EntityState {
        entity: SyncEntity::Folder,
        entity_id: entity_id.to_string(),
        fields: fields.as_object().cloned().unwrap_or_default(),
        clocks: clocks
            .iter()
            .map(|(name, hlc)| (name.to_string(), hlc.to_string()))
            .collect(),
    }
}

pub fn seal_batch_payload(keyring: &VaultKeyring, payload: &Value) -> Vec<u8> {
    FakeCrypto::new()
        .seal_json(keyring, SealPurpose::Sync, payload, keyring.vault_id.as_bytes())
        .unwrap()
}

pub fn sealed_batch(keyring: &VaultKeyring, operations: Vec<SyncOperation>, device: &str) -> Vec<u8> {
    let batch = SyncBatch {
        batch_id: uuid::Uuid::new_v4().to_string(),
        device_id: device.to_string(),
        ops: operations,
    };
    seal_batch_payload(keyring, &Value::Object(batch.to_dict()))
}

pub fn ops_of(batches: &[AppliedBatch]) -> Vec<String> {
    batches
        .iter()
        .flat_map(|batch| batch.operations.iter().map(|operation| operation.entity_id.clone()))
        .collect()
}

// Engine world -------------------------------------------------------------------------------------------------

#[derive(Default)]
pub struct WorldOptions {
    pub policy: Option<SyncPolicy>,
    pub keyring: Option<VaultKeyring>,
    /// The personal space entities whose secrets live in the key store.
    pub secrets: Option<Arc<dyn SecretEntitiesPort>>,
    /// Default `with_header = True`.
    pub without_header: bool,
    pub notifier: bool,
    /// The applier saves a `dev_new` device row for every batch (a pull that introduces a device).
    pub introducing_applier: bool,
    /// A shared-space engine (space [`SPACE_ID`]) instead of the personal one.
    pub shared: Option<SharedOptions>,
}

/// A peer batch: its device (default [`PEER`]), keyring (default the world's) and message details.
#[derive(Default)]
pub struct PeerBatch {
    pub device: Option<String>,
    pub keyring: Option<VaultKeyring>,
    pub message: AddOptions,
}

/// One device's `SyncEngine` wired to in-memory ports.
pub struct EngineWorld {
    pub engine: Arc<SyncEngine>,
    pub clock: Arc<MutableClock>,
    pub monotonic: Arc<FakeMonotonic>,
    pub transport: Arc<MemorySyncTransport>,
    pub outbox: Arc<MemoryOutbox>,
    pub state: Arc<MemorySyncState>,
    pub applier: Arc<RecordingApplier>,
    pub snapshots: Arc<MemorySnapshotSource>,
    pub hlc: Arc<MemoryHlc>,
    pub holds: Arc<MemoryHolds>,
    pub publisher: Arc<CountingPublisher>,
    pub devices: Arc<MemoryDeviceRegistry>,
    pub vault: Arc<MemoryVaultSession>,
    pub crypto: Arc<FakeCrypto>,
    pub keyring: VaultKeyring,
    pub identity: DeviceIdentity,
    pub notifier: Option<Arc<RecordingNotifier>>,
    /// Set for a shared-space world.
    pub shared: Option<SharedParts>,
}

impl EngineWorld {
    pub fn new(options: WorldOptions) -> Self {
        let clock = MutableClock::new(start());
        let monotonic = FakeMonotonic::new();
        let transport = MemorySyncTransport::new(clock.clone());
        let crypto = Arc::new(FakeCrypto::new());
        let identity = crypto.generate_device_identity();
        let space_id = if options.shared.is_some() { SPACE_ID } else { VAULT_ID };
        let keyring = options
            .keyring
            .unwrap_or_else(|| crypto.generate_keyring(space_id).unwrap());
        let vault = MemoryVaultSession::new(transport.clone(), identity.clone(), keyring.clone());
        let state = MemorySyncState::new();
        let outbox = MemoryOutbox::new(clock.clone());
        let devices = MemoryDeviceRegistry::new();
        let applier = RecordingApplier::new(state.clone(), options.introducing_applier.then(|| devices.clone()));
        let snapshots = Arc::new(MemorySnapshotSource::default());
        let hlc = Arc::new(MemoryHlc::new(&identity.device_id));
        let holds = Arc::new(MemoryHolds::default());
        let publisher = Arc::new(CountingPublisher::default());
        let notifier = options.notifier.then(|| Arc::new(RecordingNotifier::default()));
        let shared = options
            .shared
            .as_ref()
            .map(|shared| SharedParts::new(shared, &keyring, &identity, state.clone()));
        let engine = SyncEngine::new(
            SyncEngineDeps {
                vault: vault.clone(),
                transport: transport.clone(),
                crypto: crypto.clone(),
                outbox: outbox.clone(),
                state: state.clone(),
                applier: applier.clone(),
                snapshots: snapshots.clone(),
                hlc: hlc.clone(),
                holds: holds.clone(),
                publisher: publisher.clone(),
                devices: devices.clone(),
                clock: clock.clone(),
            },
            SyncEngineOptions {
                policy: options.policy.unwrap_or_default(),
                sleep: monotonic.sleep_fn(),
                monotonic: monotonic.monotonic_fn(),
                notifier: notifier.clone().map(|notifier| notifier as Arc<dyn NotifierPort>),
                device_removal: Some(vault.clone()),
                shared: shared.as_ref().map(SharedParts::sync),
                secrets: options.secrets.clone(),
            },
        );
        let world = Self {
            engine: Arc::new(engine),
            clock,
            monotonic,
            transport,
            outbox,
            state,
            applier,
            snapshots,
            hlc,
            holds,
            publisher,
            devices,
            vault,
            crypto,
            keyring,
            identity,
            notifier,
            shared,
        };
        if !options.without_header && world.shared.is_none() {
            world.publish_header(&make_header(&world.keyring, None));
        }
        world
    }

    pub fn device_id(&self) -> String {
        self.identity.device_id.clone()
    }

    pub async fn context(&self) -> VaultContext {
        match &self.shared {
            Some(shared) => shared.spaces.require(SPACE_ID).await.unwrap(),
            None => self.vault.require().await.unwrap(),
        }
    }

    pub fn shared(&self) -> &SharedParts {
        self.shared.as_ref().expect("a shared-space world")
    }

    pub fn post_peer_batch(&self, operations: Vec<SyncOperation>, options: PeerBatch) -> i64 {
        let keyring = options.keyring.unwrap_or_else(|| self.keyring.clone());
        let device = options.device.unwrap_or_else(|| PEER.to_string());
        self.transport.add_document(
            SyncMessageKind::Batch,
            sealed_batch(&keyring, operations, &device),
            options.message,
        )
    }

    pub fn publish_header(&self, header: &VaultHeader) -> i64 {
        let header_id = self
            .transport
            .add_text(SyncMessageKind::Header, &header.to_json(), false);
        self.transport.set_header_id(header_id);
        header_id
    }

    pub fn value(&self, key: &str) -> Option<String> {
        self.state.value(key)
    }

    pub fn stored_json(&self, key: &str) -> Option<Value> {
        self.state.json(key)
    }
}

// Shared spaces --------------------------------------------------------------------------------------------------

pub const SPACE_ID: &str = "spc_AAAAAAAAAAAAAAAAAAAAAA";

pub fn space_layout() -> VaultLayout {
    VaultLayout {
        vault_id: SPACE_ID.to_string(),
        files_channel_id: -2001,
        sync_channel_id: -2002,
        inbox_channel_id: 0,
    }
}

/// Deterministic `SpaceCryptoPort` stand-in: a member's public signing key is `SHA-256("sign" | sign_priv)` and a
/// signature `SHA-256("sig" | public key | message)` twice, so only the holder of `sign_priv` can sign. Envelopes are
/// [`FakeCrypto`] seals of the `BSGN` frame, whose payload is canonical JSON (no zlib). Member boxes carry a tag
/// bound to the recipient's box key and the additional data; they do not encrypt.
#[derive(Default)]
pub struct FakeSpaceCrypto {
    inner: FakeCrypto,
}

impl FakeSpaceCrypto {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn sign_pub(keys: &MemberKeys) -> Vec<u8> {
        sha256(&[b"sign", keys.sign_priv.as_slice()])
    }

    pub fn box_pub(keys: &MemberKeys) -> Vec<u8> {
        sha256(&[b"box", keys.box_priv.as_slice()])
    }

    fn signature(public_key: &[u8], message: &[u8]) -> Vec<u8> {
        let digest = sha256(&[b"sig", public_key, message]);
        [digest.as_slice(), digest.as_slice()].concat()
    }

    fn box_tag(box_pub: &[u8], aad: &[u8], plaintext: &[u8]) -> Vec<u8> {
        sha256(&[b"box-tag", box_pub, aad, plaintext])
    }
}

impl SignatureVerifier for FakeSpaceCrypto {
    fn verify(&self, public_key: &[u8], message: &[u8], signature: &[u8]) -> bool {
        Self::signature(public_key, message) == signature
    }
}

impl SpaceCryptoPort for FakeSpaceCrypto {
    fn random_secret(&self) -> Vec<u8> {
        random_bytes()
    }

    fn invite_tag(&self, secret: &[u8], invite_id: &str, message: &[u8]) -> Result<Vec<u8>, DomainError> {
        Ok(sha256(&[INVITE_AUTH_INFO, secret, invite_id.as_bytes(), message]))
    }

    fn generate_member_keys(&self, key_version: i64) -> MemberKeys {
        MemberKeys {
            key_version,
            sign_priv: random_bytes(),
            box_priv: random_bytes(),
        }
    }

    fn sign_public_key(&self, keys: &MemberKeys) -> Result<Vec<u8>, DomainError> {
        Ok(Self::sign_pub(keys))
    }

    fn box_public_key(&self, keys: &MemberKeys) -> Result<Vec<u8>, DomainError> {
        Ok(Self::box_pub(keys))
    }

    fn sign(&self, keys: &MemberKeys, message: &[u8]) -> Result<Vec<u8>, DomainError> {
        Ok(Self::signature(&Self::sign_pub(keys), message))
    }

    fn verify(&self, public_key: &[u8], message: &[u8], signature: &[u8]) -> bool {
        Self::signature(public_key, message) == signature
    }

    fn verifier(&self) -> &dyn SignatureVerifier {
        self
    }

    fn seal_signed_json(
        &self,
        keyring: &VaultKeyring,
        purpose: SealPurpose,
        payload: &Value,
        aad: &[u8],
        space_id: &str,
        user_id: i64,
        keys: &MemberKeys,
    ) -> Result<Vec<u8>, DomainError> {
        let compressed = canonical_json(payload);
        let message = payload_signing_message(space_id, purpose, keyring.current_epoch, &compressed);
        let signature = Self::signature(&Self::sign_pub(keys), &message);
        let framed = frame_signed(user_id, keys.key_version, &signature, &compressed)?;
        self.inner.seal(keyring, purpose, &framed, aad)
    }

    fn open_signed_json(
        &self,
        keyring: &VaultKeyring,
        purpose: SealPurpose,
        envelope: &[u8],
        aad: &[u8],
        _max_json_bytes: Option<i64>,
    ) -> Result<OpenedSigned, DomainError> {
        let plaintext = self.inner.open(keyring, purpose, envelope, aad)?;
        let frame = parse_signed(&plaintext)?;
        let payload: Value =
            serde_json::from_slice(&frame.payload).map_err(|_| DomainError::integrity("signed_payload"))?;
        let epoch = envelope_epoch(envelope).ok_or_else(envelope_error)?;
        Ok(OpenedSigned {
            user_id: frame.user_id,
            key_version: frame.key_version,
            signature: frame.signature,
            epoch,
            compressed: frame.payload,
            payload,
        })
    }

    fn seal_for_member(&self, box_pub: &[u8], plaintext: &[u8], aad: &[u8]) -> Result<Vec<u8>, DomainError> {
        Ok([Self::box_tag(box_pub, aad, plaintext), plaintext.to_vec()].concat())
    }

    fn open_for_member(&self, keys: &MemberKeys, sealed: &[u8], aad: &[u8]) -> Result<Vec<u8>, DomainError> {
        if sealed.len() < 32 {
            return Err(DomainError::integrity("member_box"));
        }
        let (tag, plaintext) = sealed.split_at(32);
        if tag != Self::box_tag(&Self::box_pub(keys), aad, plaintext).as_slice() {
            return Err(DomainError::integrity("member_box"));
        }
        Ok(plaintext.to_vec())
    }

    fn safety_emojis(&self, _space_id: &str, _a: &[u8], _b: &[u8]) -> Result<Vec<String>, DomainError> {
        Ok(Vec::new())
    }
}

/// The session, registry and `spaces` row of one mounted shared space ([`SPACE_ID`]).
pub struct MemorySpaces {
    pub registry: Mutex<Registry>,
    pub context: Mutex<Option<SpaceContext>>,
    pub row: Mutex<Option<SpaceRow>>,
    pub unmounted: Mutex<Vec<(String, SpaceEndReason)>>,
    pub keyring_updates: Mutex<Vec<VaultKeyring>>,
    pub effects: Mutex<Vec<KeysEffect>>,
    pub pending: Mutex<Vec<PendingMemberKeys>>,
    /// The engine's sync state: `apply_keys_effect` writes it with the registry, and its faults apply here too.
    pub state: Arc<MemorySyncState>,
}

impl MemorySpaces {
    /// Replace this person's member keys in the mounted context (personal sync delivered a re-key).
    pub fn set_member_keys(&self, user_id: i64, keys: MemberKeys) {
        if let Some(context) = self.context.lock().as_mut() {
            context.member = Some(Arc::new(LoadedSpaceMember { user_id, keys }));
        }
    }
}

#[async_trait]
impl SpaceSessionPort for MemorySpaces {
    async fn spaces(&self) -> Result<Vec<SpaceInfo>, DomainError> {
        Ok(self.row.lock().iter().map(SpaceRow::info).collect())
    }

    async fn current(&self, space_id: &str) -> Result<Option<SpaceContext>, DomainError> {
        Ok(self
            .context
            .lock()
            .clone()
            .filter(|context| context.space_id == space_id))
    }

    async fn require(&self, space_id: &str) -> Result<SpaceContext, DomainError> {
        self.current(space_id)
            .await?
            .ok_or_else(|| DomainError::space_not_found(space_id))
    }

    async fn update_keyring(&self, space_id: &str, keyring: &VaultKeyring) -> Result<(), DomainError> {
        self.state.faults.write()?;
        self.keyring_updates.lock().push(keyring.clone());
        if let Some(context) = self
            .context
            .lock()
            .as_mut()
            .filter(|context| context.space_id == space_id)
        {
            context.keyring = keyring.clone();
        }
        Ok(())
    }

    async fn update_member_keys(&self, _space_id: &str, keys: &MemberKeys) -> Result<(), DomainError> {
        self.state.faults.write()?;
        self.pending
            .lock()
            .retain(|pending| pending.keys.key_version > keys.key_version);
        let user_id = self
            .context
            .lock()
            .as_ref()
            .and_then(|context| context.member.as_ref().map(|m| m.user_id()));
        if let Some(user_id) = user_id {
            self.set_member_keys(user_id, keys.clone());
        }
        Ok(())
    }

    async fn pending_member_keys(&self, _space_id: &str) -> Result<Vec<PendingMemberKeys>, DomainError> {
        Ok(self.pending.lock().clone())
    }

    async fn add_pending_member_keys(&self, _space_id: &str, pending: &[PendingMemberKeys]) -> Result<(), DomainError> {
        self.state.faults.write()?;
        self.pending.lock().extend(pending.iter().cloned());
        Ok(())
    }

    async fn drop_pending_member_keys(&self, _space_id: &str, through_epoch: i64) -> Result<(), DomainError> {
        self.state.faults.write()?;
        self.pending.lock().retain(|pending| pending.epoch > through_epoch);
        Ok(())
    }

    async fn unmount(&self, space_id: &str, reason: SpaceEndReason) -> Result<(), DomainError> {
        self.state.faults.write()?;
        self.unmounted.lock().push((space_id.to_string(), reason));
        *self.context.lock() = None;
        self.pending.lock().clear();
        if let Some(row) = self.row.lock().as_mut() {
            row.state = SpaceState::Removed;
        }
        Ok(())
    }
}

#[async_trait]
impl SpaceRegistryPort for MemorySpaces {
    async fn registry(&self, _space_id: &str) -> Result<Registry, DomainError> {
        Ok(self.registry.lock().clone())
    }

    async fn member(&self, _space_id: &str, _user_id: i64) -> Result<Option<MemberRecord>, DomainError> {
        Ok(None)
    }

    async fn members(&self, _space_id: &str, _include_former: bool) -> Result<Vec<MemberRecord>, DomainError> {
        Ok(Vec::new())
    }

    async fn owner(&self, space_id: &str) -> Result<MemberRecord, DomainError> {
        Err(DomainError::space_not_found(space_id))
    }

    async fn set_verified(&self, space_id: &str, _: i64, _: Option<&str>) -> Result<(), DomainError> {
        Err(DomainError::space_not_found(space_id))
    }

    async fn apply_keys_effect(
        &self,
        _space_id: &str,
        effect: &KeysEffect,
        _at: DateTime<Utc>,
        state: &[StateWrite],
    ) -> Result<(), DomainError> {
        self.state.faults.write()?;
        apply_keys_effect(&mut self.registry.lock(), effect);
        for (key, value) in state {
            match value {
                Some(value) => self.state.put(key, value),
                None => self.state.remove(key),
            }
        }
        self.effects.lock().push(effect.clone());
        Ok(())
    }

    async fn owner_keys(&self, _space_id: &str) -> Result<Option<OwnerKeys>, DomainError> {
        Ok(None)
    }

    async fn anchor_owner_keys(&self, _space_id: &str, _owner: &OwnerKeys) -> Result<OwnerKeys, DomainError> {
        Err(DomainError::invalid("Not supported by the test double"))
    }
}

#[async_trait]
impl SpaceRepositoryPort for MemorySpaces {
    async fn get(&self, space_id: &str) -> Result<Option<SpaceRow>, DomainError> {
        Ok(self.row.lock().clone().filter(|row| row.space_id == space_id))
    }

    async fn list(&self) -> Result<Vec<SpaceRow>, DomainError> {
        Ok(self.row.lock().iter().cloned().collect())
    }

    async fn upsert(&self, row: &SpaceRow) -> Result<(), DomainError> {
        *self.row.lock() = Some(row.clone());
        Ok(())
    }

    async fn set_state(
        &self,
        _space_id: &str,
        state: SpaceState,
        ended_at: Option<DateTime<Utc>>,
    ) -> Result<(), DomainError> {
        if let Some(row) = self.row.lock().as_mut() {
            row.state = state;
            row.ended_at = ended_at;
        }
        Ok(())
    }

    async fn set_notify(&self, _space_id: &str, notify: bool) -> Result<(), DomainError> {
        if let Some(row) = self.row.lock().as_mut() {
            row.notify = notify;
        }
        Ok(())
    }

    async fn usage(&self, _space_id: &str) -> Result<VaultUsage, DomainError> {
        Ok(VaultUsage::default())
    }

    async fn delete(&self, space_id: &str) -> Result<(), DomainError> {
        let mut row = self.row.lock();
        if row.as_ref().is_some_and(|row| row.space_id == space_id) {
            *row = None;
        }
        Ok(())
    }
}

/// `MembershipChangedPort` that records the spaces it was told about.
#[derive(Default)]
pub struct RecordingMembership {
    pub calls: Mutex<Vec<String>>,
}

#[async_trait]
impl MembershipChangedPort for RecordingMembership {
    async fn membership_changed(&self, space_id: &str) -> Result<(), DomainError> {
        self.calls.lock().push(space_id.to_string());
        Ok(())
    }
}

/// Who this device's person is in the shared space, who owns it, and who else is an active member (all at key
/// version 1).
#[derive(Clone)]
pub struct SharedOptions {
    pub me: i64,
    pub owner: i64,
    pub others: Vec<i64>,
}

impl Default for SharedOptions {
    fn default() -> Self {
        Self {
            me: 2,
            owner: 1,
            others: vec![3],
        }
    }
}

/// The shared-space doubles of an [`EngineWorld`], with every member's private keys so tests can sign as anyone.
pub struct SharedParts {
    pub me: i64,
    pub owner: i64,
    pub spaces: Arc<MemorySpaces>,
    pub crypto: Arc<FakeSpaceCrypto>,
    pub membership: Arc<RecordingMembership>,
    pub member_keys: BTreeMap<i64, MemberKeys>,
}

impl SharedParts {
    fn new(
        options: &SharedOptions,
        keyring: &VaultKeyring,
        identity: &DeviceIdentity,
        state: Arc<MemorySyncState>,
    ) -> Self {
        let crypto = Arc::new(FakeSpaceCrypto::new());
        let mut users = vec![options.owner, options.me];
        users.extend(options.others.iter().copied());
        users.sort_unstable();
        users.dedup();
        let member_keys: BTreeMap<i64, MemberKeys> = users
            .iter()
            .map(|user_id| (*user_id, crypto.generate_member_keys(1)))
            .collect();
        let members = member_keys
            .iter()
            .map(|(user_id, keys)| {
                let role = if *user_id == options.owner {
                    SpaceRole::Owner
                } else {
                    SpaceRole::Member
                };
                let entry = MemberEntry {
                    user_id: *user_id,
                    role,
                    sign_pub: FakeSpaceCrypto::sign_pub(keys),
                    box_pub: FakeSpaceCrypto::box_pub(keys),
                    key_version: 1,
                    removed: false,
                    left: false,
                };
                (*user_id, entry)
            })
            .collect();
        let registry = Registry {
            space_id: SPACE_ID.to_string(),
            owner_user_id: options.owner,
            members,
            owner_keys: BTreeMap::from([(1, FakeSpaceCrypto::sign_pub(&member_keys[&options.owner]))]),
        };
        let context = SpaceContext {
            layout: space_layout(),
            keyring: keyring.clone(),
            device: identity.clone(),
            account: TelegramAccount::new(options.me, "Me"),
            space_id: SPACE_ID.to_string(),
            kind: SpaceKind::Shared,
            member: Some(Arc::new(LoadedSpaceMember {
                user_id: options.me,
                keys: member_keys[&options.me].clone(),
            })),
        };
        let role = if options.me == options.owner {
            SpaceRole::Owner
        } else {
            SpaceRole::Member
        };
        let row = SpaceRow {
            space_id: SPACE_ID.to_string(),
            kind: SpaceKind::Shared,
            name: Some("Familia".to_string()),
            color: None,
            role,
            owner_user_id: Some(options.owner),
            files_channel_id: Some(space_layout().files_channel_id),
            sync_channel_id: Some(space_layout().sync_channel_id),
            state: SpaceState::Active,
            created_at: start(),
            joined_at: Some(start()),
            ended_at: None,
            notify: true,
        };
        let spaces = Arc::new(MemorySpaces {
            registry: Mutex::new(registry),
            context: Mutex::new(Some(context)),
            row: Mutex::new(Some(row)),
            unmounted: Mutex::new(Vec::new()),
            keyring_updates: Mutex::new(Vec::new()),
            effects: Mutex::new(Vec::new()),
            pending: Mutex::new(Vec::new()),
            state,
        });
        Self {
            me: options.me,
            owner: options.owner,
            spaces,
            crypto,
            membership: Arc::new(RecordingMembership::default()),
            member_keys,
        }
    }

    pub fn sync(&self) -> SharedSpaceSync {
        SharedSpaceSync {
            sessions: self.spaces.clone(),
            crypto: self.crypto.clone(),
            registry: self.spaces.clone(),
            spaces: self.spaces.clone(),
            on_membership_changed: Some(self.membership.clone()),
            social: None,
        }
    }

    pub fn keys_of(&self, user_id: i64) -> MemberKeys {
        self.member_keys[&user_id].clone()
    }

    /// A batch signed by `user_id` with `keys`, sealed under `keyring`.
    pub fn signed_batch(
        &self,
        keyring: &VaultKeyring,
        user_id: i64,
        keys: &MemberKeys,
        operations: Vec<SyncOperation>,
        device: &str,
    ) -> Vec<u8> {
        let batch = SyncBatch {
            batch_id: uuid::Uuid::new_v4().to_string(),
            device_id: device.to_string(),
            ops: operations,
        };
        self.crypto
            .seal_signed_json(
                keyring,
                SealPurpose::Sync,
                &Value::Object(batch.to_dict()),
                SPACE_ID.as_bytes(),
                SPACE_ID,
                user_id,
                keys,
            )
            .unwrap()
    }
}
