//! Google Takeout (Google Photos) import: preview, start, the `takeout_import` job (planning, then batches), pause,
//! resume, retry of failed items and cancel. See `docs/design/takeout-import.md` and
//! `docs/api/takeout-import-contract.md`.
//!
//! A start stores the import as `planning` and queues the job, which plans it (or reuses the plan of the last preview
//! of the same, unchanged sources) and stores one row per media file. Each batch then extracts its files one by one to
//! a temporary file, ingests it as a normal photo upload (sha256 dedup, AUTO placement, source kind `takeout`, the
//! sidecar's capture time and location), then applies the favorite and the albums. An item that fails is recorded
//! and the import goes on; a source that went away stops the import as `source_missing`, and a full or unwritable
//! disk pauses it (`reason`), the item staying pending in both cases.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant, SystemTime};

use async_trait::async_trait;
use serde_json::{Map, Value};

use bento_domain::asset_sources::AssetSourceKind;
use bento_domain::assets::{Asset, AssetMode};
use bento_domain::errors::{ALBUM_NOT_FOUND, DomainError, STORAGE_UNAVAILABLE, VALIDATION_FAILED};
use bento_domain::imports::CONTENT_UNREADABLE;
use bento_domain::jobs::JobType;
use bento_domain::photo_layout::Placement;
use bento_domain::takeout::{
    EntryKey, MAX_JSON_BYTES, TakeoutAlbumMetadata, TakeoutAlbumRef, TakeoutEntryInfo, TakeoutJsonKind, TakeoutPlan,
    TakeoutPreview, TakeoutSidecar, build_plan, json_kind,
};
use bento_domain::takeout_import::{
    ERROR_TOO_MANY_ATTEMPTS, REASON_IMPORT_RUNNING, REASON_INSIDE_DATA_DIR, REASON_NOT_A_TAKEOUT,
    REASON_NOTHING_TO_RETRY, REASON_PLANNING_FAILED, REASON_STORAGE_FULL, REASON_STORAGE_UNAVAILABLE,
    TAKEOUT_BATCH_SIZE, TAKEOUT_ERRORS_LIMIT, TAKEOUT_LIST_LIMIT, TAKEOUT_MAX_ATTEMPTS, TAKEOUT_MAX_PATHS,
    TakeoutCounters, TakeoutImport, TakeoutImportAction, TakeoutImportItem, TakeoutImportSource, TakeoutImportStatus,
    TakeoutItemError, TakeoutItemStatus, conflict, import_not_found, invalid_source,
};
use bento_ports::jobs::{EnqueueOptions, JobQueuePort};
use bento_ports::repositories::ClockPort;
use bento_ports::takeout::{
    CONTENT_URI_PREFIX, REASON_IO, REASON_NOT_ABSOLUTE, REASON_NOT_FOUND, REASON_UNREADABLE_ZIP,
    REASON_UNSUPPORTED_SOURCE, SOURCE_ERROR_REASONS, TakeoutArchivePort, TakeoutImportRepositoryPort,
    TakeoutSourceInfo, TakeoutSourceKind, TakeoutSourceRef, is_content_uri, takeout_error_reason, takeout_source_error,
};

use crate::backup::{BackupJobsPort, is_relative_to, resolve_lenient};
use crate::inbox::{IngestionPort, new_temp_file};
use crate::ingestion::UploadedAssetFile;
use crate::photos::{CreateAlbumCommand, PhotosUseCases};
use crate::upload::source_hint;
use crate::work_budget::check_safe_boundary;

const LOGGER: &str = "bento.takeout_import";
/// Below thumbnails and metadata (`JobPriority`): the files a batch adds get their thumbnails before the next batch.
pub const TAKEOUT_JOB_PRIORITY: i64 = 5;
/// Attempts of one `takeout_import` job.
const TAKEOUT_JOB_ATTEMPTS: i64 = 5;
/// Label of the asset source rows (`asset_sources.label`).
pub const TAKEOUT_SOURCE_LABEL: &str = "Google Photos";
/// How long the plan of the last preview is kept for a start of the same sources.
const PLAN_CACHE_TTL: Duration = Duration::from_secs(30 * 60);

/// What the import needs from the photo library besides ingestion: favorites and albums.
#[async_trait]
pub trait TakeoutLibraryPort: Send + Sync {
    /// Marks the asset favorite; never takes the mark off, and writes nothing when it is already there.
    async fn set_favorite(&self, asset_id: &str) -> Result<(), DomainError>;

    /// A new album; returns its id.
    async fn create_album(&self, title: &str) -> Result<String, DomainError>;

    /// Adds the assets the album does not hold yet (only those are written and synced). Fails with
    /// `album_not_found` when the album is gone (the person deleted it).
    async fn add_to_album(&self, album_id: &str, asset_ids: &[String]) -> Result<(), DomainError>;
}

#[async_trait]
impl TakeoutLibraryPort for PhotosUseCases {
    async fn set_favorite(&self, asset_id: &str) -> Result<(), DomainError> {
        PhotosUseCases::set_favorite(self, asset_id, true).await?;
        Ok(())
    }

    async fn create_album(&self, title: &str) -> Result<String, DomainError> {
        let album = PhotosUseCases::create_album(
            self,
            &CreateAlbumCommand {
                title: title.to_string(),
                space_id: None,
            },
        )
        .await?;
        Ok(album.id)
    }

