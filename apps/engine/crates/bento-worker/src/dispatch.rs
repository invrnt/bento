//! Claim one job and route it to its handler.
//!
//! The slice each handler needs as a small trait in this module
//! (`MediaJobHandler`, `OcrJobHandler`, ...), implemented for the application services, so the dispatcher can be
//! tested with fakes.

use std::collections::HashSet;
use std::sync::Arc;

use async_trait::async_trait;
use tokio_util::sync::CancellationToken;

use bento_adapters::jobs::SQLiteJobQueue;
use bento_application::indexing::OCRIndexingService;
use bento_application::indexing::embedding::EmbeddingIndexingService;
use bento_application::indexing::reindex::ReindexService;
use bento_application::indexing::text::TextExtractionService;
use bento_application::media::playback::VideoPlaybackService;
use bento_application::media::{MediaProcessingService, PROCESSING_JOB_TYPES, ProcessingCompletionService};
use bento_application::smart_search::reembed::{ReembedProgress, ReembedService};
use bento_application::work_budget::{self, WorkBudgetExceeded};
use bento_domain::device::JobDeferral;
use bento_domain::errors::DomainError;
use bento_domain::jobs::{Job, JobStatus, JobType, default_base_delay};
use bento_ports::jobs::{ClaimOptions, JobBacklog, JobQueuePort, SelectiveJobQueuePort};
use bento_ports::repositories::ClockPort;

use crate::handlers_models::ModelDownloadJobHandler;
use crate::spaces::SpaceJobHandler;
use crate::storage_pipeline::StoragePipelineJobHandler;
use crate::sync_loop::SyncSnapshotJobHandler;
use crate::telegram::TelegramJobHandlers;

const LOGGER: &str = "bento.worker.dispatch";

/// Why `process_one` did not finish normally.
#[derive(Debug, thiserror::Error)]
pub enum DispatchError {
    /// The job stopped at a safe boundary past its deadline; it was requeued without spending an attempt.
    #[error("work budget exceeded")]
    WorkBudgetExceeded,
    /// The run was cancelled (shutdown, or the host cancelling a bounded run); the job was handed back.
    #[error("cancelled")]
    Cancelled,
    /// The queue itself failed (claim, save, release).
    #[error(transparent)]
    Queue(#[from] DomainError),
}

/// The job queue as the worker uses it: selective claiming, saves, abandoned-job recovery and the backlog.
#[async_trait]
pub trait WorkerJobQueue: Send + Sync {
    async fn claim_next(&self, worker_id: &str, options: ClaimOptions) -> Result<Option<Job>, DomainError>;

    async fn save(&self, job: &Job) -> Result<(), DomainError>;

    async fn release_abandoned(&self, worker_id: &str) -> Result<Vec<Job>, DomainError>;

    /// Queues without one report an empty backlog.
    async fn backlog(&self, options: ClaimOptions) -> Result<JobBacklog, DomainError> {
        let _ = options;
        Ok(JobBacklog::default())
    }
}

#[async_trait]
impl WorkerJobQueue for SQLiteJobQueue {
    async fn claim_next(&self, worker_id: &str, options: ClaimOptions) -> Result<Option<Job>, DomainError> {
        JobQueuePort::claim_next(self, worker_id, options).await
    }

    async fn save(&self, job: &Job) -> Result<(), DomainError> {
        JobQueuePort::save(self, job).await
    }

    async fn release_abandoned(&self, worker_id: &str) -> Result<Vec<Job>, DomainError> {
        JobQueuePort::release_abandoned(self, worker_id).await
    }

    async fn backlog(&self, options: ClaimOptions) -> Result<JobBacklog, DomainError> {
        SelectiveJobQueuePort::backlog(self, options).await
    }
}

#[async_trait]
pub trait MediaJobHandler: Send + Sync {
    async fn process_asset_media(&self, asset_id: &str) -> anyhow::Result<()>;
}

#[async_trait]
impl MediaJobHandler for MediaProcessingService {
    async fn process_asset_media(&self, asset_id: &str) -> anyhow::Result<()> {
        MediaProcessingService::process_asset_media(self, asset_id).await?;
        Ok(())
    }
}

/// Video playback copies (`VideoPlaybackService`): the `video_playback` job, the follow-up of a video's media
/// processing, and the periodic backfill.
#[async_trait]
pub trait PlaybackJobHandler: Send + Sync {
    async fn process(&self, asset_id: &str) -> anyhow::Result<()>;

