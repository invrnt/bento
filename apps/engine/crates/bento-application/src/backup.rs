//! Automatic one-way backup: folder and phone-media sources, incremental scans, debounced watcher events, policy.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use chrono::{DateTime, Duration, NaiveTime, TimeZone, Utc};
use futures::future::BoxFuture;
use once_cell::sync::Lazy;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use bento_domain::asset_sources::{AssetSource, AssetSourceKind};
use bento_domain::assets::{Asset, AssetMode, AssetOrigin};
use bento_domain::backup::{
    BackupFile, BackupFileState, BackupPolicy, BackupSource, BackupSourceKind, BackupSourceState, BackupSuggestion,
    MediaBucket, MediaItem, SPACE_ENDED,
};
use bento_domain::drive::Folder;
use bento_domain::errors::DomainError;
use bento_domain::jobs::{JobStatus, JobType};
use bento_domain::media_buckets::{BucketKind, classify_bucket};
use bento_domain::photo_layout::Placement;
use bento_domain::spaces::{ALL_SPACES, PERSONAL_SPACE_ID, SPACE_NOT_FOUND, SPACE_NOT_READY, SpaceScope, with_space};
use bento_ports::backup::{
    BackupPolicyRepositoryPort, BackupSeenBucketsPort, BackupSourceRepositoryPort, BackupSuggestionsPort, MediaChanges,
    MediaLibraryPort, MediaRead, MediaReconcileState, MediaStoreCursorPort, PathInfo, ScannedFile, StagedUploadsPort,
};
use bento_ports::device::NotifierPort;
use bento_ports::jobs::{EnqueueOptions, JobQueuePort};
use bento_ports::repositories::{AssetRepositoryPort, AssetSourceRepositoryPort, ClockPort};

use crate::drive::{CreateFolderCommand, DriveUseCases};
use crate::ingestion::assets::{AssetIngestionService, FolderResolver, UploadedAssetFile};
use crate::photo_versions::PhotoVersionService;
use crate::spaces::access::SpaceAccess;
use crate::upload::{DeviceIdResolver, LOCAL_DEVICE_ID, UploadAssetResult};
use crate::work_budget::check_safe_boundary;

pub const BACKUP_ROOT_FOLDER: &str = "Respaldo";
pub const MEDIA_STORE_PREFIX: &str = "media_store:";
pub const CAMERA_DEFAULT_LABEL: &str = "Cámara";
pub const BACKUP_SCAN_PRIORITY: i64 = 5;
pub const BACKUP_UPLOAD_PRIORITY: i64 = 6;
pub const BACKUP_UPLOAD_BATCH: i64 = 20;
pub const WATCH_DEBOUNCE_SECONDS: f64 = 2.0;
/// Phone library changes: MediaStore already sends one notification per write, and a new camera photo should be in
/// Fotos within about 2 s (photo-backup P2), so these wait much less than filesystem bursts.
pub const MEDIA_WATCH_DEBOUNCE_SECONDS: f64 = 0.5;
pub const WATCH_MAX_DELAY_SECONDS: f64 = 30.0;
pub const WATCH_MAX_PATHS: usize = 200;
pub const MAX_BANDWIDTH_KBPS: i64 = 1_000_000;
pub const MAX_LABEL_LENGTH: usize = 255;
pub const MAX_PATH_LENGTH: usize = 4096;
/// Files modified more recently than this are still being written; they wait for the next batch.
pub const SETTLE_SECONDS: f64 = 3.0;
/// How soon a backup run held back by a full staging area looks again (uploads drain it meanwhile).
pub const STAGING_RETRY_SECONDS: f64 = 5.0;
/// Full MediaStore bucket listing at most this often; incremental `media_changes` in between.
pub const RECONCILE_INTERVAL: Duration = Duration::hours(12);
pub const MAX_CHANGE_PAGES: usize = 200;
pub const SKIP_BEFORE_SINCE: &str = "before_since";
pub const SKIP_VIDEOS: &str = "videos_excluded";
/// `backup_files.error_code` of SKIPPED rows that are re-evaluated when the source or policy changes.
pub const SKIP_REASONS: [&str; 2] = [SKIP_BEFORE_SINCE, SKIP_VIDEOS];
/// `backup_scan` payload `source_id` of a phone sync with no source yet (camera auto on an empty roll).
pub const MEDIA_SYNC_SOURCE_ID: &str = "media_store:sync";

/// `BackupSourceNotFoundError` code.
pub const BACKUP_SOURCE_NOT_FOUND: &str = "backup_source_not_found";

const ALL_FILE_STATES: [BackupFileState; 6] = [
    BackupFileState::Pending,
    BackupFileState::Uploading,
    BackupFileState::Done,
    BackupFileState::Skipped,
    BackupFileState::Failed,
    BackupFileState::Freed,
];

// Errors ----------------------------------------------------------------------------------------------

fn object(value: Value) -> Map<String, Value> {
    match value {
        Value::Object(map) => map,
        _ => Map::new(),
    }
}

/// `BackupSourceNotFoundError(source_id)`.
pub fn backup_source_not_found_error(source_id: &str) -> DomainError {
    DomainError {
        code: BACKUP_SOURCE_NOT_FOUND.to_string(),
        message: "Backup folder not found".to_string(),
        details: object(json!({ "source_id": source_id })),
    }
}

/// `bento.domain.errors.BackupSourceInvalidError(reason)`.
fn backup_source_invalid(reason: &str) -> DomainError {
    DomainError {
        code: "backup_source_invalid".to_string(),
        message: "Folder cannot be backed up".to_string(),
        details: object(json!({ "reason": reason })),
    }
}

fn validation_failed(message: &str, extra: Value) -> DomainError {
    DomainError {
        code: "validation_failed".to_string(),
        message: message.to_string(),
        details: object(extra),
    }
}

/// A wiring bug or a failed blocking task, not a user error.
fn internal_error(message: impl Into<String>) -> DomainError {
    DomainError {
        code: "internal_error".to_string(),
        message: message.into(),
        details: Map::new(),
    }
}

/// `asyncio.to_thread(f)`.
async fn blocking<T, F>(f: F) -> Result<T, DomainError>
where
    F: FnOnce() -> T + Send + 'static,
    T: Send + 'static,
{
    tokio::task::spawn_blocking(f)
        .await
        .map_err(|err| internal_error(format!("Blocking task failed: {err}")))
}

fn truncate_chars(value: &str, max: usize) -> String {
    value.chars().take(max).collect()
}

// Ports owned by this module ------------------

/// `FolderScannerPort.inspect` raised `ValueError` for malformed input; the message tells `not_absolute` apart.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct InvalidPathError(pub String);

pub trait FolderScannerPort: Send + Sync {
    /// Resolve a user-supplied absolute path (symlinks resolved). Fails for malformed input.
    fn inspect(&self, raw_path: &str) -> Result<PathInfo, InvalidPathError>;

    /// Regular files under `root` (or `root/start`), skipping hidden/system/temp files; symlinks are not followed.
    fn scan(&self, root: &Path, start: Option<&str>, exclude: &[PathBuf]) -> Vec<ScannedFile>;

    /// A single eligible regular file, or None (missing, ignored, symlink, directory).
    fn stat(&self, root: &Path, relative_path: &str) -> Option<ScannedFile>;

    /// Content hash of an eligible file; fails when unreadable.
    fn sha256(&self, root: &Path, relative_path: &str) -> std::io::Result<String>;

    fn is_directory(&self, root: &Path, relative_path: &str) -> bool;

    /// POSIX path relative to `root` when inside it and not ignored.
    fn relative(&self, root: &Path, absolute_path: &str) -> Option<String>;
}

#[async_trait]
pub trait BackupFileStorePort: Send + Sync {
    /// Pending or interrupted (`uploading`) files of enabled sources that go to the personal space or to one of the
    /// shared spaces in `open`.
    async fn pending(&self, limit: i64, open: &[String]) -> Result<Vec<BackupFile>, DomainError>;

    /// Counts by `BackupFileState` value plus `bytes_pending`.
    async fn counts(&self, source_id: &str) -> Result<HashMap<String, i64>, DomainError>;

    /// Rows of the source by `relative_path`.
    async fn snapshot(&self, source_id: &str) -> Result<HashMap<String, BackupFile>, DomainError>;

    async fn save_many(&self, files: &[BackupFile]) -> Result<(), DomainError>;

    /// Default: `prefixes = ()`.
    async fn delete_paths(
        &self,
        source_id: &str,
        relative_paths: &[String],
        prefixes: &[String],
    ) -> Result<i64, DomainError>;

    async fn by_source_keys(&self, source_ids: &[String], keys: &[String]) -> Result<Vec<BackupFile>, DomainError>;

    /// Drop rows of removed phone items (FREED rows stay).
    async fn delete_source_keys(&self, source_ids: &[String], keys: &[String]) -> Result<i64, DomainError>;

    async fn requeue_failed(&self, source_id: &str, at: DateTime<Utc>) -> Result<i64, DomainError>;

    /// Queue again, for `destination` ([`BackupFile::space_id`]), the files whose space ended ([`SPACE_ENDED`]) and,
    /// with `ended`, the ones still waiting to go to that space.
    async fn adopt_ended(
        &self,
        source_id: &str,
        ended: Option<&str>,
        destination: Option<&str>,
        at: DateTime<Utc>,
    ) -> Result<i64, DomainError>;
}

#[async_trait]
pub trait BackupJobsPort: Send + Sync {
    /// A queued or retrying (not running) job of this type, optionally for one source.
    async fn has_waiting(&self, type_: JobType, source_id: Option<&str>) -> Result<bool, DomainError>;

    /// A job of this type is running now. The default (for callers that never ask) answers false.
    async fn has_running(&self, _type_: JobType) -> Result<bool, DomainError> {
        Ok(false)
    }

    /// A retryable FAILED `backup_scan` job that re-queues this source's failed files.
    async fn has_parked_retry(&self, source_id: &str) -> Result<bool, DomainError>;

    async fn scanning_source_ids(&self) -> Result<HashSet<String>, DomainError>;
}

#[async_trait]
pub trait BackupFolderLookupPort: Send + Sync {
    async fn find_child(
        &self,
        space_id: &str,
        parent_id: Option<&str>,
        name: &str,
    ) -> Result<Option<String>, DomainError>;
}

#[async_trait]
pub trait FolderCreatorPort: Send + Sync {
    async fn create_folder(&self, command: CreateFolderCommand) -> Result<Folder, DomainError>;
}

#[async_trait]
pub trait BackupIngestionPort: Send + Sync {
    async fn upload_file(&self, file: UploadedAssetFile) -> Result<UploadAssetResult, DomainError>;
}

/// The subset of `AssetRepositoryPort` backup dedupe needs.
#[async_trait]
pub trait BackupAssetsPort: Send + Sync {
    async fn get(&self, asset_id: &str) -> Result<Option<Asset>, DomainError>;

    /// The item of `space_id` with these bytes: trashed ones included, a live one first.
    async fn get_by_sha256_any(&self, sha256: &str, space_id: &str) -> Result<Option<Asset>, DomainError>;
}

/// D4 (`application/photo_versions.rs`): the edited asset inherits the old one's state; the old one goes
/// to the Papelera with `replaced_by`.
#[async_trait]
pub trait PhotoVersionsPort: Send + Sync {
    async fn replace_with_edit(&self, old: &Asset, new: &Asset) -> Result<Asset, DomainError>;
}

/// Streams phone media once: copied into a staging file while hashed.
pub trait MediaStagingPort: Send + Sync {
    /// `(staged file, sha256 hex)`.
    fn stage_hashing(&self, stream: &mut dyn MediaRead, filename: &str) -> std::io::Result<(PathBuf, String)>;
}

#[async_trait]
pub trait MediaBackupCatalogPort: Send + Sync {
    async fn done_media_files(&self, source_ids: &[String]) -> Result<Vec<BackupFile>, DomainError>;

    /// Asset id -> plaintext sha256 for live assets of `scope` whose original has a confirmed remote copy.
    async fn verified_originals(
        &self,
        asset_ids: &[String],
        scope: &SpaceScope,
    ) -> Result<HashMap<String, String>, DomainError>;

    async fn mark_freed(&self, source_ids: &[String], media_ids: &[String]) -> Result<i64, DomainError>;

    /// `(files done since `since`, last time any file finished)`.
    async fn summary(&self, since: DateTime<Utc>) -> Result<(i64, Option<DateTime<Utc>>), DomainError>;
}

// Adapters of existing services to the ports above.

#[async_trait]
impl FolderCreatorPort for DriveUseCases {
    async fn create_folder(&self, command: CreateFolderCommand) -> Result<Folder, DomainError> {
        DriveUseCases::create_folder(self, command).await
    }
}

#[async_trait]
impl BackupIngestionPort for AssetIngestionService {
    async fn upload_file(&self, file: UploadedAssetFile) -> Result<UploadAssetResult, DomainError> {
        AssetIngestionService::upload_file(self, file).await
    }
}

#[async_trait]
impl PhotoVersionsPort for PhotoVersionService {
    async fn replace_with_edit(&self, old: &Asset, new: &Asset) -> Result<Asset, DomainError> {
        PhotoVersionService::replace_with_edit(self, old, new).await
    }
}

/// `BackupAssetsPort` over the full asset repository.
pub struct AssetRepositoryBackupAssets(pub Arc<dyn AssetRepositoryPort>);

#[async_trait]
impl BackupAssetsPort for AssetRepositoryBackupAssets {
    async fn get(&self, asset_id: &str) -> Result<Option<Asset>, DomainError> {
        self.0.get(asset_id).await
    }

    async fn get_by_sha256_any(&self, sha256: &str, space_id: &str) -> Result<Option<Asset>, DomainError> {
        self.0.get_by_sha256_any(sha256, space_id).await
    }
}

// Value types -----------------------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FreeUpSpaceItem {
    pub asset_id: String,
    pub media_id: String,
    pub size_bytes: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FreeUpSpacePreview {
    pub items: Vec<FreeUpSpaceItem>,
}

impl FreeUpSpacePreview {
    pub fn total_bytes(&self) -> i64 {
        self.items.iter().map(|item| item.size_bytes).sum()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ScanSummary {
    pub queued: i64,
    pub removed: i64,
    pub skipped: bool,
    pub full: bool,
}

impl ScanSummary {
    fn skipped() -> Self {
        Self {
            skipped: true,
            ..Self::default()
        }
    }
}

/// `BackupService.media_summary()`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MediaSummary {
    pub uploaded_today: i64,
    pub last_backup_at: Option<DateTime<Utc>>,
    pub partial_access: bool,
    pub location_access: bool,
}

/// Optional fields of `update_policy` (None leaves the stored value).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct UpdatePolicyOptions {
    pub paused: Option<bool>,
    pub pause_on_battery: Option<bool>,
    pub bandwidth_limit_kbps: Option<i64>,
    pub camera_auto: Option<bool>,
    pub include_videos: Option<bool>,
}

// Pure rules ------------------------------------------------------------------------------------------

/// `Path.resolve()` (non-strict): canonical when the path exists, else made absolute as given.
pub(crate) fn resolve_lenient(path: &Path) -> PathBuf {
    match std::fs::canonicalize(path) {
        Ok(resolved) => resolved,
        Err(_) if path.is_absolute() => path.to_path_buf(),
        Err(_) => std::env::current_dir()
            .map(|cwd| cwd.join(path))
            .unwrap_or_else(|_| path.to_path_buf()),
    }
}

/// `path.is_relative_to(other)` (component-wise; equal paths included).
pub(crate) fn is_relative_to(path: &Path, other: &Path) -> bool {
    path.starts_with(other)
}

pub fn validate_source_path(
    info: &PathInfo,
    data_dir: &Path,
    existing: &[BackupSource],
    ignore_id: Option<&str>,
) -> Result<PathBuf, DomainError> {
    if !info.exists {
        return Err(backup_source_invalid("not_found"));
    }
    if !info.is_dir {
        return Err(backup_source_invalid("not_directory"));
    }
    if info.is_root {
        return Err(backup_source_invalid("filesystem_root"));
    }
    if !info.readable {
        return Err(backup_source_invalid("not_readable"));
    }
    let path = info.path.clone();
    let resolved_data_dir = resolve_lenient(data_dir);
    if path == resolved_data_dir || is_relative_to(&path, &resolved_data_dir) {
        return Err(backup_source_invalid("inside_data_dir"));
    }
    for source in existing {
        if Some(source.id.as_str()) == ignore_id || source.kind != BackupSourceKind::Folder {
            continue;
        }
        let other = PathBuf::from(&source.path);
        if path == other {
            return Err(backup_source_invalid("duplicate"));
        }
        if is_relative_to(&path, &other) || is_relative_to(&other, &path) {
            return Err(backup_source_invalid("overlap"));
        }
    }
    Ok(path)
}

pub fn default_label(path: &Path) -> String {
    let name = match path.file_name() {
        Some(name) if !name.is_empty() => name.to_string_lossy().into_owned(),
        _ => path.to_string_lossy().into_owned(),
    };
    let label = truncate_chars(name.trim(), MAX_LABEL_LENGTH);
    if label.is_empty() { "Carpeta".to_string() } else { label }
}

pub fn needs_upload(existing: Option<&BackupFile>, scanned: &ScannedFile, retry_failed: bool) -> bool {
    let Some(existing) = existing else {
        return true;
    };
    if existing.size_bytes != scanned.size_bytes || existing.mtime_ns != scanned.mtime_ns {
        return true;
    }
    retry_failed && existing.state == BackupFileState::Failed
}

/// Why a phone item is recorded as SKIPPED instead of backed up, or None.
pub fn media_skip_reason(source: &BackupSource, item: &MediaItem, policy: &BackupPolicy) -> Option<&'static str> {
    if !policy.include_videos && item.mime_type.to_lowercase().starts_with("video/") {
        return Some(SKIP_VIDEOS);
    }
    if let Some(since_ms) = source.since_ms {
        let when = match item.date_taken_ms {
            Some(taken) if taken != 0 => taken,
            _ => item.date_modified_s.unwrap_or(0) * 1000,
        };
        if when != 0 && when < since_ms {
            return Some(SKIP_BEFORE_SINCE);
        }
    }
    None
}

pub fn folder_skip_reason(source: &BackupSource, scanned: &ScannedFile) -> Option<&'static str> {
    match source.since_ms {
        Some(since_ms) if scanned.mtime_ns.div_euclid(1_000_000) < since_ms => Some(SKIP_BEFORE_SINCE),
        _ => None,
    }
}

/// The row to write for a scanned file, or None when the stored row already says it all.
///
/// FREED rows are final; a DONE row is never downgraded to SKIPPED; SKIPPED rows whose reason no longer
/// applies (videos turned on, earlier start date) become PENDING. A PENDING row for a changed file keeps the
/// previous `asset_id`/`sha256` so the upload can tell an in-place edit (D4) from a new file. A file that was waiting
/// when the source got a new destination keeps the one it had, whatever the start point of the new one.
#[allow(clippy::too_many_arguments)]
pub fn decide_file(
    source: &BackupSource,
    existing: Option<&BackupFile>,
    scanned: &ScannedFile,
    skip_reason: Option<&str>,
    retry_failed: bool,
    now: DateTime<Utc>,
    source_key: Option<&str>,
) -> Option<BackupFile> {
    if existing.is_some_and(|row| row.state == BackupFileState::Freed) {
        return None;
    }
    let skip_reason = skip_reason.filter(|reason| !keeps_destination(source, existing, reason));
    if let Some(reason) = skip_reason {
        if existing.is_some_and(|row| row.state == BackupFileState::Done) {
            return None;
        }
        if existing.is_some_and(|row| {
            row.state == BackupFileState::Skipped
                && row.error_code.as_deref() == Some(reason)
                && row.mtime_ns == scanned.mtime_ns
                && row.size_bytes == scanned.size_bytes
        }) {
            return None;
        }
        return Some(BackupFile {
            source_id: source.id.clone(),
            relative_path: scanned.relative_path.clone(),
            size_bytes: scanned.size_bytes,
            mtime_ns: scanned.mtime_ns,
            state: BackupFileState::Skipped,
            updated_at: now,
            sha256: None,
            asset_id: None,
            error_code: Some(reason.to_string()),
            source_key: source_key.map(str::to_string),
            space_id: None,
        });
    }
    let revived = existing.is_some_and(|row| {
        row.state == BackupFileState::Skipped
            && row
                .error_code
                .as_deref()
                .is_some_and(|code| SKIP_REASONS.contains(&code))
    });
    if !revived && !needs_upload(existing, scanned, retry_failed) {
        return None;
    }
    Some(BackupFile {
        source_id: source.id.clone(),
        relative_path: scanned.relative_path.clone(),
        size_bytes: scanned.size_bytes,
        mtime_ns: scanned.mtime_ns,
        state: BackupFileState::Pending,
        updated_at: now,
        sha256: existing.and_then(|row| row.sha256.clone()),
        asset_id: existing.and_then(|row| row.asset_id.clone()),
        error_code: None,
        source_key: source_key.map(str::to_string),
        space_id: match existing.filter(|row| row.is_open()) {
            Some(waiting) => waiting.space_id.clone(),
            None => source.file_space(),
        },
    })
}