    async fn add_to_album(&self, album_id: &str, asset_ids: &[String]) -> Result<(), DomainError> {
        self.add_assets_to_album(album_id, asset_ids).await?;
        Ok(())
    }
}

/// One source of a preview.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TakeoutPreviewSource {
    pub path: String,
    pub kind: String,
    pub entries: u64,
}

/// `POST /api/imports/takeout/preview`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TakeoutPreviewResult {
    pub sources: Vec<TakeoutPreviewSource>,
    pub preview: TakeoutPreview,
}

/// An import as the API shows it.
#[derive(Debug, Clone, PartialEq)]
pub struct TakeoutImportView {
    pub import: TakeoutImport,
    /// Per source: whether its path is still there. A `content://` document is not opened to check (its provider
    /// may download it): it reads as available unless the import waits as `source_missing`.
    pub available: Vec<bool>,
    /// The first failed items.
    pub errors: Vec<TakeoutItemError>,
}

/// How one item ended, or why the batch must stop (the item stays pending).
enum ItemOutcome {
    Settled(Box<TakeoutImportItem>),
    SourceMissing,
    /// Bento's own storage failed: pause with this reason.
    StorageStopped(&'static str),
}

/// One version of a source as a cached plan saw it: a zip's path, size and modification time, or a document's URI
/// (it cannot be checked without opening it).
#[derive(Debug, Clone, PartialEq, Eq)]
enum SourceStamp {
    File {
        path: PathBuf,
        len: u64,
        modified: Option<SystemTime>,
    },
    Document(String),
}

struct CachedPlan {
    stamps: Vec<SourceStamp>,
    infos: Vec<TakeoutSourceInfo>,
    plan: Arc<TakeoutPlan>,
    at: Instant,
}

type Planned = (Vec<TakeoutSourceInfo>, Arc<TakeoutPlan>);

/// Raises the extraction's cancel flag and removes the temporary file when the item ends, also when the job's future
/// is dropped mid-copy (the blocking copy then stops at its next buffer instead of writing on).
struct ExtractGuard {
    cancel: Arc<AtomicBool>,
    path: PathBuf,
}

impl Drop for ExtractGuard {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::SeqCst);
        if let Err(error) = std::fs::remove_file(&self.path)
            && error.kind() != std::io::ErrorKind::NotFound
        {
            tracing::debug!(target: LOGGER, "Could not remove a Takeout temporary file: {}", error.kind());
        }
    }
}

pub struct TakeoutImportService {
    archive: Arc<dyn TakeoutArchivePort>,
    repo: Arc<dyn TakeoutImportRepositoryPort>,
    ingestion: Arc<dyn IngestionPort>,
    library: Arc<dyn TakeoutLibraryPort>,
    jobs: Arc<dyn JobQueuePort>,
    job_state: Arc<dyn BackupJobsPort>,
    clock: Arc<dyn ClockPort>,
    data_dir: PathBuf,
    temp_dir: PathBuf,
    new_id: Arc<dyn Fn() -> String + Send + Sync>,
    batch_size: usize,
    /// Starts, resumes and retries one at a time, so two of them cannot both pass the "no import running" check.
    starting: tokio::sync::Mutex<()>,
    /// The plan of the last preview, for a start of the same sources.
    plan_cache: parking_lot::Mutex<Option<CachedPlan>>,
}

