use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt;
use std::str::FromStr;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use futures::stream::BoxStream;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use bento_domain::errors::DomainError;
use bento_domain::space_rules::{OpRefusal, Registry};
use bento_domain::sync::{SyncEntity, SyncOperation, SyncStatus};

#[derive(Debug, Clone, PartialEq)]
pub struct OutboxEntry {
    pub seq: i64,
    pub operation: SyncOperation,
    pub size_bytes: i64,
}

/// Full synced state of one entity plus per-field clocks, as carried by snapshots.
#[derive(Debug, Clone, PartialEq)]
pub struct EntityState {
    pub entity: SyncEntity,
    pub entity_id: String,
    pub fields: Map<String, Value>,
    /// Field name → HLC string.
    pub clocks: BTreeMap<String, String>,
}

/// A purged entity as `(entity, entity_id, hlc)`.
pub type PurgedEntry = (String, String, String);

/// A stream of entity states; each item may fail (reading or decoding the snapshot).
pub type EntityStateStream<'a> = BoxStream<'a, Result<EntityState, DomainError>>;

#[async_trait]
pub trait SyncOutboxPort: Send + Sync {
    /// Default: `limit = 256`.
    async fn pending(&self, limit: i64) -> Result<Vec<OutboxEntry>, DomainError>;

    async fn remove(&self, seqs: &[i64]) -> Result<(), DomainError>;

    /// `(pending op count, oldest op age in milliseconds or 0)`.
    async fn stats(&self) -> Result<(i64, i64), DomainError>;

    /// Explicit ops (e.g. `asset_index`, `device`) not produced by change capture.
    async fn record(&self, operation: &SyncOperation) -> Result<(), DomainError>;
}

#[async_trait]
pub trait SyncStateRepositoryPort: Send + Sync {
    async fn get_value(&self, key: &str) -> Result<Option<String>, DomainError>;

    async fn set_value(&self, key: &str, value: &str) -> Result<(), DomainError>;

    async fn is_batch_applied(&self, batch_id: &str) -> Result<bool, DomainError>;
}

/// Applies remote operations to local tables in one `sync_apply` transaction (no change capture).
#[async_trait]
pub trait SyncApplyPort: Send + Sync {
    /// Returns the number of fields actually applied after LWW and purge checks.
    async fn apply_batch(
        &self,
        batch_id: &str,
        message_id: i64,
        operations: &[SyncOperation],
    ) -> Result<i64, DomainError>;

    /// `source` is the snapshot's creator; device rows it introduces count as already reviewed.
    /// Default: `source = None`.
    async fn apply_snapshot(
        &self,
        states: EntityStateStream<'_>,
        purged: &[PurgedEntry],
        source: Option<&str>,
    ) -> Result<i64, DomainError>;
}

#[async_trait]
pub trait SnapshotSourcePort: Send + Sync {
    /// Every synced entity state.
    fn iter_states(&self) -> EntityStateStream<'_>;

    /// `(entity, entity_id, hlc)` tuples.
    async fn purged(&self) -> Result<Vec<PurgedEntry>, DomainError>;

    /// Shared spaces: attribution columns of every `folder`, `asset` and `album` (empty for the personal space).
    async fn attribution(&self) -> Result<Vec<AttributionRow>, DomainError> {
        Ok(Vec::new())
    }
}

/// Process-wide HLC generator persisted in sync state.
#[async_trait]
pub trait HlcSourcePort: Send + Sync {
    async fn next(&self) -> Result<String, DomainError>;

    async fn observe(&self, remote_hlc: &str) -> Result<(), DomainError>;
}

#[async_trait]
pub trait SyncStatusProviderPort: Send + Sync {
    async fn status(&self) -> Result<SyncStatus, DomainError>;

    /// Ask the worker's sync loop to run now (cross-process signal).
    async fn request_sync(&self) -> Result<(), DomainError>;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct OutboxBacklog {
    pub count: i64,
    pub oldest_age_ms: i64,
    pub total_bytes: i64,
    pub max_seq: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AssetHoldState {
    /// The asset exists and has an original stored in Telegram.
    Remote,
    /// The asset exists but its original is still local-only.
    Local,
    /// No such asset row (purged locally).
    Missing,
}

impl AssetHoldState {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Remote => "remote",
            Self::Local => "local",
            Self::Missing => "missing",
        }
    }
}

