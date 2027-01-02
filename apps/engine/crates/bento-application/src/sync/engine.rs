//! Sync engine: publish local ops, apply peers' batches, keys grants, snapshots, and bootstrap.
//!
//! Binding protocol: `docs/architecture/telegram-first.md` § Sync Protocol and § Integration Rules. Application code
//! depends on ports only; every Sync document leaves the device sealed.
//!
//! Everything read from the Sync channel is untrusted until opened: edited messages are invalid (Bento never edits
//! Sync messages), documents are size-checked before download, the snapshot must match the digest in the MAC-covered
//! header, batches below the epoch floor are rejected from their public prefix without decrypting, remote clocks are
//! bounded by the message date and the local clock, and permanently invalid messages are counted and passed over (the
//! cursor never stops on them).
//!
//! Telegram dates every message it receives, so the date of a message this device just posted measures how far its
//! own wall clock runs ahead of (or behind) Telegram's: beyond 5 minutes peers drop its ops (or it drops theirs), and
//! `sync_state["clock_skew"]` makes status and Activity say so.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

use async_trait::async_trait;
use chrono::{DateTime, Duration, Utc};
use futures::future::BoxFuture;
use futures::stream::{self, StreamExt, TryStreamExt};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use bento_domain::devices::Device;
use bento_domain::errors::{DomainError, INTEGRITY_FAILED, VALIDATION_FAILED};
use bento_domain::security::{SealPurpose, VaultKeyring};
use bento_domain::space_membership::{
    INVITE_SECRET_FIELD, MEMBERSHIP_KEYS_FIELD, invite_store_name, member_store_name, secret_ref,
};
use bento_domain::spaces::{PERSONAL_SPACE_ID, SpaceKind};
use bento_domain::sync::{
    LATER_INDEX_FIELDS, MAX_CLOCK_SKEW_MS, SYNC_MESSAGE_EDITED, SYNC_MESSAGE_MISSING, SyncBatch, SyncMessageKind,
    SyncMessageRef, SyncOperation, datetime_ms, hlc_limit_ms, hlc_within,
};
use bento_domain::sync_codec::b64url_encode;
use bento_domain::sync_state::{
    BOOTSTRAP, CAPTURE, CLOCK_SKEW, CURSOR, DEVICE_REMOVED, EPOCH_FLOOR, INITIAL_PUBLISH, LAST_PULL_AT, LAST_PUSH_AT,
    LAST_SKIPPED, LAST_SNAPSHOT_AT, LATER_FIELDS_READ, OPS_SINCE_SNAPSHOT, OWN_BATCHES, SKIPPED_MESSAGES, SKIPPED_OPS,
    SNAPSHOT_REQUESTED_AT, SPACE_ENTITIES_READ, SPACE_ENTITY_SNAPSHOT_AT, SPACE_OWN_DIGESTS, VAULT_SCOPED_KEYS,
};
use bento_domain::vault::{SnapshotPointer, VaultHeader, canonical_json};
use bento_ports::device::{NotifierPort, new_device};
use bento_ports::pairing::DeviceRepositoryPort;
use bento_ports::repositories::ClockPort;
use bento_ports::security::VaultCryptoPort;
use bento_ports::spaces::{SecretEntitiesPort, is_secret_entity};
use bento_ports::sync::{
    AssetHoldState, EntityState, EntityStateStream, HlcSourcePort, OutboxEntry, PurgedEntry, SnapshotSourcePort,
    SyncApplyPort, SyncOutboxPort, SyncStateRepositoryPort,
};
use bento_ports::telegram::VaultTransportPort;
use bento_ports::vault::{VaultContext, VaultSessionPort};

use crate::sync::batching::{
    MAX_BATCH_BYTES, MAX_BATCH_OPS, PlanFlushOptions, assets_to_check, held_asset_id, plan_flush, released_asset_id,
};
use crate::sync::envelope::envelope_epoch;
use crate::sync::keys::{KeysGrantApplier, KeysMessage, parse_keys_message};
use crate::sync::passed::Passed;
use crate::sync::ports::{
    FullStatePublisherPort, HoldStatePort, SyncApplierPort, SyncOutboxStorePort, SyncStateStorePort,
};
use crate::sync::shared::{SharedSpaceSync, epoch_gap};
use crate::sync::snapshot::{SnapshotPayloadInput, parse_snapshot, snapshot_payload, trusted_states};
use crate::sync::state::{SyncStateValues, format_timestamp};
use crate::sync::status::json_int;
use crate::work_budget::{MonotonicFn, SleepFn, default_monotonic, default_sleep};

pub const MIB: i64 = 1024 * 1024;
/// Skip reason of an edited Sync message.
pub const EDITED: &str = "edited";
/// A stored clock skew is rewritten (and logged) only when it changes direction or by more than this.
const SKEW_UPDATE_MS: i64 = 60_000;

/// Kinds the pull reads; snapshots are read at bootstrap through the header, pairing by the pairing service, and
/// invitation messages (`.binv`) by the space services and `sync/key_shares.rs`.
fn is_pulled_kind(kind: SyncMessageKind) -> bool {
    matches!(
        kind,
        SyncMessageKind::Batch | SyncMessageKind::Keys | SyncMessageKind::Header
    )
}

/// Optional capability of the vault session: forget the vault keys once this device was removed
/// (passed explicitly in [`SyncEngineOptions`]).
#[async_trait]
pub trait DeviceRemovalPort: Send + Sync {
    async fn forget_keys_after_removal(&self) -> Result<(), DomainError>;
}

#[derive(Debug, Clone, PartialEq)]
pub struct SyncPolicy {
    pub flush_min_age_ms: i64,
    pub max_batch_ops: i64,
    pub max_batch_bytes: i64,
    /// Batches, snapshots, and headers share a 1 message / 2 s budget on the Sync channel.
    pub post_interval_seconds: f64,
    pub held_recheck_seconds: f64,
    pub list_page_size: i64,
    pub outbox_page_size: i64,
    pub snapshot_after_ops: i64,
    pub snapshot_interval: Duration,
    pub bootstrap_progress_every: i64,
    pub max_batch_document_bytes: i64,
    pub max_keys_document_bytes: i64,
    pub max_snapshot_document_bytes: i64,
    /// Inflated size limit of one batch (the default limit of the crypto adapter stays for snapshots).
    pub max_batch_json_bytes: i64,
    /// Batches from before this date hold no `space_membership` nor `space_invite`: no release published them yet. A
    /// device that starts to read these entities does not download older ones (`passed.rs`).
    pub secret_entities_since: DateTime<Utc>,
    /// The same for the fields in `LATER_INDEX_FIELDS`.
    pub later_fields_since: DateTime<Utc>,
    /// How long a pull reads older messages again, for each of both, before it goes on with the library.
    pub passed_budget_seconds: f64,
    /// How long they are left alone after a failure.
    pub passed_retry_seconds: f64,
}