/// The start point of the current destination says nothing about a file that was already waiting to go to another one.
fn keeps_destination(source: &BackupSource, file: Option<&BackupFile>, skip_reason: &str) -> bool {
    skip_reason == SKIP_BEFORE_SINCE && file.is_some_and(|row| row.is_open() && row.destination() != source.space_id)
}

pub fn access_fingerprint(full: bool, partial: bool, location: bool) -> String {
    format!("{}{}{}", u8::from(full), u8::from(partial), u8::from(location))
}

/// Full bucket listing when asked, with no cursor, on a volume version change, after a media-permission
/// change, or when the last one is older than `interval` (also covers "app open after > 12 h").
/// Default: `interval = RECONCILE_INTERVAL`.
pub fn needs_full_reconcile(
    requested: bool,
    cursor: Option<&(String, i64)>,
    volume_version: &str,
    state: &MediaReconcileState,
    access: &str,
    now: DateTime<Utc>,
    interval: Duration,
) -> bool {
    requested
        || cursor.is_none_or(|(volume, _)| volume != volume_version)
        || state.access.as_deref() != Some(access)
        || state.last_full_at.is_none_or(|last| now - last >= interval)
}

// Debouncer -------------------------------------------------------------------------------------------

/// A monotonic clock in seconds (`time.monotonic`).
pub type SecondsClock = Arc<dyn Fn() -> f64 + Send + Sync>;

static MONOTONIC_START: Lazy<Instant> = Lazy::new(Instant::now);

fn monotonic() -> f64 {
    MONOTONIC_START.elapsed().as_secs_f64()
}

/// `time.time`.
fn wall_time() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs_f64())
        .unwrap_or(0.0)
}

/// Keyword arguments of `ScanDebouncer(...)` with their defaults.
#[derive(Clone)]
pub struct ScanDebouncerOptions {
    pub delay: f64,
    pub media_delay: f64,
    pub max_delay: f64,
    pub max_paths: usize,
    pub clock: SecondsClock,
}

impl Default for ScanDebouncerOptions {
    fn default() -> Self {
        Self {
            delay: WATCH_DEBOUNCE_SECONDS,
            media_delay: MEDIA_WATCH_DEBOUNCE_SECONDS,
            max_delay: WATCH_MAX_DELAY_SECONDS,
            max_paths: WATCH_MAX_PATHS,
            clock: Arc::new(monotonic),
        }
    }
}

#[derive(Debug, Clone)]
struct PendingEvents {
    first_at: f64,
    last_at: f64,
    delay: f64,
    /// None once more than `max_paths` paths arrived: the source gets a full scan.
    paths: Option<BTreeSet<String>>,
}

/// Coalesces watcher events per source; a source is due `delay` seconds after its last event
/// (`media_delay` for phone library paths, `media_store:…`) or `max_delay` after its first one while events keep
/// arriving. Thread-safe.
pub struct ScanDebouncer {
    delay: f64,
    media_delay: f64,
    max_delay: f64,
    max_paths: usize,
    clock: SecondsClock,
    /// Insertion order.
    pending: Mutex<Vec<(String, PendingEvents)>>,
}

impl Default for ScanDebouncer {
    fn default() -> Self {
        Self::new(ScanDebouncerOptions::default())
    }
}

impl ScanDebouncer {
    pub fn new(options: ScanDebouncerOptions) -> Self {
        Self {
            delay: options.delay,
            media_delay: options.media_delay,
            max_delay: options.max_delay,
            max_paths: options.max_paths,
            clock: options.clock,
            pending: Mutex::new(Vec::new()),
        }
    }

    pub fn add(&self, source_id: &str, absolute_path: &str) {
        let now = (self.clock)();
        let mut pending = self.pending.lock();
        let index = match pending.iter().position(|(id, _)| id == source_id) {
            Some(index) => index,
            None => {
                let delay = if absolute_path.starts_with(MEDIA_STORE_PREFIX) {
                    self.media_delay
                } else {
                    self.delay
                };
                pending.push((
                    source_id.to_string(),
                    PendingEvents {
                        first_at: now,
                        last_at: now,
                        delay,
                        paths: Some(BTreeSet::new()),
                    },
                ));
                pending.len() - 1
            }
        };
        let events = &mut pending[index].1;
        events.last_at = now;
        if let Some(paths) = events.paths.as_mut() {
            paths.insert(absolute_path.to_string());
            if paths.len() > self.max_paths {
                events.paths = None;
            }
        }
    }

    /// Pop sources ready to scan: `(source_id, changed paths)`; None paths means a full scan.
    pub fn due(&self) -> Vec<(String, Option<Vec<String>>)> {
        let now = (self.clock)();
        let mut ready = Vec::new();
        let mut pending = self.pending.lock();
        pending.retain(|(source_id, events)| {
            if now - events.last_at >= events.delay || now - events.first_at >= self.max_delay {
                ready.push((
                    source_id.clone(),
                    events.paths.as_ref().map(|paths| paths.iter().cloned().collect()),
                ));
                false
            } else {
                true
            }
        });
        ready
    }

    /// Seconds until the earliest pending source is due (0 when one already is); None when nothing is pending.
    pub fn next_due_in(&self) -> Option<f64> {
        let now = (self.clock)();
        let pending = self.pending.lock();
        pending
            .iter()
            .map(|(_, events)| (events.last_at + events.delay).min(events.first_at + self.max_delay) - now)
            .reduce(f64::min)
            .map(|wait| wait.max(0.0))
    }

    pub fn discard(&self, source_id: &str) {
        self.pending.lock().retain(|(id, _)| id != source_id);
    }
}

// Service ---------------------------------------------------------------------------------------------

/// Optional keyword arguments of `BackupService(...)` with their defaults.
#[derive(Clone)]
pub struct BackupServiceOptions {
    pub ingestion: Option<Arc<dyn BackupIngestionPort>>,
    pub folders: Option<Arc<dyn BackupFolderLookupPort>>,
    pub folder_creator: Option<Arc<dyn FolderCreatorPort>>,
    pub settle_seconds: f64,
    pub wall_clock: SecondsClock,
    pub media: Option<Arc<dyn MediaLibraryPort>>,
    pub media_staging: Option<Arc<dyn MediaStagingPort>>,
    pub media_catalog: Option<Arc<dyn MediaBackupCatalogPort>>,
    pub media_cursor: Option<Arc<dyn MediaStoreCursorPort>>,
    pub seen_buckets: Option<Arc<dyn BackupSeenBucketsPort>>,
    pub assets: Option<Arc<dyn BackupAssetsPort>>,
    pub asset_sources: Option<Arc<dyn AssetSourceRepositoryPort>>,
    pub versions: Option<Arc<dyn PhotoVersionsPort>>,
    pub device_id: Option<DeviceIdResolver>,
    pub notifier: Option<Arc<dyn NotifierPort>>,
    pub reconcile_interval: Duration,
    pub staged: Option<Arc<dyn StagedUploadsPort>>,
    pub staging_budget: Option<Arc<dyn Fn() -> i64 + Send + Sync>>,
    /// Shared spaces a source may back up to.
    pub spaces: SpaceAccess,
}

impl Default for BackupServiceOptions {
    fn default() -> Self {
        Self {
            ingestion: None,
            folders: None,
            folder_creator: None,
            settle_seconds: SETTLE_SECONDS,
            wall_clock: Arc::new(wall_time),
            media: None,
            media_staging: None,
            media_catalog: None,
            media_cursor: None,
            seen_buckets: None,
            assets: None,
            asset_sources: None,
            versions: None,
            device_id: None,
            notifier: None,
            reconcile_interval: RECONCILE_INTERVAL,
            staged: None,
            staging_budget: None,
            spaces: SpaceAccess::default(),
        }
    }
}

/// Errors of a phone sync: bridge failures (permission revoked, bridge down) become a source error; domain
/// errors and the work budget propagate.
enum MediaSyncError {
    Domain(DomainError),
    Bridge(DomainError),
}

impl From<DomainError> for MediaSyncError {
    fn from(err: DomainError) -> Self {
        MediaSyncError::Domain(err)
    }
}

/// Failures while ingesting one file: domain errors keep their code; unreadable content is `source_unreadable`.
enum UploadFailure {
    Domain(DomainError),
    Unreadable,
}

impl From<DomainError> for UploadFailure {
    fn from(err: DomainError) -> Self {
        UploadFailure::Domain(err)
    }
}

impl UploadFailure {
    fn error_code(&self) -> String {
        match self {
            UploadFailure::Domain(err) => truncate_chars(&err.code, 64),
            UploadFailure::Unreadable => "source_unreadable".to_string(),
        }
    }
}

fn new_backup_source(id: String, path: String, label: String, now: DateTime<Utc>) -> BackupSource {
    BackupSource {
        id,
        path,
        label,
        enabled: true,
        created_at: now,
        updated_at: now,
        state: BackupSourceState::Idle,
        files_total: 0,
        files_done: 0,
        files_pending: 0,
        bytes_pending: 0,
        last_scan_at: None,
        error_code: None,
        kind: BackupSourceKind::Folder,
        bucket_id: None,
        since_ms: None,
        bucket_kind: None,
        one_shot: false,
        space_id: PERSONAL_SPACE_ID.to_string(),
    }
}

fn count(counts: &HashMap<String, i64>, state: BackupFileState) -> i64 {
    counts.get(state.as_str()).copied().unwrap_or(0)
}

/// Drive-mode files keep `Respaldo/<source>/<dirs>`; photos follow the date layout (None).
async fn backup_folder_for(
    folders: Option<Arc<dyn BackupFolderLookupPort>>,
    folder_creator: Option<Arc<dyn FolderCreatorPort>>,
    space_id: String,
    label: String,
    relative_dir: Vec<String>,
    mode: AssetMode,
) -> Result<Option<String>, DomainError> {
    let (Some(folders), Some(folder_creator)) = (folders, folder_creator) else {
        return Ok(None);
    };
    if mode == AssetMode::Photos {
        return Ok(None);
    }
    let mut names = vec![BACKUP_ROOT_FOLDER.to_string(), label];
    names.extend(relative_dir.into_iter().filter(|part| !part.is_empty() && part != "."));
    let mut parent_id: Option<String> = None;
    for raw_name in names {
        let mut name = truncate_chars(raw_name.trim(), 255);
        if name.is_empty() {
            name = "_".to_string();
        }
        let existing = match folders.find_child(&space_id, parent_id.as_deref(), &name).await? {
            Some(existing) => existing,
            None => {
                folder_creator
                    .create_folder(CreateFolderCommand {
                        name: name.clone(),
                        parent_id: parent_id.clone(),
                        space_id: Some(space_id.clone()),
                    })
                    .await?
                    .id
            }
        };
        parent_id = Some(existing);
    }
    Ok(parent_id)
}

pub struct BackupService {
    sources: Arc<dyn BackupSourceRepositoryPort>,
    files: Arc<dyn BackupFileStorePort>,
    policy: Arc<dyn BackupPolicyRepositoryPort>,
    suggestions: Arc<dyn BackupSuggestionsPort>,
    scanner: Arc<dyn FolderScannerPort>,
    jobs: Arc<dyn JobQueuePort>,
    job_state: Arc<dyn BackupJobsPort>,
    clock: Arc<dyn ClockPort>,
    data_dir: PathBuf,
    new_id: Arc<dyn Fn() -> String + Send + Sync>,
    ingestion: Option<Arc<dyn BackupIngestionPort>>,
    folders: Option<Arc<dyn BackupFolderLookupPort>>,
    folder_creator: Option<Arc<dyn FolderCreatorPort>>,
    settle_seconds: f64,
    wall_clock: SecondsClock,
    media: Option<Arc<dyn MediaLibraryPort>>,
    media_staging: Option<Arc<dyn MediaStagingPort>>,
    media_catalog: Option<Arc<dyn MediaBackupCatalogPort>>,
    media_cursor: Option<Arc<dyn MediaStoreCursorPort>>,
    seen_buckets: Option<Arc<dyn BackupSeenBucketsPort>>,
    assets: Option<Arc<dyn BackupAssetsPort>>,
    asset_sources: Option<Arc<dyn AssetSourceRepositoryPort>>,
    versions: Option<Arc<dyn PhotoVersionsPort>>,
    device_id: Option<DeviceIdResolver>,
    notifier: Option<Arc<dyn NotifierPort>>,
    reconcile_interval: Duration,
    staged: Option<Arc<dyn StagedUploadsPort>>,
    staging_budget: Option<Arc<dyn Fn() -> i64 + Send + Sync>>,
    spaces: SpaceAccess,
    media_items: Mutex<HashMap<String, MediaItem>>,
    media_lock: tokio::sync::Mutex<()>,
}