    async fn enqueue_for(&self, asset_id: &str) -> Result<bool, DomainError>;

    async fn enqueue_backfill(&self, limit: i64) -> Result<i64, DomainError>;
}

#[async_trait]
impl PlaybackJobHandler for VideoPlaybackService {
    async fn process(&self, asset_id: &str) -> anyhow::Result<()> {
        VideoPlaybackService::process(self, asset_id).await?;
        Ok(())
    }

    async fn enqueue_for(&self, asset_id: &str) -> Result<bool, DomainError> {
        VideoPlaybackService::enqueue_for(self, asset_id).await
    }

    async fn enqueue_backfill(&self, limit: i64) -> Result<i64, DomainError> {
        VideoPlaybackService::enqueue_backfill(self, limit).await
    }
}

#[async_trait]
pub trait TextJobHandler: Send + Sync {
    async fn process_asset_text(&self, asset_id: &str) -> anyhow::Result<()>;
}

#[async_trait]
impl TextJobHandler for TextExtractionService {
    async fn process_asset_text(&self, asset_id: &str) -> anyhow::Result<()> {
        TextExtractionService::process_asset_text(self, asset_id).await?;
        Ok(())
    }
}

#[async_trait]
pub trait OcrJobHandler: Send + Sync {
    async fn process_asset_ocr(&self, asset_id: &str) -> anyhow::Result<()>;
}

#[async_trait]
impl OcrJobHandler for OCRIndexingService {
    async fn process_asset_ocr(&self, asset_id: &str) -> anyhow::Result<()> {
        OCRIndexingService::process_asset_ocr(self, asset_id).await?;
        Ok(())
    }
}

#[async_trait]
pub trait EmbeddingJobHandler: Send + Sync {
    async fn process_asset_embedding(&self, asset_id: &str) -> anyhow::Result<()>;
}

#[async_trait]
impl EmbeddingJobHandler for EmbeddingIndexingService {
    async fn process_asset_embedding(&self, asset_id: &str) -> anyhow::Result<()> {
        EmbeddingIndexingService::process_asset_embedding(self, asset_id).await?;
        Ok(())
    }
}

/// `ProcessingCompletionService.settle`: after the last media/indexing job of an asset, its terminal state.
#[async_trait]
pub trait ProcessingSettler: Send + Sync {
    async fn settle(&self, asset_id: &str, finished_job_id: Option<&str>, failed: bool) -> Result<(), DomainError>;
}

#[async_trait]
impl ProcessingSettler for ProcessingCompletionService {
    async fn settle(&self, asset_id: &str, finished_job_id: Option<&str>, failed: bool) -> Result<(), DomainError> {
        ProcessingCompletionService::settle(self, asset_id, finished_job_id, failed).await?;
        Ok(())
    }
}

#[async_trait]
pub trait ReindexJobHandler: Send + Sync {
    /// Returns how many indexing jobs were queued. `repair_id` (the `reindex` job id) tags them so the repair can
    /// be followed and cancelled.
    async fn run(&self, missing_only: bool, text_only: bool, repair_id: Option<&str>) -> anyhow::Result<i64>;

    async fn run_images_only(&self, _space_id: Option<&str>, _repair_id: Option<&str>) -> anyhow::Result<i64> {
        Ok(0)
    }
}

#[async_trait]
impl ReindexJobHandler for ReindexService {
    async fn run(&self, missing_only: bool, text_only: bool, repair_id: Option<&str>) -> anyhow::Result<i64> {
        Ok(ReindexService::run_repair(self, None, missing_only, text_only, repair_id).await?)
    }

