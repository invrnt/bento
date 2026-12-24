//! Local-first storage pipeline: background encrypted upload of blobs that only exist on this device.
//!
//! Ingestion always stores the plaintext locally first. When the vault is ready, `remote_upload` jobs move
//! originals (then thumbnails and previews) to the remote store; the local file stays as a cache entry. Thumbnails and
//! previews that are waiting together go up in albums of up to 10 (`upload_many`), one job per blob all the same.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use async_trait::async_trait;
use chrono::{DateTime, Duration, Utc};
use serde_json::{Map, Value, json};

use bento_domain::assets::AssetMetadata;
use bento_domain::errors::{
    DomainError, STORAGE_UNAVAILABLE, TELEGRAM_FLOOD_WAIT, TELEGRAM_NETWORK, TELEGRAM_NOT_AUTHORIZED, VAULT_LOCKED,
    VAULT_NOT_FOUND,
};
use bento_domain::file_io::sha256_file;
use bento_domain::jobs::{Job, JobStatus, JobType};
use bento_domain::spaces::SPACE_ID_PARAM;
use bento_domain::storage::{BlobKind, BlobRef, StorageBackend, UPLOADABLE_KINDS};
use bento_domain::telegram::ALBUM_MAX_DOCUMENTS;
use bento_ports::blob_store::{RemoteBlobStorePort, RemoteBlobUpload, StoreOptions};
use bento_ports::jobs::{EnqueueOptions, JobQueuePort};
use bento_ports::repositories::ClockPort;

pub const REMOTE_UPLOAD_PRIORITY_THUMBNAIL: i64 = 1;
pub const REMOTE_UPLOAD_PRIORITY_ORIGINAL: i64 = 2;
pub const REMOTE_UPLOAD_PRIORITY_PREVIEW: i64 = 3;
pub const REMOTE_UPLOAD_PRIORITY_DERIVED: i64 = REMOTE_UPLOAD_PRIORITY_PREVIEW;
pub const REMOTE_UPLOAD_MAX_ATTEMPTS: i64 = 8;
/// Derived blobs: small, so several pending ones share one album request. Playback copies are large videos and
/// always go up on their own.
pub const SMALL_BLOB_KINDS: [BlobKind; 2] = [BlobKind::Thumbnail, BlobKind::Preview];

/// Returns the remote store when the vault is ready on this device, otherwise None. Never fails.
pub type RemoteStoreProvider = Arc<dyn Fn() -> Option<Arc<dyn RemoteBlobStorePort>> + Send + Sync>;

/// Seconds of random jitter added to a flood wait (default `random.uniform(1.0, 5.0)`).
pub type JitterSeconds = Arc<dyn Fn() -> f64 + Send + Sync>;

#[async_trait]
pub trait PipelineCatalogPort: Send + Sync {
    async fn get(&self, blob_id: &str) -> Result<Option<BlobRef>, DomainError>;

    /// (metadata, is_deleted) of an asset, including trashed ones.
    async fn asset_metadata(&self, asset_id: &str) -> Result<Option<(AssetMetadata, bool)>, DomainError>;

    /// Atomically swap a local ref for its remote ref (thumbnails repointed). False when the local ref is gone.
    async fn replace_with_remote(&self, local_blob_id: &str, remote: &BlobRef) -> Result<bool, DomainError>;

    async fn has_active_upload(&self, blob_id: &str) -> Result<bool, DomainError>;

    /// Whether the asset is a copy between spaces that an undo in progress is about to take to the trash.
    async fn is_being_undone(&self, asset_id: &str) -> Result<bool, DomainError>;

    /// Local blobs of non-trashed assets without a queued, running, retrying, or failed upload job; originals first.
    /// Without the copies [`is_being_undone`](Self::is_being_undone) tells of.
    async fn unscheduled_local_blobs(&self, limit: i64) -> Result<Vec<BlobRef>, DomainError>;

    /// Claim (lock as running) due, unlocked `remote_upload` jobs of these blob kinds, in queue order.
    async fn claim_pending_uploads(
        &self,
        kinds: &HashSet<BlobKind>,
        worker_id: &str,
        exclude_job_id: &str,
        limit: i64,
        now: DateTime<Utc>,
    ) -> Result<Vec<Job>, DomainError>;
}

pub trait LocalBlobFilesPort: Send + Sync {
    fn resolve(&self, blob_ref: &BlobRef) -> Result<PathBuf, DomainError>;
}

#[async_trait]
pub trait PipelineCachePort: Send + Sync {
    async fn register(&self, blob_id: &str, path: &Path, size_bytes: i64) -> Result<(), DomainError>;

    /// Delete a local plaintext copy unless another local ref or cache entry still uses it.
    /// Default: `exclude_blob_ids = ()`.
    async fn release_local_copy(&self, path: &Path, exclude_blob_ids: &[String]) -> Result<bool, DomainError>;
}

#[async_trait]
pub trait SourceFilesPort: Send + Sync {
    /// The user's backed-up source file when its size and mtime still match the backup record.
    async fn find_source(&self, asset_id: &str, size_bytes: i64) -> Result<Option<PathBuf>, DomainError>;
}