impl BackupService {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        sources: Arc<dyn BackupSourceRepositoryPort>,
        files: Arc<dyn BackupFileStorePort>,
        policy: Arc<dyn BackupPolicyRepositoryPort>,
        suggestions: Arc<dyn BackupSuggestionsPort>,
        scanner: Arc<dyn FolderScannerPort>,
        jobs: Arc<dyn JobQueuePort>,
        job_state: Arc<dyn BackupJobsPort>,
        clock: Arc<dyn ClockPort>,
        data_dir: PathBuf,
        new_id: Arc<dyn Fn() -> String + Send + Sync>,
        options: BackupServiceOptions,
    ) -> Self {
        Self {
            sources,
            files,
            policy,
            suggestions,
            scanner,
            jobs,
            job_state,
            clock,
            data_dir,
            new_id,
            ingestion: options.ingestion,
            folders: options.folders,
            folder_creator: options.folder_creator,
            settle_seconds: options.settle_seconds,
            wall_clock: options.wall_clock,
            media: options.media,
            media_staging: options.media_staging,
            media_catalog: options.media_catalog,
            media_cursor: options.media_cursor,
            seen_buckets: options.seen_buckets,
            assets: options.assets,
            asset_sources: options.asset_sources,
            versions: options.versions,
            device_id: options.device_id,
            notifier: options.notifier,
            reconcile_interval: options.reconcile_interval,
            staged: options.staged,
            staging_budget: options.staging_budget,
            spaces: options.spaces,
            media_items: Mutex::new(HashMap::new()),
            media_lock: tokio::sync::Mutex::new(()),
        }
    }

    // Sources -----------------------------------------------------------------------------------------

    pub async fn list_sources(&self) -> Result<Vec<BackupSource>, DomainError> {
        let sources = self.sources.list().await?;
        let policy = self.policy.get().await?;
        let scanning = self.job_state.scanning_source_ids().await?;
        let mut result = Vec::with_capacity(sources.len());
        for source in sources {
            result.push(self.with_progress(source, &policy, &scanning).await?);
        }
        Ok(result)
    }

    pub async fn get_source(&self, source_id: &str) -> Result<BackupSource, DomainError> {
        let source = self.require(source_id).await?;
        let policy = self.policy.get().await?;
        let scanning = self.job_state.scanning_source_ids().await?;
        self.with_progress(source, &policy, &scanning).await
    }

    /// Defaults: `label = None`, `since_ms = None`, `one_shot = False`. `space` is the destination (default: the
    /// personal space); a shared one takes new files only (see [`BackupService::first_since`]).
    pub async fn add_source(
        &self,
        raw_path: &str,
        label: Option<&str>,
        since_ms: Option<i64>,
        one_shot: bool,
        space: Option<&str>,
    ) -> Result<BackupSource, DomainError> {
        if raw_path.is_empty() || raw_path.contains('\0') || raw_path.chars().count() > MAX_PATH_LENGTH {
            return Err(backup_source_invalid("invalid_path"));
        }
        validate_since(since_ms)?;
        let info = self.scanner.inspect(raw_path).map_err(|err| {
            backup_source_invalid(if err.0.contains("absolute") {
                "not_absolute"
            } else {
                "invalid_path"
            })
        })?;
        let space_id = self.spaces.target(space, None).await?;
        let existing = self.sources.list().await?;
        let path = validate_source_path(&info, &self.data_dir, &existing, None)?;
        let now = self.clock.now();
        let label = clean_label(label).unwrap_or_else(|| default_label(&path));
        let mut source = new_backup_source((self.new_id)(), path.to_string_lossy().into_owned(), label, now);
        // A one-time import is for what the folder has now.
        source.since_ms = if one_shot {
            since_ms
        } else {
            self.first_since(since_ms, &space_id)
        };
        source.one_shot = one_shot;
        source.space_id = space_id;
        self.sources.save(&source).await?;
        self.enqueue_scan(&source.id, None, false, false).await?;
        self.get_source(&source.id).await
    }

    /// "Importar una carpeta una vez": scanned once, never watched, removed when its files are in (kept).
    pub async fn import_once(&self, raw_path: &str, label: Option<&str>) -> Result<BackupSource, DomainError> {
        self.add_source(raw_path, label, None, true, None).await
    }

    /// A shared space gets what is new from now on, unless the person named a start point: old photos of a folder are
    /// never shared because its destination was.
    fn first_since(&self, since_ms: Option<i64>, space_id: &str) -> Option<i64> {
        match since_ms {
            None if space_id != PERSONAL_SPACE_ID => Some(self.clock.now().timestamp_millis()),
            since_ms => since_ms,
        }
    }

    /// Back up a MediaStore bucket (Android); its media lands in the photo layout. `space` as in `add_source`.
    pub async fn add_media_source(
        &self,
        bucket_id: &str,
        label: Option<&str>,
        since_ms: Option<i64>,
        space: Option<&str>,
    ) -> Result<BackupSource, DomainError> {
        let Some(media) = self.media.clone() else {
            return Err(backup_source_invalid("media_store_unavailable"));
        };
        let bucket_id = bucket_id.trim().to_string();
        if bucket_id.is_empty() || bucket_id.chars().count() > 64 {
            return Err(backup_source_invalid("invalid_bucket"));
        }
        validate_since(since_ms)?;
        let space_id = self.spaces.target(space, None).await?;
        let buckets = blocking(move || media.buckets()).await??;
        let Some(bucket) = buckets.into_iter().find(|bucket| bucket.bucket_id == bucket_id) else {
            return Err(backup_source_invalid("not_found"));
        };
        let path = format!("{MEDIA_STORE_PREFIX}{bucket_id}");
        if self.sources.list().await?.iter().any(|source| source.path == path) {
            return Err(backup_source_invalid("duplicate"));
        }
        let since_ms = self.first_since(since_ms, &space_id);
        let source = self.create_media_source(&bucket, label, since_ms, space_id).await?;
        self.enqueue_scan(&source.id, None, false, false).await?;
        self.get_source(&source.id).await
    }

    async fn create_media_source(
        &self,
        bucket: &MediaBucket,
        label: Option<&str>,
        since_ms: Option<i64>,
        space_id: String,
    ) -> Result<BackupSource, DomainError> {
        let now = self.clock.now();
        let kind = classify_bucket(&bucket.relative_path, &bucket.name);
        let fallback = if kind == BucketKind::Camera {
            CAMERA_DEFAULT_LABEL
        } else {
            "Fotos"
        };
        let label = clean_label(label)
            .or_else(|| clean_label(Some(&bucket.name)))
            .unwrap_or_else(|| fallback.to_string());
        let mut source = new_backup_source(
            (self.new_id)(),
            format!("{MEDIA_STORE_PREFIX}{}", bucket.bucket_id),
            label,
            now,
        );
        source.kind = BackupSourceKind::MediaStore;
        source.bucket_id = Some(bucket.bucket_id.clone());
        source.since_ms = since_ms;
        source.bucket_kind = Some(kind);
        source.space_id = space_id;
        self.sources.save(&source).await?;
        Ok(source)
    }

    /// `since_ms`: None leaves it; `Some(None)` backs up everything; `Some(Some(ms))` sets it.
    ///
    /// `space` changes the destination of the files that come from now on: what is already saved stays where it is, and
    /// what was waiting still goes where it was going. Only files whose space ended move to the new destination.
    pub async fn update_source(
        &self,
        source_id: &str,
        enabled: Option<bool>,
        label: Option<&str>,
        since_ms: Option<Option<i64>>,
        space: Option<&str>,
    ) -> Result<BackupSource, DomainError> {
        let mut source = self.require(source_id).await?;
        let asked = space.map(str::trim).filter(|space_id| !space_id.is_empty());
        let space_id = match asked.filter(|space_id| *space_id != source.space_id) {
            Some(space_id) => Some(self.spaces.target(Some(space_id), None).await?).filter(|id| *id != source.space_id),
            None => None,
        };
        let mut changed = false;
        let mut enabled_changed = false;
        let mut since_changed = false;
        if let Some(label) = label {
            let Some(cleaned) = clean_label(Some(label)) else {
                return Err(validation_failed("Backup folder label is required", json!({})));
            };
            source.label = cleaned;
            changed = true;
        }
        if let Some(enabled) = enabled.filter(|enabled| *enabled != source.enabled) {
            source.enabled = enabled;
            enabled_changed = true;
            changed = true;
            if enabled {
                source.last_scan_at = None; // changes made while it was off are not in the cursor diff
            }
        }
        if let Some(since_ms) = since_ms.filter(|since_ms| *since_ms != source.since_ms) {
            validate_since(since_ms)?;
            source.since_ms = since_ms;
            source.last_scan_at = None; // re-evaluate every item against the new start point
            since_changed = true;
            changed = true;
        }
        let destination_changed = space_id.is_some();
        let mut ended = None;
        if let Some(space_id) = space_id {
            let closed = self.destination_error(&source.space_id).await? == Some(SPACE_ENDED);
            let previous = std::mem::replace(&mut source.space_id, space_id);
            if closed {
                ended = Some(previous);
            } else if since_ms.is_none() && !source.one_shot {
                source.since_ms = self.first_since(None, &source.space_id).or(source.since_ms);
            }
            changed = true;
        }
        if changed {
            source.updated_at = self.clock.now();
            self.sources.save(&source).await?;
            if let Some(ended) = &ended {
                let destination = source.file_space();
                self.files
                    .adopt_ended(&source.id, Some(ended), destination.as_deref(), source.updated_at)
                    .await?;
            }
            if source.enabled && (enabled_changed || since_changed || destination_changed) {
                self.enqueue_scan(&source.id, None, false, false).await?;
            }
        }
        self.get_source(&source.id).await
    }

    /// Stops backing up the folder. Files already in Bento stay (one-way backup).
    ///
    /// Removing a camera bucket also turns `camera_auto` off, or the next scan would add it back.
    pub async fn remove_source(&self, source_id: &str) -> Result<(), DomainError> {
        let source = self.require(source_id).await?;
        self.sources.delete(source_id).await?;
        if source.kind == BackupSourceKind::MediaStore && source.bucket_kind == Some(BucketKind::Camera) {
            let policy = self.policy.get().await?;
            if policy.camera_auto {
                let mut updated = policy.clone();
                updated.camera_auto = false;
                self.policy.save(&updated).await?;
            }
        }
        Ok(())
    }

    pub async fn request_scan(&self, source_id: &str) -> Result<BackupSource, DomainError> {
        self.require(source_id).await?;
        self.enqueue_scan(source_id, None, true, false).await?;
        self.get_source(source_id).await
    }

    pub async fn suggestions(&self) -> Result<Vec<BackupSuggestion>, DomainError> {
        let port = self.suggestions.clone();
        let items = blocking(move || port.suggestions()).await?;
        let bucket_ids: Vec<String> = items
            .iter()
            .filter_map(|item| item.bucket_id.clone())
            .filter(|bucket_id| !bucket_id.is_empty())
            .collect();
        let Some(seen_buckets) = self.seen_buckets.as_ref() else {
            return Ok(items);
        };
        if bucket_ids.is_empty() {
            return Ok(items);
        }
        let new = seen_buckets.observe(&bucket_ids, self.clock.now()).await?;
        let covered: HashSet<String> = self
            .sources
            .list()
            .await?
            .into_iter()
            .filter_map(|source| source.bucket_id)
            .collect();
        Ok(items
            .into_iter()
            .map(|mut item| {
                item.is_new = item.bucket_id.as_deref().is_some_and(|bucket_id| {
                    !bucket_id.is_empty() && new.contains(bucket_id) && !covered.contains(bucket_id)
                });
                item
            })
            .collect())
    }

    /// "Revisar" done: every bucket listed so far stops being new.
    pub async fn acknowledge_suggestions(&self) -> Result<i64, DomainError> {
        let Some(seen_buckets) = self.seen_buckets.clone() else {
            return Ok(0);
        };
        self.suggestions().await?; // record buckets that were never listed before the acknowledgement
        seen_buckets.acknowledge_all().await
    }

    // Policy ------------------------------------------------------------------------------------------

    pub async fn get_policy(&self) -> Result<BackupPolicy, DomainError> {
        self.policy.get().await
    }

    pub async fn update_policy(&self, changes: UpdatePolicyOptions) -> Result<BackupPolicy, DomainError> {
        let current = self.policy.get().await?;
        if let Some(limit) = changes.bandwidth_limit_kbps {
            if !(0..=MAX_BANDWIDTH_KBPS).contains(&limit) {
                return Err(validation_failed(
                    "Bandwidth limit is out of range",
                    json!({ "minimum": 0, "maximum": MAX_BANDWIDTH_KBPS }),
                ));
            }
        }
        let mut updated = current.clone();
        updated.paused = changes.paused.unwrap_or(current.paused);
        updated.pause_on_battery = changes.pause_on_battery.unwrap_or(current.pause_on_battery);
        updated.bandwidth_limit_kbps = changes.bandwidth_limit_kbps.unwrap_or(current.bandwidth_limit_kbps);
        updated.camera_auto = changes.camera_auto.unwrap_or(current.camera_auto);
        updated.include_videos = changes.include_videos.unwrap_or(current.include_videos);
        self.policy.save(&updated).await?;
        let after = self.policy.get().await?;
        let media_rules_changed =
            after.include_videos != current.include_videos || (after.camera_auto && !current.camera_auto);
        if media_rules_changed {
            // Re-evaluate every phone item (skipped videos, newly wanted camera buckets) on the next scan.
            if let Some(cursor) = self.media_cursor.as_ref() {
                cursor.clear().await?;
            }
            self.enqueue_scans_for_all(Some(BackupSourceKind::MediaStore), false)
                .await?;
        }
        self.resume_if_unpaused(&current, after).await
    }

    pub async fn set_power(&self, on_battery: bool) -> Result<BackupPolicy, DomainError> {
        let current = self.policy.get().await?;
        let mut updated = current.clone();
        updated.on_battery = on_battery;
        self.policy.save(&updated).await?;
        let after = self.policy.get().await?;
        self.resume_if_unpaused(&current, after).await
    }

    async fn resume_if_unpaused(
        &self,
        before: &BackupPolicy,
        after: BackupPolicy,
    ) -> Result<BackupPolicy, DomainError> {
        if before.effective_paused() && !after.effective_paused() {
            self.enqueue_scans_for_all(None, false).await?;
        }
        Ok(after)
    }

    // Jobs --------------------------------------------------------------------------------------------

    /// Defaults: `paths = None`, `retry_failed = False`, `full = False`.
    pub async fn enqueue_scan(
        &self,
        source_id: &str,
        paths: Option<&[String]>,
        retry_failed: bool,
        full: bool,
    ) -> Result<bool, DomainError> {
        if paths.is_none()
            && !retry_failed
            && !full
            && self.job_state.has_waiting(JobType::BackupScan, Some(source_id)).await?
        {
            return Ok(false);
        }
        let mut payload = Map::new();
        payload.insert("source_id".to_string(), json!(source_id));
        payload.insert("retry_failed".to_string(), json!(retry_failed));
        if let Some(paths) = paths {
            let limited: Vec<&String> = paths.iter().take(WATCH_MAX_PATHS).collect();
            payload.insert("paths".to_string(), json!(limited));
        }
        if full {
            payload.insert("full".to_string(), json!(true));
        }
        self.jobs
            .enqueue(
                JobType::BackupScan,
                BACKUP_SCAN_PRIORITY,
                payload,
                EnqueueOptions::default(),
            )
            .await?;
        Ok(true)
    }

    /// Defaults: `kind = None`, `full = False`.
    pub async fn enqueue_scans_for_all(&self, kind: Option<BackupSourceKind>, full: bool) -> Result<i64, DomainError> {
        let mut total = 0;
        for source in self.sources.list().await? {
            if source.enabled && kind.is_none_or(|kind| source.kind == kind) {
                total += i64::from(self.enqueue_scan(&source.id, None, false, full).await?);
            }
        }
        if matches!(kind, None | Some(BackupSourceKind::MediaStore)) && !self.has_media_source().await? {
            total += i64::from(self.enqueue_media_sync().await?);
        }
        Ok(total)
    }

    /// Empty camera roll with `camera_auto`: there is no phone source to watch yet, so the source-less sync scan
    /// (`MEDIA_SYNC_SOURCE_ID`) is watched instead and the first camera photo is picked up as it is taken.
    pub async fn media_sync_watch_needed(&self) -> Result<bool, DomainError> {
        if self.media.is_none() || !self.policy.get().await?.camera_auto {
            return Ok(false);
        }
        Ok(!self.has_media_source().await?)
    }

    async fn has_media_source(&self) -> Result<bool, DomainError> {
        Ok(self
            .sources
            .list()
            .await?
            .iter()
            .any(|source| source.kind == BackupSourceKind::MediaStore))
    }

    /// With `camera_auto` and no phone source yet (empty camera roll), a source-less scan watches for the
    /// first camera bucket.
    async fn enqueue_media_sync(&self) -> Result<bool, DomainError> {
        if self.media.is_none() || !self.policy.get().await?.camera_auto {
            return Ok(false);
        }
        self.enqueue_scan(MEDIA_SYNC_SOURCE_ID, None, false, false).await
    }

    /// Expose failed files as a retryable FAILED `backup_scan` job (retrying it re-queues them).
    pub async fn park_failed_files(&self, source_id: &str) -> Result<bool, DomainError> {
        if self.job_state.has_parked_retry(source_id).await? {
            return Ok(false);
        }
        let payload = object(json!({ "source_id": source_id, "retry_failed": true, "parked": true }));
        let mut job = self
            .jobs
            .enqueue(
                JobType::BackupScan,
                BACKUP_SCAN_PRIORITY,
                payload,
                EnqueueOptions::default(),
            )
            .await?;
        job.status = JobStatus::Failed;
        job.attempts = 0;
        job.error = Some("backup_files_failed".to_string());
        job.updated_at = self.clock.now();
        self.jobs.save(&job).await?;
        Ok(true)
    }

    /// Default: `delay_seconds = 0`.
    pub async fn ensure_upload_job(&self, delay_seconds: f64) -> Result<bool, DomainError> {
        if self.job_state.has_waiting(JobType::BackupUpload, None).await? {
            return Ok(false);
        }
        let payload = with_space(&Map::new(), PERSONAL_SPACE_ID);
        let mut job = self
            .jobs
            .enqueue(
                JobType::BackupUpload,
                BACKUP_UPLOAD_PRIORITY,
                payload,
                EnqueueOptions {
                    asset_id: None,
                    max_attempts: 5,
                },
            )
            .await?;
        if delay_seconds > 0.0 {
            job.run_after = Some(self.clock.now() + Duration::milliseconds((delay_seconds * 1000.0).round() as i64));
            self.jobs.save(&job).await?;
        }
        Ok(true)
    }

    // Worker work -------------------------------------------------------------------------------------

    /// Defaults: `paths = None`, `retry_failed = False`, `full = False`.
    pub async fn scan_source(
        &self,
        source_id: &str,
        paths: Option<&[String]>,
        retry_failed: bool,
        full: bool,
    ) -> Result<ScanSummary, DomainError> {
        if self.policy.get().await?.effective_paused() {
            return Ok(ScanSummary::skipped());
        }
        if source_id == MEDIA_SYNC_SOURCE_ID {
            if self.media.is_none() {
                return Ok(ScanSummary::skipped());
            }
            return self.scan_media(None, false, full).await;
        }
        let Some(source) = self.sources.get(source_id).await?.filter(|source| source.enabled) else {
            return Ok(ScanSummary::skipped());
        };
        if paths.is_none() && self.destination_error(&source.space_id).await?.is_none() {
            // Their space ended, and this source has a destination again (a new one, or the same after joining again).
            self.files
                .adopt_ended(&source.id, None, source.file_space().as_deref(), self.clock.now())
                .await?;
        }
        if source.kind == BackupSourceKind::MediaStore {
            return self.scan_media(Some(source), retry_failed, full).await;
        }
        let root = PathBuf::from(&source.path);
        let scanner = self.scanner.clone();
        let raw = source.path.clone();
        let info = match blocking(move || scanner.inspect(&raw)).await? {
            Ok(info) => info,
            Err(_) => PathInfo {
                path: root.clone(),
                exists: false,
                is_dir: false,
                readable: false,
                is_root: false,
            },
        };
        if !(info.exists && info.is_dir && info.readable) {
            let mut unavailable = source.clone();
            unavailable.error_code = Some("source_unavailable".to_string());
            unavailable.updated_at = self.clock.now();
            self.sources.save(&unavailable).await?;
            return Ok(ScanSummary::skipped());
        }

        let known = self.files.snapshot(source_id).await?;
        let exclude = vec![resolve_lenient(&self.data_dir)];
        let mut changed: Vec<BackupFile> = Vec::new();
        let mut vanished: Vec<String> = Vec::new();
        let mut vanished_prefixes: Vec<String> = Vec::new();
        let now = self.clock.now();

        let consider = |item: &ScannedFile, changed: &mut Vec<BackupFile>| {
            if let Some(row) = decide_file(
                &source,
                known.get(&item.relative_path),
                item,
                folder_skip_reason(&source, item),
                retry_failed,
                now,
                None,
            ) {
                changed.push(row);
            }
        };

        match paths {
            None => {
                let scanner = self.scanner.clone();
                let (scan_root, scan_exclude) = (root.clone(), exclude.clone());
                let mut scanned = blocking(move || scanner.scan(&scan_root, None, &scan_exclude)).await?;
                scanned.sort_by(|a, b| (b.mtime_ns, &b.relative_path).cmp(&(a.mtime_ns, &a.relative_path)));
                for item in &scanned {
                    consider(item, &mut changed);
                }
                let seen: HashSet<&str> = scanned.iter().map(|item| item.relative_path.as_str()).collect();
                vanished = known
                    .keys()
                    .filter(|relative| !seen.contains(relative.as_str()))
                    .cloned()
                    .collect();
                vanished.sort();
            }
            Some(paths) => {
                for absolute in paths {
                    let Some(relative) = self.scanner.relative(&root, absolute) else {
                        continue;
                    };
                    if excluded(&join_posix(&root, &relative), &exclude) {
                        continue;
                    }
                    let scanner = self.scanner.clone();
                    let (stat_root, stat_relative) = (root.clone(), relative.clone());
                    let item = blocking(move || scanner.stat(&stat_root, &stat_relative)).await?;
                    if let Some(item) = item {
                        consider(&item, &mut changed);
                        continue;
                    }
                    let scanner = self.scanner.clone();
                    let (dir_root, dir_relative) = (root.clone(), relative.clone());
                    if blocking(move || scanner.is_directory(&dir_root, &dir_relative)).await? {
                        let scanner = self.scanner.clone();
                        let (scan_root, scan_exclude, start) = (root.clone(), exclude.clone(), relative.clone());
                        let nested =
                            blocking(move || scanner.scan(&scan_root, Some(start.as_str()), &scan_exclude)).await?;
                        for item in &nested {
                            consider(item, &mut changed);
                        }
                    } else {
                        vanished.push(relative.clone());
                        vanished_prefixes.push(relative);
                    }
                }
            }
        }

        if !changed.is_empty() {
            self.files.save_many(&changed).await?;
        }
        let mut removed = 0;
        if !vanished.is_empty() {
            removed = self
                .files
                .delete_paths(source_id, &vanished, &vanished_prefixes)
                .await?;
        }
        let mut source = source.clone();
        source.last_scan_at = Some(now);
        source.error_code = None;
        source.updated_at = now;
        self.sources.save(&source).await?;
        let counts = self.files.counts(source_id).await?;
        if count(&counts, BackupFileState::Pending) > 0 || count(&counts, BackupFileState::Uploading) > 0 {
            // Files for a space that ended wait without a job.
            if self.has_uploadable_files().await? {
                self.ensure_upload_job(0.0).await?;
            }
        } else {
            self.finish_one_shot(&source, &counts).await?;
        }
        Ok(ScanSummary {
            queued: changed
                .iter()
                .filter(|row| row.state == BackupFileState::Pending)
                .count() as i64,
            removed,
            ..ScanSummary::default()
        })
    }

    /// Ingest a batch of pending files; re-enqueues itself while work remains.
    /// Default: `limit = BACKUP_UPLOAD_BATCH`.
    pub async fn upload_pending(&self, limit: i64) -> Result<i64, DomainError> {
        if self.ingestion.is_none() {
            return Err(internal_error("Backup ingestion is not configured"));
        }
        if self.policy.get().await?.effective_paused() {
            return Ok(0);
        }
        let batch = self.files.pending(limit, &self.spaces.writable_shared().await?).await?;
        let sources: HashMap<String, BackupSource> = self
            .sources
            .list()
            .await?
            .into_iter()
            .map(|source| (source.id.clone(), source))
            .collect();
        let policy = self.policy.get().await?;
        let mut processed = 0;
        let mut unsettled = 0;
        let mut failed_sources: BTreeSet<String> = BTreeSet::new();
        let mut touched: BTreeSet<String> = BTreeSet::new();
        let mut staging_full = false;
        for file in &batch {
            let Some(source) = sources.get(&file.source_id).filter(|source| source.enabled) else {
                continue;
            };
            // Bounded runs stop between files; the rest stays pending.
            check_safe_boundary().map_err(DomainError::from)?;
            if self.staging_full().await? {
                staging_full = true;
                break;
            }
            touched.insert(source.id.clone());
            let Some(outcome) = self.upload_one(source, file, &policy).await? else {
                unsettled += 1;
                continue;
            };
            processed += 1;
            if outcome == BackupFileState::Failed {
                failed_sources.insert(source.id.clone());
            }
        }
        for source_id in &failed_sources {
            self.park_failed_files(source_id).await?;
        }
        for source_id in &touched {
            let source = &sources[source_id];
            if source.one_shot {
                let counts = self.files.counts(source_id).await?;
                self.finish_one_shot(source, &counts).await?;
            }
        }
        if !batch.is_empty() && self.has_uploadable_files().await? {
            let delay = if staging_full {
                STAGING_RETRY_SECONDS
            } else if unsettled > 0 && processed == 0 {
                self.settle_seconds
            } else {
                0.0
            };
            self.ensure_upload_job(delay).await?;
        }
        Ok(processed)
    }

    async fn has_uploadable_files(&self) -> Result<bool, DomainError> {
        let open = self.spaces.writable_shared().await?;
        Ok(!self.files.pending(1, &open).await?.is_empty())
    }

    /// Why nothing can be saved to `space_id` now: [`SPACE_ENDED`], or `space_not_ready` while its keys are missing.
    async fn destination_error(&self, space_id: &str) -> Result<Option<&'static str>, DomainError> {
        match self.spaces.require_writable(space_id).await {
            Ok(()) => Ok(None),
            Err(error) if error.code == SPACE_NOT_FOUND => Ok(Some(SPACE_ENDED)),
            Err(error) if error.code == SPACE_NOT_READY => Ok(Some(SPACE_NOT_READY)),
            Err(error) => Err(error),
        }
    }

    /// The space closed while the file was on its way: it waits, like the others that go there.
    fn waits_for_space(file: &BackupFile, failure: &UploadFailure) -> bool {
        let closed = |error: &DomainError| error.code == SPACE_NOT_FOUND || error.code == SPACE_NOT_READY;
        file.space_id.is_some() && matches!(failure, UploadFailure::Domain(error) if closed(error))
    }

    /// Prepared originals wait in the local blob store until they reach Telegram: stop preparing more once they
    /// fill the staging budget (a share of free space), so a big first backup never copies the whole library.
    /// One file always fits when nothing is staged.
    async fn staging_full(&self) -> Result<bool, DomainError> {
        let (Some(staged), Some(budget)) = (self.staged.as_ref(), self.staging_budget.as_ref()) else {
            return Ok(false);
        };
        let staged = staged.staged_bytes().await?;
        Ok(staged > 0 && staged >= budget())
    }

    /// A one-shot import is removed once scanned with nothing left to upload; failures keep it for retry.
    async fn finish_one_shot(&self, source: &BackupSource, counts: &HashMap<String, i64>) -> Result<(), DomainError> {
        if !source.one_shot || source.last_scan_at.is_none() {
            return Ok(());
        }
        let busy: i64 = [
            BackupFileState::Pending,
            BackupFileState::Uploading,
            BackupFileState::Failed,
        ]
        .into_iter()
        .map(|state| count(counts, state))
        .sum();
        if busy == 0 {
            self.sources.delete(&source.id).await?;
        }
        Ok(())
    }

    /// Resulting state, or None when the file is still being written and must wait.
    async fn upload_one(
        &self,
        source: &BackupSource,
        file: &BackupFile,
        policy: &BackupPolicy,
    ) -> Result<Option<BackupFileState>, DomainError> {
        let Some(ingestion) = self.ingestion.clone() else {
            return Err(internal_error("Backup ingestion is not configured"));
        };
        if source.kind == BackupSourceKind::MediaStore {
            let state = self.upload_media(source, file, policy).await?;
            return Ok(Some(state).filter(|state| *state != BackupFileState::Pending));
        }
        let root = PathBuf::from(&source.path);
        let scanner = self.scanner.clone();
        let (stat_root, stat_relative) = (root.clone(), file.relative_path.clone());
        let Some(current) = blocking(move || scanner.stat(&stat_root, &stat_relative)).await? else {
            self.files
                .delete_paths(&source.id, std::slice::from_ref(&file.relative_path), &[])
                .await?;
            return Ok(Some(BackupFileState::Skipped));
        };
        if (self.wall_clock)() - current.mtime_ns as f64 / 1_000_000_000.0 < self.settle_seconds {
            return Ok(None);
        }
        let mut uploading = file.clone();
        uploading.size_bytes = current.size_bytes;
        uploading.mtime_ns = current.mtime_ns;
        uploading.state = BackupFileState::Uploading;
        uploading.error_code = None;
        uploading.updated_at = self.clock.now();
        self.files.save_many(std::slice::from_ref(&uploading)).await?;

        let parts: Vec<String> = file
            .relative_path
            .split('/')
            .filter(|part| !part.is_empty())
            .map(str::to_string)
            .collect();
        let file_name = parts.last().cloned().unwrap_or_default();
        let parent_parts: Vec<String> = parts.iter().take(parts.len().saturating_sub(1)).cloned().collect();

        let outcome: Result<(String, String), UploadFailure> = async {
            let mut known = None;
            if let Some(assets) = self.assets.as_ref() {
                let scanner = self.scanner.clone();
                let (hash_root, hash_relative) = (root.clone(), file.relative_path.clone());
                let sha256 = blocking(move || scanner.sha256(&hash_root, &hash_relative))
                    .await
                    .map_err(|_| UploadFailure::Unreadable)?
                    .map_err(|_| UploadFailure::Unreadable)?;
                known = assets.get_by_sha256_any(&sha256, file.destination()).await?;
            }
            if let Some(known) = known {
                return Ok(self.link_known(&known, AssetSourceKind::FolderBackup, source).await?);
            }
            let mut source_path = root.clone();
            for part in &parts {
                source_path.push(part);
            }
            let resolver: FolderResolver = {
                let folders = self.folders.clone();
                let folder_creator = self.folder_creator.clone();
                let label = source.label.clone();
                let relative_dir = parent_parts.clone();
                let space_id = file.destination().to_string();
                Arc::new(
                    move |mode: AssetMode| -> BoxFuture<'static, Result<Option<String>, DomainError>> {
                        let (folders, folder_creator) = (folders.clone(), folder_creator.clone());
                        let (label, relative_dir, space_id) = (label.clone(), relative_dir.clone(), space_id.clone());
                        Box::pin(backup_folder_for(
                            folders,
                            folder_creator,
                            space_id,
                            label,
                            relative_dir,
                            mode,
                        ))
                    },
                )
            };
            let result = ingestion
                .upload_file(UploadedAssetFile {
                    source_path,
                    original_filename: file_name.clone(),
                    declared_mime_type: None,
                    folder_id: None,
                    mode: None,
                    allow_duplicate: true,
                    // Drive-mode files keep `Respaldo/<source>/<dirs>`; photos follow the date layout (AUTO).
                    folder_resolver: Some(resolver),
                    origin: AssetOrigin::Device,
                    mediastore_taken_ms: None,
                    file_mtime: Some(datetime_from_ns(current.mtime_ns)),
                    width: None,
                    height: None,
                    duration_ms: None,
                    source: Some(self.asset_source("", AssetSourceKind::FolderBackup, source).await?),
                    placement: None,
                    sidecar_taken_ms: None,
                    sidecar_gps: None,
                    space_id: Some(file.destination().to_string()),
                })
                .await?;
            Ok(self.ingested(&result, AssetSourceKind::FolderBackup, source).await?)
        }
        .await;

        let (asset_id, sha256) = match outcome {
            Ok(done) => done,
            Err(failure) if Self::waits_for_space(file, &failure) => {
                let mut waiting = uploading.clone();
                waiting.state = BackupFileState::Pending;
                self.files.save_many(std::slice::from_ref(&waiting)).await?;
                return Ok(None);
            }
            Err(failure) => {
                let mut failed = uploading.clone();
                failed.state = BackupFileState::Failed;
                failed.error_code = Some(failure.error_code());
                self.files.save_many(std::slice::from_ref(&failed)).await?;
                return Ok(Some(BackupFileState::Failed));
            }
        };
        // The row keeps the stat taken before ingestion, so a file edited meanwhile is picked up by the next scan.
        let mut done = uploading;
        done.state = BackupFileState::Done;
        done.sha256 = Some(sha256);
        done.asset_id = Some(asset_id);
        done.updated_at = self.clock.now();
        self.files.save_many(std::slice::from_ref(&done)).await?;
        Ok(Some(BackupFileState::Done))
    }

    /// Drive-mode folder for a backed-up file (`Respaldo/<source label>/<dirs>`), or None for photos.
    pub async fn folder_for(
        &self,
        source: &BackupSource,
        relative_dir: &[String],
        mode: AssetMode,
    ) -> Result<Option<String>, DomainError> {
        backup_folder_for(
            self.folders.clone(),
            self.folder_creator.clone(),
            source.space_id.clone(),
            source.label.clone(),
            relative_dir.to_vec(),
            mode,
        )
        .await
    }

    // Dedupe and sources --------------------------------------------------------------------------------

    async fn current_device_id(&self) -> Result<String, DomainError> {
        let resolved = match self.device_id.as_ref() {
            Some(resolver) => resolver().await?,
            None => None,
        };
        Ok(resolved
            .filter(|device_id| !device_id.is_empty())
            .unwrap_or_else(|| LOCAL_DEVICE_ID.to_string()))
    }

    async fn asset_source(
        &self,
        asset_id: &str,
        kind: AssetSourceKind,
        source: &BackupSource,
    ) -> Result<AssetSource, DomainError> {
        Ok(AssetSource {
            asset_id: asset_id.to_string(),
            device_id: self.current_device_id().await?,
            kind,
            label: Some(source.label.clone()).filter(|label| !label.is_empty()),
            bucket_kind: source.bucket_kind,
            added_at: self.clock.now(),
        })
    }

    /// Same bytes already in the vault: a live asset gains this source; a trashed one is only linked
    /// (backup never restores a deliberate delete, nor duplicates it).
    async fn link_known(
        &self,
        known: &Asset,
        kind: AssetSourceKind,
        source: &BackupSource,
    ) -> Result<(String, String), DomainError> {
        if !known.is_deleted() {
            if let Some(asset_sources) = self.asset_sources.as_ref() {
                asset_sources
                    .add(&self.asset_source(&known.id, kind, source).await?)
                    .await?;
            }
        }
        Ok((known.id.clone(), known.metadata.sha256.clone()))
    }

    async fn ingested(
        &self,
        result: &UploadAssetResult,
        kind: AssetSourceKind,
        source: &BackupSource,
    ) -> Result<(String, String), DomainError> {
        if result.duplicate && !result.asset.is_deleted() {
            if let Some(asset_sources) = self.asset_sources.as_ref() {
                asset_sources
                    .add(&self.asset_source(&result.asset.id, kind, source).await?)
                    .await?;
            }
        }
        Ok((result.asset.id.clone(), result.asset.metadata.sha256.clone()))
    }

    // Phone media (MediaStore) ------------------------------------------------------------------------

    /// One sync covers every phone source: the generation diff is volume-wide, not per bucket.
    async fn scan_media(
        &self,
        source: Option<BackupSource>,
        retry_failed: bool,
        full: bool,
    ) -> Result<ScanSummary, DomainError> {
        if self.media.is_none() || source.as_ref().is_some_and(|source| source.bucket_id.is_none()) {
            if let Some(source) = source.as_ref() {
                self.mark_unavailable(source).await?;
            }
            return Ok(ScanSummary::skipped());
        }
        let mut summary = {
            let _guard = self.media_lock.lock().await;
            match self.sync_media(full).await {
                Ok(summary) => summary,
                Err(MediaSyncError::Domain(err)) => return Err(err),
                Err(MediaSyncError::Bridge(err)) => {
                    // Bridge failures (permission revoked) surface as a source error.
                    tracing::warn!(code = %err.code, "phone media sync failed");
                    if let Some(source) = source.as_ref() {
                        self.mark_unavailable(source).await?;
                    }
                    return Ok(ScanSummary::skipped());
                }
            }
        };
        if let Some(source) = source.as_ref().filter(|_| retry_failed) {
            let requeued = self.files.requeue_failed(&source.id, self.clock.now()).await?;
            summary.queued += requeued;
        }
        if self.has_uploadable_files().await? {
            self.ensure_upload_job(0.0).await?;
        }
        Ok(summary)
    }

    async fn mark_unavailable(&self, source: &BackupSource) -> Result<(), DomainError> {
        let mut unavailable = source.clone();
        unavailable.error_code = Some("source_unavailable".to_string());
        unavailable.updated_at = self.clock.now();
        self.sources.save(&unavailable).await
    }

    fn require_media(&self) -> Result<Arc<dyn MediaLibraryPort>, DomainError> {
        self.media
            .clone()
            .ok_or_else(|| internal_error("Phone media library is not configured"))
    }

    async fn bridge_changes(&self, since: i64) -> Result<MediaChanges, MediaSyncError> {
        let media = self.require_media()?;
        blocking(move || media.changes(since))
            .await
            .map_err(MediaSyncError::Bridge)?
            .map_err(MediaSyncError::Bridge)
    }

    async fn bridge_buckets(&self) -> Result<Vec<MediaBucket>, MediaSyncError> {
        let media = self.require_media()?;
        blocking(move || media.buckets())
            .await
            .map_err(MediaSyncError::Bridge)?
            .map_err(MediaSyncError::Bridge)
    }

    async fn bridge_scan(&self, bucket_id: &str) -> Result<Vec<MediaItem>, DomainError> {
        let media = self.require_media()?;
        let bucket_id = bucket_id.to_string();
        blocking(move || media.scan(&bucket_id).collect::<Result<Vec<MediaItem>, DomainError>>()).await?
    }

    async fn sync_media(&self, full: bool) -> Result<ScanSummary, MediaSyncError> {
        let media = self.require_media()?;
        let policy = self.policy.get().await?;
        let now = self.clock.now();
        let access_media = media.clone();
        let access = blocking(move || access_media.access())
            .await
            .map_err(MediaSyncError::Bridge)?
            .map_err(MediaSyncError::Bridge)?;
        let fingerprint = access_fingerprint(access.full, access.partial, access.location);
        let cursor = match self.media_cursor.as_ref() {
            Some(port) => port.get().await?,
            None => None,
        };
        let first = self
            .bridge_changes(cursor.as_ref().map(|(_, generation)| *generation).unwrap_or(0))
            .await?;
        let state = match self.media_cursor.as_ref() {
            Some(port) => port.reconcile_state().await?,
            None => MediaReconcileState {
                last_full_at: None,
                access: None,
            },
        };
        let full = needs_full_reconcile(
            full,
            cursor.as_ref(),
            &first.volume_version,
            &state,
            &fingerprint,
            now,
            self.reconcile_interval,
        );
        let (mut queued, mut removed) = (0_i64, 0_i64);
        let Some((_, cursor_generation)) = cursor.clone().filter(|_| !full) else {
            let buckets = self.bridge_buckets().await?;
            self.auto_camera(&policy, &buckets).await?;
            let same_volume = cursor
                .as_ref()
                .is_some_and(|(volume, _)| *volume == first.volume_version);
            let mut generation = if same_volume { first.generation } else { 0 };
            for source in self.media_sources(true).await? {
                let (q, r, top) = self
                    .reconcile_bucket(&source, &policy)
                    .await
                    .map_err(MediaSyncError::Bridge)?;
                queued += q;
                removed += r;
                generation = generation.max(top);
            }
            if let Some(port) = self.media_cursor.as_ref() {
                port.save(&first.volume_version, generation, now).await?;
                port.mark_reconciled(now, &fingerprint).await?;
            }
            return Ok(ScanSummary {
                queued,
                removed,
                skipped: false,
                full: true,
            });
        };

        let mut page = first.clone();
        let mut since = cursor_generation;
        for _ in 0..MAX_CHANGE_PAGES {
            self.auto_camera_from_items(&policy, &page.items).await?;
            let (q, r) = self.apply_changes(&page, &policy).await?;
            queued += q;
            removed += r;
            if let Some(port) = self.media_cursor.as_ref() {
                port.save(&page.volume_version, page.generation, self.clock.now())
                    .await?;
            }
            if page.items.is_empty() || page.generation <= since {
                break;
            }
            // The cursor is saved per page; a bounded run resumes from here.
            check_safe_boundary().map_err(DomainError::from)?;
            since = page.generation;
            page = self.bridge_changes(since).await?;
            if page.volume_version != first.volume_version {
                break; // next sync sees the new version and reconciles in full
            }
        }
        // Sources never scanned (just added, re-enabled, start point changed): their bucket in full.
        for source in self.media_sources(true).await? {
            if source.last_scan_at.is_none() {
                let (q, r, _top) = self
                    .reconcile_bucket(&source, &policy)
                    .await
                    .map_err(MediaSyncError::Bridge)?;
                queued += q;
                removed += r;
            }
        }
        Ok(ScanSummary {
            queued,
            removed,
            ..ScanSummary::default()
        })
    }

    /// Default: `enabled_only` is keyword-only and always passed.
    async fn media_sources(&self, enabled_only: bool) -> Result<Vec<BackupSource>, DomainError> {
        Ok(self
            .sources
            .list()
            .await?
            .into_iter()
            .filter(|source| {
                source.kind == BackupSourceKind::MediaStore
                    && source
                        .bucket_id
                        .as_deref()
                        .is_some_and(|bucket_id| !bucket_id.is_empty())
                    && (source.enabled || !enabled_only)
            })
            .collect())
    }

    /// `camera_auto`: every camera bucket without a source gets one, enabled.
    async fn auto_camera(
        &self,
        policy: &BackupPolicy,
        buckets: &[MediaBucket],
    ) -> Result<Vec<BackupSource>, DomainError> {
        if !policy.camera_auto {
            return Ok(Vec::new());
        }
        let mut covered: HashSet<String> = self
            .media_sources(false)
            .await?
            .into_iter()
            .filter_map(|source| source.bucket_id)
            .collect();
        let mut created = Vec::new();
        for bucket in buckets {
            if covered.contains(&bucket.bucket_id)
                || classify_bucket(&bucket.relative_path, &bucket.name) != BucketKind::Camera
            {
                continue;
            }
            created.push(
                self.create_media_source(bucket, None, None, PERSONAL_SPACE_ID.to_string())
                    .await?,
            );
            covered.insert(bucket.bucket_id.clone());
        }
        Ok(created)
    }

    async fn auto_camera_from_items(&self, policy: &BackupPolicy, items: &[MediaItem]) -> Result<(), MediaSyncError> {
        if !policy.camera_auto || items.is_empty() {
            return Ok(());
        }
        let covered: HashSet<String> = self
            .media_sources(false)
            .await?
            .into_iter()
            .filter_map(|source| source.bucket_id)
            .collect();
        let new_camera = items.iter().any(|item| {
            !item.bucket_id.is_empty()
                && !covered.contains(&item.bucket_id)
                && classify_bucket(&item.relative_path, "") == BucketKind::Camera
        });
        if new_camera {
            let buckets = self.bridge_buckets().await?;
            self.auto_camera(policy, &buckets).await?;
        }
        Ok(())
    }

    /// Full listing of one bucket: `(queued, removed, highest generation seen)`.
    async fn reconcile_bucket(
        &self,
        source: &BackupSource,
        policy: &BackupPolicy,
    ) -> Result<(i64, i64, i64), DomainError> {
        let bucket_id = source.bucket_id.clone().unwrap_or_default();
        let mut items = self.bridge_scan(&bucket_id).await?;
        items.sort_by(|a, b| {
            let key = |item: &MediaItem| {
                (
                    match item.date_taken_ms {
                        Some(taken) if taken != 0 => taken,
                        _ => item.date_modified_s.unwrap_or(0) * 1000,
                    },
                    item.media_id.clone(),
                )
            };
            key(b).cmp(&key(a))
        });
        {
            let mut cache = self.media_items.lock();
            for item in &items {
                cache.insert(item.media_id.clone(), item.clone());
            }
        }
        let known = self.files.snapshot(&source.id).await?;
        let by_key: HashMap<&str, &BackupFile> = known
            .values()
            .filter_map(|file| {
                file.source_key
                    .as_deref()
                    .filter(|key| !key.is_empty())
                    .map(|key| (key, file))
            })
            .collect();
        let now = self.clock.now();
        let mut changed: Vec<BackupFile> = Vec::new();
        let mut stale_paths: Vec<String> = Vec::new();
        for item in &items {
            let mut existing = by_key.get(item.media_id.as_str()).copied();
            let relative = media_relative_path(item);
            if let Some(row) = existing {
                if row.relative_path != relative && row.state != BackupFileState::Freed {
                    stale_paths.push(row.relative_path.clone());
                    existing = None;
                }
            }
            if let Some(row) = self.media_row(source, item, existing, policy, now) {
                changed.push(row);
            }
        }
        let seen: HashSet<&str> = items.iter().map(|item| item.media_id.as_str()).collect();
        let mut vanished: Vec<String> = known
            .values()
            .filter(|file| {
                !file.source_key.as_deref().is_some_and(|key| seen.contains(key))
                    && file.state != BackupFileState::Freed
            })
            .map(|file| file.relative_path.clone())
            .collect();
        vanished.sort();
        if !changed.is_empty() {
            self.files.save_many(&changed).await?;
        }
        let mut removed = 0;
        if !vanished.is_empty() || !stale_paths.is_empty() {
            vanished.extend(stale_paths);
            removed = self.files.delete_paths(&source.id, &vanished, &[]).await?;
        }
        let mut scanned = source.clone();
        scanned.last_scan_at = Some(now);
        scanned.error_code = None;
        scanned.updated_at = now;
        self.sources.save(&scanned).await?;
        let top = items.iter().map(|item| item.generation).max().unwrap_or(0);
        let queued = changed
            .iter()
            .filter(|row| row.state == BackupFileState::Pending)
            .count() as i64;
        Ok((queued, removed, top))
    }

    async fn apply_changes(&self, page: &MediaChanges, policy: &BackupPolicy) -> Result<(i64, i64), DomainError> {
        let sources = self.media_sources(false).await?;
        let by_bucket: HashMap<&str, &BackupSource> = sources
            .iter()
            .filter_map(|source| source.bucket_id.as_deref().map(|bucket_id| (bucket_id, source)))
            .collect();
        let source_ids: Vec<String> = sources.iter().map(|source| source.id.clone()).collect();
        let mut removed = 0;
        if !page.deleted_ids.is_empty() {
            removed += self.files.delete_source_keys(&source_ids, &page.deleted_ids).await?;
        }
        if page.items.is_empty() {
            return Ok((0, removed));
        }
        let keys: Vec<String> = page.items.iter().map(|item| item.media_id.clone()).collect();
        let mut rows: HashMap<String, Vec<BackupFile>> = HashMap::new();
        for row in self.files.by_source_keys(&source_ids, &keys).await? {
            rows.entry(row.source_key.clone().unwrap_or_default())
                .or_default()
                .push(row);
        }
        let now = self.clock.now();
        let mut changed: Vec<BackupFile> = Vec::new();
        // Source id -> paths of moved or renamed items, in first-seen order.
        let mut stale: Vec<(String, Vec<String>)> = Vec::new();
        for item in &page.items {
            self.media_items.lock().insert(item.media_id.clone(), item.clone());
            let target = by_bucket.get(item.bucket_id.as_str()).copied();
            let relative = media_relative_path(item);
            let mut existing: Option<&BackupFile> = None;
            for row in rows.get(&item.media_id).map(Vec::as_slice).unwrap_or_default() {
                if target.is_some_and(|target| row.source_id == target.id) && row.relative_path == relative {
                    existing = Some(row);
                } else if row.state != BackupFileState::Freed {
                    match stale.iter_mut().find(|(source_id, _)| *source_id == row.source_id) {
                        Some((_, paths)) => paths.push(row.relative_path.clone()),
                        None => stale.push((row.source_id.clone(), vec![row.relative_path.clone()])),
                    }
                }
            }
            let Some(target) = target.filter(|target| target.enabled) else {
                continue;
            };
            if let Some(decided) = self.media_row(target, item, existing, policy, now) {
                changed.push(decided);
            }
        }
        for (source_id, paths) in &stale {
            removed += self.files.delete_paths(source_id, paths, &[]).await?;
        }
        if !changed.is_empty() {
            self.files.save_many(&changed).await?;
        }
        let queued = changed
            .iter()
            .filter(|row| row.state == BackupFileState::Pending)
            .count() as i64;
        Ok((queued, removed))
    }

    fn media_row(
        &self,
        source: &BackupSource,
        item: &MediaItem,
        existing: Option<&BackupFile>,
        policy: &BackupPolicy,
        now: DateTime<Utc>,
    ) -> Option<BackupFile> {
        decide_file(
            source,
            existing,
            &ScannedFile {
                relative_path: media_relative_path(item),
                size_bytes: item.size_bytes,
                mtime_ns: item.change_token(),
            },
            media_skip_reason(source, item, policy),
            false,
            now,
            Some(&item.media_id),
        )
    }

    /// One read per item: the fd is copied into staging while hashed. Known bytes are linked (no upload);
    /// otherwise the staged file is ingested local-first (`origin=device`) into the photo layout. An in-place
    /// phone edit (same MediaStore id, new bytes) replaces the previous asset (D4).
    async fn upload_media(
        &self,
        source: &BackupSource,
        file: &BackupFile,
        policy: &BackupPolicy,
    ) -> Result<BackupFileState, DomainError> {
        let Some(ingestion) = self.ingestion.clone() else {
            return Err(internal_error("Backup ingestion is not configured"));
        };
        let (Some(media), Some(staging), Some(source_key)) =
            (self.media.clone(), self.media_staging.clone(), file.source_key.clone())
        else {
            let mut failed = file.clone();
            failed.state = BackupFileState::Failed;
            failed.error_code = Some("source_unavailable".to_string());
            self.files.save_many(std::slice::from_ref(&failed)).await?;
            return Ok(BackupFileState::Failed);
        };
        let Some(item) = self.media_item(source, &source_key).await? else {
            self.files
                .delete_paths(&source.id, std::slice::from_ref(&file.relative_path), &[])
                .await?;
            return Ok(BackupFileState::Skipped);
        };
        let skip_reason =
            media_skip_reason(source, &item, policy).filter(|reason| !keeps_destination(source, Some(file), reason));
        if let Some(reason) = skip_reason {
            let mut skipped = file.clone();
            skipped.state = BackupFileState::Skipped;
            skipped.error_code = Some(reason.to_string());
            skipped.updated_at = self.clock.now();
            self.files.save_many(std::slice::from_ref(&skipped)).await?;
            return Ok(BackupFileState::Skipped);
        }
        let mut uploading = file.clone();
        uploading.size_bytes = item.size_bytes;
        uploading.mtime_ns = item.change_token();
        uploading.state = BackupFileState::Uploading;
        uploading.error_code = None;
        uploading.updated_at = self.clock.now();
        self.files.save_many(std::slice::from_ref(&uploading)).await?;
        let require_original = self.location_access().await;

        let outcome: Result<(String, String), UploadFailure> = async {
            let stage_item = item.clone();
            let (staged, sha256) = blocking(move || -> Result<(PathBuf, String), ()> {
                let mut stream = media.open(&stage_item, require_original).map_err(|_| ())?;
                staging
                    .stage_hashing(&mut *stream, &stage_item.display_name)
                    .map_err(|_| ())
            })
            .await
            .map_err(|_| UploadFailure::Unreadable)?
            .map_err(|_| UploadFailure::Unreadable)?;
            let ingested: Result<((String, String), Option<Asset>), DomainError> = async {
                let known = match self.assets.as_ref() {
                    Some(assets) => assets.get_by_sha256_any(&sha256, file.destination()).await?,
                    None => None,
                };
                if let Some(known) = known {
                    let linked = self.link_known(&known, AssetSourceKind::PhoneFolder, source).await?;
                    let new_asset = if known.is_deleted() { None } else { Some(known) };
                    return Ok((linked, new_asset));
                }
                let result = ingestion
                    .upload_file(UploadedAssetFile {
                        source_path: staged.clone(),
                        original_filename: item.display_name.clone(),
                        declared_mime_type: Some(item.mime_type.clone()),
                        folder_id: None,
                        mode: None,
                        allow_duplicate: true,
                        folder_resolver: None,
                        origin: AssetOrigin::Device,
                        mediastore_taken_ms: item.date_taken_ms,
                        file_mtime: None,
                        width: item.width,
                        height: item.height,
                        duration_ms: item.duration_ms,
                        source: Some(self.asset_source("", AssetSourceKind::PhoneFolder, source).await?),
                        placement: Some(Placement::Auto),
                        sidecar_taken_ms: None,
                        sidecar_gps: None,
                        space_id: Some(file.destination().to_string()),
                    })
                    .await?;
                let linked = self.ingested(&result, AssetSourceKind::PhoneFolder, source).await?;
                let new_asset = if result.asset.is_deleted() {
                    None
                } else {
                    Some(result.asset.clone())
                };
                Ok((linked, new_asset))
            }
            .await;
            // `finally`: the staged copy never outlives the attempt.
            let _ = std::fs::remove_file(&staged);
            let (linked, new_asset) = ingested?;
            if let Some(new_asset) = new_asset {
                self.replace_edited(file, &new_asset).await?;
            }
            Ok(linked)
        }
        .await;

        let (asset_id, sha256) = match outcome {
            Ok(done) => done,
            Err(failure) if Self::waits_for_space(file, &failure) => {
                let mut waiting = uploading.clone();
                waiting.state = BackupFileState::Pending;
                self.files.save_many(std::slice::from_ref(&waiting)).await?;
                return Ok(BackupFileState::Pending);
            }
            Err(failure) => {
                let mut failed = uploading.clone();
                failed.state = BackupFileState::Failed;
                failed.error_code = Some(failure.error_code());
                self.files.save_many(std::slice::from_ref(&failed)).await?;
                return Ok(BackupFileState::Failed);
            }
        };
        let mut done = uploading;
        done.state = BackupFileState::Done;
        done.sha256 = Some(sha256);
        done.asset_id = Some(asset_id);
        done.updated_at = self.clock.now();
        self.files.save_many(std::slice::from_ref(&done)).await?;
        Ok(BackupFileState::Done)
    }

    /// D4: the row backed up `file.asset_id` before; the phone now has different bytes under the same id.
    async fn replace_edited(&self, file: &BackupFile, new_asset: &Asset) -> Result<(), DomainError> {
        let (Some(versions), Some(assets)) = (self.versions.as_ref(), self.assets.as_ref()) else {
            return Ok(());
        };
        let Some(old_id) = file
            .asset_id
            .as_deref()
            .filter(|id| !id.is_empty() && *id != new_asset.id)
        else {
            return Ok(());
        };
        if file
            .sha256
            .as_deref()
            .is_some_and(|sha256| sha256 == new_asset.metadata.sha256)
        {
            return Ok(());
        }
        // A version of another space stays there: the destination changed between the two.
        let replaceable = |old: &Asset| !old.is_deleted() && old.space_id == new_asset.space_id;
        let Some(old) = assets.get(old_id).await?.filter(replaceable) else {
            return Ok(());
        };
        versions.replace_with_edit(&old, new_asset).await?;
        Ok(())
    }

    async fn media_item(&self, source: &BackupSource, media_id: &str) -> Result<Option<MediaItem>, DomainError> {
        let in_bucket = |item: &MediaItem| source.bucket_id.as_deref() == Some(item.bucket_id.as_str());
        let cached = self.media_items.lock().get(media_id).cloned();
        if let Some(item) = cached.as_ref().filter(|item| in_bucket(item)) {
            return Ok(Some(item.clone()));
        }
        let (Some(_), Some(bucket_id)) = (self.media.as_ref(), source.bucket_id.as_deref()) else {
            return Ok(None);
        };
        let scanned = self.bridge_scan(bucket_id).await?;
        let mut cache = self.media_items.lock();
        for item in scanned {
            cache.insert(item.media_id.clone(), item);
        }
        Ok(cache.get(media_id).filter(|item| in_bucket(item)).cloned())
    }

    async fn location_access(&self) -> bool {
        let Some(media) = self.media.clone() else {
            return false;
        };
        blocking(move || media.access().map(|access| access.location).unwrap_or(false))
            .await
            .unwrap_or(false)
    }

    /// Phone originals whose upload is verified: remote copy confirmed and sha256 equal to the local hash. The copy may
    /// be in a shared space while this device has it mounted; once it ends, what was only there no longer counts.
    pub async fn free_up_space_preview(&self, source_id: Option<&str>) -> Result<FreeUpSpacePreview, DomainError> {
        let (Some(media), Some(_)) = (self.media.clone(), self.media_catalog.as_ref()) else {
            return Ok(FreeUpSpacePreview { items: Vec::new() });
        };
        let source_ids = self.media_source_ids(source_id).await?;
        let candidates = self.verified_media_files(&source_ids).await?;
        let media_ids: Vec<String> = candidates
            .iter()
            .map(|file| file.source_key.clone().unwrap_or_default())
            .collect();
        let present = blocking(move || media.existing(&media_ids)).await??;
        Ok(FreeUpSpacePreview {
            items: candidates
                .into_iter()
                .filter(|file| file.source_key.as_deref().is_some_and(|key| present.contains(key)))
                .map(|file| FreeUpSpaceItem {
                    asset_id: file.asset_id.clone().unwrap_or_default(),
                    media_id: file.source_key.clone().unwrap_or_default(),
                    size_bytes: file.size_bytes,
                })
                .collect(),
        })
    }

    /// Kotlin deleted these originals through `MediaStore.createDeleteRequest`; assets and thumbnails stay.
    pub async fn free_up_space_confirm(&self, media_ids: &[String]) -> Result<i64, DomainError> {
        let Some(catalog) = self.media_catalog.clone() else {
            return Ok(0);
        };
        if media_ids.is_empty() {
            return Ok(0);
        }
        // Only verified items count: an id that was not uploaded and verified is ignored. (They are gone from
        // MediaStore by now, so presence is not checked here.)
        let source_ids = self.media_source_ids(None).await?;
        let verified: HashSet<String> = self
            .verified_media_files(&source_ids)
            .await?
            .into_iter()
            .filter_map(|file| file.source_key)
            .collect();
        let accepted: Vec<String> = media_ids
            .iter()
            .filter(|media_id| verified.contains(*media_id))
            .cloned()
            .collect();
        catalog.mark_freed(&source_ids, &accepted).await
    }

    async fn verified_media_files(&self, source_ids: &[String]) -> Result<Vec<BackupFile>, DomainError> {
        let Some(catalog) = self.media_catalog.as_ref() else {
            return Ok(Vec::new());
        };
        let files = catalog.done_media_files(source_ids).await?;
        let asset_ids: Vec<String> = files
            .iter()
            .filter_map(|file| file.asset_id.clone().filter(|id| !id.is_empty()))
            .collect::<BTreeSet<String>>()
            .into_iter()
            .collect();
        let verified = catalog
            .verified_originals(&asset_ids, &self.spaces.scope(Some(ALL_SPACES), true).await?)
            .await?;
        Ok(files
            .into_iter()
            .filter(|file| {
                match (
                    file.asset_id.as_deref(),
                    file.source_key.as_deref(),
                    file.sha256.as_deref(),
                ) {
                    (Some(asset_id), Some(key), Some(sha256))
                        if !asset_id.is_empty() && !key.is_empty() && !sha256.is_empty() =>
                    {
                        verified.get(asset_id).map(String::as_str) == Some(sha256)
                    }
                    _ => false,
                }
            })
            .collect())
    }

    pub async fn media_summary(&self) -> Result<MediaSummary, DomainError> {
        let today = Utc.from_utc_datetime(&self.clock.now().date_naive().and_time(NaiveTime::MIN));
        let (uploaded_today, last_backup_at) = match self.media_catalog.as_ref() {
            Some(catalog) => catalog.summary(today).await?,
            None => (0, None),
        };
        let access = match self.media.clone() {
            Some(media) => blocking(move || media.access()).await.ok().and_then(Result::ok),
            None => None,
        };
        Ok(MediaSummary {
            uploaded_today,
            last_backup_at,
            partial_access: access.as_ref().is_some_and(|access| access.partial && !access.full),
            location_access: self.media.is_none() || access.as_ref().is_some_and(|access| access.location),
        })
    }

    pub async fn pending_files(&self) -> Result<i64, DomainError> {
        let mut total = 0;
        for source in self.sources.list().await? {
            if source.enabled && self.destination_error(&source.space_id).await?.is_none() {
                let counts = self.files.counts(&source.id).await?;
                total += count(&counts, BackupFileState::Pending) + count(&counts, BackupFileState::Uploading);
            }
        }
        Ok(total)
    }

    async fn media_source_ids(&self, source_id: Option<&str>) -> Result<Vec<String>, DomainError> {
        let mut sources: Vec<BackupSource> = self
            .sources
            .list()
            .await?
            .into_iter()
            .filter(|source| source.kind == BackupSourceKind::MediaStore)
            .collect();
        if let Some(source_id) = source_id {
            sources.retain(|source| source.id == source_id);
            if sources.is_empty() {
                return Err(backup_source_not_found_error(source_id));
            }
        }
        Ok(sources.into_iter().map(|source| source.id).collect())
    }

    // Helpers -----------------------------------------------------------------------------------------

    async fn require(&self, source_id: &str) -> Result<BackupSource, DomainError> {
        self.sources
            .get(source_id)
            .await?
            .ok_or_else(|| backup_source_not_found_error(source_id))
    }

    async fn with_progress(
        &self,
        source: BackupSource,
        policy: &BackupPolicy,
        scanning: &HashSet<String>,
    ) -> Result<BackupSource, DomainError> {
        let counts = self.files.counts(&source.id).await?;
        // SKIPPED rows (videos off, before the start point) are neither done nor part of the total.
        let done = count(&counts, BackupFileState::Done) + count(&counts, BackupFileState::Freed);
        let pending = count(&counts, BackupFileState::Pending) + count(&counts, BackupFileState::Uploading);
        let total: i64 = ALL_FILE_STATES
            .into_iter()
            .filter(|state| *state != BackupFileState::Skipped)
            .map(|state| count(&counts, state))
            .sum();
        let closed = self.destination_error(&source.space_id).await?;
        let state = if !source.enabled || policy.effective_paused() || closed.is_some() {
            BackupSourceState::Paused
        } else if source.error_code.as_deref().is_some_and(|code| !code.is_empty()) {
            BackupSourceState::Error
        } else if scanning.contains(&source.id) {
            BackupSourceState::Scanning
        } else if pending > 0 {
            BackupSourceState::Uploading
        } else {
            BackupSourceState::Idle
        };
        let mut source = source;
        if let Some(code) = closed {
            source.error_code = Some(code.to_string());
        }
        source.state = state;
        source.files_total = total;
        source.files_done = done;
        source.files_pending = pending;
        source.bytes_pending = counts.get("bytes_pending").copied().unwrap_or(0);
        Ok(source)
    }
}

