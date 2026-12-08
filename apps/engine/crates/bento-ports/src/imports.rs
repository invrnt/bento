//! Port of `bento/ports/imports.py`. Owner: see docs/architecture/rust-migration.md.
//!
//! Persistence of content imports, so their progress outlives the process that ran them.

use async_trait::async_trait;
use chrono::{DateTime, Utc};

use bento_domain::errors::DomainError;
use bento_domain::imports::{ContentImport, ImportItemState};

#[async_trait]
pub trait ContentImportStorePort: Send + Sync {
    async fn create(&self, job: &ContentImport, owner: &str, at: DateTime<Utc>) -> Result<(), DomainError>;

    async fn save_item(&self, import_id: &str, item: &ImportItemState) -> Result<(), DomainError>;

    async fn finish(&self, import_id: &str, at: DateTime<Utc>) -> Result<(), DomainError>;

    async fn get(&self, import_id: &str) -> Result<Option<ContentImport>, DomainError>;

    /// Imports another (earlier) process started and never finished.
    async fn unfinished(&self, other_than_owner: &str) -> Result<Vec<ContentImport>, DomainError>;

    /// Stores every item of `job` and marks it finished.
    async fn replace_items(&self, job: &ContentImport, finished_at: DateTime<Utc>) -> Result<(), DomainError>;

    async fn dismiss(&self, import_id: &str, at: DateTime<Utc>) -> Result<bool, DomainError>;

    /// Drops the oldest finished imports beyond `keep`.
    async fn prune(&self, keep: i64) -> Result<(), DomainError>;
}
