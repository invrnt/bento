//! Video playback copies: a 720p H.264 MP4 other devices stream instead of the original
//! (`docs/architecture/video-playback-copies.md`).
//!
//! `process` makes the copy of one video from an original this device can read locally, stores it like a preview
//! (local blob, `blob_refs` row, manifest `BlobStored`, remote upload) and records the per-device outcome in
//! `playback_copies`. A failed transcode is recorded (and the job succeeds): the backfill queues it again until
//! `MAX_ATTEMPTS`, so retries never multiply with the job's own attempts.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use serde_json::{Map, Value, json};

use bento_domain::assets::Asset;
use bento_domain::details;
use bento_domain::errors::DomainError;
use bento_domain::file_io::sha256_file;
use bento_domain::jobs::{JobPriority, JobType};
use bento_domain::manifest::{ManifestEntityType, ManifestEventType};
use bento_domain::playback::{
    MAX_ATTEMPTS, PLAYBACK_MIME_TYPE, PLAYBACK_SPEC, PlaybackState, TRANSCODE_UNSUPPORTED, copy_is_worth_keeping,
    needs_playback_copy, playback_filename, transcode_timeout,
};
use bento_domain::storage::{BlobKind, BlobRef};
use bento_ports::blob_store::{BlobStorePort, StoreOptions};
use bento_ports::jobs::{EnqueueOptions, JobQueuePort, NewJob};
use bento_ports::manifest::ManifestJournalPort;
use bento_ports::playback::{
    PlaybackRecord, PlaybackSource, PlaybackSourcePort, PlaybackStateRepositoryPort, TranscodeOutcome,
    VideoTranscoderPort,
};
use bento_ports::repositories::{AssetRepositoryPort, ClockPort};

use crate::media::service::{BlobRefCatalogPort, RemoteUploadSchedulerPort};
use crate::work_budget::{self, WorkBudgetExceeded};

const LOGGER: &str = "bento.media.playback";

/// `skipped` reasons.
pub const REASON_NOT_NEEDED: &str = "not_needed";
pub const REASON_NOT_SMALLER: &str = "not_smaller";
/// `failed` reason when the transcoder did not finish in time.
pub const REASON_TIMEOUT: &str = "transcode_timeout";
/// Extra time past `transcode_timeout` before the service gives up on a transcoder: adapters enforce the timeout
/// themselves (and clean up), this only guards against one that never returns.
const TIMEOUT_GRACE: Duration = Duration::from_secs(60);
/// Extra time past a bounded run's deadline before a running transcode is abandoned (the job is requeued).
const DEADLINE_GRACE_SECONDS: f64 = 30.0;

pub struct VideoPlaybackService {
    assets: Arc<dyn AssetRepositoryPort>,
    blob_refs: Arc<dyn BlobRefCatalogPort>,
    blob_store: Arc<dyn BlobStorePort>,
    manifest: Arc<dyn ManifestJournalPort>,
    clock: Arc<dyn ClockPort>,
    sources: Arc<dyn PlaybackSourcePort>,
    transcoder: Arc<dyn VideoTranscoderPort>,
    states: Arc<dyn PlaybackStateRepositoryPort>,
    jobs: Arc<dyn JobQueuePort>,
    remote_uploads: Option<Arc<dyn RemoteUploadSchedulerPort>>,
    work_dir: PathBuf,
    enabled: bool,
}