impl TakeoutImportService {
    /// `temp_dir` holds the file being ingested (removed after each item and on engine start); `new_id` makes
    /// `tki_…` ids.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        archive: Arc<dyn TakeoutArchivePort>,
        repo: Arc<dyn TakeoutImportRepositoryPort>,
        ingestion: Arc<dyn IngestionPort>,
        library: Arc<dyn TakeoutLibraryPort>,
        jobs: Arc<dyn JobQueuePort>,
        job_state: Arc<dyn BackupJobsPort>,
        clock: Arc<dyn ClockPort>,
        data_dir: PathBuf,
        temp_dir: PathBuf,
        new_id: Arc<dyn Fn() -> String + Send + Sync>,
    ) -> Self {
        Self {
            archive,
            repo,
            ingestion,
            library,
            jobs,
            job_state,
            clock,
            data_dir,
            temp_dir,
            new_id,
            batch_size: TAKEOUT_BATCH_SIZE,
            starting: tokio::sync::Mutex::new(()),
            plan_cache: parking_lot::Mutex::new(None),
        }
    }

    /// Items per batch (tests).
    pub fn with_batch_size(mut self, batch_size: usize) -> Self {
        self.batch_size = batch_size.max(1);
        self
    }

    // Preview and start -------------------------------------------------------------------------------------------

    /// Plans the sources and keeps the plan, so a start of the same unchanged zips does not read them again.
    pub async fn preview(&self, paths: &[String]) -> Result<TakeoutPreviewResult, DomainError> {
        let sources = self.validate_paths(paths).await?;
        let result = self.plan_cached(&sources).await;
        // Nothing else reads the zips until an import runs: let the person move or eject them meanwhile.
        self.release_if_idle().await;
        let (infos, plan) = result?;
        Ok(TakeoutPreviewResult {
            sources: preview_sources(&sources, &infos),
            preview: plan.preview.clone(),
        })
    }

    /// Stores the import as `planning` and queues the job that plans it; answers right after checking the paths.
    /// `409 conflict` (`import_running`) while another import is planning or importing.
    pub async fn start(&self, paths: &[String]) -> Result<TakeoutImportView, DomainError> {
        let sources = self.validate_paths(paths).await?;
        let _starting = self.starting.lock().await;
        self.ensure_none_running().await?;
        let now = self.clock.now();
        let mut stored = Vec::with_capacity(sources.len());
        for source in &sources {
            stored.push(TakeoutImportSource {
                path: source_text(source),
                kind: source_kind(source).await.as_str().to_string(),
            });
        }
        let import = TakeoutImport {
            id: (self.new_id)(),
            status: TakeoutImportStatus::Planning,
            sources: stored,
            total: 0,
            counters: TakeoutCounters::default(),
            albums: BTreeMap::new(),
            current: None,
            reason: None,
            created_at: now,
            updated_at: now,
            finished_at: None,
        };
        self.repo.create(&import, &[]).await?;
        if let Err(error) = self.ensure_job(&import.id).await {
            // Without its job the import would block every later start.
            self.repo.delete(&import.id).await?;
            return Err(error);
        }
        tracing::info!(target: LOGGER, "Takeout import {} queued for planning", import.id);
        self.view(import).await
    }

    // Reading ---------------------------------------------------------------------------------------------------

    pub async fn list(&self) -> Result<Vec<TakeoutImportView>, DomainError> {
        let mut views = Vec::new();
        for import in self.repo.list(TAKEOUT_LIST_LIMIT).await? {
            self.keep_job_alive(&import).await;
            views.push(self.view(import).await?);
        }
        Ok(views)
    }

    pub async fn get(&self, import_id: &str) -> Result<TakeoutImportView, DomainError> {
        let import = self.require(import_id).await?;
        self.keep_job_alive(&import).await;
        self.view(import).await
    }

    // Pause, resume, retry, cancel -----------------------------------------------------------------------------

    pub async fn pause(&self, import_id: &str) -> Result<TakeoutImportView, DomainError> {
        self.act(import_id, TakeoutImportAction::Pause).await
    }

    /// Re-checks the sources: back to `importing` (and a batch queued), or `source_missing` again.
    pub async fn resume(&self, import_id: &str) -> Result<TakeoutImportView, DomainError> {
        self.act(import_id, TakeoutImportAction::Resume).await
    }

    /// Failed items back to pending, then on like a resume. `409 conflict` (`nothing_to_retry`) without failed items.
    pub async fn retry_failed(&self, import_id: &str) -> Result<TakeoutImportView, DomainError> {
        self.act(import_id, TakeoutImportAction::RetryFailed).await
    }

    /// Keeps what was already imported.
    pub async fn cancel(&self, import_id: &str) -> Result<TakeoutImportView, DomainError> {
        self.act(import_id, TakeoutImportAction::Cancel).await
    }

    async fn act(&self, import_id: &str, action: TakeoutImportAction) -> Result<TakeoutImportView, DomainError> {
        let restarts = matches!(action, TakeoutImportAction::Resume | TakeoutImportAction::RetryFailed);
        // A resume or retry races a start like another start would.
        let _starting = if restarts {
            Some(self.starting.lock().await)
        } else {
            None
        };
        let import = self.require(import_id).await?;
        let mut next = import.status.after(action)?;
        if action == TakeoutImportAction::RetryFailed && import.counters.failed == 0 {
            return Err(conflict(
                REASON_NOTHING_TO_RETRY,
                "This Takeout import has no failed files",
            ));
        }
        if restarts && import.status != TakeoutImportStatus::Importing {
            if self.archive_sources_ready(&import).await? {
                self.ensure_none_running().await?;
            } else {
                next = TakeoutImportStatus::SourceMissing;
            }
        }
        let now = self.clock.now();
        if action == TakeoutImportAction::RetryFailed {
            let reset = self.repo.retry_failed(import_id, now).await?;
            tracing::info!(target: LOGGER, "Takeout import {import_id}: {reset} failed file(s) to retry");
        }
        let finished_at = (next == TakeoutImportStatus::Cancelled).then_some(now);
        if !self
            .repo
            .set_status(import_id, &[import.status], next, None, finished_at, now)
            .await?
        {
            // Changed meanwhile (a batch finished it, another request): judge again from the new status.
            let current = self.require(import_id).await?;
            let again = current.status.after(action)?;
            if !(restarts
                && again == TakeoutImportStatus::Importing
                && self
                    .repo
                    .set_status(import_id, &[current.status], again, None, None, now)
                    .await?)
            {
                return self.view(current).await;
            }
            next = again;
        }
        if next == TakeoutImportStatus::Importing {
            self.ensure_job(import_id).await?;
        } else {
            self.release_if_idle().await;
        }
        self.get(import_id).await
    }

    // Worker ----------------------------------------------------------------------------------------------------

    /// The `takeout_import` job: plans the oldest import that is `planning`, or runs one batch of the one that is
    /// `importing` (the payload's id is informative), then queues the next job while any import still plans or
    /// imports. Returns whether one does. When none does, the reader closes the zips it kept open.
    pub async fn run_job(&self) -> Result<bool, DomainError> {
        let running = self.running().await?;
        let Some(import) = running.into_iter().last() else {
            self.archive.release();
            return Ok(false);
        };
        if import.status == TakeoutImportStatus::Planning {
            self.plan_import(&import).await?;
        } else {
            self.run_batch(&import.id).await?;
        }
        match self.running().await?.into_iter().last() {
            Some(next) => {
                self.ensure_job(&next.id).await?;
                Ok(true)
            }
            None => {
                self.archive.release();
                Ok(false)
            }
        }
    }

    /// Imports up to the batch size of open items. Returns whether items remain and the import still imports.
    pub async fn run_batch(&self, import_id: &str) -> Result<bool, DomainError> {
        let mut import = self.require(import_id).await?;
        if import.status != TakeoutImportStatus::Importing {
            return Ok(false);
        }
        let sources = source_refs(&import);
        for item in self.repo.open_items(import_id, self.batch_size).await? {
            // Bounded runs (Android) stop between files; the rest stays open.
            check_safe_boundary().map_err(DomainError::from)?;
            // A pause or cancel takes effect between files.
            if self.require(import_id).await?.status != TakeoutImportStatus::Importing {
                return Ok(false);
            }
            if item.attempts >= TAKEOUT_MAX_ATTEMPTS {
                // Taken that many times without settling (it crashed the engine each time): give up on it.
                tracing::warn!(target: LOGGER, "Takeout item {} failed after {} attempts", item.idx, item.attempts);
                let mut failed = item.clone();
                failed.status = TakeoutItemStatus::Failed;
                failed.error = Some(ERROR_TOO_MANY_ATTEMPTS.to_string());
                self.repo
                    .record_item(import_id, &failed, None, self.clock.now())
                    .await?;
                continue;
            }
            let mut taken = item.clone();
            taken.status = TakeoutItemStatus::Importing;
            taken.attempts += 1;
            self.repo
                .record_item(import_id, &taken, Some(&item.rel_path), self.clock.now())
                .await?;
            // Put back as it was: a stop is not the item's fault and spends no attempt.
            let mut untaken = item.clone();
            untaken.status = TakeoutItemStatus::Pending;
            match self.import_item(&mut import, &sources, &taken).await {
                Ok(ItemOutcome::Settled(settled)) => {
                    self.repo
                        .record_item(import_id, &settled, Some(&item.rel_path), self.clock.now())
                        .await?;
                }
                Ok(ItemOutcome::SourceMissing) => {
                    self.repo
                        .record_item(import_id, &untaken, None, self.clock.now())
                        .await?;
                    self.stop(import_id, TakeoutImportStatus::SourceMissing, None).await?;
                    tracing::info!(target: LOGGER, "Takeout import {import_id} waits for a missing source");
                    return Ok(false);
                }
                Ok(ItemOutcome::StorageStopped(reason)) => {
                    self.repo
                        .record_item(import_id, &untaken, None, self.clock.now())
                        .await?;
                    self.stop(import_id, TakeoutImportStatus::Paused, Some(reason)).await?;
                    tracing::warn!(target: LOGGER, "Takeout import {import_id} paused: {reason}");
                    return Ok(false);
                }
                Err(error) if crate::work_budget::is_work_budget_exceeded(&error) => {
                    self.repo
                        .record_item(import_id, &untaken, None, self.clock.now())
                        .await?;
                    return Err(error);
                }
                Err(error) => {
                    tracing::warn!(target: LOGGER, "Takeout item {} failed: {}", item.idx, error.code);
                    let mut failed = taken.clone();
                    failed.status = TakeoutItemStatus::Failed;
                    failed.error = Some(error.code.clone());
                    self.repo
                        .record_item(import_id, &failed, None, self.clock.now())
                        .await?;
                }
            }
        }
        if !self.repo.open_items(import_id, 1).await?.is_empty() {
            return Ok(self.require(import_id).await?.status == TakeoutImportStatus::Importing);
        }
        let now = self.clock.now();
        if self
            .repo
            .set_status(
                import_id,
                &[TakeoutImportStatus::Importing],
                TakeoutImportStatus::Done,
                None,
                Some(now),
                now,
            )
            .await?
        {
            tracing::info!(target: LOGGER, "Takeout import {import_id} done");
        }
        Ok(false)
    }

    /// On engine start (every worker mode): remove temporary files left by a killed batch and queue a job for an
    /// import left planning or importing without a waiting one. Returns how many jobs were queued.
    pub async fn resume_after_restart(&self) -> Result<usize, DomainError> {
        if let Err(error) = tokio::fs::remove_dir_all(&self.temp_dir).await
            && error.kind() != std::io::ErrorKind::NotFound
        {
            tracing::debug!(target: LOGGER, "Could not clear the Takeout temporary folder: {}", error.kind());
        }
        let mut queued = 0;
        for import in self.running().await? {
            if self.ensure_job(&import.id).await? {
                queued += 1;
            }
        }
        Ok(queued)
    }

    // Internals -------------------------------------------------------------------------------------------------

    async fn require(&self, import_id: &str) -> Result<TakeoutImport, DomainError> {
        self.repo
            .get(import_id)
            .await?
            .ok_or_else(|| import_not_found(import_id))
    }

    /// Planning or importing, newest first.
    async fn running(&self) -> Result<Vec<TakeoutImport>, DomainError> {
        self.repo
            .with_status(&[TakeoutImportStatus::Planning, TakeoutImportStatus::Importing])
            .await
    }

    async fn view(&self, import: TakeoutImport) -> Result<TakeoutImportView, DomainError> {
        let mut available = Vec::with_capacity(import.sources.len());
        for source in &import.sources {
            available.push(if is_content_uri(&source.path) {
                import.status != TakeoutImportStatus::SourceMissing
            } else {
                tokio::fs::try_exists(&source.path).await.unwrap_or(false)
            });
        }
        let errors = if import.counters.failed > 0 {
            self.repo.errors(&import.id, TAKEOUT_ERRORS_LIMIT).await?
        } else {
            Vec::new()
        };
        Ok(TakeoutImportView {
            import,
            available,
            errors,
        })
    }

    async fn ensure_none_running(&self) -> Result<(), DomainError> {
        if self.running().await?.is_empty() {
            Ok(())
        } else {
            Err(conflict(REASON_IMPORT_RUNNING, "Another Takeout import is running"))
        }
    }

    /// Queues a batch unless one is already waiting. Returns whether one was queued.
    async fn ensure_job(&self, import_id: &str) -> Result<bool, DomainError> {
        if self.job_state.has_waiting(JobType::TakeoutImport, None).await? {
            return Ok(false);
        }
        let mut payload = Map::new();
        payload.insert("import_id".into(), Value::from(import_id));
        self.jobs
            .enqueue(
                JobType::TakeoutImport,
                TAKEOUT_JOB_PRIORITY,
                payload,
                EnqueueOptions {
                    asset_id: None,
                    max_attempts: TAKEOUT_JOB_ATTEMPTS,
                },
            )
            .await?;
        Ok(true)
    }

    /// A running import whose job is gone (it ran out of attempts, or a start lost it) gets a new one. Never fails
    /// the read that asked.
    async fn keep_job_alive(&self, import: &TakeoutImport) {
        if !import.status.is_running() {
            return;
        }
        let alive = async {
            Ok::<_, DomainError>(
                self.job_state.has_waiting(JobType::TakeoutImport, None).await?
                    || self.job_state.has_running(JobType::TakeoutImport).await?,
            )
        };
        let result = match alive.await {
            Ok(true) => Ok(false),
            Ok(false) => self.ensure_job(&import.id).await,
            Err(error) => Err(error),
        };
        match result {
            Ok(true) => tracing::info!(target: LOGGER, "Takeout import {} had no job: queued one", import.id),
            Ok(false) => {}
            Err(error) => tracing::warn!(target: LOGGER, "Could not check the Takeout job: {}", error.code),
        }
    }

    /// Closes the zips the reader keeps open, unless an import plans or imports.
    async fn release_if_idle(&self) {
        if self.running().await.is_ok_and(|running| running.is_empty()) {
            self.archive.release();
        }
    }

    /// The engine stops a running import (`source_missing`, or paused with a storage `reason`).
    async fn stop(&self, import_id: &str, to: TakeoutImportStatus, reason: Option<&str>) -> Result<(), DomainError> {
        let now = self.clock.now();
        self.repo
            .set_status(import_id, &[TakeoutImportStatus::Importing], to, reason, None, now)
            .await?;
        Ok(())
    }

    /// Plans an import that is `planning` and stores its items (`importing`, or `done` when it holds no media). A
    /// plan that cannot be made fails the import with the reason (`not_a_takeout`, `unreadable_zip`, ...).
    async fn plan_import(&self, import: &TakeoutImport) -> Result<(), DomainError> {
        check_safe_boundary().map_err(DomainError::from)?;
        let sources = source_refs(import);
        let now = self.clock.now();
        let (infos, plan) = match self.plan_cached(&sources).await {
            Ok(planned) => planned,
            Err(error) => {
                let reason = planning_reason(&error);
                tracing::warn!(target: LOGGER, "Takeout import {} could not be planned: {reason}", import.id);
                self.repo
                    .set_status(
                        &import.id,
                        &[TakeoutImportStatus::Planning],
                        TakeoutImportStatus::Failed,
                        Some(&reason),
                        Some(now),
                        now,
                    )
                    .await?;
                return Ok(());
            }
        };
        let items: Vec<TakeoutImportItem> = plan
            .items
            .iter()
            .enumerate()
            .map(|(idx, item)| TakeoutImportItem::from_plan(idx as u64, item))
            .collect();
        let skipped_trash = plan.preview.skipped_trash;
        let empty = items.is_empty();
        let mut planned = import.clone();
        planned.status = if empty {
            TakeoutImportStatus::Done
        } else {
            TakeoutImportStatus::Importing
        };
        for (source, info) in planned.sources.iter_mut().zip(&infos) {
            source.kind = info.kind.as_str().to_string();
        }
        planned.total = items.len() as u64 + skipped_trash;
        planned.counters = TakeoutCounters {
            skipped: skipped_trash,
            ..TakeoutCounters::default()
        };
        planned.reason = None;
        planned.updated_at = now;
        planned.finished_at = empty.then_some(now);
        let stored = self.repo.store_plan(&planned, &items).await?;
        // The plan now lives in the import's rows.
        self.plan_cache.lock().take();
        if stored {
            tracing::info!(target: LOGGER, "Takeout import {} planned with {} items", import.id, items.len());
        }
        Ok(())
    }

    /// The plan of the last preview when the sources are the same and unchanged, else a new plan (kept for the next
    /// call when every source is a zip or a document).
    async fn plan_cached(&self, sources: &[TakeoutSourceRef]) -> Result<Planned, DomainError> {
        let stamps = source_stamps(sources).await;
        if let Some(stamps) = &stamps {
            let mut cache = self.plan_cache.lock();
            if cache
                .as_ref()
                .is_some_and(|cached| cached.at.elapsed() > PLAN_CACHE_TTL)
            {
                *cache = None;
            }
            if let Some(cached) = cache.as_ref().filter(|cached| cached.stamps == *stamps) {
                return Ok((cached.infos.clone(), cached.plan.clone()));
            }
        }
        let archive = self.archive.clone();
        let refs = sources.to_vec();
        let (infos, plan) = tokio::task::spawn_blocking(move || plan_sources(archive.as_ref(), &refs))
            .await
            .map_err(|_| DomainError::storage_unavailable("filesystem"))??;
        let plan = Arc::new(plan);
        *self.plan_cache.lock() = stamps.map(|stamps| CachedPlan {
            stamps,
            infos: infos.clone(),
            plan: plan.clone(),
            at: Instant::now(),
        });
        Ok((infos, plan))
    }

    /// Absolute, existing, outside Bento's data directory; returned canonical and without repeats. Where the archive
    /// opens documents (Android), a `content://` URI is a document source, kept as given (the host opens only
    /// documents the app holds a persisted read grant for).
    async fn validate_paths(&self, paths: &[String]) -> Result<Vec<TakeoutSourceRef>, DomainError> {
        if paths.is_empty() || paths.len() > TAKEOUT_MAX_PATHS {
            return Err(DomainError::validation_failed(
                format!("Pass between 1 and {TAKEOUT_MAX_PATHS} paths"),
                bento_domain::details! {"reason" => "invalid_paths"},
            ));
        }
        let data_dir = self.data_dir.clone();
        let paths = paths.to_vec();
        let opens_documents = self.archive.opens_documents();
        tokio::task::spawn_blocking(move || {
            let data_dir = resolve_lenient(&data_dir);
            let mut seen = HashSet::new();
            let mut resolved = Vec::new();
            for (index, raw) in paths.iter().enumerate() {
                if is_content_uri(raw) {
                    if !opens_documents {
                        return Err(invalid_source(REASON_UNSUPPORTED_SOURCE, index));
                    }
                    if !is_well_formed_content_uri(raw) {
                        return Err(invalid_source(REASON_NOT_FOUND, index));
                    }
                    let source = TakeoutSourceRef::Document(raw.clone());
                    if seen.insert(source.clone()) {
                        resolved.push(source);
                    }
                    continue;
                }
                let path = Path::new(raw);
                if raw.contains('\0') || !path.is_absolute() {
                    return Err(invalid_source(REASON_NOT_ABSOLUTE, index));
                }
                let canonical = std::fs::canonicalize(path).map_err(|_| invalid_source(REASON_NOT_FOUND, index))?;
                if is_relative_to(&canonical, &data_dir) || is_relative_to(&data_dir, &canonical) {
                    return Err(invalid_source(REASON_INSIDE_DATA_DIR, index));
                }
                let source = TakeoutSourceRef::Path(canonical);
                if seen.insert(source.clone()) {
                    resolved.push(source);
                }
            }
            Ok(resolved)
        })
        .await
        .map_err(|_| DomainError::storage_unavailable("filesystem"))?
    }

    async fn archive_sources_ready(&self, import: &TakeoutImport) -> Result<bool, DomainError> {
        let archive = self.archive.clone();
        let refs = source_refs(import);
        let infos = tokio::task::spawn_blocking(move || archive.inspect(&refs))
            .await
            .map_err(|_| DomainError::storage_unavailable("filesystem"))??;
        Ok(infos.iter().all(|info| info.readable))
    }

    /// Whether the source of a failed entry read is still there (a read error on an unplugged disk looks like a bad
    /// entry).
    async fn source_still_there(&self, sources: &[TakeoutSourceRef], source_index: usize) -> bool {
        let archive = self.archive.clone();
        let refs = sources.to_vec();
        match tokio::task::spawn_blocking(move || archive.check_source(&refs, source_index)).await {
            Ok(Ok(())) => true,
            Ok(Err(error)) => !is_source_error(&error),
            Err(_) => true,
        }
    }

    async fn import_item(
        &self,
        import: &mut TakeoutImport,
        sources: &[TakeoutSourceRef],
        item: &TakeoutImportItem,
    ) -> Result<ItemOutcome, DomainError> {
        let outcome = self.extract_and_ingest(sources, item).await;
        let result = match outcome {
            Ok(result) => result,
            Err(error) if is_source_error(&error) => return Ok(ItemOutcome::SourceMissing),
            Err(error) => {
                if let Some(reason) = storage_stop_reason(&error) {
                    return Ok(ItemOutcome::StorageStopped(reason));
                }
                if error.is(CONTENT_UNREADABLE)
                    && takeout_error_reason(&error) == Some(REASON_IO)
                    && !self.source_still_there(sources, item.source_index).await
                {
                    return Ok(ItemOutcome::SourceMissing);
                }
                return Err(error);
            }
        };
        let asset = result.asset;
        // An earlier attempt of this item made the asset, then the engine stopped before the item settled.
        let made_by_this_item = !result.duplicate || item.asset_id.as_deref() == Some(asset.id.as_str());
        if !result.duplicate {
            let mut ingested = item.clone();
            ingested.asset_id = Some(asset.id.clone());
            self.repo
                .record_item(&import.id, &ingested, Some(&item.rel_path), self.clock.now())
                .await?;
        }
        let mut settled = item.clone();
        settled.asset_id = Some(asset.id.clone());
        settled.status = if made_by_this_item {
            TakeoutItemStatus::Done
        } else if asset.is_deleted() {
            TakeoutItemStatus::Skipped
        } else {
            TakeoutItemStatus::Duplicate
        };
        if settled.status != TakeoutItemStatus::Skipped {
            self.apply_library(import, item, &asset).await;
        }
        Ok(ItemOutcome::Settled(Box::new(settled)))
    }

    /// Extracts the item to a temporary file and ingests it. The file is removed when this ends, or when the future
    /// is dropped (the copy is cancelled then).
    async fn extract_and_ingest(
        &self,
        sources: &[TakeoutSourceRef],
        item: &TakeoutImportItem,
    ) -> Result<crate::upload::UploadAssetResult, DomainError> {
        tokio::fs::create_dir_all(&self.temp_dir)
            .await
            .map_err(|_| DomainError::storage_unavailable("filesystem"))?;
        let temp_path = new_temp_file(&self.temp_dir, "takeout-").await?;
        let guard = ExtractGuard {
            cancel: Arc::new(AtomicBool::new(false)),
            path: temp_path.clone(),
        };
        let archive = self.archive.clone();
        let refs = sources.to_vec();
        let cancel = guard.cancel.clone();
        let (source_index, entry, dest) = (item.source_index, item.path.clone(), temp_path.clone());
        tokio::task::spawn_blocking(move || {
            let result = archive.extract(&refs, source_index, &entry, &dest, &cancel);
            if result.is_err() {
                // Also when the item's future is gone (cancelled): nothing else would remove it.
                let _ = std::fs::remove_file(&dest);
            }
            result
        })
        .await
        .map_err(|_| DomainError::storage_unavailable("filesystem"))??;
        let result = self.ingestion.upload_file(self.upload(item, &temp_path)).await;
        drop(guard);
        result
    }

    fn upload(&self, item: &TakeoutImportItem, temp_path: &Path) -> UploadedAssetFile {
        let mut file = UploadedAssetFile::new(temp_path, item.file_name.clone());
        file.mode = Some(AssetMode::Photos);
        file.placement = Some(Placement::Auto);
        file.source = Some(source_hint(
            AssetSourceKind::Takeout,
            Some(TAKEOUT_SOURCE_LABEL.to_string()),
            None,
            "",
        ));
        file.sidecar_taken_ms = item.taken_ms;
        file.sidecar_gps = item.location;
        file.file_mtime = None;
        file
    }

    /// Favorite and albums; a failure here leaves the file imported (logged, not an item failure).
    async fn apply_library(&self, import: &mut TakeoutImport, item: &TakeoutImportItem, asset: &Asset) {
        if item.favorited
            && !asset.favorite
            && let Err(error) = self.library.set_favorite(&asset.id).await
        {
            tracing::warn!(target: LOGGER, "Could not mark a Takeout item favorite: {}", error.code);
        }
        for album in &item.albums {
            if let Err(error) = self.add_to_album(import, album, &asset.id).await {
                tracing::warn!(target: LOGGER, "Could not add a Takeout item to its album: {}", error.code);
            }
        }
    }

    /// Adds to the album this import made for `album` (by its key; named after its title), making it (once per
    /// import) when needed or gone.
    async fn add_to_album(
        &self,
        import: &mut TakeoutImport,
        album: &TakeoutAlbumRef,
        asset_id: &str,
    ) -> Result<(), DomainError> {
        let members = [asset_id.to_string()];
        if let Some(album_id) = import.albums.get(&album.key).cloned() {
            match self.library.add_to_album(&album_id, &members).await {
                Err(error) if error.is(ALBUM_NOT_FOUND) => {}
                other => return other,
            }
        }
        let album_id = self.library.create_album(&album.title).await?;
        import.albums.insert(album.key.clone(), album_id.clone());
        self.repo
            .set_albums(&import.id, &import.albums, self.clock.now())
            .await?;
        self.library.add_to_album(&album_id, &members).await
    }
}

