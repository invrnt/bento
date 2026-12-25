use std::path::PathBuf;

use async_trait::async_trait;

use bento_domain::errors::DomainError;

/// Plaintext access to an asset's original, from the local cache or downloaded on demand.
#[async_trait]
pub trait AssetContentPort: Send + Sync {
    /// Local plaintext path of the original (cached; callers must not delete it).
    async fn materialize_original(&self, asset_id: &str) -> Result<PathBuf, DomainError>;

    async fn read_range(&self, asset_id: &str, start: i64, length: i64) -> Result<Vec<u8>, DomainError>;

    /// Local plaintext path of the video's playback copy (cached; callers must not delete it). Fails with
    /// `playback_unavailable` when the asset has none.
    async fn materialize_playback(&self, asset_id: &str) -> Result<PathBuf, DomainError> {
        Err(DomainError::new(
            "playback_unavailable",
            "This video has no playback copy",
            bento_domain::details! {"asset_id" => asset_id.to_string()},
        ))
    }
}
