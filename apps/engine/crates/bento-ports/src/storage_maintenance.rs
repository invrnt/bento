//! Port of `bento/ports/storage_maintenance.py`. Owner: see docs/architecture/rust-migration.md.

use async_trait::async_trait;
use serde::{Deserialize, Serialize};

use bento_domain::errors::DomainError;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct StorageInventory {
    pub total_blobs: i64,
    pub telegram_blobs: i64,
    pub local_blobs: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct CacheUsage {
    pub bytes: i64,
    pub files: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct CacheReclaimResult {
    pub freed_bytes: i64,
    pub deleted_files: i64,
    pub retained: CacheUsage,
    pub skipped_recent_files: i64,
}

#[async_trait]
pub trait StorageInventoryPort: Send + Sync {
    async fn summarize(&self) -> Result<StorageInventory, DomainError>;
}

#[async_trait]
pub trait EphemeralCachePort: Send + Sync {
    async fn usage(&self) -> Result<CacheUsage, DomainError>;

    async fn reclaim(&self) -> Result<CacheReclaimResult, DomainError>;
}