    async fn run_images_only(&self, space_id: Option<&str>, repair_id: Option<&str>) -> anyhow::Result<i64> {
        Ok(ReindexService::run_images_only(self, space_id, repair_id).await?)
    }
}

#[async_trait]
pub trait ReembedJobHandler: Send + Sync {
    async fn handle(&self, job: &Job) -> anyhow::Result<ReembedProgress>;

    /// `space_id`: the space the embedding job filled (`payload.space_id`), when it names one.
    async fn embedding_finished(&self, asset_id: &str, space_id: Option<&str>) -> Result<(), DomainError>;
}

#[async_trait]
impl ReembedJobHandler for ReembedService {
    async fn handle(&self, job: &Job) -> anyhow::Result<ReembedProgress> {
        Ok(ReembedService::handle(self, job).await?)
    }

    async fn embedding_finished(&self, asset_id: &str, space_id: Option<&str>) -> Result<(), DomainError> {
        ReembedService::embedding_job_finished(self, asset_id, space_id).await
    }
}

/// Routes claimed jobs to their handlers. Optional handlers default to `None`.
#[derive(Clone)]
pub struct WorkerDispatcher {
    pub jobs: Arc<dyn WorkerJobQueue>,
    pub media: Arc<dyn MediaJobHandler>,
    pub clock: Arc<dyn ClockPort>,
    pub worker_id: String,
    pub ocr: Option<Arc<dyn OcrJobHandler>>,
    pub embedding: Option<Arc<dyn EmbeddingJobHandler>>,
    pub telegram: Option<Arc<TelegramJobHandlers>>,
    pub storage_pipeline: Option<Arc<StoragePipelineJobHandler>>,
    pub sync_snapshot: Option<Arc<SyncSnapshotJobHandler>>,
    pub processing: Option<Arc<dyn ProcessingSettler>>,
    pub reindex: Option<Arc<dyn ReindexJobHandler>>,
    pub model_download: Option<Arc<ModelDownloadJobHandler>>,
    pub reembed: Option<Arc<dyn ReembedJobHandler>>,
    pub text: Option<Arc<dyn TextJobHandler>>,
    pub playback: Option<Arc<dyn PlaybackJobHandler>>,
    /// `None` while shared spaces are off.
    pub spaces: Option<Arc<dyn SpaceJobHandler>>,
    pub people: Option<Arc<crate::people::PeopleJobHandler>>,
}

/// Keyword arguments of `process_one` (all default to "not set").
#[derive(Debug, Clone, Default)]
pub struct ProcessOptions {
    /// Only claim these job types.
    pub types: Option<HashSet<JobType>>,
    /// Skip job classes held back by device conditions (only passed on when not empty).
    pub deferral: Option<JobDeferral>,
    /// Cancelling it hands the running job back to the queue.
    pub cancel: Option<CancellationToken>,
}

impl WorkerDispatcher {
    /// A dispatcher with only the required handlers.
    pub fn new(
        jobs: Arc<dyn WorkerJobQueue>,
        media: Arc<dyn MediaJobHandler>,
        clock: Arc<dyn ClockPort>,
        worker_id: impl Into<String>,
    ) -> Self {
        Self {
            jobs,
            media,
            clock,
            worker_id: worker_id.into(),
            ocr: None,
            embedding: None,
            telegram: None,
            storage_pipeline: None,
            sync_snapshot: None,
            processing: None,
            reindex: None,
            model_download: None,
            reembed: None,
            text: None,
            playback: None,
            spaces: None,
            people: None,
        }
    }

