//! Port of `bento/ports/media.py`. Owner: see docs/architecture/rust-migration.md.

use std::path::PathBuf;

use async_trait::async_trait;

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
