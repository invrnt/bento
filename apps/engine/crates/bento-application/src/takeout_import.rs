//! Google Takeout (Google Photos) import: preview, start, batches run by the `takeout_import` job, pause, resume and
//! cancel. See `docs/design/takeout-import.md` and `docs/api/takeout-import-contract.md`.
//!
//! The plan (one row per media file) is stored when the import starts; each batch extracts its files one by one to a
//! temporary file, ingests it as a normal photo upload (sha256 dedup, AUTO placement, source kind `takeout`, the
//! sidecar's capture time and location), then applies the favorite and the albums. An item that fails is recorded
//! and the import goes on; a source that went away stops the import as `source_missing`.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use async_trait::async_trait;
use serde_json::{Map, Value};

use bento_domain::asset_sources::AssetSourceKind;
use bento_domain::assets::{Asset, AssetMode};
use bento_domain::errors::{ALBUM_NOT_FOUND, DomainError, VALIDATION_FAILED};
use bento_domain::jobs::JobType;
use bento_domain::photo_layout::Placement;
use bento_domain::takeout::{
    EntryKey, MAX_JSON_BYTES, TakeoutAlbumMetadata, TakeoutEntryInfo, TakeoutJsonKind, TakeoutPlan, TakeoutPreview,
    TakeoutSidecar, build_plan, json_kind,
};
use bento_domain::takeout_import::{
    REASON_IMPORT_RUNNING, REASON_INSIDE_DATA_DIR, REASON_NOT_A_TAKEOUT, TAKEOUT_BATCH_SIZE, TAKEOUT_ERRORS_LIMIT,
    TAKEOUT_LIST_LIMIT, TAKEOUT_MAX_PATHS, TakeoutCounters, TakeoutImport, TakeoutImportAction, TakeoutImportItem,
    TakeoutImportSource, TakeoutImportStatus, TakeoutItemError, TakeoutItemStatus, conflict, import_not_found,
    invalid_source,
};
use bento_ports::jobs::{EnqueueOptions, JobQueuePort};
use bento_ports::repositories::ClockPort;
use bento_ports::takeout::{
    CONTENT_URI_PREFIX, REASON_NOT_ABSOLUTE, REASON_NOT_FOUND, REASON_UNREADABLE_ZIP, REASON_UNSUPPORTED_SOURCE,
    SOURCE_ERROR_REASONS, TakeoutArchivePort, TakeoutImportRepositoryPort, TakeoutSourceInfo, TakeoutSourceRef,
    is_content_uri, takeout_error_reason, takeout_source_error,
};

use crate::backup::{BackupJobsPort, is_relative_to, resolve_lenient};
use crate::inbox::{IngestionPort, new_temp_file, remove_temp_file};
use crate::ingestion::UploadedAssetFile;
use crate::photos::{AddAlbumAssetCommand, CreateAlbumCommand, PhotosUseCases};
use crate::upload::source_hint;
use crate::work_budget::check_safe_boundary;

const LOGGER: &str = "bento.takeout_import";
/// Below thumbnails and metadata (`JobPriority`): the files a batch adds get their thumbnails before the next batch.
pub const TAKEOUT_JOB_PRIORITY: i64 = 5;
/// Label of the asset source rows (`asset_sources.label`).
pub const TAKEOUT_SOURCE_LABEL: &str = "Google Photos";

/// What the import needs from the photo library besides ingestion: favorites and albums.
#[async_trait]
pub trait TakeoutLibraryPort: Send + Sync {
    /// Marks the asset favorite; never takes the mark off.
    async fn set_favorite(&self, asset_id: &str) -> Result<(), DomainError>;

    /// A new album; returns its id.
    async fn create_album(&self, title: &str) -> Result<String, DomainError>;

    /// Fails with `album_not_found` when the album is gone (the person deleted it).
    async fn add_to_album(&self, album_id: &str, asset_id: &str) -> Result<(), DomainError>;
}

