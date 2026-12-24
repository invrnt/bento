//! The worker side of the storage pipeline — job handlers and
//! the periodic loop (watchers, backfill, retention, cache).

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use serde_json::{Map, Value};
use tokio::sync::{Notify, watch};
use tokio_util::sync::CancellationToken;

use bento_application::backup::{BACKUP_UPLOAD_BATCH, MEDIA_SYNC_SOURCE_ID, ScanDebouncer};
use bento_application::thumbnail_packs::{PREFETCH_MAX_BYTES, PREFETCH_MAX_PACKS};
use bento_domain::backup::{BackupSource, BackupSourceState};
use bento_domain::errors::{DomainError, STORAGE_UNAVAILABLE};
use bento_domain::jobs::{Job, JobType, default_base_delay};
use bento_domain::spaces::{PERSONAL_SPACE_ID, job_space_id, with_space};
use bento_domain::storage::StorageBackend;
use bento_infrastructure::storage_pipeline::StoragePipelineComponents;
use bento_ports::backup::{FolderChangeCallback, FolderWatcherPort};
use bento_ports::jobs::{EnqueueOptions, JobQueuePort};

use crate::dispatch::_safe_error;
use crate::runtime::{SecondsClock, monotonic_clock};

const LOGGER: &str = "bento.worker.storage_pipeline";

pub const PIPELINE_JOB_TYPES: &[JobType] = &[
    JobType::RemoteUpload,
    JobType::BackupScan,
    JobType::BackupUpload,
    JobType::TrashPurge,
    JobType::CacheEvict,
    JobType::PackThumbnails,
    JobType::TakeoutImport,
    JobType::SpaceTransfer,
];

/// `trash.purge_expired` and `pipeline.backfill` batch sizes (defaults).
const PURGE_EXPIRED_LIMIT: i64 = 100;
const BACKFILL_LIMIT: i64 = 500;

pub struct StoragePipelineJobHandler {
    pub components: Arc<StoragePipelineComponents>,
}

impl StoragePipelineJobHandler {
    pub fn new(components: Arc<StoragePipelineComponents>) -> Self {
        Self { components }
    }

    pub fn handles(&self, job_type: JobType) -> bool {
        PIPELINE_JOB_TYPES.contains(&job_type)
    }

    pub async fn handle(&self, job: &Job) -> anyhow::Result<()> {
        let payload = &job.payload;
        let components = &self.components;
        match job.type_ {
            JobType::RemoteUpload => {
                self._remote_upload(job).await?;
                // A moved original goes to its trash once its copy is up. The upload is done whatever this says.
                if let Err(error) = components.transfers.settle_stored().await {
                    tracing::warn!(target: LOGGER, "Could not settle the moves between spaces: {}", error.code);
                }
            }
            JobType::SpaceTransfer => components.transfers.run_item(job).await?,
            JobType::BackupScan => {
                let paths = match payload.get("paths") {
                    Some(Value::Array(items)) => Some(items.iter().map(value_text).collect::<Vec<_>>()),
                    _ => None,
                };
                let source_id = payload.get("source_id").map(value_text).unwrap_or_default();
                components
                    .backup
                    .scan_source(
                        &source_id,
                        paths.as_deref(),
                        truthy(payload.get("retry_failed")),
                        truthy(payload.get("full")),
                    )
                    .await?;
            }
            JobType::BackupUpload => {
                components.backup.upload_pending(BACKUP_UPLOAD_BATCH).await?;
            }
            JobType::TakeoutImport => {
                // One batch; the service queues the next one while items remain.
                components.takeout.run_job().await?;
            }
            JobType::TrashPurge => {
                if truthy(payload.get("expired")) {
                    components.trash.purge_expired(PURGE_EXPIRED_LIMIT).await?;
                    return Ok(());
                }
                let ids = match payload.get("ids") {
                    Some(Value::Array(items)) => items.iter().map(value_text).collect::<Vec<_>>(),
                    _ => Vec::new(),
                };
                let result = components.trash.purge(&ids, false).await?;
                if !result.deferred.is_empty() {
                    return Err(DomainError::storage_unavailable(StorageBackend::Telegram.as_str()).into());
                }
            }
            JobType::CacheEvict => {
                let low_storage = truthy(payload.get("low_storage"));
                let max_bytes = if low_storage { 0 } else { components.cache_max_bytes };
                components.cache.evict(Some(max_bytes)).await?;
            }
            JobType::PackThumbnails => {
                components
                    .pack_builder
                    .pack_pending(truthy(payload.get("force")), &job_space_id(Some(payload)))
                    .await?;
            }
            other => anyhow::bail!("No storage pipeline handler for {}", other.as_str()),
        }
        Ok(())
    }