impl fmt::Display for AssetHoldState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for AssetHoldState {
    type Err = String;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "remote" => Ok(Self::Remote),
            "local" => Ok(Self::Local),
            "missing" => Ok(Self::Missing),
            other => Err(format!("unknown AssetHoldState: {other}")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn asset_hold_state_round_trips() {
        for state in [AssetHoldState::Remote, AssetHoldState::Local, AssetHoldState::Missing] {
            assert_eq!(state.as_str().parse::<AssetHoldState>().unwrap(), state);
            assert_eq!(serde_json::to_value(state).unwrap(), Value::from(state.as_str()));
        }
    }
}

// Application-level sync ports, here so adapters can implement them.

#[async_trait]
pub trait SyncOutboxStorePort: SyncOutboxPort {
    /// Pending entries with `seq > after_seq`, ascending. Defaults: `after_seq = 0`, `limit = 500`.
    async fn page(&self, after_seq: i64, limit: i64) -> Result<Vec<OutboxEntry>, DomainError>;

    /// Size of the pending entries with `seq > after_seq`. Default: `after_seq = 0`.
    async fn backlog(&self, after_seq: i64) -> Result<OutboxBacklog, DomainError>;

    async fn clear(&self) -> Result<(), DomainError>;
}

#[async_trait]
pub trait SyncStateStorePort: SyncStateRepositoryPort {
    async fn delete_value(&self, key: &str) -> Result<(), DomainError>;
}

/// `SyncApplierPort` widens `SyncApplyPort::apply_batch` with `sender` and `sent_at`. Rust cannot
/// overload a supertrait method, so the widened form is `apply_batch_from`; `apply_batch` stays the plain one
/// (`sender = None`, `sent_at = None`).
#[async_trait]
pub trait SyncApplierPort: SyncApplyPort {
    /// Also records `sent_at` as the sending device's `last_seen_at` (local-only column).
    async fn apply_batch_from(
        &self,
        batch_id: &str,
        message_id: i64,
        operations: &[SyncOperation],
        sender: Option<&str>,
        sent_at: Option<DateTime<Utc>>,
    ) -> Result<i64, DomainError>;

    /// Shared spaces: apply a batch whose signature the engine verified, signed by `signer` (an active member of
    /// `registry`, the registry at this message). Each op is checked with `space_rules::authorize_op` inside the
    /// apply transaction; refused ops are skipped (no clock, no tombstone) and reported. `member` and `space` ops
    /// write `space_members`/`spaces`; attribution columns follow `space_rules::attribution`.
    async fn apply_signed_batch(
        &self,
        _batch_id: &str,
        _message_id: i64,
        _operations: &[SyncOperation],
        _signer: i64,
        _registry: &Registry,
    ) -> Result<SignedApply, DomainError> {
        Err(DomainError::validation_failed("Signed batches are not supported", None))
    }

    /// Shared spaces: attribution rows of an owner-signed snapshot (after its states were applied).
    async fn apply_attribution(&self, _rows: &[AttributionRow]) -> Result<(), DomainError> {
        Ok(())
    }

    /// Shared spaces, when this device meets a batch of its own in the channel: rows it creates that name no author yet
    /// are recorded as added by `user_id`, as every receiver does at that same message, and rows it trashes as trashed
    /// by them. Without it this device would refuse what the same person's other devices do to them.
    async fn record_own_creations(&self, _operations: &[SyncOperation], _user_id: i64) -> Result<(), DomainError> {
        Ok(())
    }

