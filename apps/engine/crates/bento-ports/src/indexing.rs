//! Port of `bento/ports/indexing.py`. Owner: see docs/architecture/rust-migration.md.

use std::collections::{HashMap, HashSet};

use async_trait::async_trait;
use chrono::{DateTime, Utc};

use bento_domain::asset_sources::AssetSourceKind;
use bento_domain::errors::DomainError;
use bento_domain::indexing::AssetIndexingMetadata;

/// Batch lookup of synced `asset_sources.kind` values for peer-indexing eligibility checks.
#[async_trait]
pub trait AssetSourceKindsPort: Send + Sync {
    async fn kinds_for_assets(
        &self,
        asset_ids: &[String],
    ) -> Result<HashMap<String, HashSet<AssetSourceKind>>, DomainError>;
}

/// Tracks whether an asset already has completed OCR (synced peer clock, OCR blocks, or local check).
#[async_trait]
pub trait OCRCompletionPort: Send + Sync {
    async fn has_ocr_completed(&self, asset_id: &str) -> Result<bool, DomainError>;

    async fn assets_with_ocr_completed(&self, asset_ids: &[String]) -> Result<HashSet<String>, DomainError>;

    async fn mark_ocr_checked(&self, asset_id: &str, at: DateTime<Utc>) -> Result<(), DomainError>;
}

/// Reads folder name, album titles, and synced source labels/buckets for embedding text enrichment.
#[async_trait]
pub trait EmbeddingMetadataContextPort: Send + Sync {
    async fn metadata_context_for_asset(&self, asset_id: &str) -> Result<AssetIndexingMetadata, DomainError>;
}

/// Hook called after sync applies a batch or snapshot so desktop workers can index eligible peer assets.
#[async_trait]
pub trait SyncIndexTriggerPort: Send + Sync {
    async fn on_batch_applied(
        &self,
        touched_assets: &HashSet<String>,
        preview_assets: &HashSet<String>,
        text_updated_assets: &HashSet<String>,
        embedded_assets: &HashSet<String>,
    ) -> Result<(), DomainError>;

    async fn on_snapshot_applied(&self) -> Result<(), DomainError>;
}
