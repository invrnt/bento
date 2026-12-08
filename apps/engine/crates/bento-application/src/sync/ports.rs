//! Port of `bento/application/sync/ports.py`.
//!
//! Application-level ports of the sync engine, extending the Stage 14 contracts in `bento_ports::sync`.

use std::collections::{HashMap, HashSet};

use async_trait::async_trait;
use chrono::{DateTime, Utc};

use bento_domain::errors::DomainError;
use bento_domain::sync::SyncOperation;
use bento_ports::sync::{AssetHoldState, OutboxBacklog, OutboxEntry, SyncApplyPort, SyncOutboxPort, SyncStateRepositoryPort};

#[async_trait]
pub trait SyncOutboxStorePort: SyncOutboxPort {
    /// Pending entries with `seq > after_seq`, ascending. Python defaults: `after_seq = 0`, `limit = 500`.
    async fn page(&self, after_seq: i64, limit: i64) -> Result<Vec<OutboxEntry>, DomainError>;

    /// Size of the pending entries with `seq > after_seq`. Python default: `after_seq = 0`.
    async fn backlog(&self, after_seq: i64) -> Result<OutboxBacklog, DomainError>;

    async fn clear(&self) -> Result<(), DomainError>;
}

#[async_trait]
pub trait SyncStateStorePort: SyncStateRepositoryPort {
    async fn delete_value(&self, key: &str) -> Result<(), DomainError>;
}

/// Python overrides `SyncApplyPort.apply_batch` with the keyword arguments `sender` and `sent_at`. Rust cannot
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
    /// Python default: `language = None`.
    async fn record_ocr(
        &self,
        asset_id: &str,
        ocr_text: &str,
        pdf_pages: &[(i64, String)],
        language: Option<&str>,
    ) -> Result<(), DomainError>;

    async fn record_embedding(&self, asset_id: &str, record: &EmbeddingIndexRecord) -> Result<(), DomainError>;
}
