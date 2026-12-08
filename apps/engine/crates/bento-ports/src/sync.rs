//! Port of `bento/ports/sync.py`. Owner: see docs/architecture/rust-migration.md.

use std::collections::BTreeMap;
use std::fmt;
use std::str::FromStr;

use async_trait::async_trait;
use futures::stream::BoxStream;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use bento_domain::errors::DomainError;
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

/// Python `AsyncIterator[EntityState]`; each item may fail (reading or decoding the snapshot).
pub type EntityStateStream<'a> = BoxStream<'a, Result<EntityState, DomainError>>;

#[async_trait]
pub trait SyncOutboxPort: Send + Sync {
    /// Python default: `limit = 256`.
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
    /// Python default: `source = None`.
    async fn apply_snapshot(
        &self,
        states: EntityStateStream<'_>,
        purged: &[PurgedEntry],
        source: Option<&str>,
    ) -> Result<i64, DomainError>;
}

#[async_trait]
pub trait SnapshotSourcePort: Send + Sync {
    /// Every synced entity state (a plain `def` returning an async iterator in Python).
    fn iter_states(&self) -> EntityStateStream<'_>;

    /// `(entity, entity_id, hlc)` tuples.
    async fn purged(&self) -> Result<Vec<PurgedEntry>, DomainError>;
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