    async fn _remote_upload(&self, job: &Job) -> anyhow::Result<()> {
        let blob_id = _blob_id(job)?;
        let pipeline = &self.components.pipeline;
        let worker_id = job.locked_by.clone().unwrap_or_else(|| "worker".to_owned());
        let companions = pipeline.claim_batch_companions(job, &worker_id).await?;
        if companions.is_empty() {
            if let Err(error) = pipeline.upload(&blob_id).await {
                // Any upload failure goes to the retry/exhausted policy.
                self._exhausted_or_raise(job, &blob_id, error).await?;
            }
            return Ok(());
        }
        // Thumbnails and previews waiting together go up in one album; each keeps its own job and outcome.
        let jobs = &self.components.jobs;
        let clock = &self.components.clock;
        let mut batch: Vec<(Job, String)> = Vec::new();
        for companion in companions {
            match companion.payload.get("blob_id") {
                Some(Value::String(companion_blob)) if !companion_blob.is_empty() => {
                    let companion_blob = companion_blob.clone();
                    batch.push((companion, companion_blob));
                }
                _ => {
                    jobs.save(&companion.fail("remote_upload job missing blob_id", clock.now(), default_base_delay()))
                        .await?;
                }
            }
        }
        let mut blob_ids = vec![blob_id.clone()];
        blob_ids.extend(batch.iter().map(|(_, blob)| blob.clone()));
        let mut items: HashMap<String, Option<DomainError>> = pipeline
            .upload_many(&blob_ids)
            .await?
            .into_iter()
            .map(|item| (item.blob_id.clone(), item.error.clone()))
            .collect();
        for (companion, companion_blob) in &batch {
            let outcome = match items.get(companion_blob).cloned().flatten() {
                Some(error) => self._exhausted_or_raise(companion, companion_blob, error).await,
                None => Ok(()),
            };
            match outcome {
                // The companion retries with backoff, like a dispatched job.
                Err(error) => {
                    jobs.save(&companion.fail(&_safe_error(&error), clock.now(), default_base_delay()))
                        .await?
                }
                Ok(()) => jobs.save(&companion.complete(clock.now())).await?,
            }
        }
        if let Some(own) = items.remove(&blob_id).flatten() {
            self._exhausted_or_raise(job, &blob_id, own).await?;
        }
        Ok(())
    }

    async fn _exhausted_or_raise(&self, job: &Job, blob_id: &str, error: DomainError) -> anyhow::Result<()> {
        let error = upload_error(error);
        if job.attempts + 1 < job.max_attempts {
            return Err(error);
        }
        // Exhausted: keep a retryable FAILED job so the Actividad panel can offer "Reintentar".
        let safe = _safe_error(&error);
        tracing::warn!(target: LOGGER, "Remote upload of {} failed permanently: {}", blob_id, safe);
        self.components.pipeline.park_failure(blob_id, &safe).await?;
        Ok(())
    }
}

// Preserve the symbolic RPC reason in job diagnostics without copying request data or arbitrary details.
fn upload_error(error: DomainError) -> anyhow::Error {
    if error.code == STORAGE_UNAVAILABLE
        && let Some(reason) = error.details.get("reason").and_then(Value::as_str)
        && (1..=64).contains(&reason.len())
        && reason.bytes().all(|c| c.is_ascii_uppercase() || c == b'_')
    {
        return anyhow::anyhow!("{} ({reason})", error.message);
    }
    error.into()
}

fn _blob_id(job: &Job) -> anyhow::Result<String> {
    match job.payload.get("blob_id") {
        Some(Value::String(blob_id)) if !blob_id.is_empty() => Ok(blob_id.clone()),
        _ => anyhow::bail!("remote_upload job missing blob_id"),
    }
}