impl Default for SyncPolicy {
    fn default() -> Self {
        Self {
            flush_min_age_ms: 3_000,
            max_batch_ops: MAX_BATCH_OPS,
            max_batch_bytes: MAX_BATCH_BYTES,
            post_interval_seconds: 2.0,
            held_recheck_seconds: 60.0,
            list_page_size: 100,
            outbox_page_size: 2_000,
            snapshot_after_ops: 2_000,
            snapshot_interval: Duration::hours(24),
            bootstrap_progress_every: 500,
            max_batch_document_bytes: 8 * MIB,
            max_keys_document_bytes: MIB,
            max_snapshot_document_bytes: 512 * MIB,
            max_batch_json_bytes: 16 * MIB,
            // 2026-12-23T00:00:00Z, the day the engine learned to publish them (0.5.0 is older).
            secret_entities_since: DateTime::from_timestamp(1_797_984_000, 0).unwrap_or(DateTime::UNIX_EPOCH),
            // 2027-01-02T00:00:00Z, the day the engine learned to publish them (0.10.1 is older).
            later_fields_since: DateTime::from_timestamp(1_798_848_000, 0).unwrap_or(DateTime::UNIX_EPOCH),
            passed_budget_seconds: 10.0,
            passed_retry_seconds: 900.0,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EpochFloor {
    pub epoch: i64,
    pub message_id: i64,
}

impl EpochFloor {
    pub(super) fn to_json(self) -> Value {
        json!({"epoch": self.epoch, "message_id": self.message_id})
    }

    pub(super) fn from_json(value: &Value) -> Option<Self> {
        let epoch = value.get("epoch").and_then(json_int)?;
        let message_id = value.get("message_id").and_then(json_int)?;
        Some(Self { epoch, message_id })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct PullResult {
    pub messages: i64,
    pub applied_batches: i64,
    pub applied_fields: i64,
    pub device_removed: bool,
    /// Shared spaces: an accepted owner keys message removed this person (`SPACE_REMOVED`); the space is unmounted.
    pub space_removed: bool,
}

pub(super) struct Processed {
    pub(super) context: VaultContext,
    pub(super) floor: Option<EpochFloor>,
    pub(super) applied: Option<i64>,
    /// This device (personal) or this person (shared) was removed: stop before this message.
    pub(super) removed: bool,
}

impl Processed {
    pub(super) fn new(context: VaultContext, floor: Option<EpochFloor>) -> Self {
        Self {
            context,
            floor,
            applied: None,
            removed: false,
        }
    }
}

/// A Sync message that can never be processed; the pull counts it and moves on.
pub(super) enum ProcessError {
    Skip(String),
    Fail(DomainError),
}

impl From<DomainError> for ProcessError {
    fn from(error: DomainError) -> Self {
        ProcessError::Fail(error)
    }
}

/// The ports the engine works with.
#[derive(Clone)]
pub struct SyncEngineDeps {
    pub vault: Arc<dyn VaultSessionPort>,
    pub transport: Arc<dyn VaultTransportPort>,
    pub crypto: Arc<dyn VaultCryptoPort>,
    pub outbox: Arc<dyn SyncOutboxStorePort>,
    pub state: Arc<dyn SyncStateStorePort>,
    pub applier: Arc<dyn SyncApplierPort>,
    pub snapshots: Arc<dyn SnapshotSourcePort>,
    pub hlc: Arc<dyn HlcSourcePort>,
    pub holds: Arc<dyn HoldStatePort>,
    pub publisher: Arc<dyn FullStatePublisherPort>,
    pub devices: Arc<dyn DeviceRepositoryPort>,
    pub clock: Arc<dyn ClockPort>,
}

/// Optional settings, with defaults.
#[derive(Clone)]
pub struct SyncEngineOptions {
    pub policy: SyncPolicy,
    pub sleep: SleepFn,
    pub monotonic: MonotonicFn,
    pub notifier: Option<Arc<dyn NotifierPort>>,
    /// The vault session's `DeviceRemovalPort` capability, when it has one.
    pub device_removal: Option<Arc<dyn DeviceRemovalPort>>,
    /// Required by a shared-space engine (`context.kind == Shared`); ignored for the personal space.
    pub shared: Option<SharedSpaceSync>,
    /// Personal space: the `space_membership`/`space_invite` entities whose secrets live in the key store. Without
    /// it, ops of those entities go to the applier like any other.
    pub secrets: Option<Arc<dyn SecretEntitiesPort>>,
}

impl Default for SyncEngineOptions {
    fn default() -> Self {
        Self {
            policy: SyncPolicy::default(),
            sleep: default_sleep(),
            monotonic: default_monotonic(),
            notifier: None,
            device_removal: None,
            shared: None,
            secrets: None,
        }
    }
}

/// In-memory flush bookkeeping, never held across an await.
pub(super) struct Runtime {
    held: BTreeMap<i64, String>,
    scanned_through: i64,
    last_full_check: f64,
    pub(super) last_post_at: f64,
    pub(super) caught_up: bool,
    /// Monotonic time before which passed over entities are not read, after a failure.
    pub(super) passed_retry_at: [f64; Passed::ALL.len()],
}

impl Runtime {
    fn rescan(&mut self) {
        self.scanned_through = 0;
        self.held.clear();
    }
}

/// Unposted entries must be planned again after a failure or a cancelled flush: rescan the whole outbox.
struct RescanGuard<'a> {
    runtime: &'a parking_lot::Mutex<Runtime>,
    armed: bool,
}

impl Drop for RescanGuard<'_> {
    fn drop(&mut self) {
        if self.armed {
            self.runtime.lock().rescan();
        }
    }
}

pub struct SyncEngine {
    pub(super) vault: Arc<dyn VaultSessionPort>,
    pub(super) transport: Arc<dyn VaultTransportPort>,
    pub(super) crypto: Arc<dyn VaultCryptoPort>,
    pub(super) outbox: Arc<dyn SyncOutboxStorePort>,
    pub(super) state: Arc<dyn SyncStateStorePort>,
    pub(super) values: SyncStateValues,
    pub(super) applier: Arc<dyn SyncApplierPort>,
    pub(super) snapshots: Arc<dyn SnapshotSourcePort>,
    pub(super) hlc: Arc<dyn HlcSourcePort>,
    pub(super) holds: Arc<dyn HoldStatePort>,
    pub(super) publisher: Arc<dyn FullStatePublisherPort>,
    pub(super) devices: Arc<dyn DeviceRepositoryPort>,
    pub(super) keys: KeysGrantApplier,
    pub(super) clock: Arc<dyn ClockPort>,
    pub(super) policy: SyncPolicy,
    pub(super) sleep: SleepFn,
    pub(super) monotonic: MonotonicFn,
    pub(super) notifier: Option<Arc<dyn NotifierPort>>,
    pub(super) device_removal: Option<Arc<dyn DeviceRemovalPort>>,
    pub(super) shared: Option<SharedSpaceSync>,
    pub(super) secrets: Option<Arc<dyn SecretEntitiesPort>>,
    pub(super) lock: tokio::sync::Mutex<()>,
    pub(super) runtime: parking_lot::Mutex<Runtime>,
}

impl SyncEngine {
    pub fn new(deps: SyncEngineDeps, options: SyncEngineOptions) -> Self {
        let values = SyncStateValues::new(deps.state.clone());
        let keys = KeysGrantApplier::new(
            deps.crypto.clone(),
            deps.devices.clone(),
            values.clone(),
            deps.clock.clone(),
        );
        Self {
            vault: deps.vault,
            transport: deps.transport,
            crypto: deps.crypto,
            outbox: deps.outbox,
            state: deps.state,
            values,
            applier: deps.applier,
            snapshots: deps.snapshots,
            hlc: deps.hlc,
            holds: deps.holds,
            publisher: deps.publisher,
            devices: deps.devices,
            keys,
            clock: deps.clock,
            policy: options.policy,
            sleep: options.sleep,
            monotonic: options.monotonic,
            notifier: options.notifier,
            device_removal: options.device_removal,
            shared: options.shared,
            secrets: options.secrets,
            lock: tokio::sync::Mutex::new(()),
            runtime: parking_lot::Mutex::new(Runtime {
                held: BTreeMap::new(),
                scanned_through: 0,
                last_full_check: f64::NEG_INFINITY,
                last_post_at: f64::NEG_INFINITY,
                caught_up: false,
                passed_retry_at: [f64::NEG_INFINITY; Passed::ALL.len()],
            }),
        }
    }

    pub fn policy(&self) -> &SyncPolicy {
        &self.policy
    }

    pub(super) fn now_monotonic(&self) -> f64 {
        (self.monotonic)()
    }

    // Attach, initial publish, bootstrap

    /// Enable capture for this vault, run the initial publish once, and bootstrap a device without cursor.
    ///
    /// Every store of the engine belongs to one space (`context.space_id`). Only the personal space resets its state
    /// when the personal vault id changes (this device joined another vault); the reset never touches another
    /// space's outbox or state.
    pub async fn prepare(&self, context: VaultContext) -> Result<VaultContext, DomainError> {
        let _guard = self.lock.lock().await;
        self.shared_for(&context)?;
        let vault_id = context.layout.vault_id.clone();
        let device_id = context.device.device_id.clone();
        if context.space_id == PERSONAL_SPACE_ID {
            self.attach_personal(&vault_id, &device_id).await?;
        } else {
            // A shared space's attach marker lives in its own `space_sync_state` (change capture reads it).
            let marker = json!({"vault_id": vault_id, "device_id": device_id});
            if self.values.get_json(CAPTURE).await?.as_ref() != Some(&marker) {
                self.values.set_json(CAPTURE, &marker).await?;
            }
        }
        if self.state.get_value(INITIAL_PUBLISH).await?.as_deref() != Some(vault_id.as_str()) {
            let count = self.publisher.publish_full_state().await?;
            self.state.set_value(INITIAL_PUBLISH, &vault_id).await?;
            if count != 0 {
                tracing::info!("Initial publish queued {} ops", count);
            }
        }
        if self.state.get_value(LAST_SNAPSHOT_AT).await?.is_none() {
            self.values.set_datetime(LAST_SNAPSHOT_AT, self.clock.now()).await?;
        }
        if self.state.get_value(CURSOR).await?.is_none() && !self.stopped(&context).await? {
            match self.shared_for(&context)? {
                Some(shared) => self.bootstrap_shared(shared, &context).await?,
                None => self.bootstrap(&context).await?,
            }
        }
        Ok(context)
    }

    /// `sync_state["capture"]` is the personal space's attach marker (device-wide, read by change capture).
    async fn attach_personal(&self, vault_id: &str, device_id: &str) -> Result<(), DomainError> {
        let capture = self.values.get_json(CAPTURE).await?;
        if let Some(Value::Object(capture)) = &capture {
            let same_vault = capture.get("vault_id").and_then(Value::as_str) == Some(vault_id);
            if same_vault && capture.get("device_id").and_then(Value::as_str) == Some(device_id) {
                return Ok(());
            }
            if !same_vault {
                self.reset_vault_state().await?;
            }
        }
        // Capture first: changes committed from now on are captured, earlier ones are in the full state.
        self.values
            .set_json(CAPTURE, &json!({"vault_id": vault_id, "device_id": device_id}))
            .await
    }

    /// This device learned from an authenticated keys message that it was removed; sync stays paused.
    pub async fn device_removed(&self) -> Result<bool, DomainError> {
        Ok(self.state.get_value(DEVICE_REMOVED).await?.is_some())
    }

    /// Sync of this space is paused: this device was removed, or (shared) this person was removed from the space.
    pub(super) async fn stopped(&self, context: &VaultContext) -> Result<bool, DomainError> {
        if self.device_removed().await? {
            return Ok(true);
        }
        Ok(context.kind == SpaceKind::Shared && self.space_removed().await?)
    }

    /// Forget this space's sync progress and pending ops (the stores are scoped to the engine's space).
    async fn reset_vault_state(&self) -> Result<(), DomainError> {
        for key in VAULT_SCOPED_KEYS.iter() {
            self.values.delete(key).await?;
        }
        self.values.delete(SPACE_ENTITIES_READ).await?;
        self.values.delete(LATER_FIELDS_READ).await?;
        self.outbox.clear().await?;
        let mut runtime = self.runtime.lock();
        runtime.rescan();
        runtime.caught_up = false;
        Ok(())
    }

    async fn bootstrap(&self, context: &VaultContext) -> Result<(), DomainError> {
        self.values.set_json(BOOTSTRAP, &json!({"done": 0, "total": 0})).await?;
        // `read_header` only returns a header MACed with this device's current epoch.
        let header = self.vault.read_header().await?;
        let mut covers = 0;
        let mut whole = true;
        if let Some(pointer) = header.and_then(|header| header.snapshot) {
            match self.apply_snapshot_message(context, &pointer).await {
                Err(error) if is_unusable(&error) => {
                    // A replay from the start of the Sync channel reaches the same state; never retry a bad snapshot.
                    let why = reason(&error);
                    tracing::warn!(
                        "Integrity: skipped the vault snapshot ({}); replaying the Sync channel",
                        why
                    );
                    self.count_skip(pointer.message_id, SyncMessageKind::Snapshot, &why)
                        .await?;
                }
                Err(error) => return Err(error),
                Ok((covered, snapshot_epoch, knows_later_fields)) => {
                    covers = covered;
                    whole = knows_later_fields;
                    self.values.set_datetime(LAST_SNAPSHOT_AT, pointer.created_at).await?;
                    // Its creator held `snapshot_epoch` when it had processed everything through `covers`, so
                    // anything sealed below that epoch and posted later is not genuine (architecture § Snapshots).
                    let floor = self.floor().await?;
                    self.raise_floor(floor, snapshot_epoch, covers).await?;
                }
            }
        }
        self.values.set_int(OPS_SINCE_SNAPSHOT, 0).await?;
        // The snapshot brought them too; without one the pull reads everything.
        self.note_read(context, Passed::Entities, covers, self.floor().await?)
            .await?;
        // Unless an older release made it: the fields that one drops are read from the channel.
        if whole {
            self.note_read(context, Passed::Fields, covers, self.floor().await?)
                .await?;
        }
        // The bootstrap marker stays until the following pull reaches the tip.
        self.values.set_int(CURSOR, covers).await
    }

    /// Apply the snapshot the header points to; returns `(covers_through_message_id, sealed epoch, whether its creator
    /// knew `LATER_INDEX_FIELDS`)`.
    async fn apply_snapshot_message(
        &self,
        context: &VaultContext,
        pointer: &SnapshotPointer,
    ) -> Result<(i64, i64, bool), DomainError> {
        let Some(expected) = &pointer.sha256 else {
            // Written before pointers carried a digest: nothing binds the document to the MAC-covered header.
            return Err(DomainError::integrity("snapshot_sha256_missing"));
        };
        let envelope = self
            .transport
            .download_sync_document(
                &context.layout,
                pointer.message_id,
                Some(self.policy.max_snapshot_document_bytes),
            )
            .await?;
        // Checked before decrypting: an edited or swapped document never gets to cost a decryption.
        if !constant_time_eq(digest(&envelope).as_bytes(), expected.as_bytes()) {
            return Err(DomainError::integrity("snapshot_sha256"));
        }
        let epoch = envelope_epoch(&envelope);
        let payload = self
            .crypto
            .open_json(&context.keyring, SealPurpose::Snapshot, &envelope, aad(context), None)?;
        let knows_later_fields = knows_later_fields(&payload);
        let snapshot = parse_snapshot(&payload)?;
        let Some(epoch) = epoch.filter(|_| snapshot.vault_id == context.layout.vault_id) else {
            return Err(DomainError::integrity("snapshot"));
        };
        let (states, purged) = self
            .trusted_snapshot(
                // Snapshots of earlier builds could carry the entities with secrets inside `states`.
                snapshot.states.into_iter().chain(snapshot.secret_states).collect(),
                snapshot.purged,
                pointer.created_at,
            )
            .await?;
        let (secret_states, states): (Vec<EntityState>, Vec<EntityState>) = match &self.secrets {
            Some(_) => states.into_iter().partition(|state| is_secret_entity(state.entity)),
            None => (Vec::new(), states),
        };
        self.apply_snapshot_states(states, &purged, snapshot.device_id.as_deref())
            .await?;
        if let Some(secrets) = self.secrets.as_ref().filter(|_| !secret_states.is_empty()) {
            secrets.apply_states(&secret_states).await?;
        }
        Ok((
            pointer
                .covers_through_message_id
                .min(snapshot.covers_through_message_id),
            epoch,
            knows_later_fields,
        ))
    }

    /// Snapshot contents without the clocks that run ahead of the snapshot date (counted in `SKIPPED_OPS`).
    pub(super) async fn trusted_snapshot(
        &self,
        states: Vec<EntityState>,
        purged: Vec<PurgedEntry>,
        created_at: DateTime<Utc>,
    ) -> Result<(Vec<EntityState>, Vec<PurgedEntry>), DomainError> {
        let limit = hlc_limit_ms(datetime_ms(&self.clock.now()), &[Some(datetime_ms(&created_at))]);
        let (states, purged, dropped) = trusted_states(states, purged, limit);
        if dropped != 0 {
            tracing::warn!(
                "Integrity: dropped {} snapshot clocks that run ahead of the snapshot date",
                dropped
            );
            self.add_skipped_ops(dropped).await?;
        }
        Ok((states, purged))
    }

    /// Hand snapshot states to the applier, reporting bootstrap progress.
    pub(super) async fn apply_snapshot_states(
        &self,
        states: Vec<EntityState>,
        purged: &[PurgedEntry],
        source: Option<&str>,
    ) -> Result<(), DomainError> {
        let total = states.len() as i64;
        self.values
            .set_json(BOOTSTRAP, &json!({"done": 0, "total": total}))
            .await?;
        self.applier
            .apply_snapshot(self.with_progress(states, total), purged, source)
            .await?;
        self.values
            .set_json(BOOTSTRAP, &json!({"done": total, "total": total}))
            .await
    }

    pub(super) async fn add_skipped_ops(&self, count: i64) -> Result<(), DomainError> {
        let skipped = self.values.get_int(SKIPPED_OPS, 0).await?;
        self.values.set_int(SKIPPED_OPS, skipped + count).await
    }

    fn with_progress(&self, states: Vec<EntityState>, total: i64) -> EntityStateStream<'static> {
        let every = self.policy.bootstrap_progress_every.max(1);
        let values = self.values.clone();
        stream::iter(states.into_iter().enumerate())
            .then(move |(index, entity_state)| {
                let values = values.clone();
                async move {
                    let index = index as i64;
                    if index != 0 && index % every == 0 {
                        values
                            .set_json(BOOTSTRAP, &json!({"done": index, "total": total}))
                            .await?;
                    }
                    Ok::<_, DomainError>(entity_state)
                }
            })
            .boxed()
    }

    // Flush

    pub async fn flush_due(&self) -> Result<bool, DomainError> {
        let scanned_through = self.runtime.lock().scanned_through;
        let backlog = self.outbox.backlog(scanned_through).await?;
        if backlog.count != 0 {
            return Ok(backlog.count >= self.policy.max_batch_ops
                || backlog.total_bytes >= self.policy.max_batch_bytes
                || backlog.oldest_age_ms >= self.policy.flush_min_age_ms);
        }
        let runtime = self.runtime.lock();
        Ok(!runtime.held.is_empty()
            && self.now_monotonic() - runtime.last_full_check >= self.policy.held_recheck_seconds)
    }

    /// Publish due outbox ops in sealed batches; returns the number of ops published.
    ///
    /// With `budget_seconds`, stop after the round that crosses it even if ops remain (they stay due): a device that
    /// keeps producing ops (a photo backup) must not hold off pulling other devices' changes indefinitely.
    pub async fn flush(
        &self,
        context: &VaultContext,
        force: bool,
        budget_seconds: Option<f64>,
    ) -> Result<i64, DomainError> {
        let _guard = self.lock.lock().await;
        self.shared_for(context)?;
        if self.stopped(context).await? {
            return Ok(0);
        }
        let due = force || self.flush_due().await?;
        let social = context.kind == SpaceKind::Shared;
        if !due && !social {
            return Ok(0);
        }
        if self.awaiting_admission(context).await? {
            return Ok(0);
        }
        // Everyone else is at a later epoch: what this device posts now would fall below their floor.
        if context.kind == SpaceKind::Shared && epoch_gap(self.state.as_ref()).await? {
            return Ok(0);
        }
        // Likes and comments go out at once: there are few of them and somebody is waiting for the answer.
        let mut published = self.post_social(context).await?;
        if !due {
            return Ok(published);
        }
        let deadline = budget_seconds.map(|budget| self.now_monotonic() + budget);
        let mut rescan = RescanGuard {
            runtime: &self.runtime,
            armed: true,
        };
        loop {
            let (count, more) = self.flush_round(context, deadline).await?;
            published += count;
            if !more || deadline.is_some_and(|deadline| self.now_monotonic() >= deadline) {
                rescan.armed = false;
                return Ok(published);
            }
        }
    }

    async fn flush_round(&self, context: &VaultContext, deadline: Option<f64>) -> Result<(i64, bool), DomainError> {
        let scanned_through = self.runtime.lock().scanned_through;
        let fresh = self.outbox.page(scanned_through, self.policy.outbox_page_size).await?;
        let shared = context.kind == SpaceKind::Shared;
        let (held_assets, full_check) = {
            let runtime = self.runtime.lock();
            let held: HashSet<String> = runtime.held.values().cloned().collect();
            (
                held,
                self.now_monotonic() - runtime.last_full_check >= self.policy.held_recheck_seconds,
            )
        };
        let releases: HashSet<String> = fresh
            .iter()
            .filter_map(|entry| released_asset_id(&entry.operation))
            .collect();
        let mut check = assets_to_check(fresh.iter(), shared);
        if full_check {
            check.extend(held_assets.iter().cloned());
        } else {
            check.extend(releases.intersection(&held_assets).cloned());
        }
        let states: HashMap<String, AssetHoldState> = if check.is_empty() {
            HashMap::new()
        } else {
            self.holds.asset_states(&check).await?
        };
        if full_check {
            self.runtime.lock().last_full_check = self.now_monotonic();
        }

        let revisit_seqs: Vec<i64> = self
            .runtime
            .lock()
            .held
            .iter()
            .filter(|(_, asset_id)| {
                states.get(*asset_id).copied().unwrap_or(AssetHoldState::Local) != AssetHoldState::Local
            })
            .map(|(seq, _)| *seq)
            .collect();
        let revisit = self.outbox_entries(&revisit_seqs).await?;
        {
            let known: HashSet<i64> = revisit.iter().map(|entry| entry.seq).collect();
            let mut runtime = self.runtime.lock();
            for seq in &revisit_seqs {
                if !known.contains(seq) {
                    runtime.held.remove(seq);
                }
            }
        }
        let mut entries: Vec<OutboxEntry> = revisit.into_iter().chain(fresh.iter().cloned()).collect();
        entries.sort_by_key(|entry| entry.seq);
        let plan = plan_flush(
            &entries,
            &states,
            PlanFlushOptions {
                max_ops: self.policy.max_batch_ops,
                max_bytes: self.policy.max_batch_bytes,
                shared,
                ..PlanFlushOptions::default()
            },
        );
        if !plan.dropped.is_empty() {
            self.outbox.remove(&plan.dropped).await?;
        }
        {
            let by_seq: HashMap<i64, &OutboxEntry> = entries.iter().map(|entry| (entry.seq, entry)).collect();
            let mut runtime = self.runtime.lock();
            for seq in &plan.dropped {
                runtime.held.remove(seq);
            }
            for seq in &plan.held {
                if let Some(asset_id) = by_seq
                    .get(seq)
                    .and_then(|entry| held_asset_id(&entry.operation, shared))
                {
                    runtime.held.insert(*seq, asset_id);
                }
            }
            if let Some(last) = fresh.last() {
                runtime.scanned_through = runtime.scanned_through.max(last.seq);
            }
        }

        // Personal entities with secrets travel in batches of their own: a release that does not know them skips the
        // whole batch, and must not lose the ordinary ops of the same flush with it.
        let batches: Vec<Vec<OutboxEntry>> = plan
            .batches
            .iter()
            .flat_map(|batch| {
                let (secret, plain): (Vec<OutboxEntry>, Vec<OutboxEntry>) = batch
                    .iter()
                    .cloned()
                    .partition(|entry| is_secret_entity(entry.operation.entity));
                [plain, secret].into_iter().filter(|part| !part.is_empty())
            })
            .collect();
        let mut published = 0;
        for (index, batch) in batches.iter().enumerate() {
            if index != 0 && deadline.is_some_and(|deadline| self.now_monotonic() >= deadline) {
                // Out of time with batches left: rescan from the start next time (like after a failure).
                self.runtime.lock().rescan();
                return Ok((published, true));
            }
            published += self.post_batch(context, batch).await?;
            let mut runtime = self.runtime.lock();
            for entry in batch {
                runtime.held.remove(&entry.seq);
            }
        }
        Ok((published, fresh.len() as i64 >= self.policy.outbox_page_size))
    }

    async fn outbox_entries(&self, seqs: &[i64]) -> Result<Vec<OutboxEntry>, DomainError> {
        let (Some(first), Some(last)) = (seqs.iter().min(), seqs.iter().max()) else {
            return Ok(Vec::new());
        };
        let wanted: HashSet<i64> = seqs.iter().copied().collect();
        let mut found = Vec::new();
        let mut after = first - 1;
        while after < *last {
            let page = self.outbox.page(after, self.policy.outbox_page_size).await?;
            let Some(tail) = page.last() else {
                break;
            };
            after = tail.seq;
            found.extend(page.into_iter().filter(|entry| wanted.contains(&entry.seq)));
        }
        Ok(found)
    }

    /// Post `entries` as one batch, or split, so that receivers accept it; returns the ops published.
    fn post_batch<'a>(
        &'a self,
        context: &'a VaultContext,
        entries: &'a [OutboxEntry],
    ) -> BoxFuture<'a, Result<i64, DomainError>> {
        Box::pin(async move {
            let shared = self.shared_for(context)?;
            let context = match shared {
                Some(shared) => self.latest_shared_context(shared, context).await?,
                None => self.latest_keyring(context).await?,
            };
            let ops = self.outgoing_ops(&context, entries).await?;
            if ops.is_empty() {
                // Every op referred to a secret that is gone; a later op or the tombstone supersedes them.
                let seqs: Vec<i64> = entries.iter().map(|entry| entry.seq).collect();
                self.outbox.remove(&seqs).await?;
                return Ok(0);
            }
            let batch = SyncBatch {
                batch_id: uuid::Uuid::new_v4().to_string(),
                device_id: context.device.device_id.clone(),
                ops,
            };
            let payload = Value::Object(batch.to_dict());
            let mut envelope = None;
            if canonical_json(&payload).len() as i64 <= self.policy.max_batch_json_bytes {
                envelope = Some(match shared {
                    Some(shared) => self.seal_signed(shared, &context, SealPurpose::Sync, &payload)?,
                    None => self
                        .crypto
                        .seal_json(&context.keyring, SealPurpose::Sync, &payload, aad(&context))?,
                });
            }
            let envelope = match envelope {
                Some(envelope) if envelope.len() as i64 <= self.policy.max_batch_document_bytes => envelope,
                _ => {
                    // Planning keeps batches far below both limits; this only guards against a misconfigured policy.
                    if entries.len() > 1 {
                        let half = entries.len() / 2;
                        let first = self.post_batch(&context, &entries[..half]).await?;
                        let second = self.post_batch(&context, &entries[half..]).await?;
                        return Ok(first + second);
                    }
                    tracing::warn!(
                        "Dropped a {} op that no receiver would accept",
                        entries[0].operation.entity.as_str()
                    );
                    self.outbox.remove(&[entries[0].seq]).await?;
                    return Ok(0);
                }
            };
            self.pace().await;
            let sent_at = self.clock.now();
            let message = self
                .transport
                .post_sync_document(&context.layout, SyncMessageKind::Batch, &envelope)
                .await?;
            {
                let mut runtime = self.runtime.lock();
                runtime.last_post_at = self.now_monotonic();
                runtime.caught_up = false;
            }
            // Remembered before the outbox rows go: if this batch lands below a key epoch floor, it is re-published.
            let posted = shared.map(|_| digest(&envelope));
            self.remember_own_batch(message.message_id, posted).await?;
            // Only after Telegram confirmed the message; a crash before this re-sends ops that peers ignore by HLC.
            let seqs: Vec<i64> = entries.iter().map(|entry| entry.seq).collect();
            self.outbox.remove(&seqs).await?;
            self.values.set_datetime(LAST_PUSH_AT, self.clock.now()).await?;
            let ops = self.values.get_int(OPS_SINCE_SNAPSHOT, 0).await?;
            self.values
                .set_int(OPS_SINCE_SNAPSHOT, ops + entries.len() as i64)
                .await?;
            self.measure_clock(sent_at, &message).await?;
            Ok(entries.len() as i64)
        })
    }

