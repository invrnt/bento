use std::collections::{HashMap, HashSet};
use std::io::{Read, Seek};
use std::path::PathBuf;
use std::sync::Arc;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use bento_domain::backup::{
    BackupFile, BackupPolicy, BackupSource, BackupSuggestion, MediaAccess, MediaBucket, MediaItem,
};
use bento_domain::errors::DomainError;

#[async_trait]
pub trait BackupSourceRepositoryPort: Send + Sync {
    async fn list(&self) -> Result<Vec<BackupSource>, DomainError>;

    async fn get(&self, source_id: &str) -> Result<Option<BackupSource>, DomainError>;

    /// Create a source. An existing one changes through [`Self::update`] and [`Self::finish_scan`]: each writes only its
    /// own columns, so a scan never brings back what the person changed while it ran.
    async fn save(&self, source: &BackupSource) -> Result<(), DomainError>;

    /// What the person chose, in one transaction; false when the source is gone.
    async fn update(&self, source_id: &str, changes: &SourceChanges, at: DateTime<Utc>) -> Result<bool, DomainError>;

    /// What a scan of `source` found: rows to drop (paths, and everything under `gone.prefixes`) and rows to write.
    /// `None`, and nothing written, when the source changed since it was read (destination, start point, on or off) or
    /// is gone: the caller reads it again and decides again. Otherwise the number of rows dropped.
    ///
    /// A row that exists keeps its `space_id` and its `pinned`.
    async fn save_scanned(
        &self,
        source: &BackupSource,
        files: &[BackupFile],
        gone: &GonePaths,
    ) -> Result<Option<i64>, DomainError>;

    /// The end of a scan of `source`: `last_scan_at` when it went well, and its error. False, and nothing written, when
    /// the source changed since it was read: that change asked for another scan.
    async fn finish_scan(
        &self,
        source: &BackupSource,
        error_code: Option<&str>,
        at: DateTime<Utc>,
    ) -> Result<bool, DomainError>;

    async fn delete(&self, source_id: &str) -> Result<(), DomainError>;
}

/// Fields of [`BackupSourceRepositoryPort::update`]; `None` leaves the stored value.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SourceChanges {
    pub label: Option<String>,
    pub enabled: Option<bool>,
    pub since_ms: Option<Option<i64>>,
    pub destination: Option<ChosenDestination>,
    /// Look at every file again.
    pub rescan: bool,
}

/// The person chose where a source goes. The files whose space ended go there, and the ones that were waiting keep
/// their own destination whatever the start point says from now on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChosenDestination {
    pub space_id: String,
    /// Shared spaces on this device: a file of any other one lost its space.
    pub mounted: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GonePaths {
    pub paths: Vec<String>,
    pub prefixes: Vec<String>,
}

