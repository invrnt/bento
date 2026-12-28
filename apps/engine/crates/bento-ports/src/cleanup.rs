//! Guided cleanup: the candidates a review reads and the thumbnail hashes it keeps (`bento_domain::cleanup`).

use async_trait::async_trait;
use chrono::{DateTime, Utc};

use bento_domain::cleanup::CleanupCandidate;
use bento_domain::errors::DomainError;
use bento_domain::spaces::SpaceScope;

#[async_trait]
pub trait CleanupRepositoryPort: Send + Sync {
    /// Live photo-mode images of `scope` that are not screenshots, newest first, at most `limit`, each with its
    /// stored difference hash (`None` when unknown or unreadable).
    async fn photo_candidates(&self, scope: &SpaceScope, limit: i64) -> Result<Vec<CleanupCandidate>, DomainError>;

    /// Live photo-mode screenshots of `scope` captured before `taken_before_local` (a `taken_local` value), newest
    /// first, at most `limit`.
    async fn screenshot_candidates(
        &self,
        scope: &SpaceScope,
        taken_before_local: &str,
        limit: i64,
    ) -> Result<Vec<CleanupCandidate>, DomainError>;

    /// Live photo-mode videos of `scope`, biggest first, at most `limit`.
    async fn video_candidates(&self, scope: &SpaceScope, limit: i64) -> Result<Vec<CleanupCandidate>, DomainError>;

    /// Ids of the [`CleanupRepositoryPort::photo_candidates`] never hashed yet, newest first, at most `limit`.
    async fn unhashed_photo_ids(&self, scope: &SpaceScope, limit: i64) -> Result<Vec<String>, DomainError>;

    /// How many [`CleanupRepositoryPort::photo_candidates`] were never hashed.
    async fn count_unhashed_photos(&self, scope: &SpaceScope) -> Result<i64, DomainError>;

    /// Stores the hashes (`None`: the thumbnail could not be read, do not try again). Device-local, never synced.
    async fn save_dhashes(&self, hashes: &[(String, Option<u64>)], at: DateTime<Utc>) -> Result<(), DomainError>;
}

#[async_trait]
pub trait ThumbnailHashPort: Send + Sync {
    /// The difference hash of the asset's thumbnail; `None` when its thumbnail cannot be decoded. An error when there
    /// is no thumbnail yet (still processing, or not reachable now): the asset is asked about again later.
    async fn thumbnail_dhash(&self, asset_id: &str) -> Result<Option<u64>, DomainError>;
}