    /// The ops of `entries` as they leave the device: personal-space secret fields resolved from the key store
    /// (an op whose secret is gone is dropped).
    async fn outgoing_ops(
        &self,
        context: &VaultContext,
        entries: &[OutboxEntry],
    ) -> Result<Vec<SyncOperation>, DomainError> {
        let secrets = self.secrets.as_ref().filter(|_| context.kind == SpaceKind::Personal);
        let mut ops = Vec::with_capacity(entries.len());
        for entry in entries {
            match secrets {
                Some(secrets) if is_secret_entity(entry.operation.entity) => {
                    if let Some(resolved) = secrets.resolve(&entry.operation).await? {
                        ops.push(resolved);
                    }
                }
                _ => ops.push(entry.operation.clone()),
            }
        }
        Ok(ops)
    }

    /// A rotation by another part of the engine (device removal in the API) must not be sealed over with the old
    /// epoch.
    async fn latest_keyring(&self, context: &VaultContext) -> Result<VaultContext, DomainError> {
        if let Some(current) = self.vault.current().await? {
            if current.keyring.current_epoch > context.keyring.current_epoch {
                return Ok(VaultContext {
                    keyring: current.keyring,
                    ..context.clone()
                });
            }
        }
        Ok(context.clone())
    }

    pub(super) async fn pace(&self) {
        let last_post_at = self.runtime.lock().last_post_at;
        let wait = self.policy.post_interval_seconds - (self.now_monotonic() - last_post_at);
        if wait > 0.0 {
            (self.sleep)(wait).await;
        }
    }

