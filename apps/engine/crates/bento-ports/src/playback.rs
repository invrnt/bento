//! Ports for video playback copies (`docs/architecture/video-playback-copies.md`).

use std::path::{Path, PathBuf};

use async_trait::async_trait;
use chrono::{DateTime, Utc};

use bento_domain::assets::Asset;
use bento_domain::errors::DomainError;
use bento_domain::playback::{PlaybackSpec, PlaybackState};

/// Where a copy is made from. Never a download: a device only transcodes originals it can read locally.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlaybackSource {
    /// A readable local file: the original's local blob or its cached copy.
    Path(PathBuf),
    /// A `content://` URI the host opens itself (Android: the MediaStore item that was backed up).
    ContentUri(String),
}

/// What a transcoder wrote.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TranscodeOutcome {
    pub width: i64,
    pub height: i64,
    pub duration_ms: Option<i64>,
    pub size_bytes: i64,
}

#[async_trait]
pub trait VideoTranscoderPort: Send + Sync {
    /// Writes an MP4 (H.264 + AAC, `moov` before `mdat`, rotation applied, SDR) to `output` following `spec`.
    /// Fails with code `transcode_unsupported` (`bento_domain::playback::TRANSCODE_UNSUPPORTED`) when this host
    /// cannot make a copy of this video; any other error counts as a failed attempt.
    async fn transcode(
        &self,
        source: &PlaybackSource,
        output: &Path,
        spec: &PlaybackSpec,
    ) -> Result<TranscodeOutcome, DomainError>;
}

#[async_trait]
pub trait PlaybackSourcePort: Send + Sync {
    /// The original this device can read without downloading it, or None.
    async fn resolve(&self, asset: &Asset) -> Result<Option<PlaybackSource>, DomainError>;
}

/// One row of `playback_copies` (per device, never synced).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlaybackRecord {
    pub asset_id: String,
    pub state: PlaybackState,
    /// Short machine reason for `skipped`/`failed`/`no_source` (an error code such as `transcode_unsupported`,
    /// `not_smaller`, `not_needed`); never a path or a message.
    pub reason: Option<String>,
    pub attempts: i64,
    pub updated_at: DateTime<Utc>,
}

#[async_trait]
pub trait PlaybackStateRepositoryPort: Send + Sync {
    async fn get(&self, asset_id: &str) -> Result<Option<PlaybackRecord>, DomainError>;

    async fn save(&self, record: &PlaybackRecord) -> Result<(), DomainError>;

    /// Up to `limit` ids of live videos, newest first, that have no playback blob, no queued or running
    /// `video_playback` job, and no record other than `failed` with fewer than `MAX_ATTEMPTS` attempts.
    async fn candidates(&self, limit: i64) -> Result<Vec<String>, DomainError>;

    /// Ids among `asset_ids` that have a playback blob (any backend, not remotely deleted).
    async fn with_playback(&self, asset_ids: &[String]) -> Result<Vec<String>, DomainError>;
}

/// Result of one sweep of the local blob store.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OrphanSweepResult {
    pub files_deleted: i64,
    pub bytes_freed: i64,
}

#[async_trait]
pub trait OrphanBlobSweeperPort: Send + Sync {
    /// Deletes files in the local blob store that no local blob ref points to and whose content (same kind and
    /// SHA-256) is already stored in Telegram. Anything else is left alone.
    async fn sweep(&self) -> Result<OrphanSweepResult, DomainError>;
}
