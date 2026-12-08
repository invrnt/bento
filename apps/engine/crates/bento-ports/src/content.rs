//! Port of `bento/ports/content.py`. Owner: see docs/architecture/rust-migration.md.

use std::path::PathBuf;

use async_trait::async_trait;

use bento_domain::errors::DomainError;

/// Plaintext access to an asset's original, from the local cache or downloaded on demand.
#[async_trait]
pub trait AssetContentPort: Send + Sync {
    /// Local plaintext path of the original (cached; callers must not delete it).
    async fn materialize_original(&self, asset_id: &str) -> Result<PathBuf, DomainError>;

    async fn read_range(&self, asset_id: &str, start: i64, length: i64) -> Result<Vec<u8>, DomainError>;
}