#[async_trait]
impl TakeoutLibraryPort for PhotosUseCases {
    async fn set_favorite(&self, asset_id: &str) -> Result<(), DomainError> {
        let asset = self.toggle_favorite(asset_id).await?;
        if !asset.favorite {
            // It was already a favorite: put the mark back.
            self.toggle_favorite(asset_id).await?;
        }
        Ok(())
    }

    async fn create_album(&self, title: &str) -> Result<String, DomainError> {
        let album = PhotosUseCases::create_album(
            self,
            &CreateAlbumCommand {
                title: title.to_string(),
            },
        )
        .await?;
        Ok(album.id)
    }

    async fn add_to_album(&self, album_id: &str, asset_id: &str) -> Result<(), DomainError> {
        self.add_asset_to_album(&AddAlbumAssetCommand {
            album_id: album_id.to_string(),
            asset_id: asset_id.to_string(),
        })
        .await?;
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

/// How one item ended, or why the batch must stop.
enum ItemOutcome {
    Settled(Box<TakeoutImportItem>),
    SourceMissing,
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
    /// One start at a time, so two starts cannot both pass the "no import running" check.
    starting: tokio::sync::Mutex<()>,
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
        }
    }

    /// Items per batch (tests).
    pub fn with_batch_size(mut self, batch_size: usize) -> Self {
        self.batch_size = batch_size.max(1);
        self
    }

    // Preview and start -------------------------------------------------------------------------------------------

    pub async fn preview(&self, paths: &[String]) -> Result<TakeoutPreviewResult, DomainError> {
        let sources = self.validate_paths(paths).await?;
        let (infos, plan) = self.plan(&sources).await?;
        Ok(TakeoutPreviewResult {
            sources: preview_sources(&sources, &infos),
            preview: plan.preview,
        })
    }

    /// Plans again (the preview is not cached), stores the plan and queues the first batch. `409 conflict`
    /// (`import_running`) while another import is planning or importing.
    pub async fn start(&self, paths: &[String]) -> Result<TakeoutImportView, DomainError> {
        let sources = self.validate_paths(paths).await?;
        let _starting = self.starting.lock().await;
        self.ensure_none_running().await?;
        let (infos, plan) = self.plan(&sources).await?;
        let now = self.clock.now();
        let items: Vec<TakeoutImportItem> = plan
            .items
            .iter()
            .enumerate()
            .map(|(idx, item)| TakeoutImportItem::from_plan(idx as u64, item))
            .collect();
        let skipped_trash = plan.preview.skipped_trash;
        let empty = items.is_empty();
        let import = TakeoutImport {
            id: (self.new_id)(),
            status: if empty {
                TakeoutImportStatus::Done
            } else {
                TakeoutImportStatus::Importing
            },
            sources: sources
                .iter()
                .zip(&infos)
                .map(|(source, info)| TakeoutImportSource {
                    path: source_text(source),
                    kind: info.kind.as_str().to_string(),
                })
                .collect(),
            total: items.len() as u64 + skipped_trash,
            counters: TakeoutCounters {
                skipped: skipped_trash,
                ..TakeoutCounters::default()
            },
            albums: BTreeMap::new(),
            current: None,
            created_at: now,
            updated_at: now,
            finished_at: empty.then_some(now),
        };
        self.repo.create(&import, &items).await?;
        if !empty {
            self.ensure_job(&import.id).await?;
        }
        tracing::info!(target: LOGGER, "Takeout import {} started with {} items", import.id, items.len());
        self.view(import).await
    }

    // Reading ---------------------------------------------------------------------------------------------------

    pub async fn list(&self) -> Result<Vec<TakeoutImportView>, DomainError> {
        let mut views = Vec::new();
        for import in self.repo.list(TAKEOUT_LIST_LIMIT).await? {
            views.push(self.view(import).await?);
        }
        Ok(views)
    }

