//! Port of `bento/ports/media.py`. Owner: see docs/architecture/rust-migration.md.

use std::path::{Path, PathBuf};

use async_trait::async_trait;

use bento_domain::assets::Asset;
use bento_domain::errors::DomainError;
use bento_domain::storage::{BlobKind, BlobRef};

#[async_trait]
pub trait ThumbnailPort: Send + Sync {
    async fn create_thumbnail(&self, asset_id: &str, source_ref: &str) -> Result<BlobRef, DomainError>;

    async fn create_preview(&self, asset_id: &str, source_ref: &str) -> Result<Option<BlobRef>, DomainError>;
}

#[derive(Debug, Clone, PartialEq)]
pub struct GeneratedMediaFile {
    pub path: PathBuf,
    pub kind: BlobKind,
    pub filename: String,
    pub mime_type: String,
    pub size_bytes: i64,
    pub sha256: String,
    pub width: Option<i64>,
    pub height: Option<i64>,
    /// Base64 ThumbHash, set on the 256 px thumbnail only (`adapters/media/thumbhash.rs`).
    pub thumbhash: Option<String>,
}

#[async_trait]
pub trait BlobRefCatalogPort: Send + Sync {
    async fn add(&self, blob_ref: &BlobRef) -> Result<(), DomainError>;

    async fn latest_for_asset(&self, asset_id: &str, kind: BlobKind) -> Result<Option<BlobRef>, DomainError>;
}

#[async_trait]
pub trait ThumbnailCatalogPort: Send + Sync {
    async fn add(
        &self,
        asset_id: &str,
        blob_ref: &BlobRef,
        width: Option<i64>,
        height: Option<i64>,
    ) -> Result<(), DomainError>;
}

#[async_trait]
pub trait MediaGeneratorPort: Send + Sync {
    async fn generate(&self, asset: &Asset, source_path: &Path) -> Result<Vec<GeneratedMediaFile>, DomainError>;

    async fn cleanup(&self, generated_files: &[GeneratedMediaFile]) -> Result<(), DomainError>;
}

// Ports the application layer defines (Python `bento/application/...`), here so adapters can implement them.

pub trait BlobPathResolverPort: Send + Sync {
    /// The local plaintext path of the blob (it may not exist when the copy was evicted).
    fn resolve(&self, blob_ref: &BlobRef) -> Result<PathBuf, DomainError>;
}