    // Pull

    /// Process Sync messages after the cursor; returns the (possibly re-keyed) context.
    ///
    /// With a notifier, each device this pull introduced (Activity `new_device`) is announced (`new_device`).
    pub async fn pull(&self, context: VaultContext) -> Result<(VaultContext, PullResult), DomainError> {
        let Some(notifier) = &self.notifier else {
            return self.pull_inner(context).await;
        };
        let before = self.devices_to_review().await;
        let (context, result) = self.pull_inner(context).await?;
        for device in self.devices_to_review().await.values() {
            if !before.contains_key(&device.id) {
                notifier.emit(new_device(&device.id, &device.name));
            }
        }
        Ok((context, result))
    }

    async fn devices_to_review(&self) -> BTreeMap<String, Device> {
        match self.devices.list(false).await {
            Ok(devices) => devices
                .into_iter()
                .filter(Device::needs_review)
                .map(|device| (device.id.clone(), device))
                .collect(),
            Err(_) => BTreeMap::new(),
        }
    }

    async fn pull_inner(&self, mut context: VaultContext) -> Result<(VaultContext, PullResult), DomainError> {
        let _guard = self.lock.lock().await;
        self.shared_for(&context)?;
        if self.device_removed().await? {
            return Ok((
                context,
                PullResult {
                    device_removed: true,
                    ..PullResult::default()
                },
            ));
        }
        if context.kind == SpaceKind::Shared && self.space_removed().await? {
            self.finish_space_removal(&context).await?;
            return Ok((
                context,
                PullResult {
                    space_removed: true,
                    ..PullResult::default()
                },
            ));
        }
        let mut cursor = self.values.get_int(CURSOR, 0).await?;
        let mut floor = self.floor().await?;
        // Before listing: the keys message the pull stopped at may be gone from the channel by now.
        if let Some(message_id) = self.settle_missing_key(&mut context).await?.filter(|id| *id > cursor) {
            cursor = message_id;
            self.values.set_int(CURSOR, cursor).await?;
        }
        // A key that somebody shared after this device moved past its epoch: back to where it was lost.
        if let Some(message_id) = self.take_shared_keys(&mut context).await? {
            cursor = cursor.min(message_id);
        }
        // Likes and comments posted before this device read them (an update, a new device) come first.
        self.catch_up_social(&context, cursor).await?;
        let mut up_to_date = Vec::new();
        for passed in Passed::ALL {
            if self.read_passed(&context, passed, cursor).await? {
                up_to_date.push(passed);
            }
        }
        let mut own = self.own_batches().await?;
        let mut rebuilt = false;
        let (mut messages, mut batches, mut fields) = (0_i64, 0_i64, 0_i64);
        let mut removed = false;
        let mut latest: Option<DateTime<Utc>> = None;
        while !removed {
            let refs = self
                .transport
                .list_sync_messages(&context.layout, cursor, self.policy.list_page_size)
                .await?;
            let page_len = refs.len() as i64;
            for message in refs {
                if message.message_id <= cursor {
                    continue;
                }
                if latest.is_none_or(|latest| message.created_at > latest) {
                    latest = Some(message.created_at);
                }
                let is_own = own.contains(&message.message_id);
                let processed = match self.process(&context, &message, floor, is_own).await {
                    Ok(processed) => processed,
                    Err(ProcessError::Skip(why)) => {
                        tracing::warn!(
                            "Integrity: skipped Sync {} {} ({})",
                            message.kind.as_str(),
                            message.message_id,
                            why
                        );
                        self.count_skip(message.message_id, message.kind, &why).await?;
                        Processed::new(context.clone(), floor)
                    }
                    Err(ProcessError::Fail(error)) => return Err(error),
                };
                if processed.removed {
                    removed = true;
                    break;
                }
                context = processed.context;
                floor = processed.floor;
                if let Some(applied) = processed.applied {
                    batches += 1;
                    fields += applied;
                }
                messages += 1;
                cursor = message.message_id;
                self.values.set_int(CURSOR, cursor).await?;
                // Kept while an epoch is missing: the bootstrap that follows tells which of them to send again.
                if is_own && !self.has_epoch_gaps(&context).await? {
                    own.remove(&message.message_id);
                    let mut sorted: Vec<i64> = own.iter().copied().collect();
                    sorted.sort_unstable();
                    self.values.set_json(OWN_BATCHES, &json!(sorted)).await?;
                }
            }
            for passed in &up_to_date {
                self.note_read(&context, *passed, cursor, floor).await?;
            }
            if page_len < self.policy.list_page_size {
                if removed || !self.settle_epoch_gaps(&mut context, !rebuilt).await? {
                    break;
                }
                rebuilt = true;
                cursor = self.values.get_int(CURSOR, 0).await?;
                floor = self.floor().await?;
                own = self.own_batches().await?;
            }
        }
        if let Some(latest) = latest {
            self.observe_clock(latest).await?;
        }
        if removed {
            let shared = context.kind == SpaceKind::Shared;
            let result = PullResult {
                messages,
                applied_batches: batches,
                applied_fields: fields,
                device_removed: !shared,
                space_removed: shared,
            };
            return Ok((context, result));
        }
        if context.kind == SpaceKind::Shared {
            self.mark_social_read(self.values.get_int(CURSOR, 0).await?).await?;
        }
        self.values.set_datetime(LAST_PULL_AT, self.clock.now()).await?;
        if self.state.get_value(BOOTSTRAP).await?.is_some() {
            self.values.delete(BOOTSTRAP).await?;
        }
        self.runtime.lock().caught_up = true;
        self.post_key_shares(&context).await?;
        let result = PullResult {
            messages,
            applied_batches: batches,
            applied_fields: fields,
            device_removed: false,
            space_removed: false,
        };
        Ok((context, result))
    }