/// What a source is before it is read: a folder, or a zip (documents are always zips; a missing path reads as one).
async fn source_kind(source: &TakeoutSourceRef) -> TakeoutSourceKind {
    match source {
        TakeoutSourceRef::Path(path) if tokio::fs::metadata(path).await.is_ok_and(|meta| meta.is_dir()) => {
            TakeoutSourceKind::Folder
        }
        _ => TakeoutSourceKind::Zip,
    }
}

/// The stamps of `sources`, or None when one is a folder (its files can change without the folder showing it) or
/// cannot be read: such plans are not cached.
async fn source_stamps(sources: &[TakeoutSourceRef]) -> Option<Vec<SourceStamp>> {
    let mut stamps = Vec::with_capacity(sources.len());
    for source in sources {
        stamps.push(match source {
            TakeoutSourceRef::Document(uri) => SourceStamp::Document(uri.clone()),
            TakeoutSourceRef::Path(path) => {
                let meta = tokio::fs::metadata(path).await.ok().filter(|meta| meta.is_file())?;
                SourceStamp::File {
                    path: path.clone(),
                    len: meta.len(),
                    modified: meta.modified().ok(),
                }
            }
        });
    }
    Some(stamps)
}

/// The import's `reason` when planning failed: the source or Takeout reason, else `planning_failed`.
fn planning_reason(error: &DomainError) -> String {
    match takeout_error_reason(error) {
        Some(reason)
            if error.is(VALIDATION_FAILED)
                && (SOURCE_ERROR_REASONS.contains(&reason) || reason == REASON_NOT_A_TAKEOUT) =>
        {
            reason.to_string()
        }
        _ => REASON_PLANNING_FAILED.to_string(),
    }
}