fn validate_since(since_ms: Option<i64>) -> Result<(), DomainError> {
    match since_ms {
        Some(since_ms) if since_ms < 0 => Err(validation_failed(
            "Backup start point is out of range",
            json!({ "minimum": 0 }),
        )),
        _ => Ok(()),
    }
}

fn clean_label(label: Option<&str>) -> Option<String> {
    let label = label?;
    let replaced = label.replace(['/', '\\'], " ");
    let cleaned = truncate_chars(
        &replaced.split_whitespace().collect::<Vec<&str>>().join(" "),
        MAX_LABEL_LENGTH,
    );
    if cleaned.is_empty() { None } else { Some(cleaned) }
}

fn excluded(path: &Path, exclude: &[PathBuf]) -> bool {
    exclude.iter().any(|item| path == item || is_relative_to(path, item))
}

/// `root / relative` for a POSIX relative path.
fn join_posix(root: &Path, relative: &str) -> PathBuf {
    let mut path = root.to_path_buf();
    for part in relative.split('/').filter(|part| !part.is_empty()) {
        path.push(part);
    }
    path
}

fn media_relative_path(item: &MediaItem) -> String {
    let cleaned = item.display_name.replace('/', "_").replace('\0', "");
    let name = cleaned.trim();
    let name = if name.is_empty() { item.media_id.as_str() } else { name };
    truncate_chars(name, MAX_LABEL_LENGTH)
}