    async fn process(
        &self,
        context: &VaultContext,
        message: &SyncMessageRef,
        floor: Option<EpochFloor>,
        own: bool,
    ) -> Result<Processed, ProcessError> {
        let shared = self.shared_for(context)?;
        if let (Some(shared), SyncMessageKind::Keys) = (shared, message.kind) {
            // Met again after a crash before the cursor moved: it is applied, and an edit since must not skip it.
            if let Some(floor) = floor.filter(|floor| floor.message_id == message.message_id) {
                self.finish_shared_keys(shared, context, floor.epoch, true).await?;
                return Ok(Processed::new(context.clone(), Some(floor)));
            }
            // Met again after going back for a shared key: every keys message up to the floor was judged already.
            if floor.is_some_and(|floor| message.message_id < floor.message_id) {
                return Ok(Processed::new(context.clone(), floor));
            }
        }
        if message.edited && is_pulled_kind(message.kind) {
            // Bento never edits Sync messages: the content is not what its author posted.
            return Err(ProcessError::Skip(EDITED.to_string()));
        }
        match message.kind {
            SyncMessageKind::Batch => {
                let applied = match shared {
                    Some(shared) => self.apply_shared_batch(shared, context, message, floor, own).await?,
                    None => self.apply_batch_message(context, message, floor, own).await?,
                };
                Ok(Processed {
                    applied,
                    ..Processed::new(context.clone(), floor)
                })
            }
            SyncMessageKind::Keys => match shared {
                Some(shared) => self.apply_shared_keys(shared, context, message, floor).await,
                None => self.apply_keys_message(context, message, floor).await,
            },
            SyncMessageKind::Header => {
                let floor = match shared {
                    Some(shared) => {
                        // Epochs come from keys messages only: a space header never raises the floor.
                        self.observe_space_header(shared, context, message, floor).await?;
                        floor
                    }
                    None => self.observe_header(context, message, floor).await?,
                };
                Ok(Processed::new(context.clone(), floor))
            }
            SyncMessageKind::Social => {
                if let Some(shared) = shared {
                    if message.edited {
                        return Err(ProcessError::Skip(EDITED.to_string()));
                    }
                    self.apply_social_message(shared, context, message, floor).await?;
                }
                Ok(Processed::new(context.clone(), floor))
            }
            // Snapshots matter only while bootstrapping (through the header); pairing has its own cursor.
            _ => Ok(Processed::new(context.clone(), floor)),
        }
    }