/// Bento's own storage failed (disk full, temporary folder unwritable): the import pauses instead of failing every
/// remaining file.
fn storage_stop_reason(error: &DomainError) -> Option<&'static str> {
    let full = crate::work::is_disk_full(&error.message) || takeout_error_reason(error) == Some(REASON_STORAGE_FULL);
    if full {
        Some(REASON_STORAGE_FULL)
    } else if error.is(STORAGE_UNAVAILABLE) {
        Some(REASON_STORAGE_UNAVAILABLE)
    } else {
        None
    }
}

/// The stored and shown form of a source: the canonical path, or the document URI.
fn source_text(source: &TakeoutSourceRef) -> String {
    match source {
        TakeoutSourceRef::Path(path) => path.to_string_lossy().into_owned(),
        TakeoutSourceRef::Document(uri) => uri.clone(),
    }
}

fn source_refs(import: &TakeoutImport) -> Vec<TakeoutSourceRef> {
    import
        .sources
        .iter()
        .map(|source| TakeoutSourceRef::from_stored(&source.path))
        .collect()
}

/// `content://<authority>/<path>`: a non-empty authority and no whitespace or control characters.
fn is_well_formed_content_uri(uri: &str) -> bool {
    let rest = &uri[CONTENT_URI_PREFIX.len()..];
    let authority = rest.split('/').next().unwrap_or_default();
    !authority.is_empty()
        && rest.len() > authority.len() + 1
        && !uri.chars().any(|c| c.is_whitespace() || c.is_control())
}