impl VideoPlaybackService {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        assets: Arc<dyn AssetRepositoryPort>,
        blob_refs: Arc<dyn BlobRefCatalogPort>,
        blob_store: Arc<dyn BlobStorePort>,
        manifest: Arc<dyn ManifestJournalPort>,
        clock: Arc<dyn ClockPort>,
        sources: Arc<dyn PlaybackSourcePort>,
        transcoder: Arc<dyn VideoTranscoderPort>,
        states: Arc<dyn PlaybackStateRepositoryPort>,
        jobs: Arc<dyn JobQueuePort>,
        remote_uploads: Option<Arc<dyn RemoteUploadSchedulerPort>>,
        work_dir: PathBuf,
        enabled: bool,
    ) -> Self {
        Self {
            assets,
            blob_refs,
            blob_store,
            manifest,
            clock,
            sources,
            transcoder,
            states,
            jobs,
            remote_uploads,
            work_dir,
            enabled,
        }
    }

    pub fn enabled(&self) -> bool {
        self.enabled
    }

    /// Make (or recognise) the playback copy of one video. Transcoder failures are recorded, not returned; only
    /// catalog/storage errors and the work budget signal fail the job.
    pub async fn process(&self, asset_id: &str) -> Result<PlaybackState, DomainError> {
        // Disabled, gone or trashed: nothing is recorded, so a later backfill decides again.
        if !self.enabled {
            return Ok(PlaybackState::Skipped);
        }
        let Some(asset) = self.assets.get(asset_id).await?.filter(|asset| !asset.is_deleted()) else {
            return Ok(PlaybackState::Skipped);
        };
        let attempts = self.states.get(asset_id).await?.map_or(0, |record| record.attempts);
        if !needs_playback_copy(&asset) {
            return self
                .record(asset_id, PlaybackState::Skipped, Some(REASON_NOT_NEEDED), attempts)
                .await;
        }
        if self
            .blob_refs
            .latest_for_asset(asset_id, BlobKind::Playback)
            .await?
            .is_some()
        {
            return self.record(asset_id, PlaybackState::Ready, None, attempts).await;
        }
        let Some(source) = self.sources.resolve(&asset).await? else {
            return self.record(asset_id, PlaybackState::NoSource, None, attempts).await;
        };
        work_budget::check_safe_boundary().map_err(DomainError::from)?;

        tokio::fs::create_dir_all(&self.work_dir)
            .await
            .map_err(|_| DomainError::storage_unavailable("local"))?;
        let name = format!("{}.{}.mp4", sanitized(asset_id), uuid::Uuid::new_v4().simple());
        let output = TempFile(self.work_dir.join(name));
        let transcoded = self.transcode(&asset, &source, &output.0).await;
        let outcome = match transcoded {
            Ok(outcome) => outcome,
            Err(error) if work_budget::is_work_budget_exceeded(&error) => return Err(error),
            Err(error) if error.code == TRANSCODE_UNSUPPORTED => {
                return self
                    .record(asset_id, PlaybackState::Skipped, Some(TRANSCODE_UNSUPPORTED), attempts)
                    .await;
            }
            Err(error) => {
                tracing::warn!(target: LOGGER, "Playback copy of {} failed: {}", asset_id, error.code);
                let reason = short_reason(&error.code);
                return self
                    .record(asset_id, PlaybackState::Failed, Some(reason.as_str()), attempts + 1)
                    .await;
            }
        };
        let size_bytes = match tokio::fs::metadata(&output.0).await {
            Ok(info) if info.is_file() => info.len() as i64,
            _ => {
                tracing::warn!(target: LOGGER, "Playback copy of {} wrote no file", asset_id);
                return self
                    .record(
                        asset_id,
                        PlaybackState::Failed,
                        Some("transcode_no_output"),
                        attempts + 1,
                    )
                    .await;
            }
        };
        if !copy_is_worth_keeping(asset.metadata.size_bytes, size_bytes) {
            return self
                .record(asset_id, PlaybackState::Skipped, Some(REASON_NOT_SMALLER), attempts)
                .await;
        }
        let blob_ref = self.store_copy(&asset, &output.0, size_bytes, &outcome).await?;
        if let Some(remote_uploads) = &self.remote_uploads {
            remote_uploads.schedule_many(std::slice::from_ref(&blob_ref)).await?;
        }
        tracing::info!(target: LOGGER, "Playback copy of {} ready ({} bytes)", asset_id, size_bytes);
        self.record(asset_id, PlaybackState::Ready, None, attempts).await
    }

    /// Queue the copy of a video whose media processing just succeeded. False when it needs none or already has
    /// one (or an outcome that is not retried).
    pub async fn enqueue_for(&self, asset_id: &str) -> Result<bool, DomainError> {
        if !self.enabled {
            return Ok(false);
        }
        let Some(asset) = self.assets.get(asset_id).await? else {
            return Ok(false);
        };
        if !needs_playback_copy(&asset) {
            return Ok(false);
        }
        if let Some(record) = self.states.get(asset_id).await?
            && !(record.state == PlaybackState::Failed && record.attempts < MAX_ATTEMPTS)
        {
            return Ok(false);
        }
        if self
            .blob_refs
            .latest_for_asset(asset_id, BlobKind::Playback)
            .await?
            .is_some()
        {
            return Ok(false);
        }
        let job = new_job(asset_id);
        self.jobs
            .enqueue(job.r#type, job.priority, job.payload, job.options)
            .await?;
        Ok(true)
    }

    /// Queue up to `limit` videos that still need a copy (`PlaybackStateRepositoryPort::candidates`). Returns how
    /// many jobs were queued.
    pub async fn enqueue_backfill(&self, limit: i64) -> Result<i64, DomainError> {
        if !self.enabled || limit <= 0 {
            return Ok(0);
        }
        let candidates = self.states.candidates(limit).await?;
        if candidates.is_empty() {
            return Ok(0);
        }
        let queued = self
            .jobs
            .enqueue_many(candidates.iter().map(|asset_id| new_job(asset_id)).collect())
            .await?;
        Ok(queued.len() as i64)
    }

    /// The transcode under its timeout, abandoned (as the work budget signal) once a bounded run is well past its
    /// deadline.
    async fn transcode(
        &self,
        asset: &Asset,
        source: &PlaybackSource,
        output: &Path,
    ) -> Result<TranscodeOutcome, DomainError> {
        let timeout = transcode_timeout(asset.metadata.duration_ms) + TIMEOUT_GRACE;
        tokio::select! {
            result = tokio::time::timeout(timeout, self.transcoder.transcode(source, output, &PLAYBACK_SPEC)) => {
                result.unwrap_or_else(|_| Err(DomainError::simple(REASON_TIMEOUT, "The video took too long")))
            }
            () = deadline_passed(DEADLINE_GRACE_SECONDS) => Err(WorkBudgetExceeded.into()),
        }
    }

    async fn store_copy(
        &self,
        asset: &Asset,
        path: &Path,
        size_bytes: i64,
        outcome: &TranscodeOutcome,
    ) -> Result<BlobRef, DomainError> {
        let hashed = path.to_path_buf();
        let sha256 = work_budget::spawn_blocking_with_deadline(move || sha256_file(&hashed))
            .await
            .map_err(|_| DomainError::storage_unavailable("local"))?
            .map_err(|_| DomainError::storage_unavailable("local"))?;
        let mut metadata = crate::storage_pipeline::plain_asset_metadata(
            &playback_filename(&asset.filename),
            PLAYBACK_MIME_TYPE,
            size_bytes,
            &sha256,
        );
        metadata.width = Some(outcome.width).filter(|width| *width > 0);
        metadata.height = Some(outcome.height).filter(|height| *height > 0);
        metadata.duration_ms = outcome.duration_ms.or(asset.metadata.duration_ms);
        metadata.taken_at = asset.metadata.taken_at;
        let source_ref = path.to_string_lossy().into_owned();
        let blob_ref = self
            .blob_store
            .store(
                &source_ref,
                Some(&asset.id),
                BlobKind::Playback,
                &metadata,
                StoreOptions {
                    space_id: asset.space_id.clone(),
                    ..StoreOptions::default()
                },
            )
            .await?;
        self.blob_refs.add(&blob_ref).await?;
        self.manifest
            .append(
                ManifestEventType::BlobStored,
                ManifestEntityType::Blob,
                &blob_ref.id,
                details! {"asset_id" => asset.id, "kind" => blob_ref.kind.as_str()},
            )
            .await?;
        Ok(blob_ref)
    }

    async fn record(
        &self,
        asset_id: &str,
        state: PlaybackState,
        reason: Option<&str>,
        attempts: i64,
    ) -> Result<PlaybackState, DomainError> {
        self.states
            .save(&PlaybackRecord {
                asset_id: asset_id.to_string(),
                state,
                reason: reason.map(str::to_string),
                attempts,
                updated_at: self.clock.now(),
            })
            .await?;
        Ok(state)
    }
}

