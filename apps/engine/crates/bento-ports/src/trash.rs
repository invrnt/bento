use async_trait::async_trait;
use chrono::{DateTime, Utc};

use bento_domain::errors::DomainError;
use bento_domain::spaces::SpaceScope;
use bento_domain::storage::BlobRef;
use bento_domain::trash::TrashItem;

#[async_trait]
pub trait TrashRepositoryPort: Send + Sync {
    /// Returns `(items, next_cursor)`. Defaults: `cursor = None`, `limit = 50`.
    async fn list(
        &self,
        cursor: Option<&str>,
        limit: i64,
        scope: &SpaceScope,
    ) -> Result<(Vec<TrashItem>, Option<String>), DomainError>;

    async fn restore(&self, ids: &[String]) -> Result<i64, DomainError>;

    /// Default: `limit = 100`.
    async fn expired(&self, now: DateTime<Utc>, limit: i64) -> Result<Vec<TrashItem>, DomainError>;

    /// Removes catalog rows after their blobs were deleted remotely and locally.
    async fn purge(&self, ids: &[String]) -> Result<i64, DomainError>;
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PurgeScope {
    pub top_level_ids: Vec<String>,
    pub asset_ids: Vec<String>,
    pub folder_ids: Vec<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PurgeBlob {
    pub blob_ref: BlobRef,
    pub remote_deleted: bool,
}