    /// Claim and run one job. `types`/`deferral` narrow what may be claimed. Returns
    /// `Err(DispatchError::WorkBudgetExceeded)` after requeueing a job that stopped at a safe boundary past its
    /// deadline, and `Err(DispatchError::Cancelled)` after handing back a job whose run was cancelled.
    pub async fn process_one(&self, options: ProcessOptions) -> Result<bool, DispatchError> {
        let selection = ClaimOptions {
            types: options.types,
            deferral: options.deferral.filter(|deferral| !deferral.empty()),
        };
        let Some(job) = self.jobs.claim_next(&self.worker_id, selection).await? else {
            return Ok(false);
        };
        let outcome = match &options.cancel {
            Some(cancel) => {
                tokio::select! {
                    biased;
                    () = cancel.cancelled() => None,
                    result = self._handle(&job) => Some(result),
                }
            }
            None => Some(self._handle(&job).await),
        };
        let Some(result) = outcome else {
            // A clean stop (Android cancelling a bounded run, shutdown): hand the job back now so the next start
            // does not count it as abandoned by a dead worker.
            self._release_cancelled(&job).await;
            return Err(DispatchError::Cancelled);
        };
        match result {
            Ok(()) => {
                self.jobs.save(&job.complete(self.clock.now())).await?;
                self._settle(&job, false).await;
                self._embedding_finished(&job).await;
            }
            Err(error) if is_work_budget_exceeded(&error) => {
                self.jobs.save(&job.release(self.clock.now())?).await?;
                return Err(DispatchError::WorkBudgetExceeded);
            }
            Err(error) => {
                // Job isolation: any handler failure marks the job failed/retried.
                let safe_error = _safe_error(&error);
                tracing::warn!(target: LOGGER, "Job {} failed: {}", job.id, safe_error);
                let failed = job.fail(&safe_error, self.clock.now(), default_base_delay());
                self.jobs.save(&failed).await?;
                if failed.status == JobStatus::Failed {
                    self._settle(&job, true).await;
                    self._embedding_finished(&job).await;
                }
            }
        }
        Ok(true)
    }

    /// At start: recover the jobs a dead worker left running. A job abandoned too often (it keeps killing the
    /// worker) comes back failed; settle it like any other final failure so its asset leaves `processing`.
    pub async fn recover_abandoned(&self) -> Result<Vec<Job>, DomainError> {
        let recovered = self.jobs.release_abandoned(&self.worker_id).await?;
        for job in &recovered {
            if job.status == JobStatus::Failed {
                tracing::warn!(
                    target: LOGGER,
                    "Job {} failed: the worker stopped during it {} times",
                    job.id,
                    job.abandoned
                );
                self._settle(job, true).await;
                self._embedding_finished(job).await;
            }
        }
        Ok(recovered)
    }

    async fn _release_cancelled(&self, job: &Job) {
        let saved = match job.release(self.clock.now()) {
            Ok(released) => self.jobs.save(&released).await,
            Err(error) => Err(error),
        };
        if let Err(error) = saved {
            tracing::warn!(target: LOGGER, "Could not release cancelled job {}: {}", job.id, error.code);
        }
    }

    /// Live re-embed progress: count an embedding job once it ended for good (not on a retried attempt).
    async fn _embedding_finished(&self, job: &Job) {
        let Some(reembed) = &self.reembed else { return };
        if job.type_ != JobType::Embedding {
            return;
        }
        let Some(asset_id) = job_asset_id(job) else { return };
        let space_id = job.payload.get("space_id").and_then(serde_json::Value::as_str);
        if let Err(error) = reembed.embedding_finished(&asset_id, space_id).await {
            // Progress is bookkeeping; it never fails the job.
            tracing::warn!(target: LOGGER, "Could not record the re-embedding progress: {}", error.code);
        }
    }

    /// After the last thumbnail/OCR/embedding job of an asset, move it to its terminal processing state.
    async fn _settle(&self, job: &Job, failed: bool) {
        let Some(processing) = &self.processing else { return };
        if !PROCESSING_JOB_TYPES.contains(&job.type_) {
            return;
        }
        let Some(asset_id) = job_asset_id(job) else { return };
        if let Err(error) = processing.settle(&asset_id, Some(&job.id), failed).await {
            // Settling is bookkeeping; it never fails the job.
            tracing::warn!(target: LOGGER, "Could not settle the processing state of {}: {}", asset_id, error.code);
        }
    }

    /// After a media job: queue the playback copy of a video that needs one. Never fails the media job.
    async fn _queue_playback_copy(&self, asset_id: &str) {
        let Some(playback) = &self.playback else { return };
        if let Err(error) = playback.enqueue_for(asset_id).await {
            tracing::warn!(target: LOGGER, "Could not queue the playback copy of {}: {}", asset_id, error.code);
        }
    }