    /// Shared spaces, this person's own writes: `apply_signed_batch` (message id 0) and queue the ops in `outbox`
    /// as one unit. When any op is refused nothing is applied or queued and the refusals are returned. The SQLite
    /// applier does both in one transaction on its own space's outbox (which `outbox` must be); this default, for
    /// fakes, applies and then queues.
    async fn apply_and_record_signed_batch(
        &self,
        batch_id: &str,
        operations: &[SyncOperation],
        signer: i64,
        registry: &Registry,
        outbox: &dyn SyncOutboxPort,
    ) -> Result<SignedApply, DomainError> {
        let result = self
            .apply_signed_batch(batch_id, 0, operations, signer, registry)
            .await?;
        if result.refused.is_empty() {
            for operation in operations {
                outbox.record(operation).await?;
            }
        }
        Ok(result)
    }
}

/// What `apply_signed_batch` did.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SignedApply {
    /// Fields applied (as `apply_batch`).
    pub applied: i64,
    /// `(op_id, reason)` of each refused op.
    pub refused: Vec<(String, OpRefusal)>,
}

/// Attribution of one `folder`, `asset` or `album` in a shared-space snapshot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttributionRow {
    pub entity: SyncEntity,
    pub entity_id: String,
    pub added_by: Option<i64>,
    pub deleted_by: Option<i64>,
}

#[async_trait]
pub trait HoldStatePort: Send + Sync {
    async fn asset_states(&self, asset_ids: &HashSet<String>) -> Result<HashMap<String, AssetHoldState>, DomainError>;
}

#[async_trait]
pub trait FullStatePublisherPort: Send + Sync {
    /// Enqueue upserts with every synced field of every entity (initial publish). Returns the op count.
    async fn publish_full_state(&self) -> Result<i64, DomainError>;
}

/// Keyword arguments of `AssetIndexRecorderPort.record_embedding`.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct EmbeddingIndexRecord {
    pub provider: String,
    pub dimensions: i64,
    pub vector: Vec<f64>,
    /// The embedding space id (`legacy:<provider>/<dims>` when omitted).
    pub space: Option<String>,
    /// Every chunk vector, in `chunk_no` order, when the asset has more than one.
    pub chunks: Option<Vec<Vec<f64>>>,
    /// The page of each chunk (same order as `chunks`).
    pub pages: Option<Vec<Option<i64>>>,
}

/// Explicit `asset_index` ops emitted by the OCR and embedding services after a successful index write.
#[async_trait]
pub trait AssetIndexRecorderPort: Send + Sync {
    /// Default: `language = None`.
    async fn record_ocr(
        &self,
        asset_id: &str,
        ocr_text: &str,
        pdf_pages: &[(i64, String)],
        language: Option<&str>,
    ) -> Result<(), DomainError>;

    async fn record_embedding(&self, asset_id: &str, record: &EmbeddingIndexRecord) -> Result<(), DomainError>;

    /// The `faces` field (`asset_index.faces`; `None` clears it on peers). Default: nothing is published.
    async fn record_faces(
        &self,
        asset_id: &str,
        faces: Option<&bento_domain::people::FacesRecord>,
    ) -> Result<(), DomainError> {
        let _ = (asset_id, faces);
        Ok(())
    }

    /// The `pets` field (`asset_index.pets`). Default: nothing is published.
    async fn record_pets(&self, asset_id: &str, pets: &bento_domain::people::PetsRecord) -> Result<(), DomainError> {
        let _ = (asset_id, pets);
        Ok(())
    }

    /// Clears the face and pet fields of one photo on peers, in one op. Default: nothing is published.
    async fn clear_faces(&self, asset_id: &str) -> Result<(), DomainError> {
        let _ = asset_id;
        Ok(())
    }

    /// The `face_labels` field: every correction of one photo's faces. Default: nothing is published.
    async fn record_face_labels(
        &self,
        asset_id: &str,
        labels: &[bento_domain::people::FaceLabel],
    ) -> Result<(), DomainError> {
        let _ = (asset_id, labels);
        Ok(())
    }

    /// The `pet_labels` field: every correction of one photo's pets. Default: nothing is published.
    async fn record_pet_labels(
        &self,
        asset_id: &str,
        labels: &[bento_domain::people::FaceLabel],
    ) -> Result<(), DomainError> {
        let _ = (asset_id, labels);
        Ok(())
    }
}