impl GonePaths {
    pub fn paths(paths: Vec<String>) -> Self {
        Self {
            paths,
            prefixes: Vec::new(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.paths.is_empty() && self.prefixes.is_empty()
    }
}

#[async_trait]
pub trait StagedUploadsPort: Send + Sync {
    /// Bytes of prepared originals still waiting to reach the remote store (local copies on this device).
    async fn staged_bytes(&self) -> Result<i64, DomainError>;
}

#[async_trait]
pub trait BackupFileRepositoryPort: Send + Sync {
    async fn get(&self, source_id: &str, relative_path: &str) -> Result<Option<BackupFile>, DomainError>;

    async fn save(&self, file: &BackupFile) -> Result<(), DomainError>;

    /// Default: `limit = 50`.
    async fn pending(&self, limit: i64) -> Result<Vec<BackupFile>, DomainError>;

    /// Counts by `BackupFileState` value plus `bytes_pending`.
    async fn counts(&self, source_id: &str) -> Result<HashMap<String, i64>, DomainError>;
}

#[async_trait]
pub trait BackupPolicyRepositoryPort: Send + Sync {
    async fn get(&self) -> Result<BackupPolicy, DomainError>;

    async fn save(&self, policy: &BackupPolicy) -> Result<(), DomainError>;
}

/// `backup_seen_buckets`: which MediaStore buckets the person has already been shown (`is_new`).
#[async_trait]
pub trait BackupSeenBucketsPort: Send + Sync {
    /// Record first sightings; returns the ids first seen after the last acknowledgement (never before any).
    async fn observe(&self, bucket_ids: &[String], at: DateTime<Utc>) -> Result<HashSet<String>, DomainError>;

    async fn acknowledge_all(&self) -> Result<i64, DomainError>;
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MediaReconcileState {
    pub last_full_at: Option<DateTime<Utc>>,
    /// Fingerprint of the media permissions seen at the last full reconcile.
    pub access: Option<String>,
}

/// `media_store_cursor`: the last processed MediaStore generation. One row; `volume` is the bridge's
/// `volume_version`, so a version change reads as a missing cursor.
#[async_trait]
pub trait MediaStoreCursorPort: Send + Sync {
    /// `(volume, generation)`.
    async fn get(&self) -> Result<Option<(String, i64)>, DomainError>;

    /// Replaces any other row.
    async fn save(&self, volume: &str, generation: i64, at: DateTime<Utc>) -> Result<(), DomainError>;

    async fn clear(&self) -> Result<(), DomainError>;

    async fn reconcile_state(&self) -> Result<MediaReconcileState, DomainError>;

    async fn mark_reconciled(&self, at: DateTime<Utc>, access: &str) -> Result<(), DomainError>;
}

/// `on_change(source_id, absolute_path)`, called from a background thread.
pub type FolderChangeCallback = Arc<dyn Fn(String, String) + Send + Sync>;

pub trait FolderWatcherPort: Send + Sync {
    /// Calls `on_change(source_id, absolute_path)` from a background thread; debounced by the caller.
    fn watch(&self, source_id: &str, path: &str, on_change: FolderChangeCallback) -> Result<(), DomainError>;

    fn unwatch(&self, source_id: &str);

    fn stop(&self);
}

pub trait BackupSuggestionsPort: Send + Sync {
    fn suggestions(&self) -> Vec<BackupSuggestion>;
}

/// One page of `media_changes(since_generation)`: items whose generation is above the cursor.
#[derive(Debug, Clone, PartialEq)]
pub struct MediaChanges {
    pub generation: i64,
    pub volume_version: String,
    pub items: Vec<MediaItem>,
    /// Default: empty.
    pub deleted_ids: Vec<String>,
}

/// A readable binary stream over a media item's content.
pub trait MediaRead: Read + Seek + Send {}

impl<T: Read + Seek + Send> MediaRead for T {}

/// Iterator returned by `MediaLibraryPort::scan`; each step may fail (the adapter pages the bridge).
pub type MediaItemIter<'a> = Box<dyn Iterator<Item = Result<MediaItem, DomainError>> + Send + 'a>;

/// The phone's media library (Android MediaStore) as a backup source (`api/android-endpoints.md` §3).
pub trait MediaLibraryPort: Send + Sync {
    fn access(&self) -> Result<MediaAccess, DomainError>;

    fn buckets(&self) -> Result<Vec<MediaBucket>, DomainError>;

    /// Every visible item of the bucket (pending and trashed items excluded), paged by the adapter.
    fn scan<'a>(&'a self, bucket_id: &str) -> MediaItemIter<'a>;

    /// One page (≤ 500 items, never split mid-generation) of items changed after `since_generation`.
    fn changes(&self, since_generation: i64) -> Result<MediaChanges, DomainError>;

    /// The subset of `media_ids` still present.
    fn existing(&self, media_ids: &[String]) -> Result<HashSet<String>, DomainError>;

    /// A readable binary file over the item's content (adopted fd; dropping it closes the fd).
    fn open(&self, item: &MediaItem, require_original: bool) -> Result<Box<dyn MediaRead>, DomainError>;
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ScannedFile {
    pub relative_path: String,
    pub size_bytes: i64,
    pub mtime_ns: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PathInfo {
    pub path: PathBuf,
    pub exists: bool,
    pub is_dir: bool,
    pub readable: bool,
    pub is_root: bool,
}