    pub(super) async fn download(
        &self,
        context: &VaultContext,
        message: &SyncMessageRef,
        max_bytes: i64,
    ) -> Result<Vec<u8>, ProcessError> {
        if message.size_bytes > max_bytes {
            return Err(ProcessError::Skip("too_large".to_string()));
        }
        match self
            .transport
            .download_sync_document(&context.layout, message.message_id, Some(max_bytes))
            .await
        {
            Ok(document) => Ok(document),
            Err(error) if error.code == VALIDATION_FAILED => Err(ProcessError::Skip("too_large".to_string())),
            // Edited after it was listed: the transport reads the message again before downloading.
            Err(error) if error.code == INTEGRITY_FAILED || error.code == SYNC_MESSAGE_MISSING => {
                Err(ProcessError::Skip(reason(&error)))
            }
            Err(error) => Err(ProcessError::Fail(error)),
        }
    }

    async fn apply_batch_message(
        &self,
        context: &VaultContext,
        message: &SyncMessageRef,
        floor: Option<EpochFloor>,
        own: bool,
    ) -> Result<Option<i64>, ProcessError> {
        let envelope = self
            .download(context, message, self.policy.max_batch_document_bytes)
            .await?;
        let below_floor = is_below_floor(&envelope, message.message_id, floor);
        if below_floor && !own {
            // Decided from the public prefix: a removed device's old keys never get to cost a decryption.
            return Err(ProcessError::Skip("below_epoch_floor".to_string()));
        }
        if own && !below_floor {
            return Ok(None);
        }
        let batch = self
            .crypto
            .open_json(
                &context.keyring,
                SealPurpose::Sync,
                &envelope,
                aad(context),
                Some(self.policy.max_batch_json_bytes),
            )
            .and_then(|payload| SyncBatch::from_dict(&payload))
            .map_err(|error| {
                if error.code == INTEGRITY_FAILED || error.code == VALIDATION_FAILED {
                    ProcessError::Skip(reason(&error))
                } else {
                    ProcessError::Fail(error)
                }
            })?;
        let is_own = batch.device_id == context.device.device_id;
        if below_floor {
            if !is_own {
                return Err(ProcessError::Skip("below_epoch_floor".to_string()));
            }
            // Peers reject it too: publish the same ops again under the current epoch.
            tracing::warn!(
                "Sync batch {} of this device landed below the key epoch floor; publishing it again",
                message.message_id
            );
            for operation in &batch.ops {
                // The opened batch carries resolved secrets: the outbox gets the `$secret` placeholders back.
                self.outbox.record(&without_secrets(operation)).await?;
            }
            return Ok(None);
        }
        if is_own || self.state.is_batch_applied(&batch.batch_id).await? {
            return Ok(None);
        }
        let operations = self.trusted_batch_ops(batch.ops, message).await?;
        let total = operations.len() as i64;
        let (secret_ops, operations): (Vec<SyncOperation>, Vec<SyncOperation>) = match &self.secrets {
            Some(_) => operations
                .into_iter()
                .partition(|operation| is_secret_entity(operation.entity)),
            None => (Vec::new(), operations),
        };
        let mut applied = 0;
        // Secrets first: the applier marks the batch applied, so a failure here must leave it to be pulled again.
        if let Some(secrets) = self.secrets.as_ref().filter(|_| !secret_ops.is_empty()) {
            applied += secrets.apply(&secret_ops).await?;
        }
        if !operations.is_empty() || secret_ops.is_empty() {
            applied += self
                .applier
                .apply_batch_from(
                    &batch.batch_id,
                    message.message_id,
                    &operations,
                    Some(&batch.device_id),
                    Some(message.created_at),
                )
                .await?;
        }
        self.count_ops_since_snapshot(total).await?;
        Ok(Some(applied))
    }

    /// [`Self::trusted_ops`], counting the dropped ones in `SKIPPED_OPS`.
    pub(super) async fn trusted_batch_ops(
        &self,
        operations: Vec<SyncOperation>,
        message: &SyncMessageRef,
    ) -> Result<Vec<SyncOperation>, DomainError> {
        let (operations, dropped) = self.trusted_ops(operations, message.created_at);
        if dropped != 0 {
            tracing::warn!(
                "Integrity: dropped {} ops of Sync batch {} whose clocks run ahead",
                dropped,
                message.message_id
            );
            self.add_skipped_ops(dropped).await?;
        }
        Ok(operations)
    }

    pub(super) async fn count_ops_since_snapshot(&self, count: i64) -> Result<(), DomainError> {
        let ops = self.values.get_int(OPS_SINCE_SNAPSHOT, 0).await?;
        self.values.set_int(OPS_SINCE_SNAPSHOT, ops + count).await
    }

    /// Ops whose clock is at most the allowed skew ahead of both the message date and this device's clock.
    pub(super) fn trusted_ops(
        &self,
        operations: Vec<SyncOperation>,
        sent_at: DateTime<Utc>,
    ) -> (Vec<SyncOperation>, i64) {
        let limit = hlc_limit_ms(datetime_ms(&self.clock.now()), &[Some(datetime_ms(&sent_at))]);
        let total = operations.len() as i64;
        let mut kept: Vec<SyncOperation> = operations
            .into_iter()
            .filter(|operation| hlc_within(&operation.hlc, limit))
            .collect();
        kept.sort_by(|left, right| left.hlc.cmp(&right.hlc));
        let dropped = total - kept.len() as i64;
        (kept, dropped)
    }