bento_domain::str_enum! {
    pub enum UploadOutcome {
        Uploaded = "uploaded",
        AlreadyRemote = "already_remote",
        Missing = "missing",
        NotReady = "not_ready",
        Deferred = "deferred",
        Rescheduled = "rescheduled",
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct RemoteUploadResult {
    pub outcome: UploadOutcome,
    pub remote_ref: Option<BlobRef>,
    pub retry_after_seconds: Option<i64>,
    pub dropped_local_copy: bool,
}

impl RemoteUploadResult {
    pub fn new(outcome: UploadOutcome) -> Self {
        Self {
            outcome,
            remote_ref: None,
            retry_after_seconds: None,
            dropped_local_copy: false,
        }
    }
}

/// Outcome of one blob of `upload_many`: a result, or the error its job should fail with.
#[derive(Debug, Clone, PartialEq)]
pub struct BatchUploadItem {
    pub blob_id: String,
    pub result: Option<RemoteUploadResult>,
    pub error: Option<DomainError>,
}

#[derive(Clone)]
struct PreparedUpload {
    blob_ref: BlobRef,
    asset_id: String,
    path: PathBuf,
    metadata: AssetMetadata,
    store: Arc<dyn RemoteBlobStorePort>,
}

enum Prepared {
    Ready(PreparedUpload),
    Done(RemoteUploadResult),
}

pub struct StoragePipelineService {
    catalog: Arc<dyn PipelineCatalogPort>,
    jobs: Arc<dyn JobQueuePort>,
    remote: RemoteStoreProvider,
    local_files: Arc<dyn LocalBlobFilesPort>,
    cache: Arc<dyn PipelineCachePort>,
    clock: Arc<dyn ClockPort>,
    sources: Option<Arc<dyn SourceFilesPort>>,
    jitter: JitterSeconds,
}

/// Retry jitter, not cryptographic: uniform in [1, 5) seconds.
fn default_jitter() -> f64 {
    1.0 + rand::random::<f64>() * 4.0
}

impl StoragePipelineService {
    pub fn new(
        catalog: Arc<dyn PipelineCatalogPort>,
        jobs: Arc<dyn JobQueuePort>,
        remote: RemoteStoreProvider,
        local_files: Arc<dyn LocalBlobFilesPort>,
        cache: Arc<dyn PipelineCachePort>,
        clock: Arc<dyn ClockPort>,
        sources: Option<Arc<dyn SourceFilesPort>>,
    ) -> Self {
        Self {
            catalog,
            jobs,
            remote,
            local_files,
            cache,
            clock,
            sources,
            jitter: Arc::new(default_jitter),
        }
    }

    /// Replaces the flood-wait jitter.
    pub fn with_jitter(mut self, jitter: JitterSeconds) -> Self {
        self.jitter = jitter;
        self
    }

    pub fn remote_available(&self) -> bool {
        (self.remote)().is_some()
    }

    /// Enqueue `remote_upload` for a freshly stored local blob when the vault is ready.
    pub async fn schedule(&self, blob_ref: &BlobRef) -> Result<bool, DomainError> {
        if !uploadable(blob_ref) || (self.remote)().is_none() {
            return Ok(false);
        }
        if self.catalog.has_active_upload(&blob_ref.id).await? {
            return Ok(false);
        }
        self.enqueue(blob_ref, None).await?;
        Ok(true)
    }

    pub async fn schedule_many(&self, blob_refs: &[BlobRef]) -> Result<i64, DomainError> {
        let mut ordered: Vec<&BlobRef> = blob_refs.iter().collect();
        ordered.sort_by_key(|blob_ref| upload_priority(blob_ref.kind));
        let mut scheduled = 0;
        for blob_ref in ordered {
            scheduled += i64::from(self.schedule(blob_ref).await?);
        }
        Ok(scheduled)
    }

    /// Enqueue uploads for every local-only blob (vault became ready, skipped or lost jobs). Default
    /// `limit = 500`.
    pub async fn backfill(&self, limit: i64) -> Result<i64, DomainError> {
        if (self.remote)().is_none() {
            return Ok(0);
        }
        let refs = self.catalog.unscheduled_local_blobs(limit).await?;
        for blob_ref in &refs {
            self.enqueue(blob_ref, None).await?;
        }
        Ok(refs.len() as i64)
    }

    pub async fn upload(&self, blob_id: &str) -> Result<RemoteUploadResult, DomainError> {
        let prepared = match self.prepare(blob_id).await? {
            Prepared::Done(result) => return Ok(result),
            Prepared::Ready(prepared) => prepared,
        };
        let blob_ref = &prepared.blob_ref;
        let source_ref = prepared.path.to_string_lossy().into_owned();
        let stored = prepared
            .store
            .store(
                &source_ref,
                Some(&prepared.asset_id),
                blob_ref.kind,
                &prepared.metadata,
                StoreOptions {
                    encryption: None,
                    space_id: blob_ref.space_id.clone(),
                },
            )
            .await;
        match stored {
            Ok(remote_ref) => self.finish(&prepared, remote_ref).await,
            Err(error) if error.code == TELEGRAM_FLOOD_WAIT => {
                self.reschedule(blob_ref, error.retry_after_seconds().unwrap_or(0))
                    .await
            }
            Err(error) if error.code == VAULT_LOCKED || error.code == VAULT_NOT_FOUND => {
                Ok(RemoteUploadResult::new(UploadOutcome::NotReady))
            }
            Err(error) if error.code == TELEGRAM_NOT_AUTHORIZED => Ok(RemoteUploadResult::new(UploadOutcome::NotReady)),
            Err(error) => Err(error),
        }
    }

    /// Other due uploads of the same small blob kind to send in the same album as `job` (claimed for this worker).
    pub async fn claim_batch_companions(&self, job: &Job, worker_id: &str) -> Result<Vec<Job>, DomainError> {
        let Some(raw_kind) = job.payload.get("kind").and_then(Value::as_str) else {
            return Ok(Vec::new());
        };
        let kind = SMALL_BLOB_KINDS.iter().copied().find(|kind| kind.as_str() == raw_kind);
        let Some(kind) = kind else {
            return Ok(Vec::new());
        };
        if job.type_ != JobType::RemoteUpload || (self.remote)().is_none() {
            return Ok(Vec::new());
        }
        self.catalog
            .claim_pending_uploads(
                &HashSet::from([kind]),
                worker_id,
                &job.id,
                ALBUM_MAX_DOCUMENTS as i64 - 1,
                self.clock.now(),
            )
            .await
    }

    /// Upload several small blobs with one album request per 10 (`store_many`); a single blob uses `store`.
    ///
    /// If the album request fails for any reason other than a flood wait or a locked vault, every blob is retried
    /// on its own so one bad file never fails the others. Errors are reported per blob.
    pub async fn upload_many(&self, blob_ids: &[String]) -> Result<Vec<BatchUploadItem>, DomainError> {
        let mut unique: Vec<String> = Vec::new();
        let mut seen: HashSet<&str> = HashSet::new();
        for blob_id in blob_ids {
            if seen.insert(blob_id.as_str()) {
                unique.push(blob_id.clone());
            }
        }
        let mut results: HashMap<String, RemoteUploadResult> = HashMap::new();
        let mut errors: HashMap<String, DomainError> = HashMap::new();
        let mut pending: Vec<PreparedUpload> = Vec::new();
        for blob_id in &unique {
            match self.prepare(blob_id).await {
                Err(error) => {
                    errors.insert(blob_id.clone(), error);
                }
                Ok(Prepared::Done(result)) => {
                    results.insert(blob_id.clone(), result);
                }
                Ok(Prepared::Ready(prepared)) => pending.push(prepared),
            }
        }
        if pending.len() > 1 {
            pending = self.upload_album(pending, &mut results, &mut errors).await?;
        }
        for prepared in pending {
            match self.upload(&prepared.blob_ref.id).await {
                Ok(result) => {
                    results.insert(prepared.blob_ref.id.clone(), result);
                }
                Err(error) => {
                    errors.insert(prepared.blob_ref.id.clone(), error);
                }
            }
        }
        Ok(unique
            .into_iter()
            .map(|blob_id| BatchUploadItem {
                result: results.remove(&blob_id),
                error: errors.remove(&blob_id),
                blob_id,
            })
            .collect())
    }

    /// Returns the uploads still to be sent one by one.
    async fn upload_album(
        &self,
        pending: Vec<PreparedUpload>,
        results: &mut HashMap<String, RemoteUploadResult>,
        errors: &mut HashMap<String, DomainError>,
    ) -> Result<Vec<PreparedUpload>, DomainError> {
        let store = pending[0].store.clone();
        let uploads: Vec<RemoteBlobUpload> = pending
            .iter()
            .map(|item| RemoteBlobUpload {
                source_ref: item.path.to_string_lossy().into_owned(),
                asset_id: Some(item.asset_id.clone()),
                kind: item.blob_ref.kind,
                metadata: item.metadata.clone(),
                space_id: item.blob_ref.space_id.clone(),
            })
            .collect();
        let remote_refs = match store.store_many(&uploads).await {
            Ok(remote_refs) => remote_refs,
            Err(error) if error.code == TELEGRAM_FLOOD_WAIT => {
                let wait = error.retry_after_seconds().unwrap_or(0);
                for item in &pending {
                    let result = self.reschedule(&item.blob_ref, wait).await?;
                    results.insert(item.blob_ref.id.clone(), result);
                }
                return Ok(Vec::new());
            }
            Err(error)
                if error.code == VAULT_LOCKED
                    || error.code == VAULT_NOT_FOUND
                    || error.code == TELEGRAM_NOT_AUTHORIZED =>
            {
                for item in &pending {
                    results.insert(
                        item.blob_ref.id.clone(),
                        RemoteUploadResult::new(UploadOutcome::NotReady),
                    );
                }
                return Ok(Vec::new());
            }
            Err(error) if matches!(error.code.as_str(), STORAGE_UNAVAILABLE | TELEGRAM_NETWORK) => {
                for item in &pending {
                    errors.insert(item.blob_ref.id.clone(), error.clone());
                }
                return Ok(Vec::new());
            }
            Err(error) => {
                tracing::warn!(
                    "Album upload of {} small blobs failed ({}); uploading them one by one",
                    pending.len(),
                    error.code
                );
                return Ok(pending);
            }
        };
        if remote_refs.len() != pending.len() {
            tracing::warn!(
                "Album upload returned {} refs for {} blobs; uploading them one by one",
                remote_refs.len(),
                pending.len()
            );
            return Ok(pending);
        }
        for (item, remote_ref) in pending.iter().zip(remote_refs) {
            match self.finish(item, remote_ref).await {
                Ok(result) => {
                    results.insert(item.blob_ref.id.clone(), result);
                }
                Err(error) => {
                    errors.insert(item.blob_ref.id.clone(), error);
                }
            }
        }
        Ok(Vec::new())
    }

    async fn prepare(&self, blob_id: &str) -> Result<Prepared, DomainError> {
        let Some(blob_ref) = self.catalog.get(blob_id).await? else {
            return Ok(Prepared::Done(RemoteUploadResult::new(UploadOutcome::Missing)));
        };
        if blob_ref.backend != StorageBackend::Local {
            return Ok(Prepared::Done(RemoteUploadResult::new(UploadOutcome::AlreadyRemote)));
        }
        let Some(asset_id) = blob_ref.asset_id.clone() else {
            return Ok(Prepared::Done(RemoteUploadResult::new(UploadOutcome::Missing)));
        };
        let Some((asset_metadata, is_deleted)) = self.catalog.asset_metadata(&asset_id).await? else {
            return Ok(Prepared::Done(RemoteUploadResult::new(UploadOutcome::Missing)));
        };
        if is_deleted || self.catalog.is_being_undone(&asset_id).await? {
            // Trashed before upload, or about to be: the backfill picks it up again if it is restored or stays.
            return Ok(Prepared::Done(RemoteUploadResult::new(UploadOutcome::Deferred)));
        }
        let Some(store) = (self.remote)() else {
            return Ok(Prepared::Done(RemoteUploadResult::new(UploadOutcome::NotReady)));
        };
        let path = self.local_files.resolve(&blob_ref)?;
        let metadata = upload_metadata(&blob_ref, &asset_metadata, &path).await?;
        Ok(Prepared::Ready(PreparedUpload {
            blob_ref,
            asset_id,
            path,
            metadata,
            store,
        }))
    }

    async fn reschedule(
        &self,
        blob_ref: &BlobRef,
        retry_after_seconds: i64,
    ) -> Result<RemoteUploadResult, DomainError> {
        self.enqueue(blob_ref, Some(retry_after_seconds)).await?;
        Ok(RemoteUploadResult {
            outcome: UploadOutcome::Rescheduled,
            remote_ref: None,
            retry_after_seconds: Some(retry_after_seconds),
            dropped_local_copy: false,
        })
    }

    async fn finish(&self, prepared: &PreparedUpload, remote_ref: BlobRef) -> Result<RemoteUploadResult, DomainError> {
        let blob_ref = &prepared.blob_ref;
        if remote_ref.backend != StorageBackend::Telegram || remote_ref.parts.is_empty() {
            return Err(DomainError::validation_failed(
                "Remote store returned a blob without remote parts",
                None,
            ));
        }
        let mut remote_ref = remote_ref;
        remote_ref.asset_id = blob_ref.asset_id.clone();
        remote_ref.kind = blob_ref.kind;
        remote_ref.space_id = blob_ref.space_id.clone();
        if !self.catalog.replace_with_remote(&blob_ref.id, &remote_ref).await?
            && self.catalog.get(&remote_ref.id).await?.is_none()
        {
            // Purged while uploading: do not leave unreachable parts behind.
            delete_orphan(prepared.store.as_ref(), &remote_ref).await;
            return Ok(RemoteUploadResult::new(UploadOutcome::Missing));
        }

        let mut dropped = false;
        if blob_ref.kind == BlobKind::Original
            && let Some(sources) = &self.sources
            && sources
                .find_source(&prepared.asset_id, blob_ref.size_bytes)
                .await?
                .is_some()
        {
            dropped = self
                .cache
                .release_local_copy(&prepared.path, &[blob_ref.id.clone(), remote_ref.id.clone()])
                .await?;
        }
        if !dropped {
            self.cache
                .register(&remote_ref.id, &prepared.path, blob_ref.size_bytes)
                .await?;
        }
        Ok(RemoteUploadResult {
            outcome: UploadOutcome::Uploaded,
            remote_ref: Some(remote_ref),
            retry_after_seconds: None,
            dropped_local_copy: dropped,
        })
    }

    /// Record an upload that exhausted its retries as a FAILED job the user can retry (`POST /jobs/{id}/retry`).
    pub async fn park_failure(&self, blob_id: &str, error: &str) -> Result<Option<Job>, DomainError> {
        let Some(blob_ref) = self.catalog.get(blob_id).await? else {
            return Ok(None);
        };
        if blob_ref.backend != StorageBackend::Local {
            return Ok(None);
        }
        let mut parked = self.enqueue(&blob_ref, None).await?;
        parked.status = JobStatus::Failed;
        parked.attempts = 0;
        parked.error = Some(error.chars().take(500).collect());
        parked.updated_at = self.clock.now();
        self.jobs.save(&parked).await?;
        Ok(Some(parked))
    }

    async fn enqueue(&self, blob_ref: &BlobRef, flood_wait_seconds: Option<i64>) -> Result<Job, DomainError> {
        let mut payload: Map<String, Value> = Map::new();
        payload.insert("blob_id".into(), json!(blob_ref.id));
        payload.insert("kind".into(), json!(blob_ref.kind.as_str()));
        payload.insert("size_bytes".into(), json!(blob_ref.size_bytes));
        let mut run_after: Option<DateTime<Utc>> = None;
        if let Some(flood_wait_seconds) = flood_wait_seconds {
            let wait = flood_wait_seconds.max(0) as f64 + (self.jitter)();
            let at = self.clock.now() + Duration::microseconds((wait * 1_000_000.0).round() as i64);
            payload.insert("flood_wait_until".into(), json!(utc_isoformat(at)));
            payload.insert("retry_after_seconds".into(), json!(flood_wait_seconds));
            run_after = Some(at);
        }
        // `with_space`: the job payload names the blob's space.
        payload.insert(SPACE_ID_PARAM.into(), json!(blob_ref.space_id));
        let mut job = self
            .jobs
            .enqueue(
                JobType::RemoteUpload,
                upload_priority(blob_ref.kind),
                payload,
                EnqueueOptions {
                    asset_id: blob_ref.asset_id.clone(),
                    max_attempts: REMOTE_UPLOAD_MAX_ATTEMPTS,
                },
            )
            .await?;
        if run_after.is_some() {
            job.run_after = run_after;
            self.jobs.save(&job).await?;
        }
        Ok(job)
    }
}

#[async_trait]
impl crate::media::service::RemoteUploadSchedulerPort for StoragePipelineService {
    async fn schedule_many(&self, blob_refs: &[BlobRef]) -> Result<i64, DomainError> {
        StoragePipelineService::schedule_many(self, blob_refs).await
    }
}

#[async_trait]
impl crate::ingestion::assets::RemoteUploadSchedulerPort for StoragePipelineService {
    async fn schedule(&self, blob_ref: &BlobRef) -> Result<bool, DomainError> {
        StoragePipelineService::schedule(self, blob_ref).await
    }
}

/// An `AssetMetadata` with only the four required fields set (`original_filename`, `mime_type`,
/// `size_bytes`, `sha256`), for derived blobs and packs.
pub fn plain_asset_metadata(original_filename: &str, mime_type: &str, size_bytes: i64, sha256: &str) -> AssetMetadata {
    AssetMetadata {
        original_filename: original_filename.to_string(),
        mime_type: mime_type.to_string(),
        size_bytes,
        sha256: sha256.to_string(),
        taken_at: None,
        exif: None,
        taken_offset_min: None,
        taken_local: None,
        taken_source: None,
        width: None,
        height: None,
        duration_ms: None,
        gps_lat: None,
        gps_lon: None,
        camera_make: None,
        camera_model: None,
        media_subtype: None,
        motion_video_bytes: None,
        thumbhash: None,
    }
}

/// ISO-8601 of a UTC datetime (`…T…[.ffffff]+00:00`).
pub fn utc_isoformat(at: DateTime<Utc>) -> String {
    let micros = at.timestamp_subsec_micros();
    let base = at.format("%Y-%m-%dT%H:%M:%S").to_string();
    if micros == 0 {
        format!("{base}+00:00")
    } else {
        format!("{base}.{micros:06}+00:00")
    }
}

pub fn upload_priority(kind: BlobKind) -> i64 {
    match kind {
        BlobKind::Thumbnail => REMOTE_UPLOAD_PRIORITY_THUMBNAIL,
        BlobKind::Original => REMOTE_UPLOAD_PRIORITY_ORIGINAL,
        BlobKind::Playback => REMOTE_UPLOAD_PRIORITY_DERIVED,
        _ => REMOTE_UPLOAD_PRIORITY_PREVIEW,
    }
}

fn uploadable(blob_ref: &BlobRef) -> bool {
    blob_ref.backend == StorageBackend::Local
        && UPLOADABLE_KINDS.contains(&blob_ref.kind)
        && blob_ref.asset_id.is_some()
}

async fn upload_metadata(blob_ref: &BlobRef, asset: &AssetMetadata, path: &Path) -> Result<AssetMetadata, DomainError> {
    let sha256 = match &blob_ref.sha256 {
        Some(sha256) => sha256.clone(),
        None => {
            let owned = path.to_path_buf();
            crate::work_budget::spawn_blocking_with_deadline(move || sha256_file(&owned))
                .await
                .map_err(|error| DomainError::validation_failed(format!("Could not hash the blob: {error}"), None))?
                .map_err(|error| DomainError::validation_failed(format!("Could not hash the blob: {error}"), None))?
        }
    };
    if blob_ref.kind == BlobKind::Original {
        let mut metadata = asset.clone();
        metadata.size_bytes = blob_ref.size_bytes;
        metadata.sha256 = sha256;
        return Ok(metadata);
    }
    let is_webp = blob_ref.object_key.to_lowercase().ends_with(".webp")
        || path
            .extension()
            .is_some_and(|extension| extension.to_string_lossy().to_lowercase() == "webp");
    let (ext, mime) = if blob_ref.kind == BlobKind::Playback {
        ("mp4", bento_domain::playback::PLAYBACK_MIME_TYPE)
    } else if is_webp {
        ("webp", "image/webp")
    } else {
        ("jpg", "image/jpeg")
    };
    Ok(plain_asset_metadata(
        &format!("{}.{ext}", blob_ref.kind.as_str()),
        mime,
        blob_ref.size_bytes,
        &sha256,
    ))
}

async fn delete_orphan(store: &dyn RemoteBlobStorePort, remote_ref: &BlobRef) {
    if let Err(error) = store.delete_ref(remote_ref).await {
        tracing::warn!(
            "Could not delete orphaned remote blob {}: {}",
            remote_ref.id,
            error.code
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::media::test_support::{FakeBlobStore, FakeClock, FakeJobs, make_job, make_ref, metadata, now};
    use parking_lot::Mutex;

    #[derive(Default)]
    struct Catalog {
        refs: Mutex<HashMap<String, BlobRef>>,
        deleted_assets: Mutex<HashSet<String>>,
        undoing_assets: Mutex<HashSet<String>>,
        active: Mutex<HashSet<String>>,
        /// Local refs dropped while their upload runs (`replace_with_remote` answers False).
        purged_during_upload: Mutex<HashSet<String>>,
        companions: Mutex<Vec<Job>>,
    }

    impl Catalog {
        fn with(refs: Vec<BlobRef>) -> Self {
            let catalog = Self::default();
            for blob_ref in refs {
                catalog.refs.lock().insert(blob_ref.id.clone(), blob_ref);
            }
            catalog
        }
    }

    #[async_trait]
    impl PipelineCatalogPort for Catalog {
        async fn get(&self, blob_id: &str) -> Result<Option<BlobRef>, DomainError> {
            Ok(self.refs.lock().get(blob_id).cloned())
        }

        async fn asset_metadata(&self, asset_id: &str) -> Result<Option<(AssetMetadata, bool)>, DomainError> {
            Ok(Some((
                metadata("IMG_1.jpg", "image/jpeg"),
                self.deleted_assets.lock().contains(asset_id),
            )))
        }

        async fn replace_with_remote(&self, local_blob_id: &str, remote: &BlobRef) -> Result<bool, DomainError> {
            let mut refs = self.refs.lock();
            if self.purged_during_upload.lock().contains(local_blob_id) || refs.remove(local_blob_id).is_none() {
                return Ok(false);
            }
            refs.insert(remote.id.clone(), remote.clone());
            Ok(true)
        }

        async fn has_active_upload(&self, blob_id: &str) -> Result<bool, DomainError> {
            Ok(self.active.lock().contains(blob_id))
        }

        async fn is_being_undone(&self, asset_id: &str) -> Result<bool, DomainError> {
            Ok(self.undoing_assets.lock().contains(asset_id))
        }

        async fn unscheduled_local_blobs(&self, limit: i64) -> Result<Vec<BlobRef>, DomainError> {
            let mut refs: Vec<BlobRef> = self
                .refs
                .lock()
                .values()
                .filter(|blob_ref| blob_ref.backend == StorageBackend::Local)
                .cloned()
                .collect();
            refs.sort_by_key(|blob_ref| {
                (
                    upload_priority(blob_ref.kind) != REMOTE_UPLOAD_PRIORITY_ORIGINAL,
                    blob_ref.id.clone(),
                )
            });
            refs.truncate(limit as usize);
            Ok(refs)
        }

        async fn claim_pending_uploads(
            &self,
            _kinds: &HashSet<BlobKind>,
            _worker_id: &str,
            _exclude_job_id: &str,
            limit: i64,
            _now: DateTime<Utc>,
        ) -> Result<Vec<Job>, DomainError> {
            let mut jobs = self.companions.lock().clone();
            jobs.truncate(limit as usize);
            Ok(jobs)
        }
    }

    struct Files;

    impl LocalBlobFilesPort for Files {
        fn resolve(&self, blob_ref: &BlobRef) -> Result<PathBuf, DomainError> {
            Ok(PathBuf::from("/uploads").join(&blob_ref.object_key))
        }
    }

    #[derive(Default)]
    struct Cache {
        registered: Mutex<Vec<(String, PathBuf, i64)>>,
        released: Mutex<Vec<PathBuf>>,
    }

    #[async_trait]
    impl PipelineCachePort for Cache {
        async fn register(&self, blob_id: &str, path: &Path, size_bytes: i64) -> Result<(), DomainError> {
            self.registered
                .lock()
                .push((blob_id.to_string(), path.to_path_buf(), size_bytes));
            Ok(())
        }

        async fn release_local_copy(&self, path: &Path, _exclude: &[String]) -> Result<bool, DomainError> {
            self.released.lock().push(path.to_path_buf());
            Ok(true)
        }
    }

    struct Sources;

    #[async_trait]
    impl SourceFilesPort for Sources {
        async fn find_source(&self, _asset_id: &str, _size_bytes: i64) -> Result<Option<PathBuf>, DomainError> {
            Ok(Some(PathBuf::from("/photos/IMG_1.jpg")))
        }
    }

    struct Kit {
        service: StoragePipelineService,
        catalog: Arc<Catalog>,
        jobs: Arc<FakeJobs>,
        store: Arc<FakeBlobStore>,
        cache: Arc<Cache>,
        remote_on: Arc<Mutex<bool>>,
    }

    fn kit(refs: Vec<BlobRef>, sources: bool) -> Kit {
        let catalog = Arc::new(Catalog::with(refs));
        let jobs = Arc::new(FakeJobs::default());
        let store = Arc::new(FakeBlobStore::default());
        let cache = Arc::new(Cache::default());
        let remote_on = Arc::new(Mutex::new(true));
        let (switch, remote_store) = (remote_on.clone(), store.clone());
        let remote: RemoteStoreProvider = Arc::new(move || {
            if *switch.lock() {
                Some(remote_store.clone() as Arc<dyn RemoteBlobStorePort>)
            } else {
                None
            }
        });
        let service = StoragePipelineService::new(
            catalog.clone(),
            jobs.clone(),
            remote,
            Arc::new(Files),
            cache.clone(),
            Arc::new(FakeClock::default()),
            if sources {
                Some(Arc::new(Sources) as Arc<dyn SourceFilesPort>)
            } else {
                None
            },
        )
        .with_jitter(Arc::new(|| 2.0));
        Kit {
            service,
            catalog,
            jobs,
            store,
            cache,
            remote_on,
        }
    }

    fn local(id: &str, kind: BlobKind) -> BlobRef {
        make_ref(id, Some("asset_1"), kind, StorageBackend::Local)
    }

    #[tokio::test]
    async fn schedule_orders_thumbnails_first_and_skips_when_the_vault_is_not_ready() {
        let kit = kit(vec![], false);
        let refs = [
            local("orig", BlobKind::Original),
            local("prev", BlobKind::Preview),
            local("thumb", BlobKind::Thumbnail),
        ];

        assert_eq!(kit.service.schedule_many(&refs).await.unwrap(), 3);
        let calls = kit.jobs.calls();
        let order: Vec<&str> = calls.iter().map(|call| call.1["blob_id"].as_str().unwrap()).collect();
        assert_eq!(order, vec!["thumb", "orig", "prev"]);
        let first = &kit.jobs.queued.lock()[0];
        assert_eq!(first.type_, JobType::RemoteUpload);
        assert_eq!(first.priority, REMOTE_UPLOAD_PRIORITY_THUMBNAIL);
        assert_eq!(first.max_attempts, REMOTE_UPLOAD_MAX_ATTEMPTS);
        assert_eq!(first.payload[SPACE_ID_PARAM], json!("personal"));

        *kit.remote_on.lock() = false;
        assert!(!kit.service.schedule(&local("other", BlobKind::Original)).await.unwrap());
        assert!(
            !kit.service
                .schedule(&make_ref(
                    "remote",
                    Some("a"),
                    BlobKind::Original,
                    StorageBackend::Telegram
                ))
                .await
                .unwrap()
        );
    }

    #[tokio::test]
    async fn backfill_enqueues_every_local_only_blob_once_the_vault_is_ready() {
        let kit = kit(
            vec![local("thumb", BlobKind::Thumbnail), local("orig", BlobKind::Original)],
            false,
        );
        *kit.remote_on.lock() = false;
        assert_eq!(kit.service.backfill(500).await.unwrap(), 0);
        *kit.remote_on.lock() = true;
        assert_eq!(kit.service.backfill(500).await.unwrap(), 2);
        assert_eq!(kit.jobs.calls()[0].1["blob_id"], json!("orig"));
    }

    #[tokio::test]
    async fn upload_swaps_the_ref_and_keeps_the_local_copy_as_cache() {
        let kit = kit(vec![local("orig", BlobKind::Original)], false);

        let result = kit.service.upload("orig").await.unwrap();

        assert_eq!(result.outcome, UploadOutcome::Uploaded);
        let remote_ref = result.remote_ref.unwrap();
        assert_eq!(remote_ref.asset_id.as_deref(), Some("asset_1"));
        assert_eq!(remote_ref.kind, BlobKind::Original);
        assert!(kit.catalog.refs.lock().contains_key(&remote_ref.id));
        assert_eq!(kit.cache.registered.lock()[0].0, remote_ref.id);
        assert_eq!(kit.store.stored.lock()[0].3.original_filename, "IMG_1.jpg");
        assert_eq!(
            kit.service.upload("orig").await.unwrap().outcome,
            UploadOutcome::Missing
        );
        assert_eq!(
            kit.service.upload(&remote_ref.id).await.unwrap().outcome,
            UploadOutcome::AlreadyRemote
        );
    }

    #[tokio::test]
    async fn originals_backed_up_from_a_source_folder_drop_the_local_copy() {
        let kit = kit(vec![local("orig", BlobKind::Original)], true);
        let result = kit.service.upload("orig").await.unwrap();
        assert!(result.dropped_local_copy);
        assert!(kit.cache.registered.lock().is_empty());
        assert_eq!(kit.cache.released.lock().len(), 1);
    }

    #[tokio::test]
    async fn derived_blobs_upload_with_their_own_name_and_type() {
        let mut thumb = local("thumb", BlobKind::Thumbnail);
        thumb.object_key = "asset_1/thumb.webp".into();
        let kit = kit(vec![thumb], false);
        kit.service.upload("thumb").await.unwrap();
        let stored = kit.store.stored.lock();
        assert_eq!(stored[0].3.original_filename, "thumbnail.webp");
        assert_eq!(stored[0].3.mime_type, "image/webp");
    }

    #[tokio::test]
    async fn playback_copies_upload_as_mp4_videos_on_their_own() {
        let mut playback = local("play", BlobKind::Playback);
        playback.object_key = "blobs/playback/aa/aa/clip".into();
        let kit = kit(vec![playback.clone()], false);
        assert!(kit.service.schedule(&playback).await.unwrap());
        assert_eq!(kit.jobs.queued.lock()[0].priority, REMOTE_UPLOAD_PRIORITY_PREVIEW);
        assert!(!SMALL_BLOB_KINDS.contains(&BlobKind::Playback));

        kit.service.upload("play").await.unwrap();
        let stored = kit.store.stored.lock();
        assert_eq!(stored[0].2, BlobKind::Playback);
        assert_eq!(stored[0].3.original_filename, "playback.mp4");
        assert_eq!(stored[0].3.mime_type, "video/mp4");
    }

    #[tokio::test]
    async fn only_explicit_waits_reschedule_uploads() {
        let kit = kit(vec![local("orig", BlobKind::Original)], false);
        kit.store.store_errors.lock().push(DomainError::vault_locked());
        assert_eq!(
            kit.service.upload("orig").await.unwrap().outcome,
            UploadOutcome::NotReady
        );

        kit.store
            .store_errors
            .lock()
            .push(DomainError::storage_unavailable("telegram"));
        assert_eq!(kit.service.upload("orig").await.unwrap_err().code, STORAGE_UNAVAILABLE);
        assert!(kit.jobs.saved.lock().is_empty());

        kit.store
            .store_errors
            .lock()
            .push(DomainError::telegram_flood_wait(600));
        let flood = kit.service.upload("orig").await.unwrap();
        assert_eq!(flood.retry_after_seconds, Some(600));
        let job = kit.jobs.saved.lock()[0].clone();
        assert_eq!(job.run_after, Some(now() + Duration::seconds(602)));
        assert_eq!(job.payload["retry_after_seconds"], json!(600));
        assert_eq!(job.payload["flood_wait_until"], json!("2026-11-27T00:10:02+00:00"));

        kit.store
            .store_errors
            .lock()
            .push(DomainError::validation_failed("bad file", None));
        assert_eq!(kit.service.upload("orig").await.unwrap_err().code, "validation_failed");
    }

    #[tokio::test]
    async fn trashed_assets_are_deferred_and_purged_refs_leave_no_remote_parts() {
        let kit = kit(
            vec![local("orig", BlobKind::Original), local("thumb", BlobKind::Thumbnail)],
            false,
        );
        kit.catalog.deleted_assets.lock().insert("asset_1".into());
        assert_eq!(
            kit.service.upload("orig").await.unwrap().outcome,
            UploadOutcome::Deferred
        );

        kit.catalog.deleted_assets.lock().clear();
        kit.catalog.undoing_assets.lock().insert("asset_1".into());
        assert_eq!(
            kit.service.upload("orig").await.unwrap().outcome,
            UploadOutcome::Deferred
        );
        assert!(kit.store.deleted.lock().is_empty());

        kit.catalog.undoing_assets.lock().clear();
        kit.catalog.purged_during_upload.lock().insert("thumb".into());
        assert_eq!(
            kit.service.upload("thumb").await.unwrap().outcome,
            UploadOutcome::Missing
        );
        assert_eq!(kit.store.deleted.lock().len(), 1);
    }

    #[tokio::test]
    async fn pending_small_blobs_go_up_in_one_album() {
        let kit = kit(
            vec![
                local("t1", BlobKind::Thumbnail),
                local("t2", BlobKind::Thumbnail),
                local("t3", BlobKind::Thumbnail),
            ],
            false,
        );
        let ids: Vec<String> = ["t1", "t2", "t3", "t1"].iter().map(|id| id.to_string()).collect();

        let items = kit.service.upload_many(&ids).await.unwrap();

        assert_eq!(items.len(), 3);
        assert!(
            items
                .iter()
                .all(|item| item.result.as_ref().unwrap().outcome == UploadOutcome::Uploaded)
        );
        assert_eq!(*kit.store.albums.lock(), vec![3]);
    }

    #[tokio::test]
    async fn a_single_pending_small_blob_uses_store() {
        let kit = kit(vec![local("t1", BlobKind::Thumbnail)], false);
        let items = kit.service.upload_many(&["t1".to_string()]).await.unwrap();
        assert_eq!(items[0].result.as_ref().unwrap().outcome, UploadOutcome::Uploaded);
        assert!(kit.store.albums.lock().is_empty());
        assert_eq!(kit.store.stored.lock().len(), 1);
    }

    #[tokio::test]
    async fn a_failed_album_falls_back_to_one_upload_per_blob() {
        let kit = kit(
            vec![local("t1", BlobKind::Thumbnail), local("t2", BlobKind::Thumbnail)],
            false,
        );
        *kit.store.album_error.lock() = Some(DomainError::validation_failed("album rejected", None));
        let items = kit
            .service
            .upload_many(&["t1".to_string(), "t2".to_string()])
            .await
            .unwrap();
        assert!(
            items
                .iter()
                .all(|item| item.result.as_ref().unwrap().outcome == UploadOutcome::Uploaded)
        );
        assert!(kit.store.albums.lock().is_empty());
        assert_eq!(kit.store.stored.lock().len(), 2);
    }

    #[tokio::test]
    async fn network_errors_reach_each_album_job_without_creating_new_jobs() {
        let kit = kit(
            vec![local("t1", BlobKind::Thumbnail), local("t2", BlobKind::Thumbnail)],
            false,
        );
        *kit.store.album_error.lock() = Some(DomainError::simple(TELEGRAM_NETWORK, "unreachable"));
        let items = kit.service.upload_many(&["t1".into(), "t2".into()]).await.unwrap();
        assert_eq!(items.len(), 2);
        for item in items {
            assert_eq!(item.error.unwrap().code, TELEGRAM_NETWORK);
        }
        assert!(kit.jobs.saved.lock().is_empty());
        assert!(kit.store.stored.lock().is_empty());
    }

    #[tokio::test]
    async fn a_flood_wait_reschedules_the_whole_album() {
        let kit = kit(
            vec![local("t1", BlobKind::Thumbnail), local("t2", BlobKind::Thumbnail)],
            false,
        );
        *kit.store.album_error.lock() = Some(DomainError::telegram_flood_wait(600));
        let items = kit
            .service
            .upload_many(&["t1".to_string(), "t2".to_string()])
            .await
            .unwrap();
        assert!(
            items
                .iter()
                .all(|item| item.result.as_ref().unwrap().outcome == UploadOutcome::Rescheduled)
        );
        assert_eq!(kit.jobs.saved.lock().len(), 2);
    }

    #[tokio::test]
    async fn companions_are_claimed_only_for_small_blob_uploads() {
        let kit = kit(vec![], false);
        let companion = make_job("job_2", JobType::RemoteUpload, Map::new(), None);
        kit.catalog.companions.lock().push(companion);
        let mut thumb_job = make_job("job_1", JobType::RemoteUpload, Map::new(), None);
        thumb_job.payload.insert("kind".into(), json!("thumbnail"));
        assert_eq!(
            kit.service
                .claim_batch_companions(&thumb_job, "w1")
                .await
                .unwrap()
                .len(),
            1
        );

        let mut original_job = thumb_job.clone();
        original_job.payload.insert("kind".into(), json!("original"));
        assert!(
            kit.service
                .claim_batch_companions(&original_job, "w1")
                .await
                .unwrap()
                .is_empty()
        );
    }

    #[tokio::test]
    async fn exhausted_uploads_are_parked_as_retryable_failed_jobs() {
        let kit = kit(vec![local("orig", BlobKind::Original)], false);
        let parked = kit
            .service
            .park_failure("orig", &"x".repeat(600))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(parked.status, JobStatus::Failed);
        assert_eq!(parked.attempts, 0);
        assert_eq!(parked.error.as_ref().unwrap().len(), 500);
        assert!(kit.service.park_failure("missing", "boom").await.unwrap().is_none());
    }

    #[test]
    fn isoformat_keeps_the_offset_and_microseconds() {
        let at = now() + Duration::microseconds(1_500_000);
        assert_eq!(utc_isoformat(at), "2026-11-27T00:00:01.500000+00:00");
        assert_eq!(utc_isoformat(now()), "2026-11-27T00:00:00+00:00");
    }
}