/// Truthiness of a JSON payload value (null, false, zero and empty values are false).
fn truthy(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => false,
        Some(Value::Bool(flag)) => *flag,
        Some(Value::Number(number)) => number.as_f64().is_some_and(|n| n != 0.0),
        Some(Value::String(text)) => !text.is_empty(),
        Some(Value::Array(items)) => !items.is_empty(),
        Some(Value::Object(map)) => !map.is_empty(),
    }
}

/// Display text of a JSON payload value (`""` for null).
fn value_text(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

/// Periodic, idempotent housekeeping; every step only reads state or enqueues jobs.
pub struct StoragePipelineLoop {
    pub components: Arc<StoragePipelineComponents>,
    pub watcher: Option<Arc<dyn FolderWatcherPort>>,
    /// Shared with the watcher callbacks, which run on the watcher's own thread.
    pub debouncer: Arc<Mutex<ScanDebouncer>>,
    pub clock: SecondsClock,
    pub tick_seconds: f64,
    pub sources_interval: f64,
    pub backfill_interval: f64,
    /// Folder sources rescan in full; phone sources decide themselves (generation diff, full reconcile at most every
    /// 12 h, after a permission change or a MediaStore volume change).
    pub full_scan_interval: f64,
    pub retention_interval: f64,
    pub cache_interval: f64,
    pub pack_interval: f64,
    pub prefetch_interval: f64,
    pub ready_interval: f64,
    pub errored_rescan_interval: f64,
    pub transfers_interval: f64,
    /// Called after debounced scans are queued, so the job loop starts them now instead of at its next idle poll.
    pub on_scans_queued: Option<Arc<dyn Fn() + Send + Sync>>,
    /// Set to `true` after each tick (the first one queues the startup housekeeping).
    pub ticked: Option<Arc<watch::Sender<bool>>>,
    _last: HashMap<String, f64>,
    _watched: HashMap<String, String>,
    _watch_failures: HashSet<String>,
    /// Sources that go to a space that ended or has no keys yet.
    _waiting_sources: HashSet<String>,
    _remote_ready: bool,
    _paused: Option<bool>,
    _poke: Arc<Notify>,
}

impl StoragePipelineLoop {
    pub fn new(components: Arc<StoragePipelineComponents>, watcher: Option<Arc<dyn FolderWatcherPort>>) -> Self {
        Self {
            components,
            watcher,
            debouncer: Arc::new(Mutex::new(ScanDebouncer::default())),
            clock: monotonic_clock(),
            tick_seconds: 0.5,
            sources_interval: 2.0,
            backfill_interval: 120.0,
            full_scan_interval: 12.0 * 3600.0,
            retention_interval: 3600.0,
            cache_interval: 600.0,
            pack_interval: 30.0,
            prefetch_interval: 300.0,
            ready_interval: 5.0,
            errored_rescan_interval: 300.0,
            transfers_interval: 30.0,
            on_scans_queued: None,
            ticked: None,
            _last: HashMap::new(),
            _watched: HashMap::new(),
            _watch_failures: HashSet::new(),
            _waiting_sources: HashSet::new(),
            _remote_ready: false,
            _paused: None,
            _poke: Arc::new(Notify::new()),
        }
    }

    pub fn with_on_scans_queued(mut self, callback: Arc<dyn Fn() + Send + Sync>) -> Self {
        self.on_scans_queued = Some(callback);
        self
    }

    pub fn with_ticked(mut self, ticked: Arc<watch::Sender<bool>>) -> Self {
        self.ticked = Some(ticked);
        self
    }

    /// The handle [`StoragePipelineLoop::poke`] uses; the runtime keeps it to tick the loop from other tasks.
    pub fn poke_handle(&self) -> Arc<Notify> {
        self._poke.clone()
    }

    /// Tick now (a watcher event arrived).
    pub fn poke(&self) {
        self._poke.notify_one();
    }

    pub async fn run(&mut self, stop: CancellationToken) {
        while !stop.is_cancelled() {
            if let Err(error) = self.tick().await {
                // Housekeeping must never stop the worker.
                tracing::warn!(target: LOGGER, "Storage pipeline housekeeping failed: {}", error_kind(&error));
            }
            if let Some(ticked) = &self.ticked {
                ticked.send_if_modified(|done| !std::mem::replace(done, true));
            }
            self._wait(&stop).await;
        }
        if let Some(watcher) = self.watcher.clone() {
            let _ = tokio::task::spawn_blocking(move || watcher.stop()).await;
        }
    }

    /// Sleep one tick, less when a debounced source falls due sooner; a [`poke`](Self::poke) or the stop ends it
    /// early.
    async fn _wait(&self, stop: &CancellationToken) {
        let due_in = self
            .debouncer
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .next_due_in();
        let timeout = match due_in {
            None => self.tick_seconds,
            Some(due) => self.tick_seconds.min(due),
        };
        tokio::select! {
            () = stop.cancelled() => {}
            () = self._poke.notified() => {}
            () = tokio::time::sleep(Duration::from_secs_f64(timeout.max(0.0))) => {}
        }
    }

    pub async fn tick(&mut self) -> anyhow::Result<()> {
        let components = self.components.clone();
        let backup = &components.backup;
        let due = self.debouncer.lock().unwrap_or_else(PoisonError::into_inner).due();
        let queued_any = !due.is_empty();
        for (source_id, paths) in due {
            backup.enqueue_scan(&source_id, paths.as_deref(), false, false).await?;
        }
        if queued_any {
            if let Some(callback) = &self.on_scans_queued {
                callback();
            }
        }

        if self._due("sources", self.sources_interval) {
            self._sync_watches().await?;
            let paused = backup.get_policy().await?.effective_paused();
            if self._paused == Some(true) && !paused {
                backup.enqueue_scans_for_all(None, false).await?;
            }
            self._paused = Some(paused);
        }

        let mut ready = self._remote_ready;
        if self._due("ready", self.ready_interval) {
            ready = components.pipeline.remote_available();
        }
        let became_ready = ready && !self._remote_ready;
        self._remote_ready = ready;
        if became_ready || (ready && self._due("backfill", self.backfill_interval)) {
            if became_ready {
                self._last.insert("backfill".to_owned(), (self.clock)());
            }
            let queued = components.pipeline.backfill(BACKFILL_LIMIT).await?;
            if queued > 0 {
                tracing::info!(target: LOGGER, "Queued {} local blobs for encrypted upload", queued);
            }
        }
        if ready
            && self._due("pack_thumbnails", self.pack_interval)
            && !components
                .backup_jobs
                .has_waiting(JobType::PackThumbnails, None)
                .await?
        {
            components
                .jobs
                .enqueue(
                    JobType::PackThumbnails,
                    1,
                    with_space(&Map::new(), PERSONAL_SPACE_ID),
                    EnqueueOptions::default(),
                )
                .await?;
        }
        if became_ready || (ready && self._due("pack_prefetch", self.prefetch_interval)) {
            if became_ready {
                self._last.insert("pack_prefetch".to_owned(), (self.clock)());
            }
            let prefetched = components
                .pack_reader
                .prefetch_newest(PREFETCH_MAX_PACKS, PREFETCH_MAX_BYTES)
                .await?;
            if prefetched > 0 {
                tracing::info!(target: LOGGER, "Prefetched {} newest thumbnail packs", prefetched);
            }
        }

        if self._due("full_scan", self.full_scan_interval) {
            backup.enqueue_scans_for_all(None, false).await?;
        } else if self._due("errored", self.errored_rescan_interval) {
            for source_id in due_rescans(&backup.list_sources().await?, &mut self._waiting_sources) {
                backup.enqueue_scan(&source_id, None, false, false).await?;
            }
        }
        if self._due("retention", self.retention_interval)
            && !components.backup_jobs.has_waiting(JobType::TrashPurge, None).await?
        {
            let mut payload = Map::new();
            payload.insert("expired".to_owned(), Value::Bool(true));
            components
                .jobs
                .enqueue(
                    JobType::TrashPurge,
                    7,
                    with_space(&payload, PERSONAL_SPACE_ID),
                    EnqueueOptions::default(),
                )
                .await?;
        }
        if self._due("transfers", self.transfers_interval) {
            components.transfers.settle().await?;
        }
        if self._due("cache", self.cache_interval) {
            components.request_cache_eviction().await?;
        }
        Ok(())
    }

    async fn _sync_watches(&mut self) -> anyhow::Result<()> {
        let Some(watcher) = self.watcher.clone() else {
            return Ok(());
        };
        let backup = self.components.backup.clone();
        // One-shot imports are scanned once and never watched.
        let mut sources: HashMap<String, String> = backup
            .list_sources()
            .await?
            .into_iter()
            .filter(|source| source.enabled && !source.one_shot)
            .map(|source| (source.id.clone(), source.path.clone()))
            .collect();
        if backup.media_sync_watch_needed().await? {
            // The media-store watcher matches it to any bucket.
            sources.insert(MEDIA_SYNC_SOURCE_ID.to_owned(), MEDIA_SYNC_SOURCE_ID.to_owned());
        }
        let gone: Vec<String> = self
            ._watched
            .keys()
            .filter(|id| !sources.contains_key(*id))
            .cloned()
            .collect();
        for source_id in gone {
            let unwatch = watcher.clone();
            let id = source_id.clone();
            let _ = tokio::task::spawn_blocking(move || unwatch.unwatch(&id)).await;
            self._watched.remove(&source_id);
            self.debouncer
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .discard(&source_id);
        }
        for (source_id, path) in sources {
            if self._watched.get(&source_id) == Some(&path) {
                continue;
            }
            let debouncer = self.debouncer.clone();
            let on_change: FolderChangeCallback = Arc::new(move |changed_source: String, absolute_path: String| {
                debouncer
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .add(&changed_source, &absolute_path);
            });
            let watch = watcher.clone();
            let (id, folder) = (source_id.clone(), path.clone());
            let result = tokio::task::spawn_blocking(move || watch.watch(&id, &folder, on_change))
                .await
                .map_err(|join| DomainError {
                    code: "watch_failed".to_owned(),
                    message: join.to_string(),
                    details: Default::default(),
                })
                .and_then(|outcome| outcome);
            if let Err(error) = result {
                if !self._watch_failures.contains(&source_id) {
                    tracing::warn!(target: LOGGER, "Cannot watch backup folder {}: {}", source_id, error.code);
                }
                self._watch_failures.insert(source_id);
                continue;
            }
            self._watch_failures.remove(&source_id);
            self._watched.insert(source_id.clone(), path);
            // Files created between the source's first scan and this watch would otherwise wait for the full scan.
            backup.enqueue_scan(&source_id, None, false, false).await?;
        }
        Ok(())
    }

    fn _due(&mut self, name: &str, interval: f64) -> bool {
        let now = (self.clock)();
        if let Some(last) = self._last.get(name) {
            if now - last < interval {
                return false;
            }
        }
        self._last.insert(name.to_owned(), now);
        true
    }
}

/// The sources with an error to look at again. One that waits (paused, or for the space it goes to) would only find the
/// same: it is remembered in `waiting` and scanned once when that is over.
fn due_rescans(sources: &[BackupSource], waiting: &mut HashSet<String>) -> Vec<String> {
    let mut due = Vec::new();
    let mut still_waiting = HashSet::new();
    for source in sources.iter().filter(|source| source.enabled) {
        if source.state == BackupSourceState::Paused {
            if source.error_code.is_some() {
                still_waiting.insert(source.id.clone());
            }
        } else if source.error_code.is_some() || waiting.contains(&source.id) {
            due.push(source.id.clone());
        }
    }
    *waiting = still_waiting;
    due
}

/// The error's kind for logs (never the message).
fn error_kind(error: &anyhow::Error) -> String {
    match error.downcast_ref::<DomainError>() {
        Some(domain) => domain.code.clone(),
        None => "Error".to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::sync::atomic::{AtomicU64, Ordering};

    #[test]
    fn pipeline_job_types_keep_their_names() {
        let expected = [
            JobType::RemoteUpload,
            JobType::BackupScan,
            JobType::BackupUpload,
            JobType::TrashPurge,
            JobType::CacheEvict,
            JobType::PackThumbnails,
            JobType::TakeoutImport,
            JobType::SpaceTransfer,
        ];
        assert_eq!(PIPELINE_JOB_TYPES, &expected);
        assert!(!PIPELINE_JOB_TYPES.contains(&JobType::Thumbnail));
    }

    #[test]
    fn a_source_whose_space_ended_is_scanned_again_only_when_it_can_go_on() {
        let at = chrono::DateTime::UNIX_EPOCH;
        let source = |id: &str, state: BackupSourceState, error: Option<&str>| {
            let mut source = BackupSource::new(id, "/photos", id, true, at, at);
            source.state = state;
            source.error_code = error.map(str::to_owned);
            source
        };
        let unplugged = source("disk", BackupSourceState::Error, Some("source_unavailable"));
        let ended = source("family", BackupSourceState::Paused, Some("space_ended"));
        let mut off = source("off", BackupSourceState::Error, Some("source_unavailable"));
        off.enabled = false;
        let mut waiting = HashSet::new();
        for _ in 0..3 {
            let sources = [unplugged.clone(), ended.clone(), off.clone()];
            assert_eq!(due_rescans(&sources, &mut waiting), ["disk"]);
        }
        let back = source("family", BackupSourceState::Idle, None);
        assert_eq!(due_rescans(std::slice::from_ref(&back), &mut waiting), ["family"]);
        assert!(due_rescans(&[back], &mut waiting).is_empty());
    }

    #[test]
    fn payload_truthiness_follows_truthiness_rules() {
        assert!(!truthy(None));
        assert!(!truthy(Some(&json!(null))));
        assert!(!truthy(Some(&json!(false))));
        assert!(!truthy(Some(&json!(0))));
        assert!(!truthy(Some(&json!(""))));
        assert!(truthy(Some(&json!(true))));
        assert!(truthy(Some(&json!(1))));
        assert!(truthy(Some(&json!("yes"))));
        assert_eq!(value_text(&json!("src_1")), "src_1");
        assert_eq!(value_text(&json!(7)), "7");
    }

    /// `_due` only needs the clock and its own bookkeeping, so it is checked on a bare state machine with the same
    /// rule as the loop.
    #[test]
    fn due_fires_once_per_interval() {
        let now = Arc::new(AtomicU64::new(0));
        let clock_now = now.clone();
        let clock: SecondsClock = Arc::new(move || f64::from_bits(clock_now.load(Ordering::SeqCst)));
        let mut last: HashMap<String, f64> = HashMap::new();
        let mut due = |name: &str, interval: f64| {
            let current = clock();
            if let Some(previous) = last.get(name) {
                if current - previous < interval {
                    return false;
                }
            }
            last.insert(name.to_owned(), current);
            true
        };
        assert!(due("cache", 600.0));
        now.store(599.0f64.to_bits(), Ordering::SeqCst);
        assert!(!due("cache", 600.0));
        now.store(600.0f64.to_bits(), Ordering::SeqCst);
        assert!(due("cache", 600.0));
        assert!(due("retention", 3600.0));
    }

    #[test]
    fn upload_diagnostics_only_include_symbolic_rpc_errors() {
        let mut error = DomainError::storage_unavailable("telegram");
        error.details.insert("reason".into(), Value::from("FILE_PART_MISSING"));
        assert!(upload_error(error.clone()).to_string().contains("FILE_PART_MISSING"));
        error
            .details
            .insert("reason".into(), Value::from("unexpected request data"));
        assert_eq!(upload_error(error.clone()).to_string(), error.message);
    }

    #[test]
    fn a_missing_blob_id_fails_the_upload_job() {
        use bento_domain::jobs::JobStatus;
        use chrono::Utc;
        let job = Job {
            id: "job_1".into(),
            type_: JobType::RemoteUpload,
            status: JobStatus::Running,
            priority: 1,
            payload: Map::new(),
            attempts: 0,
            max_attempts: 3,
            created_at: Utc::now(),
            updated_at: Utc::now(),
            asset_id: None,
            locked_by: None,
            locked_at: None,
            run_after: None,
            error: None,
            abandoned: 0,
        };
        assert_eq!(
            _blob_id(&job).unwrap_err().to_string(),
            "remote_upload job missing blob_id"
        );
    }
}