    async fn apply_keys_message(
        &self,
        context: &VaultContext,
        message: &SyncMessageRef,
        floor: Option<EpochFloor>,
    ) -> Result<Processed, ProcessError> {
        let document = self
            .download(context, message, self.policy.max_keys_document_bytes)
            .await?;
        let keys = parse_keys_message(&document).map_err(|error| {
            if error.code == VALIDATION_FAILED {
                ProcessError::Skip("invalid_keys".to_string())
            } else {
                ProcessError::Fail(error)
            }
        })?;
        if keys.vault_id != context.layout.vault_id {
            return Ok(Processed::new(context.clone(), floor));
        }
        if self.keys.removes_this_device(&keys, context).await? {
            self.mark_removed(context, &keys, message).await?;
            return Ok(Processed {
                removed: true,
                ..Processed::new(context.clone(), floor)
            });
        }
        let merged = match self.keys.apply(&keys, context).await {
            Ok(merged) => merged,
            Err(error) if error.code == INTEGRITY_FAILED => {
                let what = error.details.get("what").and_then(Value::as_str).map(str::to_string);
                tracing::warn!(
                    "Integrity: rejected keys grant in message {} ({})",
                    message.message_id,
                    what.as_deref().unwrap_or("")
                );
                let why = what
                    .filter(|what| !what.is_empty())
                    .unwrap_or_else(|| error.code.clone());
                self.count_skip(message.message_id, message.kind, &why).await?;
                None
            }
            Err(error) => return Err(ProcessError::Fail(error)),
        };
        let mut context = context.clone();
        if let Some(merged) = merged {
            self.vault.update_keyring(&merged).await?;
            tracing::info!("Applied vault key epoch {}", merged.current_epoch);
            context = VaultContext {
                keyring: merged,
                ..context
            };
        }
        let mut floor = floor;
        // Only an epoch this device already holds raises the floor, so even a rejected message cannot strand it.
        if context.keyring.keys.contains_key(&keys.epoch) {
            floor = self.raise_floor(floor, keys.epoch, message.message_id).await?;
        }
        Ok(Processed::new(context, floor))
    }

    /// Another device rotated the keys without this one: stop syncing and forget the vault keys.
    async fn mark_removed(
        &self,
        context: &VaultContext,
        keys: &KeysMessage,
        message: &SyncMessageRef,
    ) -> Result<(), DomainError> {
        tracing::warn!(
            "This device was removed from the vault (keys epoch {}); sync stops here",
            keys.epoch
        );
        self.values
            .set_json(
                DEVICE_REMOVED,
                &json!({
                    "device_id": context.device.device_id,
                    "epoch": keys.epoch,
                    "message_id": message.message_id,
                    "by": keys.sender_device_id,
                    "at": format_timestamp(self.clock.now()),
                }),
            )
            .await?;
        if let Some(removal) = &self.device_removal {
            removal.forget_keys_after_removal().await?;
        }
        Ok(())
    }

    async fn observe_header(
        &self,
        context: &VaultContext,
        message: &SyncMessageRef,
        floor: Option<EpochFloor>,
    ) -> Result<Option<EpochFloor>, DomainError> {
        let Some(text) = &message.text else {
            return Ok(floor);
        };
        let Ok(header) = VaultHeader::from_json(text) else {
            return Ok(floor);
        };
        if header.vault_id != context.layout.vault_id || !self.header_valid(&context.keyring, &header) {
            return Ok(floor);
        }
        let current = floor.is_none_or(|floor| header.current_epoch >= floor.epoch);
        if let Some(snapshot) = &header.snapshot {
            if current && self.not_in_future(&snapshot.created_at) {
                let last = self.values.get_datetime(LAST_SNAPSHOT_AT).await?;
                if last.is_none_or(|last| snapshot.created_at > last) {
                    self.values.set_datetime(LAST_SNAPSHOT_AT, snapshot.created_at).await?;
                    self.values.set_int(OPS_SINCE_SNAPSHOT, 0).await?;
                }
            }
        }
        self.raise_floor(floor, header.current_epoch, message.message_id).await
    }

    pub(super) fn not_in_future(&self, value: &DateTime<Utc>) -> bool {
        datetime_ms(value) <= datetime_ms(&self.clock.now()) + MAX_CLOCK_SKEW_MS
    }

    pub(super) fn header_valid(&self, keyring: &VaultKeyring, header: &VaultHeader) -> bool {
        if !keyring.keys.contains_key(&header.current_epoch) {
            return false;
        }
        let at_epoch = VaultKeyring {
            current_epoch: header.current_epoch,
            ..keyring.clone()
        };
        self.crypto
            .verify_header_mac(&at_epoch, &header.canonical_unsigned_bytes(), header.mac.as_deref())
    }

    pub(super) async fn floor(&self) -> Result<Option<EpochFloor>, DomainError> {
        let stored = self.values.get_json(EPOCH_FLOOR).await?;
        Ok(stored.as_ref().and_then(EpochFloor::from_json))
    }

    pub(super) async fn raise_floor(
        &self,
        floor: Option<EpochFloor>,
        epoch: i64,
        message_id: i64,
    ) -> Result<Option<EpochFloor>, DomainError> {
        if let Some(floor) = floor {
            if epoch <= floor.epoch {
                return Ok(Some(floor));
            }
        }
        let raised = EpochFloor { epoch, message_id };
        self.values.set_json(EPOCH_FLOOR, &raised.to_json()).await?;
        Ok(Some(raised))
    }

    // Skips and own batches

    pub(super) async fn count_skip(
        &self,
        message_id: i64,
        kind: SyncMessageKind,
        why: &str,
    ) -> Result<(), DomainError> {
        let skipped = self.values.get_int(SKIPPED_MESSAGES, 0).await?;
        self.values.set_int(SKIPPED_MESSAGES, skipped + 1).await?;
        self.values
            .set_json(
                LAST_SKIPPED,
                &json!({
                    "message_id": message_id,
                    "kind": kind.as_str(),
                    "reason": why,
                    "at": format_timestamp(self.clock.now()),
                }),
            )
            .await
    }

    pub(super) async fn own_digests(&self) -> Result<BTreeMap<i64, String>, DomainError> {
        let stored = self.values.get_json(SPACE_OWN_DIGESTS).await?;
        Ok(stored
            .and_then(|value| serde_json::from_value(value).ok())
            .unwrap_or_default())
    }

    pub(super) async fn own_batches(&self) -> Result<HashSet<i64>, DomainError> {
        Ok(match self.values.get_json(OWN_BATCHES).await? {
            // JSON integers only (booleans and floats are not ints).
            Some(Value::Array(items)) => items.iter().filter_map(Value::as_i64).collect(),
            _ => HashSet::new(),
        })
    }

    /// `posted`: the digest of the document, in a shared space (`SPACE_OWN_DIGESTS`).
    async fn remember_own_batch(&self, message_id: i64, posted: Option<String>) -> Result<(), DomainError> {
        let mut own = self.own_batches().await?;
        own.insert(message_id);
        if let Some(posted) = posted {
            let mut digests = self.own_digests().await?;
            digests.retain(|id, _| own.contains(id));
            digests.insert(message_id, posted);
            self.values.set_json(SPACE_OWN_DIGESTS, &json!(digests)).await?;
        }
        let mut sorted: Vec<i64> = own.into_iter().collect();
        sorted.sort_unstable();
        self.values.set_json(OWN_BATCHES, &json!(sorted)).await
    }

    // Clock skew

    /// Telegram dated the message this device just posted when it arrived, right after `sent_at`.
    pub(super) async fn measure_clock(
        &self,
        sent_at: DateTime<Utc>,
        message: &SyncMessageRef,
    ) -> Result<(), DomainError> {
        let skew = datetime_ms(&sent_at) - datetime_ms(&message.created_at);
        self.record_clock_skew(skew, Some(message.message_id), true).await
    }

    /// A listed message's date is at most Telegram's current time: one dated beyond this device's clock plus the
    /// allowed skew proves the clock is behind, and a recent one proves it is not ahead.
    async fn observe_clock(&self, latest: DateTime<Utc>) -> Result<(), DomainError> {
        let skew = datetime_ms(&self.clock.now()) - datetime_ms(&latest);
        if skew < -MAX_CLOCK_SKEW_MS {
            self.record_clock_skew(skew, None, false).await?;
        } else if skew <= MAX_CLOCK_SKEW_MS {
            let stored = self.values.get_json(CLOCK_SKEW).await?;
            let ahead = stored
                .as_ref()
                .and_then(|value| value.get("skew_ms"))
                .and_then(Value::as_i64)
                .is_some_and(|skew| skew > 0);
            if ahead {
                self.values.delete(CLOCK_SKEW).await?;
            }
        }
        Ok(())
    }