/// `datetime.fromtimestamp(mtime_ns / 1e9, tz=UTC)`.
fn datetime_from_ns(mtime_ns: i64) -> DateTime<Utc> {
    Utc.timestamp_nanos(mtime_ns)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::photo_placement::test_fakes::{Clock, PhotoOptions, Sources as AssetSources, at, photo};
    use bento_domain::backup::{BackupSuggestion, MediaAccess};
    use bento_domain::jobs::Job;
    use sha2::{Digest, Sha256};
    use std::io::Read;

    fn now() -> DateTime<Utc> {
        at(2026, 1, 1, 0, 0)
    }

    fn source(path: &str, source_id: &str) -> BackupSource {
        let label = Path::new(path)
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        new_backup_source(source_id.to_string(), path.to_string(), label, now())
    }

    fn file(state: BackupFileState) -> BackupFile {
        BackupFile {
            source_id: "s".to_string(),
            relative_path: "a.txt".to_string(),
            size_bytes: 10,
            mtime_ns: 100,
            state,
            updated_at: now(),
            sha256: None,
            asset_id: None,
            error_code: None,
            source_key: None,
            space_id: None,
        }
    }

    fn scanned(relative_path: &str, size_bytes: i64, mtime_ns: i64) -> ScannedFile {
        ScannedFile {
            relative_path: relative_path.to_string(),
            size_bytes,
            mtime_ns,
        }
    }

    fn policy(camera_auto: bool, include_videos: bool) -> BackupPolicy {
        BackupPolicy {
            paused: false,
            pause_on_battery: true,
            bandwidth_limit_kbps: 0,
            on_battery: false,
            camera_auto,
            include_videos,
        }
    }

    fn info(path: &Path, exists: bool, is_dir: bool, readable: bool, is_root: bool) -> PathInfo {
        PathInfo {
            path: path.to_path_buf(),
            exists,
            is_dir,
            readable,
            is_root,
        }
    }

    fn reason(err: DomainError) -> String {
        assert_eq!(err.code, "backup_source_invalid");
        err.details["reason"].as_str().unwrap_or_default().to_string()
    }

    #[test]
    fn hostile_backup_source_paths_are_rejected() {
        let tmp = tempfile::tempdir().unwrap();
        let base = std::fs::canonicalize(tmp.path()).unwrap();
        let data_dir = base.join("bento-data");
        std::fs::create_dir_all(data_dir.join("uploads")).unwrap();
        let photos = base.join("Fotos");
        std::fs::create_dir_all(photos.join("2024")).unwrap();
        let existing = vec![source(&photos.to_string_lossy(), "bsrc_1")];

        let check = |info: PathInfo, existing: &[BackupSource]| {
            reason(validate_source_path(&info, &data_dir, existing, None).unwrap_err())
        };
        assert_eq!(
            check(info(&base.join("missing"), false, false, false, false), &[]),
            "not_found"
        );
        assert_eq!(
            check(info(&base.join("file.txt"), true, false, false, false), &[]),
            "not_directory"
        );
        assert_eq!(
            check(info(Path::new("/"), true, true, true, true), &[]),
            "filesystem_root"
        );
        assert_eq!(
            check(info(&base.join("locked"), true, true, false, false), &[]),
            "not_readable"
        );
        assert_eq!(check(info(&data_dir, true, true, true, false), &[]), "inside_data_dir");
        assert_eq!(
            check(info(&data_dir.join("uploads"), true, true, true, false), &[]),
            "inside_data_dir"
        );
        assert_eq!(check(info(&photos, true, true, true, false), &existing), "duplicate");
        assert_eq!(
            check(info(&photos.join("2024"), true, true, true, false), &existing),
            "overlap"
        );
        assert_eq!(check(info(&base, true, true, true, false), &existing), "overlap");

        let accepted = validate_source_path(&info(&photos, true, true, true, false), &data_dir, &[], None).unwrap();
        assert_eq!(accepted, photos);
        // The source being edited does not collide with itself.
        let same = validate_source_path(
            &info(&photos, true, true, true, false),
            &data_dir,
            &existing,
            Some("bsrc_1"),
        );
        assert_eq!(same.unwrap(), photos);
    }

    #[test]
    fn labels_are_cleaned_and_defaulted() {
        assert_eq!(default_label(Path::new("/home/ana/Fotos")), "Fotos");
        assert_eq!(default_label(Path::new("/")), "/");
        assert_eq!(
            clean_label(Some("  Viaje / 2024\\ fotos ")).as_deref(),
            Some("Viaje 2024 fotos")
        );
        assert_eq!(clean_label(Some(" / ")), None);
        assert_eq!(clean_label(None), None);
        assert_eq!(
            clean_label(Some(&"x".repeat(300))).map(|label| label.len()),
            Some(MAX_LABEL_LENGTH)
        );
    }

    #[test]
    fn needs_upload_by_size_mtime_and_failed_retry() {
        let mut done = file(BackupFileState::Done);
        done.sha256 = Some("0".repeat(64));
        done.asset_id = Some("asset_1".to_string());
        let failed = file(BackupFileState::Failed);
        assert!(needs_upload(None, &scanned("a.txt", 10, 100), false));
        assert!(!needs_upload(Some(&done), &scanned("a.txt", 10, 100), true));
        assert!(needs_upload(Some(&done), &scanned("a.txt", 11, 100), false));
        assert!(needs_upload(Some(&done), &scanned("a.txt", 10, 101), false));
        assert!(!needs_upload(Some(&failed), &scanned("a.txt", 10, 100), false));
        assert!(needs_upload(Some(&failed), &scanned("a.txt", 10, 100), true));
    }

    struct FakeSeconds(Mutex<f64>);

    impl FakeSeconds {
        fn new() -> Arc<Self> {
            Arc::new(Self(Mutex::new(1000.0)))
        }

        fn advance(&self, seconds: f64) {
            *self.0.lock() += seconds;
        }

        fn clock(self: &Arc<Self>) -> SecondsClock {
            let me = self.clone();
            Arc::new(move || *me.0.lock())
        }
    }

    fn debouncer(clock: &Arc<FakeSeconds>, media_delay: f64, max_delay: f64) -> ScanDebouncer {
        ScanDebouncer::new(ScanDebouncerOptions {
            delay: 2.0,
            media_delay,
            max_delay,
            max_paths: 3,
            clock: clock.clock(),
        })
    }

    fn due(source_id: &str, paths: &[&str]) -> (String, Option<Vec<String>>) {
        (
            source_id.to_string(),
            Some(paths.iter().map(|path| path.to_string()).collect()),
        )
    }

    #[test]
    fn debouncer_waits_two_seconds_after_the_last_event() {
        let clock = FakeSeconds::new();
        let debouncer = debouncer(&clock, MEDIA_WATCH_DEBOUNCE_SECONDS, 30.0);
        debouncer.add("s1", "/data/a.jpg");
        clock.advance(1.5);
        debouncer.add("s1", "/data/b.jpg");
        debouncer.add("s1", "/data/a.jpg");
        clock.advance(1.9);
        assert!(debouncer.due().is_empty());
        clock.advance(0.2);
        assert_eq!(debouncer.due(), vec![due("s1", &["/data/a.jpg", "/data/b.jpg"])]);
        assert!(debouncer.due().is_empty());
    }

    #[test]
    fn debouncer_waits_less_for_phone_library_changes() {
        let clock = FakeSeconds::new();
        let debouncer = debouncer(&clock, 0.5, 30.0);
        debouncer.add("cam", "media_store:cam");
        debouncer.add("folder", "/data/a.jpg");
        clock.advance(0.6);
        assert_eq!(debouncer.due(), vec![due("cam", &["media_store:cam"])]);
        clock.advance(1.5);
        assert_eq!(debouncer.due(), vec![due("folder", &["/data/a.jpg"])]);
    }

    #[test]
    fn debouncer_says_when_the_next_source_is_due() {
        let clock = FakeSeconds::new();
        let debouncer = debouncer(&clock, 0.5, 2.5);
        assert_eq!(debouncer.next_due_in(), None);
        debouncer.add("folder", "/data/a.jpg");
        debouncer.add("cam", "media_store:cam");
        assert!((debouncer.next_due_in().unwrap() - 0.5).abs() < 1e-9);
        clock.advance(0.7);
        assert_eq!(debouncer.next_due_in(), Some(0.0));
        debouncer.due();
        clock.advance(0.3);
        debouncer.add("folder", "/data/b.jpg"); // a busy folder is still due max_delay after its first event
        assert!((debouncer.next_due_in().unwrap() - 1.5).abs() < 1e-9);
    }

    #[test]
    fn debouncer_flushes_busy_sources_and_overflows_to_a_full_scan() {
        let clock = FakeSeconds::new();
        let debouncer = debouncer(&clock, MEDIA_WATCH_DEBOUNCE_SECONDS, 10.0);
        for index in 0..12 {
            debouncer.add("busy", &format!("/data/{index}.jpg"));
            clock.advance(1.0);
        }
        assert_eq!(debouncer.due(), vec![("busy".to_string(), None)]);
        debouncer.add("gone", "/x");
        debouncer.discard("gone");
        clock.advance(5.0);
        assert!(debouncer.due().is_empty());
    }

    fn media_item(
        media_id: &str,
        mime_type: &str,
        date_taken_ms: Option<i64>,
        date_modified_s: Option<i64>,
    ) -> MediaItem {
        MediaItem {
            media_id: media_id.to_string(),
            uri: format!("content://media/external/images/media/{media_id}"),
            bucket_id: "cam".to_string(),
            display_name: "IMG_1.jpg".to_string(),
            mime_type: mime_type.to_string(),
            size_bytes: 10,
            generation: 5,
            date_taken_ms,
            date_modified_s,
            width: None,
            height: None,
            duration_ms: None,
            relative_path: String::new(),
        }
    }

    #[test]
    fn media_skip_reasons_follow_since_and_videos() {
        let folder = source("/x", "bsrc_1");
        let photo_item = media_item("1", "image/jpeg", Some(2_000), Some(1));
        assert_eq!(media_skip_reason(&folder, &photo_item, &policy(true, true)), None);
        let video = media_item("1", "video/mp4", Some(2_000), Some(1));
        assert_eq!(
            media_skip_reason(&folder, &video, &policy(true, false)),
            Some(SKIP_VIDEOS)
        );
        let mut since = new_backup_source("s".to_string(), "media_store:cam".to_string(), "C".to_string(), now());
        since.since_ms = Some(3_000);
        assert_eq!(
            media_skip_reason(&since, &photo_item, &policy(true, true)),
            Some(SKIP_BEFORE_SINCE)
        );
        let later = media_item("1", "image/jpeg", Some(4_000), Some(1));
        assert_eq!(media_skip_reason(&since, &later, &policy(true, true)), None);
        // No taken date: the modification time decides.
        let modified = media_item("1", "image/jpeg", None, Some(5));
        assert_eq!(media_skip_reason(&since, &modified, &policy(true, true)), None);
        assert_eq!(
            folder_skip_reason(&since, &scanned("a.jpg", 1, 2_000 * 1_000_000)),
            Some(SKIP_BEFORE_SINCE)
        );
        assert_eq!(
            folder_skip_reason(&since, &scanned("a.jpg", 1, 4_000 * 1_000_000)),
            None
        );
    }

    #[test]
    fn decide_file_skips_revives_and_keeps_previous_asset_for_edits() {
        let folder = source("/x", "bsrc_1");
        let item = scanned("a.jpg", 10, 100);
        let skipped = decide_file(&folder, None, &item, Some(SKIP_VIDEOS), false, now(), Some("1")).unwrap();
        assert_eq!(skipped.state, BackupFileState::Skipped);
        assert_eq!(skipped.error_code.as_deref(), Some(SKIP_VIDEOS));
        assert_eq!(
            decide_file(&folder, Some(&skipped), &item, Some(SKIP_VIDEOS), false, now(), None),
            None
        );
        let revived = decide_file(&folder, Some(&skipped), &item, None, false, now(), Some("1")).unwrap();
        assert_eq!(revived.state, BackupFileState::Pending);

        let done = BackupFile {
            source_id: "s".to_string(),
            relative_path: "a.jpg".to_string(),
            size_bytes: 10,
            mtime_ns: 100,
            state: BackupFileState::Done,
            updated_at: now(),
            sha256: Some("a".repeat(64)),
            asset_id: Some("asset_1".to_string()),
            error_code: None,
            source_key: Some("1".to_string()),
            space_id: None,
        };
        assert_eq!(
            decide_file(&folder, Some(&done), &item, Some(SKIP_BEFORE_SINCE), false, now(), None),
            None
        );
        assert_eq!(decide_file(&folder, Some(&done), &item, None, false, now(), None), None);
        let edited = decide_file(
            &folder,
            Some(&done),
            &scanned("a.jpg", 12, 101),
            None,
            false,
            now(),
            Some("1"),
        )
        .unwrap();
        assert_eq!(edited.state, BackupFileState::Pending);
        assert_eq!(edited.asset_id.as_deref(), Some("asset_1"));
        assert_eq!(edited.sha256, Some("a".repeat(64)));
        let mut freed = done.clone();
        freed.state = BackupFileState::Freed;
        assert_eq!(
            decide_file(
                &folder,
                Some(&freed),
                &scanned("a.jpg", 12, 101),
                None,
                false,
                now(),
                None
            ),
            None
        );
    }

    #[test]
    fn full_reconcile_rules() {
        let fresh = MediaReconcileState {
            last_full_at: Some(now()),
            access: Some("101".to_string()),
        };
        let later = now() + Duration::hours(1);
        let cursor = ("v1".to_string(), 10);
        let old_cursor = ("v0".to_string(), 10);
        let check = |requested: bool, cursor: Option<&(String, i64)>, state: &MediaReconcileState, at| {
            needs_full_reconcile(requested, cursor, "v1", state, "101", at, RECONCILE_INTERVAL)
        };
        assert!(!check(false, Some(&cursor), &fresh, later));
        assert!(check(true, Some(&cursor), &fresh, later));
        assert!(check(false, None, &fresh, later));
        assert!(check(false, Some(&old_cursor), &fresh, later));
        let changed_access = MediaReconcileState {
            last_full_at: Some(now()),
            access: Some("100".to_string()),
        };
        assert!(check(false, Some(&cursor), &changed_access, later));
        let never = MediaReconcileState {
            last_full_at: None,
            access: Some("101".to_string()),
        };
        assert!(check(false, Some(&cursor), &never, later));
        assert!(check(false, Some(&cursor), &fresh, now() + Duration::hours(12)));
        assert_eq!(access_fingerprint(true, false, true), "101");
    }

    // Phone backup through `BackupService` with in-memory ports: classification, camera auto, start point,
    // videos, incremental generation diff with full reconcile, single-read dedupe, and D4 edits.

    fn media_now() -> DateTime<Utc> {
        at(2026, 11, 29, 12, 0)
    }

    #[derive(Default)]
    struct Sources {
        items: Mutex<std::collections::BTreeMap<String, BackupSource>>,
    }

    impl Sources {
        fn list_now(&self) -> Vec<BackupSource> {
            self.items.lock().values().cloned().collect()
        }
    }

    #[async_trait]
    impl BackupSourceRepositoryPort for Sources {
        async fn list(&self) -> Result<Vec<BackupSource>, DomainError> {
            Ok(self.list_now())
        }

        async fn get(&self, source_id: &str) -> Result<Option<BackupSource>, DomainError> {
            Ok(self.items.lock().get(source_id).cloned())
        }

        async fn save(&self, source: &BackupSource) -> Result<(), DomainError> {
            self.items.lock().insert(source.id.clone(), source.clone());
            Ok(())
        }

        async fn delete(&self, source_id: &str) -> Result<(), DomainError> {
            self.items.lock().remove(source_id);
            Ok(())
        }
    }

    #[derive(Default)]
    struct Files {
        /// Insertion-ordered rows keyed by `(source_id, relative_path)`.
        rows: Mutex<Vec<BackupFile>>,
    }

    impl Files {
        fn by_key(&self) -> HashMap<String, BackupFile> {
            self.rows
                .lock()
                .iter()
                .map(|row| (row.source_key.clone().unwrap_or_default(), row.clone()))
                .collect()
        }
    }

    #[async_trait]
    impl BackupFileStorePort for Files {
        async fn pending(&self, limit: i64, open: &[String]) -> Result<Vec<BackupFile>, DomainError> {
            Ok(self
                .rows
                .lock()
                .iter()
                .filter(|row| matches!(row.state, BackupFileState::Pending | BackupFileState::Uploading))
                .filter(|row| row.space_id.as_ref().is_none_or(|space_id| open.contains(space_id)))
                .take(limit as usize)
                .cloned()
                .collect())
        }

        async fn counts(&self, source_id: &str) -> Result<HashMap<String, i64>, DomainError> {
            let mut result: HashMap<String, i64> = ALL_FILE_STATES
                .into_iter()
                .map(|state| (state.as_str().to_string(), 0))
                .collect();
            for row in self.rows.lock().iter().filter(|row| row.source_id == source_id) {
                *result.entry(row.state.as_str().to_string()).or_default() += 1;
            }
            result.insert("bytes_pending".to_string(), 0);
            Ok(result)
        }

        async fn snapshot(&self, source_id: &str) -> Result<HashMap<String, BackupFile>, DomainError> {
            Ok(self
                .rows
                .lock()
                .iter()
                .filter(|row| row.source_id == source_id)
                .map(|row| (row.relative_path.clone(), row.clone()))
                .collect())
        }

        async fn save_many(&self, files: &[BackupFile]) -> Result<(), DomainError> {
            let mut rows = self.rows.lock();
            for file in files {
                match rows
                    .iter_mut()
                    .find(|row| row.source_id == file.source_id && row.relative_path == file.relative_path)
                {
                    Some(row) => *row = file.clone(),
                    None => rows.push(file.clone()),
                }
            }
            Ok(())
        }

        async fn delete_paths(
            &self,
            source_id: &str,
            relative_paths: &[String],
            _prefixes: &[String],
        ) -> Result<i64, DomainError> {
            let mut rows = self.rows.lock();
            let before = rows.len();
            rows.retain(|row| !(row.source_id == source_id && relative_paths.contains(&row.relative_path)));
            Ok((before - rows.len()) as i64)
        }

        async fn by_source_keys(&self, source_ids: &[String], keys: &[String]) -> Result<Vec<BackupFile>, DomainError> {
            Ok(self
                .rows
                .lock()
                .iter()
                .filter(|row| {
                    source_ids.contains(&row.source_id) && row.source_key.as_ref().is_some_and(|key| keys.contains(key))
                })
                .cloned()
                .collect())
        }

        async fn delete_source_keys(&self, source_ids: &[String], keys: &[String]) -> Result<i64, DomainError> {
            let mut rows = self.rows.lock();
            let before = rows.len();
            rows.retain(|row| {
                !(source_ids.contains(&row.source_id)
                    && row.source_key.as_ref().is_some_and(|key| keys.contains(key))
                    && row.state != BackupFileState::Freed)
            });
            Ok((before - rows.len()) as i64)
        }

        async fn requeue_failed(&self, source_id: &str, at: DateTime<Utc>) -> Result<i64, DomainError> {
            let mut count = 0;
            for row in self.rows.lock().iter_mut() {
                if row.source_id == source_id && row.state == BackupFileState::Failed {
                    row.state = BackupFileState::Pending;
                    row.error_code = None;
                    row.updated_at = at;
                    count += 1;
                }
            }
            Ok(count)
        }

        async fn adopt_ended(
            &self,
            source_id: &str,
            ended: Option<&str>,
            destination: Option<&str>,
            at: DateTime<Utc>,
        ) -> Result<i64, DomainError> {
            let mut count = 0;
            for row in self.rows.lock().iter_mut().filter(|row| row.source_id == source_id) {
                let lost = row.state == BackupFileState::Skipped && row.error_code.as_deref() == Some(SPACE_ENDED);
                let waiting = row.is_open() && ended.is_some() && row.space_id.as_deref() == ended;
                if lost || waiting {
                    row.state = BackupFileState::Pending;
                    row.error_code = None;
                    row.space_id = destination.map(str::to_string);
                    row.updated_at = at;
                    count += 1;
                }
            }
            Ok(count)
        }
    }

    struct Policy {
        value: Mutex<BackupPolicy>,
    }

    #[async_trait]
    impl BackupPolicyRepositoryPort for Policy {
        async fn get(&self) -> Result<BackupPolicy, DomainError> {
            Ok(self.value.lock().clone())
        }

        async fn save(&self, policy: &BackupPolicy) -> Result<(), DomainError> {
            *self.value.lock() = policy.clone();
            Ok(())
        }
    }

    #[derive(Default)]
    struct Jobs {
        enqueued: Mutex<Vec<Map<String, Value>>>,
    }

    fn job(type_: JobType, priority: i64, payload: Map<String, Value>, max_attempts: i64) -> Job {
        Job {
            id: "job_1".to_string(),
            type_,
            status: JobStatus::Queued,
            priority,
            payload,
            attempts: 0,
            max_attempts,
            created_at: media_now(),
            updated_at: media_now(),
            asset_id: None,
            locked_by: None,
            locked_at: None,
            run_after: None,
            error: None,
            abandoned: 0,
        }
    }

    #[async_trait]
    impl JobQueuePort for Jobs {
        async fn enqueue(
            &self,
            type_: JobType,
            priority: i64,
            payload: Map<String, Value>,
            options: EnqueueOptions,
        ) -> Result<Job, DomainError> {
            let mut entry = payload.clone();
            entry.insert("type".to_string(), json!(type_.as_str()));
            self.enqueued.lock().push(entry);
            Ok(job(type_, priority, payload, options.max_attempts))
        }

        async fn get(&self, _job_id: &str) -> Result<Option<Job>, DomainError> {
            Ok(None)
        }

        async fn save(&self, _job: &Job) -> Result<(), DomainError> {
            Ok(())
        }

        async fn list(&self, _cursor: Option<&str>, _limit: i64) -> Result<(Vec<Job>, Option<String>), DomainError> {
            Ok((Vec::new(), None))
        }

        async fn claim_next(
            &self,
            _worker_id: &str,
            _options: bento_ports::jobs::ClaimOptions,
        ) -> Result<Option<Job>, DomainError> {
            Ok(None)
        }

        async fn release_abandoned(&self, _worker_id: &str) -> Result<Vec<Job>, DomainError> {
            Ok(Vec::new())
        }
    }

    struct JobState;

    #[async_trait]
    impl BackupJobsPort for JobState {
        async fn has_waiting(&self, _type_: JobType, _source_id: Option<&str>) -> Result<bool, DomainError> {
            Ok(false)
        }

        async fn has_parked_retry(&self, _source_id: &str) -> Result<bool, DomainError> {
            Ok(true)
        }

        async fn scanning_source_ids(&self) -> Result<HashSet<String>, DomainError> {
            Ok(HashSet::new())
        }
    }

    struct Cursor {
        row: Mutex<Option<(String, i64)>>,
        state: Mutex<MediaReconcileState>,
    }

    impl Default for Cursor {
        fn default() -> Self {
            Self {
                row: Mutex::new(None),
                state: Mutex::new(MediaReconcileState {
                    last_full_at: None,
                    access: None,
                }),
            }
        }
    }

    #[async_trait]
    impl MediaStoreCursorPort for Cursor {
        async fn get(&self) -> Result<Option<(String, i64)>, DomainError> {
            Ok(self.row.lock().clone())
        }

        async fn save(&self, volume: &str, generation: i64, _at: DateTime<Utc>) -> Result<(), DomainError> {
            *self.row.lock() = Some((volume.to_string(), generation));
            Ok(())
        }

        async fn clear(&self) -> Result<(), DomainError> {
            *self.row.lock() = None;
            Ok(())
        }

        async fn reconcile_state(&self) -> Result<MediaReconcileState, DomainError> {
            Ok(self.state.lock().clone())
        }

        async fn mark_reconciled(&self, at: DateTime<Utc>, access: &str) -> Result<(), DomainError> {
            *self.state.lock() = MediaReconcileState {
                last_full_at: Some(at),
                access: Some(access.to_string()),
            };
            Ok(())
        }
    }

    struct LibraryState {
        /// `(bucket_id, name, relative_path)` in insertion order.
        buckets_meta: Vec<(String, String, String)>,
        items: Vec<(MediaItem, Vec<u8>)>,
        volume: String,
        generation: i64,
        calls: Vec<String>,
        access: MediaAccess,
    }

    /// MediaLibraryPort over in-memory items; `changes` pages by generation like the Kotlin bridge.
    struct Library {
        state: Mutex<LibraryState>,
    }

    impl Library {
        fn new() -> Arc<Self> {
            Arc::new(Self {
                state: Mutex::new(LibraryState {
                    buckets_meta: vec![
                        ("cam".to_string(), "Camera".to_string(), "DCIM/Camera/".to_string()),
                        (
                            "wa".to_string(),
                            "WhatsApp Images".to_string(),
                            "Android/media/com.whatsapp/WhatsApp/Media/WhatsApp Images/".to_string(),
                        ),
                    ],
                    items: Vec::new(),
                    volume: "v1".to_string(),
                    generation: 0,
                    calls: Vec::new(),
                    access: MediaAccess {
                        full: true,
                        partial: false,
                        location: true,
                    },
                }),
            })
        }

        fn add(&self, bucket: &str, name: &str, content: &[u8], mime: &str, taken_ms: i64) -> String {
            let mut state = self.state.lock();
            state.generation += 1;
            let media_id = (100 + state.items.len() + 1).to_string();
            let relative_path = state
                .buckets_meta
                .iter()
                .find(|(id, _, _)| id == bucket)
                .map(|(_, _, path)| path.clone())
                .unwrap_or_default();
            let item = MediaItem {
                media_id: media_id.clone(),
                uri: format!("content://media/external/images/media/{media_id}"),
                bucket_id: bucket.to_string(),
                display_name: name.to_string(),
                mime_type: mime.to_string(),
                size_bytes: content.len() as i64,
                generation: state.generation,
                date_taken_ms: Some(taken_ms),
                date_modified_s: None,
                width: None,
                height: None,
                duration_ms: None,
                relative_path,
            };
            state.items.push((item, content.to_vec()));
            media_id
        }

        fn photo(&self, bucket: &str, name: &str, content: &[u8]) -> String {
            self.add(bucket, name, content, "image/jpeg", 1_000)
        }

        fn edit(&self, media_id: &str, content: &[u8]) {
            let mut state = self.state.lock();
            state.generation += 1;
            let generation = state.generation;
            if let Some((item, bytes)) = state.items.iter_mut().find(|(item, _)| item.media_id == media_id) {
                item.generation = generation;
                item.size_bytes = content.len() as i64;
                *bytes = content.to_vec();
            }
        }

        fn calls(&self) -> Vec<String> {
            self.state.lock().calls.clone()
        }
    }

    impl MediaLibraryPort for Library {
        fn access(&self) -> Result<MediaAccess, DomainError> {
            Ok(self.state.lock().access.clone())
        }

        fn buckets(&self) -> Result<Vec<MediaBucket>, DomainError> {
            let mut state = self.state.lock();
            state.calls.push("buckets".to_string());
            Ok(state
                .buckets_meta
                .iter()
                .map(|(bucket_id, name, path)| {
                    let in_bucket = state.items.iter().filter(|(item, _)| &item.bucket_id == bucket_id);
                    MediaBucket {
                        bucket_id: bucket_id.clone(),
                        name: name.clone(),
                        relative_path: path.clone(),
                        count: in_bucket.clone().count() as i64,
                        video_count: 0,
                        size_bytes: in_bucket.map(|(_, bytes)| bytes.len() as i64).sum(),
                    }
                })
                .collect())
        }

        fn scan<'a>(&'a self, bucket_id: &str) -> bento_ports::backup::MediaItemIter<'a> {
            let mut state = self.state.lock();
            state.calls.push(format!("scan:{bucket_id}"));
            let items: Vec<Result<MediaItem, DomainError>> = state
                .items
                .iter()
                .filter(|(item, _)| item.bucket_id == bucket_id)
                .map(|(item, _)| Ok(item.clone()))
                .collect();
            Box::new(items.into_iter())
        }

        fn changes(&self, since_generation: i64) -> Result<MediaChanges, DomainError> {
            let mut state = self.state.lock();
            state.calls.push(format!("changes:{since_generation}"));
            let mut changed: Vec<MediaItem> = state
                .items
                .iter()
                .filter(|(item, _)| item.generation > since_generation)
                .map(|(item, _)| item.clone())
                .collect();
            changed.sort_by_key(|item| item.generation);
            changed.truncate(2);
            let top = changed
                .iter()
                .map(|item| item.generation)
                .max()
                .unwrap_or(since_generation);
            Ok(MediaChanges {
                generation: top,
                volume_version: state.volume.clone(),
                items: changed,
                deleted_ids: Vec::new(),
            })
        }

        fn existing(&self, media_ids: &[String]) -> Result<HashSet<String>, DomainError> {
            let state = self.state.lock();
            Ok(media_ids
                .iter()
                .filter(|media_id| state.items.iter().any(|(item, _)| &item.media_id == *media_id))
                .cloned()
                .collect())
        }

        fn open(&self, item: &MediaItem, _require_original: bool) -> Result<Box<dyn MediaRead>, DomainError> {
            let mut state = self.state.lock();
            state.calls.push(format!("open:{}", item.media_id));
            let bytes = state
                .items
                .iter()
                .find(|(candidate, _)| candidate.media_id == item.media_id)
                .map(|(_, bytes)| bytes.clone())
                .unwrap_or_default();
            Ok(Box::new(std::io::Cursor::new(bytes)))
        }
    }

    struct Staging {
        root: PathBuf,
    }

    impl MediaStagingPort for Staging {
        fn stage_hashing(&self, stream: &mut dyn MediaRead, filename: &str) -> std::io::Result<(PathBuf, String)> {
            let mut data = Vec::new();
            stream.read_to_end(&mut data)?;
            let path = self.root.join(format!("staged-{filename}"));
            std::fs::write(&path, &data)?;
            Ok((path, sha256_hex(&data)))
        }
    }

    fn sha256_hex(data: &[u8]) -> String {
        hex::encode(Sha256::digest(data))
    }

    fn stored_asset(asset_id: &str, sha256: &str, deleted: bool) -> Asset {
        let mut asset = photo(asset_id, media_now(), PhotoOptions::default());
        asset.metadata.sha256 = sha256.to_string();
        if deleted {
            asset.deleted_at = Some(media_now());
        }
        asset
    }

    #[derive(Default)]
    struct Assets {
        by_id: Mutex<std::collections::BTreeMap<String, Asset>>,
    }

    #[async_trait]
    impl BackupAssetsPort for Assets {
        async fn get(&self, asset_id: &str) -> Result<Option<Asset>, DomainError> {
            Ok(self.by_id.lock().get(asset_id).cloned())
        }

        async fn get_by_sha256_any(&self, sha256: &str, space_id: &str) -> Result<Option<Asset>, DomainError> {
            let by_id = self.by_id.lock();
            let matches: Vec<&Asset> = by_id
                .values()
                .filter(|asset| asset.metadata.sha256 == sha256 && asset.space_id == space_id)
                .collect();
            Ok(matches
                .iter()
                .find(|asset| !asset.is_deleted())
                .or_else(|| matches.first())
                .map(|asset| (*asset).clone()))
        }
    }

    /// What the fake ingestion saw of each `UploadedAssetFile`.
    #[derive(Debug, Clone)]
    struct SeenUpload {
        placement: Option<Placement>,
        has_folder_resolver: bool,
        mediastore_taken_ms: Option<i64>,
        source: Option<AssetSource>,
        space_id: Option<String>,
    }

    struct Ingestion {
        assets: Arc<Assets>,
        files: Mutex<Vec<SeenUpload>>,
    }

    #[async_trait]
    impl BackupIngestionPort for Ingestion {
        async fn upload_file(&self, file: UploadedAssetFile) -> Result<UploadAssetResult, DomainError> {
            let index = {
                let mut files = self.files.lock();
                files.push(SeenUpload {
                    placement: file.placement,
                    has_folder_resolver: file.folder_resolver.is_some(),
                    mediastore_taken_ms: file.mediastore_taken_ms,
                    source: file.source.clone(),
                    space_id: file.space_id.clone(),
                });
                files.len()
            };
            let data = std::fs::read(&file.source_path).map_err(|err| internal_error(err.to_string()))?;
            let mut asset = stored_asset(&format!("asset_{index}"), &sha256_hex(&data), false);
            asset.space_id = file.space_id.unwrap_or_else(|| PERSONAL_SPACE_ID.to_string());
            self.assets.by_id.lock().insert(asset.id.clone(), asset.clone());
            Ok(UploadAssetResult {
                asset,
                blob_ref: None,
                duplicate: false,
            })
        }
    }

    /// Every upload is verified.
    struct Catalog {
        files: Arc<Files>,
        assets: Arc<Assets>,
    }

    #[async_trait]
    impl MediaBackupCatalogPort for Catalog {
        async fn done_media_files(&self, source_ids: &[String]) -> Result<Vec<BackupFile>, DomainError> {
            let rows = self.files.rows.lock();
            let done = |row: &&BackupFile| row.state == BackupFileState::Done && source_ids.contains(&row.source_id);
            Ok(rows.iter().filter(done).cloned().collect())
        }

        async fn verified_originals(
            &self,
            asset_ids: &[String],
            scope: &SpaceScope,
        ) -> Result<HashMap<String, String>, DomainError> {
            let assets = self.assets.by_id.lock();
            let live = |asset: &&Asset| !asset.is_deleted() && scope.includes(&asset.space_id);
            Ok(asset_ids
                .iter()
                .filter_map(|id| assets.get(id))
                .filter(live)
                .map(|asset| (asset.id.clone(), asset.metadata.sha256.clone()))
                .collect())
        }

        async fn mark_freed(&self, source_ids: &[String], media_ids: &[String]) -> Result<i64, DomainError> {
            let mut count = 0;
            for row in self.files.rows.lock().iter_mut() {
                let named = row.source_key.as_ref().is_some_and(|key| media_ids.contains(key));
                if named && source_ids.contains(&row.source_id) {
                    row.state = BackupFileState::Freed;
                    count += 1;
                }
            }
            Ok(count)
        }

        async fn summary(&self, _since: DateTime<Utc>) -> Result<(i64, Option<DateTime<Utc>>), DomainError> {
            Ok((0, None))
        }
    }

    struct Versions {
        assets: Arc<Assets>,
        calls: Mutex<Vec<(String, String)>>,
    }

    #[async_trait]
    impl PhotoVersionsPort for Versions {
        async fn replace_with_edit(&self, old: &Asset, new: &Asset) -> Result<Asset, DomainError> {
            self.calls.lock().push((old.id.clone(), new.id.clone()));
            let trashed = stored_asset(&old.id, &old.metadata.sha256, true);
            self.assets.by_id.lock().insert(old.id.clone(), trashed);
            Ok(new.clone())
        }
    }

    struct NoSuggestions;

    impl BackupSuggestionsPort for NoSuggestions {
        fn suggestions(&self) -> Vec<BackupSuggestion> {
            Vec::new()
        }
    }

    struct NoScanner;

    impl FolderScannerPort for NoScanner {
        fn inspect(&self, _raw_path: &str) -> Result<PathInfo, InvalidPathError> {
            Err(InvalidPathError("Backup folders must be absolute paths".to_string()))
        }

        fn scan(&self, _root: &Path, _start: Option<&str>, _exclude: &[PathBuf]) -> Vec<ScannedFile> {
            Vec::new()
        }

        fn stat(&self, _root: &Path, _relative_path: &str) -> Option<ScannedFile> {
            None
        }

        fn sha256(&self, _root: &Path, relative_path: &str) -> std::io::Result<String> {
            Err(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                relative_path.to_string(),
            ))
        }

        fn is_directory(&self, _root: &Path, _relative_path: &str) -> bool {
            false
        }

        fn relative(&self, _root: &Path, _absolute_path: &str) -> Option<String> {
            None
        }
    }

    struct World {
        service: BackupService,
        library: Arc<Library>,
        files: Arc<Files>,
        sources: Arc<Sources>,
        policy: Arc<Policy>,
        cursor: Arc<Cursor>,
        clock: Arc<Clock>,
        assets: Arc<Assets>,
        ingestion: Arc<Ingestion>,
        asset_sources: Arc<AssetSources>,
        versions: Arc<Versions>,
        _tmp: tempfile::TempDir,
        staging_root: PathBuf,
    }

    fn world() -> World {
        world_with(SpaceAccess::default())
    }

    fn world_with(spaces: SpaceAccess) -> World {
        let tmp = tempfile::tempdir().unwrap();
        let staging_root = tmp.path().to_path_buf();
        let library = Library::new();
        let sources = Arc::new(Sources::default());
        let files = Arc::new(Files::default());
        let policy = Arc::new(Policy {
            value: Mutex::new(policy(true, true)),
        });
        let cursor = Arc::new(Cursor::default());
        let clock = Clock::at(media_now());
        let assets = Arc::new(Assets::default());
        let ingestion = Arc::new(Ingestion {
            assets: assets.clone(),
            files: Mutex::new(Vec::new()),
        });
        let asset_sources = AssetSources::new();
        let versions = Arc::new(Versions {
            assets: assets.clone(),
            calls: Mutex::new(Vec::new()),
        });
        let counter = Arc::new(Mutex::new(0_i64));
        let new_id: Arc<dyn Fn() -> String + Send + Sync> = Arc::new(move || {
            let mut counter = counter.lock();
            *counter += 1;
            format!("bsrc_{}", *counter)
        });
        let device_id: DeviceIdResolver = Arc::new(|| -> BoxFuture<'static, Result<Option<String>, DomainError>> {
            Box::pin(async { Ok(Some("dev_phone".to_string())) })
        });
        let service = BackupService::new(
            sources.clone(),
            files.clone(),
            policy.clone(),
            Arc::new(NoSuggestions),
            Arc::new(NoScanner),
            Arc::new(Jobs::default()),
            Arc::new(JobState),
            clock.clone(),
            staging_root.clone(),
            new_id,
            BackupServiceOptions {
                ingestion: Some(ingestion.clone()),
                media: Some(library.clone()),
                media_staging: Some(Arc::new(Staging {
                    root: staging_root.clone(),
                })),
                media_cursor: Some(cursor.clone()),
                assets: Some(assets.clone()),
                asset_sources: Some(asset_sources.clone()),
                versions: Some(versions.clone()),
                device_id: Some(device_id),
                media_catalog: Some(Arc::new(Catalog {
                    files: files.clone(),
                    assets: assets.clone(),
                })),
                spaces,
                ..BackupServiceOptions::default()
            },
        );
        World {
            service,
            library,
            files,
            sources,
            policy,
            cursor,
            clock,
            assets,
            ingestion,
            asset_sources,
            versions,
            _tmp: tmp,
            staging_root,
        }
    }

    #[tokio::test]
    async fn camera_auto_creates_the_camera_source_and_backs_it_up_into_the_photo_layout() {
        let w = world();
        let cam = w.library.photo("cam", "PXL_1.jpg", b"one");
        w.library.photo("wa", "IMG-WA1.jpg", b"meme");

        let summary = w
            .service
            .scan_source(MEDIA_SYNC_SOURCE_ID, None, false, false)
            .await
            .unwrap();
        assert!(summary.full);
        assert_eq!(summary.queued, 1);
        let sources = w.sources.list_now();
        assert_eq!(sources.len(), 1);
        let source = &sources[0];
        assert_eq!(source.bucket_id.as_deref(), Some("cam"));
        assert_eq!(source.bucket_kind, Some(BucketKind::Camera));
        assert_eq!(source.label, "Camera");
        assert_eq!(w.service.upload_pending(BACKUP_UPLOAD_BATCH).await.unwrap(), 1);

        let uploads = w.ingestion.files.lock().clone();
        assert_eq!(uploads.len(), 1);
        let uploaded = &uploads[0];
        assert_eq!(uploaded.placement, Some(Placement::Auto));
        assert!(!uploaded.has_folder_resolver);
        assert_eq!(uploaded.mediastore_taken_ms, Some(1_000));
        let origin = uploaded.source.clone().unwrap();
        assert_eq!(origin.kind, AssetSourceKind::PhoneFolder);
        assert_eq!(origin.bucket_kind, Some(BucketKind::Camera));
        assert_eq!(w.files.by_key()[&cam].state, BackupFileState::Done);
        let opens = w
            .library
            .calls()
            .iter()
            .filter(|call| **call == format!("open:{cam}"))
            .count();
        assert_eq!(opens, 1); // single read: hashed while staged
        let leftovers = std::fs::read_dir(&w.staging_root)
            .unwrap()
            .filter_map(Result::ok)
            .filter(|entry| entry.file_name().to_string_lossy().starts_with("staged-"))
            .count();
        assert_eq!(leftovers, 0);
    }

    #[tokio::test]
    async fn sync_scan_is_watched_only_while_camera_auto_has_no_phone_source() {
        let w = world();
        assert!(w.service.media_sync_watch_needed().await.unwrap()); // empty roll: watch for the first camera photo
        w.library.photo("cam", "PXL_1.jpg", b"one");
        w.service
            .scan_source(MEDIA_SYNC_SOURCE_ID, None, false, false)
            .await
            .unwrap();
        assert!(!w.service.media_sync_watch_needed().await.unwrap()); // the camera source is watched from now on

        let other = world();
        *other.policy.value.lock() = policy(false, false);
        assert!(!other.service.media_sync_watch_needed().await.unwrap());
    }

    #[tokio::test]
    async fn incremental_scans_use_the_generation_cursor_and_full_reconcile_every_12_hours() {
        let w = world();
        w.library.photo("cam", "a.jpg", b"a");

        w.service
            .scan_source(MEDIA_SYNC_SOURCE_ID, None, false, false)
            .await
            .unwrap();
        assert_eq!(w.cursor.row.lock().clone(), Some(("v1".to_string(), 1)));
        w.library.state.lock().calls.clear();
        for index in 0..3 {
            w.library
                .photo("cam", &format!("n{index}.jpg"), format!("n{index}").as_bytes());
        }
        let summary = w
            .service
            .scan_source(MEDIA_SYNC_SOURCE_ID, None, false, false)
            .await
            .unwrap();
        assert!(!summary.full);
        assert_eq!(summary.queued, 3);
        assert!(
            !w.library
                .calls()
                .iter()
                .any(|call| call.starts_with("scan:") || call == "buckets")
        );
        assert_eq!(w.cursor.row.lock().clone(), Some(("v1".to_string(), 4)));

        w.clock.set(media_now() + Duration::hours(12));
        assert!(
            w.service
                .scan_source(MEDIA_SYNC_SOURCE_ID, None, false, false)
                .await
                .unwrap()
                .full
        );
        w.library.state.lock().volume = "v2".to_string();
        assert!(
            w.service
                .scan_source(MEDIA_SYNC_SOURCE_ID, None, false, false)
                .await
                .unwrap()
                .full
        );
        w.library.state.lock().access = MediaAccess {
            full: false,
            partial: true,
            location: false,
        };
        assert!(
            w.service
                .scan_source(MEDIA_SYNC_SOURCE_ID, None, false, false)
                .await
                .unwrap()
                .full
        );
        assert!(
            !w.service
                .scan_source(MEDIA_SYNC_SOURCE_ID, None, false, false)
                .await
                .unwrap()
                .full
        );
    }

    #[tokio::test]
    async fn since_and_videos_record_skips_and_videos_come_back_when_turned_on() {
        let w = world();
        *w.policy.value.lock() = policy(false, false);
        let old = w.library.add("wa", "old.jpg", b"old", "image/jpeg", 1_000);
        let new = w.library.add("wa", "new.jpg", b"new", "image/jpeg", 5_000);
        let clip = w.library.add("wa", "clip.mp4", b"clip", "video/mp4", 6_000);

        let source = w.service.add_media_source("wa", None, Some(3_000), None).await.unwrap();
        assert_eq!(source.bucket_kind, Some(BucketKind::Messaging));
        w.service.scan_source(&source.id, None, false, false).await.unwrap();
        let rows = w.files.by_key();
        assert_eq!(
            (rows[&old].state, rows[&old].error_code.as_deref()),
            (BackupFileState::Skipped, Some(SKIP_BEFORE_SINCE))
        );
        assert_eq!(
            (rows[&clip].state, rows[&clip].error_code.as_deref()),
            (BackupFileState::Skipped, Some(SKIP_VIDEOS))
        );
        assert_eq!(rows[&new].state, BackupFileState::Pending);
        let progress = w.service.get_source(&source.id).await.unwrap();
        assert_eq!((progress.files_total, progress.files_pending), (1, 1));

        w.service
            .update_policy(UpdatePolicyOptions {
                include_videos: Some(true),
                ..UpdatePolicyOptions::default()
            })
            .await
            .unwrap();
        assert_eq!(w.cursor.row.lock().clone(), None);
        w.service.scan_source(&source.id, None, false, false).await.unwrap();
        assert_eq!(w.files.by_key()[&clip].state, BackupFileState::Pending);
        assert_eq!(w.files.by_key()[&old].state, BackupFileState::Skipped);
    }

    #[tokio::test]
    async fn known_bytes_are_linked_live_gets_a_source_trashed_stays_trashed() {
        let w = world();
        let live = w.library.photo("cam", "live.jpg", b"live");
        let trashed = w.library.photo("cam", "trashed.jpg", b"trashed");
        w.assets.by_id.lock().insert(
            "asset_live".to_string(),
            stored_asset("asset_live", &sha256_hex(b"live"), false),
        );
        w.assets.by_id.lock().insert(
            "asset_trash".to_string(),
            stored_asset("asset_trash", &sha256_hex(b"trashed"), true),
        );

        w.service
            .scan_source(MEDIA_SYNC_SOURCE_ID, None, false, false)
            .await
            .unwrap();
        assert_eq!(w.service.upload_pending(BACKUP_UPLOAD_BATCH).await.unwrap(), 2);

        assert!(w.ingestion.files.lock().is_empty());
        let rows = w.files.by_key();
        assert_eq!(rows[&live].asset_id.as_deref(), Some("asset_live"));
        assert_eq!(rows[&trashed].asset_id.as_deref(), Some("asset_trash"));
        let added: Vec<(String, String, AssetSourceKind, Option<String>)> = w
            .asset_sources
            .rows
            .lock()
            .iter()
            .map(|row| (row.asset_id.clone(), row.device_id.clone(), row.kind, row.label.clone()))
            .collect();
        assert_eq!(
            added,
            vec![(
                "asset_live".to_string(),
                "dev_phone".to_string(),
                AssetSourceKind::PhoneFolder,
                Some("Camera".to_string())
            )]
        );
        assert!(w.assets.by_id.lock()["asset_trash"].is_deleted());
    }

    #[tokio::test]
    async fn in_place_phone_edit_replaces_the_previous_asset() {
        let w = world();
        let photo_id = w.library.photo("cam", "IMG_1.jpg", b"original");

        w.service
            .scan_source(MEDIA_SYNC_SOURCE_ID, None, false, false)
            .await
            .unwrap();
        w.service.upload_pending(BACKUP_UPLOAD_BATCH).await.unwrap();
        let first = w.files.by_key()[&photo_id].asset_id.clone().unwrap();
        w.library.edit(&photo_id, b"edited");
        assert_eq!(
            w.service
                .scan_source(MEDIA_SYNC_SOURCE_ID, None, false, false)
                .await
                .unwrap()
                .queued,
            1
        );
        w.service.upload_pending(BACKUP_UPLOAD_BATCH).await.unwrap();
        let second = w.files.by_key()[&photo_id].asset_id.clone().unwrap();
        assert_ne!(first, second);
        assert_eq!(w.versions.calls.lock().clone(), vec![(first, second)]);
    }

    #[tokio::test]
    async fn sources_report_progress_and_one_shot_imports_are_removed_when_done() {
        let w = world();
        let source = w
            .service
            .add_media_source("cam", Some(" Mi cámara "), None, None)
            .await
            .unwrap();
        assert_eq!(source.label, "Mi cámara");
        assert_eq!(
            w.service
                .add_media_source("cam", None, None, None)
                .await
                .unwrap_err()
                .details["reason"],
            json!("duplicate")
        );
        assert_eq!(
            w.service
                .add_media_source("nope", None, None, None)
                .await
                .unwrap_err()
                .details["reason"],
            json!("not_found")
        );
        assert_eq!(
            w.service.get_source("missing").await.unwrap_err().code,
            BACKUP_SOURCE_NOT_FOUND
        );

        let renamed = w
            .service
            .update_source(&source.id, None, Some("Fotos del móvil"), None, None)
            .await
            .unwrap();
        assert_eq!(renamed.label, "Fotos del móvil");
        assert_eq!(
            w.service
                .update_source(&source.id, None, Some(" / "), None, None)
                .await
                .unwrap_err()
                .code,
            "validation_failed"
        );
        let paused = w
            .service
            .update_source(&source.id, Some(false), None, None, None)
            .await
            .unwrap();
        assert_eq!(paused.state, BackupSourceState::Paused);

        let mut one_shot = new_backup_source("bsrc_one".to_string(), "/x".to_string(), "x".to_string(), media_now());
        one_shot.one_shot = true;
        one_shot.last_scan_at = Some(media_now());
        w.sources.items.lock().insert(one_shot.id.clone(), one_shot.clone());
        let counts = w.files.counts(&one_shot.id).await.unwrap();
        w.service.finish_one_shot(&one_shot, &counts).await.unwrap();
        assert!(w.sources.items.lock().get("bsrc_one").is_none());

        // Removing the camera bucket turns camera_auto off.
        let camera = w
            .sources
            .list_now()
            .into_iter()
            .find(|item| item.bucket_id.as_deref() == Some("cam"))
            .unwrap();
        let mut camera = camera;
        camera.bucket_kind = Some(BucketKind::Camera);
        w.sources.items.lock().insert(camera.id.clone(), camera.clone());
        w.service.remove_source(&camera.id).await.unwrap();
        assert!(!w.policy.value.lock().camera_auto);
    }

    #[tokio::test]
    async fn policy_updates_validate_bandwidth_and_pause_scans() {
        let w = world();
        let err = w
            .service
            .update_policy(UpdatePolicyOptions {
                bandwidth_limit_kbps: Some(-1),
                ..UpdatePolicyOptions::default()
            })
            .await
            .unwrap_err();
        assert_eq!(err.code, "validation_failed");
        let paused = w
            .service
            .update_policy(UpdatePolicyOptions {
                paused: Some(true),
                ..UpdatePolicyOptions::default()
            })
            .await
            .unwrap();
        assert!(paused.paused);
        w.library.photo("cam", "a.jpg", b"a");
        assert!(
            w.service
                .scan_source(MEDIA_SYNC_SOURCE_ID, None, false, false)
                .await
                .unwrap()
                .skipped
        );
        assert_eq!(w.service.upload_pending(BACKUP_UPLOAD_BATCH).await.unwrap(), 0);
        let on_battery = w.service.set_power(true).await.unwrap();
        assert!(on_battery.on_battery);
    }

    /// A shared space that can end, lose its keys and come back.
    struct Family(Mutex<Result<(), &'static str>>);

    #[async_trait]
    impl crate::spaces::access::SharedSpacesPort for Family {
        async fn mounted(&self) -> Result<Vec<String>, DomainError> {
            let mut mounted = vec!["spc_b".to_string()];
            if *self.0.lock() != Err(SPACE_NOT_FOUND) {
                mounted.push("spc_a".to_string());
            }
            Ok(mounted)
        }

        async fn require_open(&self, space_id: &str) -> Result<(), DomainError> {
            match (space_id, *self.0.lock()) {
                ("spc_b", _) | ("spc_a", Ok(())) => Ok(()),
                ("spc_a", Err(SPACE_NOT_READY)) => Err(DomainError::space_not_ready(space_id)),
                _ => Err(DomainError::space_not_found(space_id)),
            }
        }
    }

    fn family_world() -> (World, Arc<Family>) {
        let family = Arc::new(Family(Mutex::new(Ok(()))));
        (world_with(SpaceAccess::new(family.clone())), family)
    }

    impl World {
        async fn backup(&self, source_id: &str) {
            self.service.scan_source(source_id, None, false, false).await.unwrap();
            self.service.upload_pending(BACKUP_UPLOAD_BATCH).await.unwrap();
        }

        fn uploads(&self) -> Vec<String> {
            let files = self.ingestion.files.lock();
            files
                .iter()
                .map(|file| file.space_id.clone().unwrap_or_default())
                .collect()
        }

        async fn freeable(&self) -> usize {
            self.service.free_up_space_preview(None).await.unwrap().items.len()
        }

        /// What the purge of an ended space leaves in the rows of its files.
        fn purge(&self, space_id: &str) {
            self.assets.by_id.lock().retain(|_, asset| asset.space_id != space_id);
            for row in self.files.rows.lock().iter_mut() {
                if row.state == BackupFileState::Done && row.destination() == space_id {
                    row.state = BackupFileState::Skipped;
                    row.asset_id = None;
                    row.error_code = Some(SPACE_ENDED.to_string());
                }
            }
        }
    }

    fn ms(moment: DateTime<Utc>) -> i64 {
        moment.timestamp_millis()
    }

    #[tokio::test]
    async fn a_folder_shared_with_a_space_sends_only_its_new_photos_there() {
        let (w, _family) = family_world();
        // The camera is a source of its own, chosen for the space before anything was scanned.
        let old = w
            .library
            .add("cam", "old.jpg", b"old", "image/jpeg", ms(media_now()) - 1_000);
        // The same bytes are in the personal space already: that is not a copy for the family.
        w.assets.by_id.lock().insert(
            "asset_mine".to_string(),
            stored_asset("asset_mine", &sha256_hex(b"new"), false),
        );
        let source = w
            .service
            .add_media_source("cam", None, None, Some("spc_a"))
            .await
            .unwrap();
        assert_eq!(
            (source.space_id.as_str(), source.since_ms),
            ("spc_a", Some(ms(media_now())))
        );
        let new = w
            .library
            .add("cam", "new.jpg", b"new", "image/jpeg", ms(media_now()) + 1_000);

        w.backup(&source.id).await;

        assert_eq!(w.uploads(), ["spc_a"]);
        let rows = w.files.by_key();
        assert_eq!(rows[&old].state, BackupFileState::Skipped);
        assert_eq!(rows[&new].state, BackupFileState::Done);
        assert_eq!(rows[&new].destination(), "spc_a");
        assert_ne!(rows[&new].asset_id.as_deref(), Some("asset_mine"));

        for (space, code) in [("spc_gone", "space_not_found"), ("all", "space_not_found")] {
            let error = w
                .service
                .add_media_source("wa", None, None, Some(space))
                .await
                .unwrap_err();
            assert_eq!(error.code, code, "{space}");
        }
    }

    #[tokio::test]
    async fn a_new_destination_only_takes_the_files_that_come_after_it() {
        let (w, _family) = family_world();
        let done = w.library.add("cam", "done.jpg", b"done", "image/jpeg", 1_000);
        let source = w.service.add_media_source("cam", None, None, None).await.unwrap();
        assert_eq!(source.since_ms, None);
        w.backup(&source.id).await;
        // Found, not sent yet.
        let waiting = w.library.add("cam", "waiting.jpg", b"waiting", "image/jpeg", 2_000);
        w.service.scan_source(&source.id, None, false, false).await.unwrap();

        let changed = w
            .service
            .update_source(&source.id, None, None, None, Some("spc_a"))
            .await
            .unwrap();
        assert_eq!(
            (changed.space_id.as_str(), changed.since_ms),
            ("spc_a", Some(ms(media_now())))
        );
        let after = w
            .library
            .add("cam", "after.jpg", b"after", "image/jpeg", ms(media_now()) + 1);
        // A full listing looks at every photo again.
        w.service.scan_source(&source.id, None, false, true).await.unwrap();
        w.service.upload_pending(BACKUP_UPLOAD_BATCH).await.unwrap();

        let rows = w.files.by_key();
        for (key, space) in [(&done, "personal"), (&waiting, "personal"), (&after, "spc_a")] {
            assert_eq!(
                (rows[key].state, rows[key].destination()),
                (BackupFileState::Done, space)
            );
        }
        assert_eq!(w.freeable().await, 3);

        // An edit goes to the current destination and leaves the first version where it was.
        let shared = rows[&after].asset_id.clone().unwrap();
        let back = w
            .service
            .update_source(&source.id, None, None, None, Some("personal"))
            .await
            .unwrap();
        assert_eq!(back.space_id, "personal");
        w.library.edit(&after, b"edited");
        w.backup(&source.id).await;
        assert_eq!(w.uploads(), ["personal", "personal", "spc_a", "personal"]);
        assert_eq!(w.files.by_key()[&after].destination(), "personal");
        assert!(w.versions.calls.lock().is_empty());
        assert!(!w.assets.by_id.lock()[&shared].is_deleted());
    }

    #[tokio::test]
    async fn a_source_whose_space_ended_waits_and_never_falls_back() {
        let (w, family) = family_world();
        let first = w.library.add("cam", "a.jpg", b"a", "image/jpeg", ms(media_now()) + 1);
        let source = w
            .service
            .add_media_source("cam", None, None, Some("spc_a"))
            .await
            .unwrap();
        w.backup(&source.id).await;
        assert_eq!(w.freeable().await, 1);

        *family.0.lock() = Err(SPACE_NOT_READY);
        let paused = w.service.get_source(&source.id).await.unwrap();
        assert_eq!(paused.state, BackupSourceState::Paused);
        assert_eq!(paused.error_code.as_deref(), Some(SPACE_NOT_READY));

        // Before the cleanup ran, the only copy does not count any more.
        *family.0.lock() = Err(SPACE_NOT_FOUND);
        assert_eq!(w.freeable().await, 0);
        assert_eq!(
            w.service
                .free_up_space_confirm(std::slice::from_ref(&first))
                .await
                .unwrap(),
            0
        );
        w.purge("spc_a");
        let second = w.library.add("cam", "b.jpg", b"b", "image/jpeg", ms(media_now()) + 2);
        w.backup(&source.id).await;
        assert_eq!(w.uploads(), ["spc_a"]);
        let paused = w.service.get_source(&source.id).await.unwrap();
        assert_eq!(paused.space_id, "spc_a");
        assert_eq!(paused.state, BackupSourceState::Paused);
        assert_eq!(paused.error_code.as_deref(), Some(SPACE_ENDED));
        assert_eq!(w.service.pending_files().await.unwrap(), 0);
        assert_eq!(w.files.by_key()[&first].state, BackupFileState::Skipped);
        assert_eq!(w.files.by_key()[&second].state, BackupFileState::Pending);

        // The new destination takes what was only in the space, and what was waiting for it.
        let changed = w
            .service
            .update_source(&source.id, None, None, None, Some("spc_b"))
            .await
            .unwrap();
        assert_eq!(changed.error_code, None);
        assert_eq!(changed.since_ms, source.since_ms);
        w.backup(&source.id).await;
        assert_eq!(w.uploads(), ["spc_a", "spc_b", "spc_b"]);
        assert_eq!(w.freeable().await, 2);
    }

    #[tokio::test]
    async fn joining_the_space_again_resumes_its_source() {
        let (w, family) = family_world();
        let photo = w.library.add("cam", "a.jpg", b"a", "image/jpeg", ms(media_now()) + 1);
        let source = w
            .service
            .add_media_source("cam", None, None, Some("spc_a"))
            .await
            .unwrap();
        w.backup(&source.id).await;
        *family.0.lock() = Err(SPACE_NOT_FOUND);
        w.purge("spc_a");
        w.backup(&source.id).await;
        assert_eq!(w.files.by_key()[&photo].state, BackupFileState::Skipped);

        *family.0.lock() = Ok(());
        w.backup(&source.id).await;
        assert_eq!(w.files.by_key()[&photo].state, BackupFileState::Done);
        assert_eq!(w.uploads(), ["spc_a", "spc_a"]);
    }

    #[tokio::test]
    async fn space_is_freed_only_for_photos_with_a_live_verified_copy() {
        let (w, _family) = family_world();
        let photo = w.library.add("cam", "a.jpg", b"a", "image/jpeg", ms(media_now()) + 1);
        let source = w
            .service
            .add_media_source("cam", None, None, Some("spc_a"))
            .await
            .unwrap();
        w.backup(&source.id).await;
        let asset_id = w.files.by_key()[&photo].asset_id.clone().unwrap();

        // Somebody sent it to the trash of the space.
        w.assets.by_id.lock().get_mut(&asset_id).unwrap().deleted_at = Some(media_now());
        assert_eq!(w.freeable().await, 0);
        assert_eq!(
            w.service
                .free_up_space_confirm(std::slice::from_ref(&photo))
                .await
                .unwrap(),
            0
        );
        w.assets.by_id.lock().get_mut(&asset_id).unwrap().deleted_at = None;
        assert_eq!(w.freeable().await, 1);
        assert_eq!(
            w.service
                .free_up_space_confirm(std::slice::from_ref(&photo))
                .await
                .unwrap(),
            1
        );
        assert_eq!(w.files.by_key()[&photo].state, BackupFileState::Freed);
    }
}