fn new_job(asset_id: &str) -> NewJob {
    let mut payload: Map<String, Value> = Map::new();
    payload.insert("asset_id".into(), json!(asset_id));
    NewJob {
        r#type: JobType::VideoPlayback,
        priority: JobPriority::Embedding.value(),
        payload,
        options: EnqueueOptions {
            asset_id: Some(asset_id.to_string()),
            ..EnqueueOptions::default()
        },
    }
}

/// Resolves once the current bounded run is `grace` seconds past its deadline; never when the run is unbounded.
async fn deadline_passed(grace: f64) {
    let Some(deadline) = work_budget::current_deadline() else {
        return std::future::pending().await;
    };
    while (deadline.clock)() < deadline.at + grace {
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
}

/// An error code as a stored reason: short, lowercase identifier characters only (never a path or a message).
fn short_reason(code: &str) -> String {
    let reason: String = code
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '_')
        .take(64)
        .collect::<String>()
        .to_ascii_lowercase();
    if reason.is_empty() {
        "transcode_failed".to_string()
    } else {
        reason
    }
}

fn sanitized(asset_id: &str) -> String {
    asset_id
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .take(64)
        .collect()
}

/// Deleted when dropped, also when the job is cancelled mid-transcode.
struct TempFile(PathBuf);

