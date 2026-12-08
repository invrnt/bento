//! Port of `bento/ports/thumbnail_packs.py`. Owner: see docs/architecture/rust-migration.md.
//!
//! Port for persisting and querying encrypted thumbnail packs (`.tpack`).

use async_trait::async_trait;
use chrono::{DateTime, Utc};

use bento_domain::errors::DomainError;
use bento_domain::storage::BlobRef;
use bento_domain::thumbnail_pack::{PackFormat, PackIndexEntry};

#[derive(Debug, Clone, PartialEq)]
pub struct PackLookup {
    pub pack_id: String,
    pub blob_ref: BlobRef,
    pub asset_id: String,
    pub width: Option<i64>,
    pub height: Option<i64>,
    pub fmt: Option<PackFormat>,
    pub payload_offset: Option<i64>,
    pub byte_offset: Option<i64>,
    pub byte_length: Option<i64>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct UnpackedThumbnailCandidate {
    pub asset_id: String,
    pub taken_local: Option<String>,
    pub thumb_blob_ref: BlobRef,
    pub width: Option<i64>,
    pub height: Option<i64>,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PackPrefetchCandidate {
    pub pack_id: String,
    pub blob_ref: BlobRef,
    pub size_bytes: i64,
}

/// Keyword arguments of `ThumbnailPackCatalogPort::save_pack` (all required in Python).
#[derive(Debug, Clone, PartialEq)]
pub struct SavePack {
    pub pack_id: String,
    pub blob_ref: BlobRef,
    pub min_taken_local: Option<String>,
    pub max_taken_local: Option<String>,
    pub entries: Vec<PackIndexEntry>,
    pub payload_offset: i64,
    pub created_at: DateTime<Utc>,
}

#[async_trait]
pub trait ThumbnailPackCatalogPort: Send + Sync {
    async fn lookup_for_asset(&self, asset_id: &str) -> Result<Option<PackLookup>, DomainError>;

    /// Python defaults: `limit = 500`, `space_id = PERSONAL_SPACE_ID`.
    async fn unpacked_candidates(
        &self,
        limit: i64,
        space_id: &str,
    ) -> Result<Vec<UnpackedThumbnailCandidate>, DomainError>;

    async fn has_any_pack(&self) -> Result<bool, DomainError>;

    async fn save_pack(&self, pack: &SavePack) -> Result<(), DomainError>;

    async fn populate_offsets(
        &self,
        pack_id: &str,
        entries: &[PackIndexEntry],
        payload_offset: i64,
    ) -> Result<(), DomainError>;

    /// Python default: `limit = 4`.
    async fn newest_packs(&self, limit: i64) -> Result<Vec<PackPrefetchCandidate>, DomainError>;
}