    pub async fn get(&self, import_id: &str) -> Result<TakeoutImportView, DomainError> {
        let import = self.require(import_id).await?;
        self.view(import).await
    }

    // Pause, resume, cancel ------------------------------------------------------------------------------------

    pub async fn pause(&self, import_id: &str) -> Result<TakeoutImportView, DomainError> {
        self.act(import_id, TakeoutImportAction::Pause).await
    }

    /// Re-checks the sources: back to `importing` (and a batch queued), or `source_missing` again.
    pub async fn resume(&self, import_id: &str) -> Result<TakeoutImportView, DomainError> {
        self.act(import_id, TakeoutImportAction::Resume).await
    }

    /// Keeps what was already imported.
    pub async fn cancel(&self, import_id: &str) -> Result<TakeoutImportView, DomainError> {
        self.act(import_id, TakeoutImportAction::Cancel).await
    }

    async fn act(&self, import_id: &str, action: TakeoutImportAction) -> Result<TakeoutImportView, DomainError> {
        let import = self.require(import_id).await?;
        let mut next = import.status.after(action)?;
        if action == TakeoutImportAction::Resume {
            if self.archive_sources_ready(&import).await? {
                self.ensure_none_running().await?;
            } else {
                next = TakeoutImportStatus::SourceMissing;
            }
        }
        let now = self.clock.now();
        let finished_at = (next == TakeoutImportStatus::Cancelled).then_some(now);
        if !self
            .repo
            .set_status(import_id, &[import.status], next, finished_at, now)
            .await?
        {
            // Changed meanwhile (a batch finished it, another request): judge again from the new status.
            let current = self.require(import_id).await?;
            current.status.after(action)?;
            return self.view(current).await;
        }
        if next == TakeoutImportStatus::Importing {
            self.ensure_job(import_id).await?;
        }
        self.get(import_id).await
    }

    // Worker ----------------------------------------------------------------------------------------------------