impl Drop for TempFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    use async_trait::async_trait;
    use parking_lot::Mutex;

    use bento_domain::assets::{AssetKind, ProcessingState};
    use bento_domain::storage::StorageBackend;

    use crate::media::test_support::{
        FakeAssets, FakeBlobRefs, FakeBlobStore, FakeClock, FakeJobs, FakeManifest, make_asset, make_ref,
    };

    const BIG: i64 = 60_000_000;

    fn video(id: &str, size_bytes: i64) -> Asset {
        let mut asset = make_asset(id, AssetKind::Video, ProcessingState::Indexed);
        asset.metadata.width = Some(1920);
        asset.metadata.height = Some(1080);
        asset.metadata.duration_ms = Some(30_000);
        asset.metadata.size_bytes = size_bytes;
        asset
    }

    #[derive(Default)]
    struct States {
        records: Mutex<HashMap<String, PlaybackRecord>>,
        candidates: Mutex<Vec<String>>,
    }

    impl States {
        fn current(&self, asset_id: &str) -> Option<PlaybackRecord> {
            self.records.lock().get(asset_id).cloned()
        }
    }

    #[async_trait]
    impl PlaybackStateRepositoryPort for States {
        async fn get(&self, asset_id: &str) -> Result<Option<PlaybackRecord>, DomainError> {
            Ok(self.current(asset_id))
        }

        async fn save(&self, record: &PlaybackRecord) -> Result<(), DomainError> {
            self.records.lock().insert(record.asset_id.clone(), record.clone());
            Ok(())
        }

        async fn candidates(&self, limit: i64) -> Result<Vec<String>, DomainError> {
            Ok(self.candidates.lock().iter().take(limit as usize).cloned().collect())
        }

        async fn with_playback(&self, _asset_ids: &[String]) -> Result<Vec<String>, DomainError> {
            Ok(Vec::new())
        }
    }

    struct Source(Option<PlaybackSource>);

    #[async_trait]
    impl PlaybackSourcePort for Source {
        async fn resolve(&self, _asset: &Asset) -> Result<Option<PlaybackSource>, DomainError> {
            Ok(self.0.clone())
        }
    }

    /// Writes `bytes` bytes, or fails with `error`.
    struct Transcoder {
        bytes: usize,
        error: Option<&'static str>,
        outputs: Mutex<Vec<PathBuf>>,
    }

    impl Transcoder {
        fn writing(bytes: usize) -> Self {
            Self {
                bytes,
                error: None,
                outputs: Mutex::new(Vec::new()),
            }
        }

        fn failing(code: &'static str) -> Self {
            Self {
                bytes: 0,
                error: Some(code),
                outputs: Mutex::new(Vec::new()),
            }
        }
    }

    #[async_trait]
    impl VideoTranscoderPort for Transcoder {
        async fn transcode(
            &self,
            _source: &PlaybackSource,
            output: &Path,
            spec: &bento_domain::playback::PlaybackSpec,
        ) -> Result<TranscodeOutcome, DomainError> {
            assert_eq!(spec.short_side, 720);
            self.outputs.lock().push(output.to_path_buf());
            std::fs::write(output, vec![7_u8; self.bytes.max(1)]).unwrap();
            if let Some(code) = self.error {
                return Err(DomainError::simple(code, "/secret/path/clip.mp4 could not be read"));
            }
            Ok(TranscodeOutcome {
                width: 1280,
                height: 720,
                duration_ms: Some(30_000),
                size_bytes: self.bytes as i64,
            })
        }
    }

    #[derive(Default)]
    struct Scheduler(Mutex<Vec<BlobRef>>);

    #[async_trait]
    impl RemoteUploadSchedulerPort for Scheduler {
        async fn schedule_many(&self, blob_refs: &[BlobRef]) -> Result<i64, DomainError> {
            self.0.lock().extend_from_slice(blob_refs);
            Ok(blob_refs.len() as i64)
        }
    }

    struct Kit {
        service: VideoPlaybackService,
        states: Arc<States>,
        refs: Arc<FakeBlobRefs>,
        store: Arc<FakeBlobStore>,
        manifest: Arc<FakeManifest>,
        jobs: Arc<FakeJobs>,
        scheduler: Arc<Scheduler>,
        transcoder: Arc<Transcoder>,
        work_dir: tempfile::TempDir,
    }

    fn kit(assets: Vec<Asset>, source: Option<PlaybackSource>, transcoder: Transcoder, enabled: bool) -> Kit {
        let work_dir = tempfile::tempdir().unwrap();
        let states = Arc::new(States::default());
        let refs = Arc::new(FakeBlobRefs::default());
        let store = Arc::new(FakeBlobStore::default());
        *store.local_refs.lock() = true;
        let manifest = Arc::new(FakeManifest::default());
        let jobs = Arc::new(FakeJobs::default());
        let scheduler = Arc::new(Scheduler::default());
        let transcoder = Arc::new(transcoder);
        let service = VideoPlaybackService::new(
            Arc::new(FakeAssets::with(assets)),
            refs.clone(),
            store.clone(),
            manifest.clone(),
            Arc::new(FakeClock::default()),
            Arc::new(Source(source)),
            transcoder.clone(),
            states.clone(),
            jobs.clone(),
            Some(scheduler.clone()),
            work_dir.path().join("playback"),
            enabled,
        );
        Kit {
            service,
            states,
            refs,
            store,
            manifest,
            jobs,
            scheduler,
            transcoder,
            work_dir,
        }
    }

    fn local_source() -> Option<PlaybackSource> {
        Some(PlaybackSource::Path(PathBuf::from("/uploads/clip.mp4")))
    }

    fn leftover_files(kit: &Kit) -> usize {
        std::fs::read_dir(kit.work_dir.path().join("playback"))
            .map(|entries| entries.count())
            .unwrap_or(0)
    }

    #[tokio::test]
    async fn a_heavy_video_gets_a_stored_uploaded_copy() {
        let kit = kit(
            vec![video("asset_1", BIG)],
            local_source(),
            Transcoder::writing(1000),
            true,
        );

        assert_eq!(kit.service.process("asset_1").await.unwrap(), PlaybackState::Ready);

        let stored = kit.store.stored.lock().clone();
        assert_eq!(stored.len(), 1);
        let (_, asset_id, kind, metadata, _) = &stored[0];
        assert_eq!(asset_id.as_deref(), Some("asset_1"));
        assert_eq!(*kind, BlobKind::Playback);
        assert_eq!(metadata.mime_type, "video/mp4");
        assert_eq!(metadata.original_filename, "clip.playback.mp4");
        assert_eq!(metadata.size_bytes, 1000);
        assert_eq!(metadata.width, Some(1280));
        assert_eq!(metadata.sha256.len(), 64);
        assert_eq!(kit.refs.added.lock().len(), 1);
        assert_eq!(kit.manifest.types(), vec![ManifestEventType::BlobStored]);
        assert_eq!(kit.scheduler.0.lock().len(), 1);
        let record = kit.states.current("asset_1").unwrap();
        assert_eq!(
            (record.state, record.reason, record.attempts),
            (PlaybackState::Ready, None, 0)
        );
        assert_eq!(leftover_files(&kit), 0, "the temporary copy is deleted");
    }

    #[tokio::test]
    async fn a_copy_that_saves_too_little_is_skipped() {
        let mut heavy = video("asset_1", 1_000_000);
        heavy.metadata.duration_ms = Some(1_000);
        let kit = kit(vec![heavy], local_source(), Transcoder::writing(800_000), true);
        assert_eq!(kit.service.process("asset_1").await.unwrap(), PlaybackState::Skipped);
        let record = kit.states.current("asset_1").unwrap();
        assert_eq!(record.reason.as_deref(), Some(REASON_NOT_SMALLER));
        assert!(kit.store.stored.lock().is_empty());
        assert_eq!(leftover_files(&kit), 0);
    }

    #[tokio::test]
    async fn unsupported_hosts_skip_and_other_failures_count_attempts() {
        let unsupported = kit(
            vec![video("asset_1", BIG)],
            local_source(),
            Transcoder::failing(TRANSCODE_UNSUPPORTED),
            true,
        );
        assert_eq!(
            unsupported.service.process("asset_1").await.unwrap(),
            PlaybackState::Skipped
        );
        let record = unsupported.states.current("asset_1").unwrap();
        assert_eq!(record.reason.as_deref(), Some(TRANSCODE_UNSUPPORTED));
        assert_eq!(record.attempts, 0);

        let failing = kit(
            vec![video("asset_1", BIG)],
            local_source(),
            Transcoder::failing("ffmpeg_failed"),
            true,
        );
        assert_eq!(failing.service.process("asset_1").await.unwrap(), PlaybackState::Failed);
        assert_eq!(failing.service.process("asset_1").await.unwrap(), PlaybackState::Failed);
        let record = failing.states.current("asset_1").unwrap();
        assert_eq!(record.attempts, 2);
        assert_eq!(
            record.reason.as_deref(),
            Some("ffmpeg_failed"),
            "a code, never the message"
        );
        assert_eq!(failing.transcoder.outputs.lock().len(), 2);
        assert_eq!(leftover_files(&failing), 0);
    }

    #[tokio::test]
    async fn no_local_original_means_no_source() {
        let kit = kit(vec![video("asset_1", BIG)], None, Transcoder::writing(1000), true);
        assert_eq!(kit.service.process("asset_1").await.unwrap(), PlaybackState::NoSource);
        assert_eq!(kit.states.current("asset_1").unwrap().state, PlaybackState::NoSource);
        assert!(kit.transcoder.outputs.lock().is_empty());
    }

    #[tokio::test]
    async fn existing_copies_and_light_videos_are_not_transcoded() {
        let mut light = video("light", 1_000_000);
        light.metadata.width = Some(1280);
        light.metadata.height = Some(720);
        let kit = kit(
            vec![video("asset_1", BIG), light],
            local_source(),
            Transcoder::writing(1000),
            true,
        );
        assert_eq!(kit.service.process("light").await.unwrap(), PlaybackState::Skipped);
        assert_eq!(
            kit.states.current("light").unwrap().reason.as_deref(),
            Some(REASON_NOT_NEEDED)
        );

        kit.refs.by_kind.lock().insert(
            BlobKind::Playback,
            make_ref("synced", Some("asset_1"), BlobKind::Playback, StorageBackend::Telegram),
        );
        assert_eq!(kit.service.process("asset_1").await.unwrap(), PlaybackState::Ready);
        assert!(kit.transcoder.outputs.lock().is_empty());
        assert!(kit.store.stored.lock().is_empty());
    }

    #[tokio::test]
    async fn disabled_does_nothing() {
        let kit = kit(
            vec![video("asset_1", BIG)],
            local_source(),
            Transcoder::writing(1000),
            false,
        );
        kit.states.candidates.lock().push("asset_1".into());
        assert_eq!(kit.service.process("asset_1").await.unwrap(), PlaybackState::Skipped);
        assert!(kit.states.current("asset_1").is_none());
        assert_eq!(kit.service.enqueue_backfill(50).await.unwrap(), 0);
        assert!(!kit.service.enqueue_for("asset_1").await.unwrap());
        assert!(kit.jobs.calls().is_empty());
    }

    #[tokio::test]
    async fn backfill_and_new_videos_queue_playback_jobs() {
        let kit = kit(
            vec![video("asset_1", BIG), video("asset_2", BIG)],
            local_source(),
            Transcoder::writing(1000),
            true,
        );
        kit.states
            .candidates
            .lock()
            .extend(["asset_1".to_string(), "asset_2".to_string()]);
        assert_eq!(kit.service.enqueue_backfill(1).await.unwrap(), 1);
        let queued = kit.jobs.queued.lock().clone();
        assert_eq!(queued[0].type_, JobType::VideoPlayback);
        assert_eq!(queued[0].priority, JobPriority::Embedding.value());
        assert_eq!(queued[0].payload["asset_id"], json!("asset_1"));
        assert_eq!(queued[0].asset_id.as_deref(), Some("asset_1"));

        assert!(kit.service.enqueue_for("asset_2").await.unwrap());
        kit.service.process("asset_2").await.unwrap();
        assert!(!kit.service.enqueue_for("asset_2").await.unwrap(), "already ready");
        assert!(!kit.service.enqueue_for("missing").await.unwrap());
        assert_eq!(kit.jobs.calls().len(), 2);
    }

    #[tokio::test]
    async fn failed_videos_are_queued_again_until_the_last_attempt() {
        let kit = kit(
            vec![video("asset_1", BIG)],
            local_source(),
            Transcoder::writing(1000),
            true,
        );
        let mut record = PlaybackRecord {
            asset_id: "asset_1".into(),
            state: PlaybackState::Failed,
            reason: Some("ffmpeg_failed".into()),
            attempts: MAX_ATTEMPTS - 1,
            updated_at: crate::media::test_support::now(),
        };
        kit.states.save(&record).await.unwrap();
        assert!(kit.service.enqueue_for("asset_1").await.unwrap());
        record.attempts = MAX_ATTEMPTS;
        kit.states.save(&record).await.unwrap();
        assert!(!kit.service.enqueue_for("asset_1").await.unwrap());
    }

    #[test]
    fn reasons_are_short_codes() {
        assert_eq!(short_reason("ffmpeg_failed"), "ffmpeg_failed");
        assert_eq!(short_reason("/a/b c"), "abc");
        assert_eq!(short_reason(""), "transcode_failed");
        assert_eq!(sanitized("asset/../x"), "asset____x");
    }
}