fn preview_sources(sources: &[TakeoutSourceRef], infos: &[TakeoutSourceInfo]) -> Vec<TakeoutPreviewSource> {
    sources
        .iter()
        .zip(infos)
        .map(|(source, info)| TakeoutPreviewSource {
            path: source_text(source),
            kind: info.kind.as_str().to_string(),
            entries: info.entries,
        })
        .collect()
}

/// A problem with a whole source (`validation_failed` from the archive port): it went away or changed.
fn is_source_error(error: &DomainError) -> bool {
    error.is(VALIDATION_FAILED)
        && takeout_error_reason(error).is_some_and(|reason| SOURCE_ERROR_REASONS.contains(&reason))
}

/// Inspect, list, read the JSON entries and build the plan. Blocking.
fn plan_sources(
    archive: &dyn TakeoutArchivePort,
    sources: &[TakeoutSourceRef],
) -> Result<(Vec<TakeoutSourceInfo>, TakeoutPlan), DomainError> {
    let infos = archive.inspect(sources)?;
    for (index, info) in infos.iter().enumerate() {
        if !info.readable {
            let reason = info.problem.as_deref().unwrap_or(REASON_UNREADABLE_ZIP);
            return Err(takeout_source_error(
                index,
                reason,
                "This Takeout source cannot be read",
            ));
        }
    }
    let entries = archive.list(sources)?;
    let mut sidecars: HashMap<EntryKey, TakeoutSidecar> = HashMap::new();
    let mut albums: HashMap<EntryKey, TakeoutAlbumMetadata> = HashMap::new();
    for entry in &entries {
        let Some(kind) = json_kind(&entry.path) else {
            continue;
        };
        // An unreadable or oversized JSON only loses that file's metadata.
        let Ok(bytes) = archive.read_small(sources, entry.source_index, &entry.path, MAX_JSON_BYTES) else {
            continue;
        };
        let key = EntryKey::new(entry.source_index, entry.path.clone());
        match kind {
            TakeoutJsonKind::Sidecar => {
                if let Some(sidecar) = TakeoutSidecar::parse(&bytes) {
                    sidecars.insert(key, sidecar);
                }
            }
            TakeoutJsonKind::AlbumMetadata => {
                if let Some(meta) = TakeoutAlbumMetadata::parse(&bytes) {
                    albums.insert(key, meta);
                }
            }
        }
    }
    let listed: Vec<TakeoutEntryInfo> = entries
        .into_iter()
        .map(|entry| TakeoutEntryInfo {
            source_index: entry.source_index,
            path: entry.path,
            size_bytes: entry.size_bytes,
        })
        .collect();
    let plan = build_plan(&listed, &sidecars, &albums);
    if !plan.has_photos_root {
        return Err(DomainError::validation_failed(
            "No Google Photos folder found in these files",
            bento_domain::details! {"reason" => REASON_NOT_A_TAKEOUT},
        ));
    }
    Ok((infos, plan))
}

#[cfg(test)]
#[path = "takeout_import_tests.rs"]
mod tests;