    async fn record_clock_skew(&self, skew_ms: i64, message_id: Option<i64>, fresh: bool) -> Result<(), DomainError> {
        let stored = self.values.get_json(CLOCK_SKEW).await?;
        if skew_ms.abs() <= MAX_CLOCK_SKEW_MS {
            if fresh && stored.is_some() {
                self.values.delete(CLOCK_SKEW).await?;
            }
            return Ok(());
        }
        let previous = stored
            .as_ref()
            .and_then(Value::as_object)
            .and_then(|map| map.get("skew_ms"))
            .and_then(Value::as_i64);
        if let Some(previous) = previous {
            if (previous > 0) == (skew_ms > 0) && (previous - skew_ms).abs() <= SKEW_UPDATE_MS {
                return Ok(()); // already reported; pulls observe it again every cycle
            }
        }
        tracing::warn!(
            "This device's clock runs {} s {} of Telegram's; fix it so peers and this device keep each other's changes",
            skew_ms.abs() / 1000,
            if skew_ms > 0 { "ahead" } else { "behind" }
        );
        self.values
            .set_json(
                CLOCK_SKEW,
                &json!({"skew_ms": skew_ms, "message_id": message_id, "at": format_timestamp(self.clock.now())}),
            )
            .await
    }

    // Snapshots

    pub async fn snapshot_due(&self) -> Result<bool, DomainError> {
        if self.state.get_value(SNAPSHOT_REQUESTED_AT).await?.is_some() {
            return Ok(true);
        }
        let ops = self.values.get_int(OPS_SINCE_SNAPSHOT, 0).await?;
        if ops >= self.policy.snapshot_after_ops {
            return Ok(true);
        }
        let last = self.values.get_datetime(LAST_SNAPSHOT_AT).await?;
        Ok(ops > 0 && last.is_some_and(|last| self.clock.now() - last >= self.policy.snapshot_interval))
    }

    /// Create a snapshot when due and this device has applied everything up to the tip.
    pub async fn maybe_snapshot(&self, context: &VaultContext, force: bool) -> Result<bool, DomainError> {
        let _guard = self.lock.lock().await;
        let (caught_up, scanned_through) = {
            let runtime = self.runtime.lock();
            (runtime.caught_up, runtime.scanned_through)
        };
        if !caught_up || self.outbox.backlog(scanned_through).await?.count != 0 {
            return Ok(false);
        }
        if self.stopped(context).await? {
            return Ok(false);
        }
        let shared = self.shared_for(context)?;
        if let Some(shared) = shared {
            // Only owner devices snapshot a shared space and publish its header.
            if !self.is_space_owner(shared, context).await? {
                return Ok(false);
            }
        }
        if !force && !self.snapshot_due().await? {
            return Ok(false);
        }
        match shared {
            Some(shared) => return self.create_shared_snapshot(shared, context).await,
            None => self.create_snapshot(context).await?,
        }
        Ok(true)
    }

    async fn create_snapshot(&self, context: &VaultContext) -> Result<(), DomainError> {
        let now = self.clock.now();
        let cursor = self.values.get_int(CURSOR, 0).await?;
        let states: Vec<EntityState> = self.snapshots.iter_states().try_collect().await?;
        let secret_states = match &self.secrets {
            Some(secrets) => secrets.states().await?,
            None => Vec::new(),
        };
        let purged = self.snapshots.purged().await?;
        let snapshot_id = uuid::Uuid::new_v4().to_string();
        let mut payload = snapshot_payload(&SnapshotPayloadInput {
            snapshot_id: &snapshot_id,
            device_id: &context.device.device_id,
            vault_id: &context.layout.vault_id,
            covers_through_message_id: cursor,
            created_at: now,
            states: &states,
            secret_states: &secret_states,
            purged: &purged,
            attribution: &[],
        });
        if self.has_read(context, Passed::Fields, cursor).await? {
            payload[INDEX_FIELDS] = json!(LATER_INDEX_FIELDS);
        }
        let envelope = self
            .crypto
            .seal_json(&context.keyring, SealPurpose::Snapshot, &payload, aad(context))?;
        self.pace().await;
        let sent_at = self.clock.now();
        let message = self
            .transport
            .post_sync_document(&context.layout, SyncMessageKind::Snapshot, &envelope)
            .await?;
        self.runtime.lock().last_post_at = self.now_monotonic();
        let pointer = SnapshotPointer {
            message_id: message.message_id,
            covers_through_message_id: cursor,
            created_at: now,
            sha256: Some(digest(&envelope)),
        };
        self.pace().await;
        let mutate = move |header: VaultHeader| VaultHeader {
            snapshot: Some(pointer.clone()),
            ..header
        };
        self.vault.update_header(&mutate).await?;
        {
            let mut runtime = self.runtime.lock();
            runtime.last_post_at = self.now_monotonic();
            runtime.caught_up = false;
        }
        self.values.set_datetime(LAST_SNAPSHOT_AT, now).await?;
        if !secret_states.is_empty() {
            self.values.set_datetime(SPACE_ENTITY_SNAPSHOT_AT, now).await?;
        }
        self.values.set_int(OPS_SINCE_SNAPSHOT, 0).await?;
        self.values.delete(SNAPSHOT_REQUESTED_AT).await?;
        self.measure_clock(sent_at, &message).await?;
        tracing::info!(
            "Published a sync snapshot with {} entities",
            states.len() + secret_states.len()
        );
        Ok(())
    }

    pub async fn request_snapshot(&self) -> Result<(), DomainError> {
        self.values.set_datetime(SNAPSHOT_REQUESTED_AT, self.clock.now()).await
    }

    // One full cycle

    pub async fn sync_once(&self, context: VaultContext, force_flush: bool) -> Result<VaultContext, DomainError> {
        let context = self.prepare(context).await?;
        self.flush(&context, force_flush, None).await?;
        let (context, _) = self.pull(context).await?;
        self.maybe_snapshot(&context, false).await?;
        Ok(context)
    }
}

/// A received `space_membership` / `space_invite` op with its secret field swapped back for the `$secret`
/// placeholder the outbox and snapshot source carry (secrets never reach SQLite). Other ops are returned as they are.
pub(super) fn without_secrets(operation: &SyncOperation) -> SyncOperation {
    let (field, store_name) = match operation.entity {
        bento_domain::sync::SyncEntity::SpaceMembership => {
            (MEMBERSHIP_KEYS_FIELD, member_store_name(&operation.entity_id))
        }
        bento_domain::sync::SyncEntity::SpaceInvite => (INVITE_SECRET_FIELD, invite_store_name(&operation.entity_id)),
        _ => return operation.clone(),
    };
    let mut out = operation.clone();
    if let Some(value) = out.fields.get_mut(field).filter(|value| !value.is_null()) {
        *value = secret_ref(&store_name);
    }
    out
}

pub(super) fn aad(context: &VaultContext) -> &[u8] {
    context.layout.vault_id.as_bytes()
}

/// Snapshot payload key: the `LATER_INDEX_FIELDS` its creator knew and had read in full.
const INDEX_FIELDS: &str = "index_fields";

fn knows_later_fields(payload: &Value) -> bool {
    let known = payload.get(INDEX_FIELDS).and_then(Value::as_array);
    LATER_INDEX_FIELDS
        .iter()
        .all(|field| known.is_some_and(|known| known.iter().any(|name| name.as_str() == Some(field))))
}

/// Unpadded base64url SHA-256 of a Sync document's bytes (the header's snapshot pointer carries it).
pub fn digest(document: &[u8]) -> String {
    let hash = Sha256::digest(document);
    b64url_encode(&hash[..])
}

/// Constant-time comparison.
pub(super) fn constant_time_eq(left: &[u8], right: &[u8]) -> bool {
    if left.len() != right.len() {
        return false;
    }
    left.iter().zip(right).fold(0u8, |acc, (a, b)| acc | (a ^ b)) == 0
}

pub(super) fn reason(error: &DomainError) -> String {
    let what = if error.code == INTEGRITY_FAILED {
        error
            .details
            .get("what")
            .and_then(Value::as_str)
            .filter(|what| !what.is_empty())
    } else {
        None
    };
    match what {
        Some(SYNC_MESSAGE_EDITED) => EDITED.to_string(),
        Some(what) => what.to_string(),
        None => error.code.clone(),
    }
}

/// Damaged, invalid or deleted: a snapshot like that is never tried again, a replay reaches the same state.
pub(super) fn is_unusable(error: &DomainError) -> bool {
    matches!(
        error.code.as_str(),
        INTEGRITY_FAILED | VALIDATION_FAILED | SYNC_MESSAGE_MISSING
    )
}

pub(super) fn is_below_floor(envelope: &[u8], message_id: i64, floor: Option<EpochFloor>) -> bool {
    let Some(floor) = floor else {
        return false;
    };
    if message_id <= floor.message_id {
        return false;
    }
    envelope_epoch(envelope).is_some_and(|epoch| epoch < floor.epoch)
}

#[cfg(test)]
#[path = "engine_tests.rs"]
mod tests;
