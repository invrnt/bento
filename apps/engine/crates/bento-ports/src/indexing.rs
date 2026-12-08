//! Port of `bento/ports/indexing.py`. Owner: see docs/architecture/rust-migration.md.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use async_trait::async_trait;
use chrono::{DateTime, Utc};

use bento_domain::asset_sources::AssetSourceKind;
use bento_domain::assets::Asset;
use bento_domain::errors::DomainError;
use bento_domain::indexing::{AssetIndexingMetadata, EmbeddingRecord, ExtractedPage};
use bento_domain::smart_search::Vector;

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

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PDFPageRender {
    pub page_number: i64,
    pub image_path: PathBuf,
}

#[async_trait]
pub trait PDFPageRendererPort: Send + Sync {
    async fn render_pages(&self, asset_id: &str, source_path: &Path) -> Result<Vec<PDFPageRender>, DomainError>;
}

// Ports the application layer defines (Python `bento/application/...`), here so adapters can implement them.

/// Pre-Stage-24 providers (`mock`, `disabled`): one vector per asset, no space, no prefixes.
#[async_trait]
pub trait EmbeddingVectorProviderPort: Send + Sync {
    async fn is_enabled(&self) -> Result<bool, DomainError>;

    async fn embed_text(&self, asset_id: &str, text: &str) -> Result<(EmbeddingRecord, Vector), DomainError>;

    async fn embed_image(&self, asset_id: &str, image_path: &Path) -> Result<(EmbeddingRecord, Vector), DomainError>;
}

#[async_trait]
pub trait EmbeddingVectorIndexPort: Send + Sync {
    async fn index_embedding_vector(&self, record: &EmbeddingRecord, vector: &[f64]) -> Result<(), DomainError>;
}

#[derive(Debug, Clone, PartialEq)]
pub struct ChunkVector {
    pub chunk_no: i64,
    pub page: Option<i64>,
    pub vector: Vector,
}

/// Vector store for smart search spaces (`asset_embeddings` + `asset_embedding_chunks`, Stage 24).
#[async_trait]
pub trait ChunkVectorIndexPort: Send + Sync {
    /// Replace the asset's rows in `space_id`: its `asset_embeddings` row for `record` and every chunk.
    async fn index_chunk_vectors(
        &self,
        space_id: &str,
        record: &EmbeddingRecord,
        chunks: &[ChunkVector],
    ) -> Result<(), DomainError>;
}

#[async_trait]
pub trait EmbeddingTextCatalogPort: Send + Sync {
    async fn text_for_asset(&self, asset_id: &str) -> Result<Option<String>, DomainError>;
}

/// Where FTS and the embedding text read document text (`asset_text` rows with `source = "document"`).
#[async_trait]
pub trait DocumentTextStorePort: Send + Sync {
    /// Replace the asset's document text with `pages` (none: remove it) and refresh its FTS row.
    async fn replace_document_text(&self, asset_id: &str, pages: &[ExtractedPage]) -> Result<(), DomainError>;
}

#[async_trait]
pub trait PDFPageTextPort: Send + Sync {
    async fn save_page_text(&self, asset_id: &str, page_number: i64, text: &str) -> Result<(), DomainError>;
}

#[async_trait]
pub trait PDFPageTextCatalogPort: Send + Sync {
    async fn save_page_text(&self, asset_id: &str, page_number: i64, text: &str) -> Result<(), DomainError>;
}

#[async_trait]
pub trait DocumentTextPresencePort: Send + Sync {
    /// Whether `text_extract` stored a text layer for the asset (then OCR of its PDF pages is not needed).
    async fn has_document_text(&self, asset_id: &str) -> Result<bool, DomainError>;
}

#[async_trait]
pub trait IndexableAssetsPort: Send + Sync {
    /// Keyset page of live assets ordered by id. Python defaults: `after_id = None`, `limit = 200`.
    async fn list_live(&self, after_id: Option<&str>, limit: i64) -> Result<Vec<Asset>, DomainError>;
}

#[async_trait]
pub trait ActiveSpacePort: Send + Sync {
    async fn active_space_id(&self) -> Result<Option<String>, DomainError>;
}

#[async_trait]
pub trait SpaceVectorsPort: Send + Sync {
    async fn assets_with_vectors(&self, space_id: &str, asset_ids: &[String]) -> Result<HashSet<String>, DomainError>;
}

/// Batch lookup of live assets by id (matches `SQLiteAssetRepository.get_many`).
#[async_trait]
pub trait PeerAssetsLookupPort: Send + Sync {
    async fn get_many(&self, asset_ids: &[String]) -> Result<HashMap<String, Asset>, DomainError>;
}