    /// The `takeout_import` job: one batch of the import that is importing (the payload's id is informative: at
    /// most one import runs at a time), then the next job while items remain. Returns whether items remain.
    pub async fn run_job(&self) -> Result<bool, DomainError> {
        let running = self.repo.with_status(&[TakeoutImportStatus::Importing]).await?;
        let Some(import) = running.into_iter().last() else {
            return Ok(false);
        };
        let more = self.run_batch(&import.id).await?;
        if more {
            self.ensure_job(&import.id).await?;
        }
        Ok(more)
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
            let mut taken = item.clone();
            taken.status = TakeoutItemStatus::Importing;
            self.repo
                .record_item(import_id, &taken, Some(&item.rel_path), self.clock.now())
                .await?;
            match self.import_item(&mut import, &sources, &item).await {
                Ok(ItemOutcome::Settled(settled)) => {
                    self.repo
                        .record_item(import_id, &settled, Some(&item.rel_path), self.clock.now())
                        .await?;
                }
                Ok(ItemOutcome::SourceMissing) => {
                    self.repo.record_item(import_id, &item, None, self.clock.now()).await?;
                    let now = self.clock.now();
                    self.repo
                        .set_status(
                            import_id,
                            &[TakeoutImportStatus::Importing],
                            TakeoutImportStatus::SourceMissing,
                            None,
                            now,
                        )
                        .await?;
                    tracing::info!(target: LOGGER, "Takeout import {import_id} waits for a missing source");
                    return Ok(false);
                }
                Err(error) if crate::work_budget::is_work_budget_exceeded(&error) => {
                    self.repo.record_item(import_id, &item, None, self.clock.now()).await?;
                    return Err(error);
                }
                Err(error) => {
                    tracing::warn!(target: LOGGER, "Takeout item {} failed: {}", item.idx, error.code);
                    let mut failed = item.clone();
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
                Some(now),
                now,
            )
            .await?
        {
            tracing::info!(target: LOGGER, "Takeout import {import_id} done");
        }
        Ok(false)
    }

    /// On engine start: remove temporary files left by a killed batch, fail imports a crash left planning, and queue
    /// a batch for an import left importing without a waiting job. Returns how many jobs were queued.
    pub async fn resume_after_restart(&self) -> Result<usize, DomainError> {
        if let Err(error) = tokio::fs::remove_dir_all(&self.temp_dir).await
            && error.kind() != std::io::ErrorKind::NotFound
        {
            tracing::debug!(target: LOGGER, "Could not clear the Takeout temporary folder: {}", error.kind());
        }
        let now = self.clock.now();
        let mut queued = 0;
        for import in self.repo.with_status(&[TakeoutImportStatus::Planning]).await? {
            self.repo
                .set_status(
                    &import.id,
                    &[TakeoutImportStatus::Planning],
                    TakeoutImportStatus::Failed,
                    Some(now),
                    now,
                )
                .await?;
        }
        for import in self.repo.with_status(&[TakeoutImportStatus::Importing]).await? {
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
        let running = self
            .repo
            .with_status(&[TakeoutImportStatus::Planning, TakeoutImportStatus::Importing])
            .await?;
        if running.is_empty() {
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
                    max_attempts: 5,
                },
            )
            .await?;
        Ok(true)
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

    /// Lists the sources, reads their JSON and builds the plan (blocking work on the blocking pool).
    async fn plan(&self, sources: &[TakeoutSourceRef]) -> Result<(Vec<TakeoutSourceInfo>, TakeoutPlan), DomainError> {
        let archive = self.archive.clone();
        let refs = sources.to_vec();
        tokio::task::spawn_blocking(move || plan_sources(archive.as_ref(), &refs))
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

    async fn import_item(
        &self,
        import: &mut TakeoutImport,
        sources: &[TakeoutSourceRef],
        item: &TakeoutImportItem,
    ) -> Result<ItemOutcome, DomainError> {
        tokio::fs::create_dir_all(&self.temp_dir)
            .await
            .map_err(|_| DomainError::storage_unavailable("filesystem"))?;
        let temp_path = new_temp_file(&self.temp_dir, "takeout-").await?;
        let outcome = async {
            let archive = self.archive.clone();
            let refs = sources.to_vec();
            let (source_index, entry, dest) = (item.source_index, item.path.clone(), temp_path.clone());
            tokio::task::spawn_blocking(move || archive.extract(&refs, source_index, &entry, &dest))
                .await
                .map_err(|_| DomainError::storage_unavailable("filesystem"))??;
            self.ingestion.upload_file(self.upload(item, &temp_path)).await
        }
        .await;
        remove_temp_file(&temp_path).await;
        let result = match outcome {
            Ok(result) => result,
            Err(error) if is_source_error(&error) => return Ok(ItemOutcome::SourceMissing),
            Err(error) => return Err(error),
        };
        let asset = result.asset;
        let mut settled = item.clone();
        settled.asset_id = Some(asset.id.clone());
        settled.status = if !result.duplicate {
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
        for title in &item.albums {
            if let Err(error) = self.add_to_album(import, title, &asset.id).await {
                tracing::warn!(target: LOGGER, "Could not add a Takeout item to its album: {}", error.code);
            }
        }
    }

    /// Adds to the album this import made for `title`, making it (once per import) when needed or gone.
    async fn add_to_album(&self, import: &mut TakeoutImport, title: &str, asset_id: &str) -> Result<(), DomainError> {
        if let Some(album_id) = import.albums.get(title).cloned() {
            match self.library.add_to_album(&album_id, asset_id).await {
                Err(error) if error.is(ALBUM_NOT_FOUND) => {}
                other => return other,
            }
        }
        let album_id = self.library.create_album(title).await?;
        import.albums.insert(title.to_string(), album_id.clone());
        self.repo
            .set_albums(&import.id, &import.albums, self.clock.now())
            .await?;
        self.library.add_to_album(&album_id, asset_id).await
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