    async fn _handle(&self, job: &Job) -> anyhow::Result<()> {
        if let Some(telegram) = &self.telegram {
            if telegram.handles(job) {
                return telegram.handle(job).await;
            }
        }
        if let Some(pipeline) = &self.storage_pipeline {
            if pipeline.handles(job.type_) {
                return pipeline.handle(job).await;
            }
        }
        match job.type_ {
            JobType::Thumbnail | JobType::PdfThumbnail | JobType::VideoThumbnail => {
                let asset_id = media_asset_id(job)?;
                self.media.process_asset_media(&asset_id).await?;
                self._queue_playback_copy(&asset_id).await;
                return Ok(());
            }
            JobType::VideoPlayback => {
                let playback = self
                    .playback
                    .as_ref()
                    .ok_or_else(|| anyhow::anyhow!("No playback copy handler registered"))?;
                let asset_id = media_asset_id(job)?;
                return playback.process(&asset_id).await;
            }
            JobType::TextExtract => {
                let text = self
                    .text
                    .as_ref()
                    .ok_or_else(|| anyhow::anyhow!("No text extraction handler registered"))?;
                let asset_id = media_asset_id(job)?;
                return text.process_asset_text(&asset_id).await;
            }
            JobType::Ocr => {
                let ocr = self
                    .ocr
                    .as_ref()
                    .ok_or_else(|| anyhow::anyhow!("No OCR handler registered"))?;
                let asset_id = media_asset_id(job)?;
                return ocr.process_asset_ocr(&asset_id).await;
            }
            JobType::Embedding => {
                let embedding = self
                    .embedding
                    .as_ref()
                    .ok_or_else(|| anyhow::anyhow!("No embedding handler registered"))?;
                let asset_id = media_asset_id(job)?;
                return embedding.process_asset_embedding(&asset_id).await;
            }
            JobType::Faces => {
                return match &self.people {
                    Some(people) => people.handle().await,
                    None => Ok(()),
                };
            }
            JobType::SpaceRekey | JobType::SpaceUnmount => {
                // Only wake-ups: what there is to do is written down elsewhere and waits until shared spaces are on.
                return match &self.spaces {
                    Some(spaces) => spaces.handle(job).await,
                    None => Ok(()),
                };
            }
            _ => {}
        }
        if job.type_ == JobType::SyncSnapshot {
            if let Some(snapshot) = &self.sync_snapshot {
                return snapshot.call(job).await;
            }
        }
        if let Some(models) = &self.model_download {
            if models.handles(job.type_) {
                models.handle(job).await?;
                return Ok(());
            }
        }
        if job.type_ == JobType::Reindex {
            if let Some(reindex) = &self.reindex {
                let images_only = job.payload.get("images_only") == Some(&serde_json::Value::Bool(true));
                if images_only {
                    let space_id = job.payload.get("space_id").and_then(serde_json::Value::as_str);
                    let queued = reindex.run_images_only(space_id, None).await?;
                    tracing::info!(target: LOGGER, "Image visual reindex queued {} embedding jobs", queued);
                    return Ok(());
                }
                let missing_only = job.payload.get("missing_only") == Some(&serde_json::Value::Bool(true));
                let text_only = job.payload.get("text_only") == Some(&serde_json::Value::Bool(true));
                let repair_id = (!text_only).then_some(job.id.as_str());
                let queued = reindex.run(missing_only, text_only, repair_id).await?;
                tracing::info!(target: LOGGER, "Reindex queued {} indexing jobs", queued);
                return Ok(());
            }
        }
        if job.type_ == JobType::Reembed {
            if let Some(reembed) = &self.reembed {
                let progress = reembed.handle(job).await?;
                tracing::info!(
                    target: LOGGER,
                    "Re-embedding: {} of {} files, {} jobs queued",
                    progress.done,
                    progress.total,
                    progress.queued
                );
                return Ok(());
            }
        }
        anyhow::bail!("No handler registered for job type {}", job.type_.as_str())
    }
}

/// `job.asset_id or job.payload.get("asset_id")`, when it is a non-empty string.
fn job_asset_id(job: &Job) -> Option<String> {
    if let Some(asset_id) = job.asset_id.as_deref().filter(|id| !id.is_empty()) {
        return Some(asset_id.to_owned());
    }
    match job.payload.get("asset_id") {
        Some(serde_json::Value::String(asset_id)) if !asset_id.is_empty() => Some(asset_id.clone()),
        _ => None,
    }
}

/// `job.asset_id or _payload_asset_id(job)`.
fn media_asset_id(job: &Job) -> anyhow::Result<String> {
    if let Some(asset_id) = job.asset_id.as_deref().filter(|id| !id.is_empty()) {
        return Ok(asset_id.to_owned());
    }
    _payload_asset_id(job)
}

fn _payload_asset_id(job: &Job) -> anyhow::Result<String> {
    match job.payload.get("asset_id") {
        Some(serde_json::Value::String(asset_id)) if !asset_id.is_empty() => Ok(asset_id.clone()),
        _ => anyhow::bail!("Media job missing asset_id"),
    }
}

/// Whether a handler failure is the bounded run's deadline signal (`WorkBudgetExceeded`).
pub fn is_work_budget_exceeded(error: &anyhow::Error) -> bool {
    if error.downcast_ref::<WorkBudgetExceeded>().is_some() {
        return true;
    }
    error.chain().any(|cause| {
        cause.downcast_ref::<WorkBudgetExceeded>().is_some()
            || cause
                .downcast_ref::<DomainError>()
                .is_some_and(work_budget::is_work_budget_exceeded)
    })
}

/// The message (or the error type when it has none), whitespace collapsed, at most 500 characters.
pub(crate) fn _safe_error(error: &anyhow::Error) -> String {
    let message = error.to_string();
    let message = if message.trim().is_empty() {
        "Error".to_owned()
    } else {
        message
    };
    message
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(500)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use bento_domain::jobs::{JOB_ABANDONED_REPEATEDLY, MAX_ABANDONED_RUNS};
    use chrono::{DateTime, TimeZone, Utc};
    use serde_json::{Map, Value, json};
    use std::sync::Mutex;

    fn now() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 12, 7, 0, 0, 0).unwrap()
    }

    fn job(id: &str, status: JobStatus, asset_id: &str) -> Job {
        let mut payload = Map::new();
        payload.insert("asset_id".into(), Value::String(asset_id.into()));
        Job {
            id: id.into(),
            type_: JobType::Thumbnail,
            status,
            priority: 1,
            payload,
            attempts: 0,
            max_attempts: 3,
            created_at: now(),
            updated_at: now(),
            asset_id: Some(asset_id.into()),
            locked_by: Some("worker_1".into()),
            locked_at: None,
            run_after: None,
            error: None,
            abandoned: 0,
        }
    }

    struct FakeClock;

    impl ClockPort for FakeClock {
        fn now(&self) -> DateTime<Utc> {
            now()
        }
    }

    #[derive(Default)]
    struct FakeJobs {
        claimable: Mutex<Option<Job>>,
        recovered: Vec<Job>,
        saved: Mutex<Vec<Job>>,
    }

    #[async_trait]
    impl WorkerJobQueue for FakeJobs {
        async fn claim_next(&self, _worker_id: &str, _options: ClaimOptions) -> Result<Option<Job>, DomainError> {
            Ok(self.claimable.lock().unwrap().take())
        }

        async fn save(&self, job: &Job) -> Result<(), DomainError> {
            self.saved.lock().unwrap().push(job.clone());
            Ok(())
        }

        async fn release_abandoned(&self, _worker_id: &str) -> Result<Vec<Job>, DomainError> {
            Ok(self.recovered.clone())
        }
    }

    struct BlockingMedia;

    #[async_trait]
    impl MediaJobHandler for BlockingMedia {
        async fn process_asset_media(&self, _asset_id: &str) -> anyhow::Result<()> {
            std::future::pending::<()>().await;
            Ok(())
        }
    }

    struct FailingMedia(&'static str);

    #[async_trait]
    impl MediaJobHandler for FailingMedia {
        async fn process_asset_media(&self, _asset_id: &str) -> anyhow::Result<()> {
            anyhow::bail!("{}", self.0)
        }
    }

    #[derive(Default)]
    struct FakeProcessing {
        settled: Mutex<Vec<(String, Option<String>, bool)>>,
    }

    #[async_trait]
    impl ProcessingSettler for FakeProcessing {
        async fn settle(&self, asset_id: &str, finished_job_id: Option<&str>, failed: bool) -> Result<(), DomainError> {
            self.settled
                .lock()
                .unwrap()
                .push((asset_id.into(), finished_job_id.map(Into::into), failed));
            Ok(())
        }
    }

    #[tokio::test]
    async fn a_cancelled_job_is_released_not_left_running() {
        let jobs = Arc::new(FakeJobs::default());
        *jobs.claimable.lock().unwrap() = Some(job("job_1", JobStatus::Running, "asset_1"));
        let dispatcher = WorkerDispatcher::new(jobs.clone(), Arc::new(BlockingMedia), Arc::new(FakeClock), "worker_1");
        let cancel = CancellationToken::new();
        let options = ProcessOptions {
            cancel: Some(cancel.clone()),
            ..Default::default()
        };
        let task = tokio::spawn(async move { dispatcher.process_one(options).await });
        tokio::task::yield_now().await;
        tokio::task::yield_now().await;
        cancel.cancel();
        let result = task.await.expect("join");
        assert!(matches!(result, Err(DispatchError::Cancelled)));

        let released = jobs.saved.lock().unwrap().last().cloned().expect("released job");
        assert_eq!(released.status, JobStatus::Retrying);
        assert_eq!(released.locked_by, None);
        assert_eq!(released.abandoned, 0);
        assert_eq!(released.attempts, 0);
    }

    #[tokio::test]
    async fn recover_abandoned_settles_jobs_that_failed_for_good() {
        let mut failed = job("job_1", JobStatus::Failed, "asset_1");
        failed.locked_by = None;
        failed.abandoned = MAX_ABANDONED_RUNS;
        failed.error = Some(JOB_ABANDONED_REPEATEDLY.into());
        let mut requeued = job("job_2", JobStatus::Retrying, "asset_2");
        requeued.locked_by = None;
        requeued.abandoned = 1;
        let jobs = Arc::new(FakeJobs {
            recovered: vec![failed.clone(), requeued.clone()],
            ..Default::default()
        });
        let processing = Arc::new(FakeProcessing::default());
        let mut dispatcher = WorkerDispatcher::new(jobs, Arc::new(BlockingMedia), Arc::new(FakeClock), "worker_1");
        dispatcher.processing = Some(processing.clone());

        assert_eq!(
            dispatcher.recover_abandoned().await.expect("recover"),
            vec![failed, requeued]
        );
        assert_eq!(
            *processing.settled.lock().unwrap(),
            vec![("asset_1".to_owned(), Some("job_1".to_owned()), true)]
        );
    }

    #[tokio::test]
    async fn a_failing_handler_marks_the_job_for_retry_with_a_safe_error() {
        let jobs = Arc::new(FakeJobs::default());
        *jobs.claimable.lock().unwrap() = Some(job("job_1", JobStatus::Running, "asset_1"));
        let dispatcher = WorkerDispatcher::new(
            jobs.clone(),
            Arc::new(FailingMedia("boom\n  twice")),
            Arc::new(FakeClock),
            "w",
        );
        assert!(
            dispatcher
                .process_one(ProcessOptions::default())
                .await
                .expect("processed")
        );
        let saved = jobs.saved.lock().unwrap().last().cloned().expect("saved");
        assert_eq!(saved.error.as_deref(), Some("boom twice"));
        assert_ne!(saved.status, JobStatus::Running);
    }

    #[tokio::test]
    async fn an_empty_queue_processes_nothing() {
        let dispatcher = WorkerDispatcher::new(
            Arc::new(FakeJobs::default()),
            Arc::new(BlockingMedia),
            Arc::new(FakeClock),
            "w",
        );
        assert!(!dispatcher.process_one(ProcessOptions::default()).await.expect("idle"));
    }

    struct OkMedia;

    #[async_trait]
    impl MediaJobHandler for OkMedia {
        async fn process_asset_media(&self, _asset_id: &str) -> anyhow::Result<()> {
            Ok(())
        }
    }

    #[derive(Default)]
    struct FakePlayback {
        processed: Mutex<Vec<String>>,
        queued: Mutex<Vec<String>>,
        fail_queue: bool,
    }

    #[async_trait]
    impl PlaybackJobHandler for FakePlayback {
        async fn process(&self, asset_id: &str) -> anyhow::Result<()> {
            self.processed.lock().unwrap().push(asset_id.into());
            Ok(())
        }

        async fn enqueue_for(&self, asset_id: &str) -> Result<bool, DomainError> {
            if self.fail_queue {
                return Err(DomainError::storage_unavailable("local"));
            }
            self.queued.lock().unwrap().push(asset_id.into());
            Ok(true)
        }

        async fn enqueue_backfill(&self, _limit: i64) -> Result<i64, DomainError> {
            Ok(0)
        }
    }

    #[tokio::test]
    async fn playback_jobs_run_and_media_jobs_queue_the_copy() {
        let jobs = Arc::new(FakeJobs::default());
        let playback = Arc::new(FakePlayback::default());
        let mut dispatcher = WorkerDispatcher::new(jobs.clone(), Arc::new(OkMedia), Arc::new(FakeClock), "w");
        dispatcher.playback = Some(playback.clone());

        *jobs.claimable.lock().unwrap() = Some(job("job_1", JobStatus::Running, "asset_1"));
        assert!(dispatcher.process_one(ProcessOptions::default()).await.expect("media"));
        assert_eq!(*playback.queued.lock().unwrap(), vec!["asset_1".to_owned()]);

        let mut copy = job("job_2", JobStatus::Running, "asset_2");
        copy.type_ = JobType::VideoPlayback;
        *jobs.claimable.lock().unwrap() = Some(copy);
        assert!(
            dispatcher
                .process_one(ProcessOptions::default())
                .await
                .expect("playback")
        );
        assert_eq!(*playback.processed.lock().unwrap(), vec!["asset_2".to_owned()]);
        let saved = jobs.saved.lock().unwrap().last().cloned().expect("saved");
        assert_eq!(saved.status, JobStatus::Succeeded);
    }

    #[tokio::test]
    async fn a_failed_playback_enqueue_never_fails_the_media_job() {
        let jobs = Arc::new(FakeJobs::default());
        let mut dispatcher = WorkerDispatcher::new(jobs.clone(), Arc::new(OkMedia), Arc::new(FakeClock), "w");
        dispatcher.playback = Some(Arc::new(FakePlayback {
            fail_queue: true,
            ..Default::default()
        }));
        *jobs.claimable.lock().unwrap() = Some(job("job_1", JobStatus::Running, "asset_1"));
        assert!(dispatcher.process_one(ProcessOptions::default()).await.expect("media"));
        let saved = jobs.saved.lock().unwrap().last().cloned().expect("saved");
        assert_eq!(saved.status, JobStatus::Succeeded);
    }

    #[test]
    fn payload_asset_id_is_required_for_media_jobs() {
        let mut bare = job("job_1", JobStatus::Running, "asset_1");
        bare.asset_id = None;
        assert_eq!(media_asset_id(&bare).expect("payload id"), "asset_1");
        bare.payload = Map::new();
        assert_eq!(
            media_asset_id(&bare).unwrap_err().to_string(),
            "Media job missing asset_id"
        );
        bare.payload.insert("asset_id".into(), json!(""));
        assert!(job_asset_id(&bare).is_none());
    }

    #[test]
    fn safe_error_collapses_whitespace_and_truncates() {
        let long = anyhow::anyhow!("{}", "x".repeat(600));
        assert_eq!(_safe_error(&long).len(), 500);
        assert_eq!(_safe_error(&anyhow::anyhow!("a \n\t b")), "a b");
    }
}
