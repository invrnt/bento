//! Remote-upload jobs through the real storage pipeline components and worker dispatcher (migrated SQLite data dir,
//! real filesystem, a recording remote store that can fail on demand).
//!
//! The remote upload pipeline (job, retry, flood
//! wait, activity and backfill behaviour) and blob cache eviction ("Liberar espacio"). The encrypted
//! end-to-end upload over the fake Telegram cloud lives in `bento-infrastructure/tests/t3_storage_pipeline`.

mod remote;
mod transfers;
mod two_spaces;

use std::collections::HashSet;
use std::path::Path;
use std::sync::Arc;

use async_trait::async_trait;
use chrono::{Duration as TimeDelta, Utc};
use serde_json::{Value, json};

use bento_adapters::db::clock::SystemClock;
use bento_adapters::media::{SQLiteBlobRefCatalog, SQLiteThumbnailCatalog};
use bento_adapters::repositories::SQLiteAssetRepository;
use bento_adapters::storage::cache::CachedBlobSourceMaterializer;
use bento_adapters::sync::store::SQLiteSyncStateStore;
use bento_application::ingestion::assets::UploadedAssetFile;
use bento_application::jobs::JobsUseCases;
use bento_application::media::MediaProcessingService;
use bento_application::media::service::{BlobSourceMaterializerPort, MaterializedPath};
use bento_application::spaces::access::SpaceAccess;
use bento_application::storage_pipeline::UploadOutcome;
use bento_application::upload::UploadAssetResult;
use bento_domain::account::FLOOD_WAIT_UNTIL_KEY;
use bento_domain::activity::{AttentionAction, AttentionKind};
use bento_domain::assets::Asset;
use bento_domain::errors::DomainError;
use bento_domain::file_io::sha256_file;
use bento_domain::jobs::{Job, JobStatus, JobType};
use bento_domain::storage::{BlobKind, BlobRef, StorageBackend};
use bento_infrastructure::db::migrate::run_migrations;
use bento_infrastructure::settings::Settings;
use bento_infrastructure::storage_pipeline::{
    BuildStoragePipelineOptions, StoragePipelineComponents, build_storage_pipeline,
};
use bento_ports::jobs::JobQueuePort;
use bento_ports::media::{GeneratedMediaFile, MediaGeneratorPort};
use bento_ports::repositories::ClockPort;
use bento_worker::dispatch::{MediaJobHandler, ProcessOptions, WorkerDispatcher};
use bento_worker::storage_pipeline::StoragePipelineJobHandler;

use remote::{RecordingRemote, RemoteSwitch};

struct NoMedia;

#[async_trait]
impl MediaJobHandler for NoMedia {
    async fn process_asset_media(&self, _asset_id: &str) -> anyhow::Result<()> {
        Ok(())
    }
}

struct Library {
    dir: tempfile::TempDir,
    switch: RemoteSwitch,
    family: Arc<two_spaces::OnlyFamily>,
    components: Arc<StoragePipelineComponents>,
}

/// The pipeline of a migrated data dir with a switchable remote store.
fn library(remote: Option<Arc<RecordingRemote>>, cache_grace_seconds: i64) -> Library {
    let dir = tempfile::tempdir().unwrap();
    let settings = Settings {
        data_dir: dir.path().join("data").to_string_lossy().into_owned(),
        storage_backend: "telegram".to_owned(),
        ..Settings::default()
    };
    run_migrations(&settings).unwrap();
    let switch = RemoteSwitch::new(remote);
    let family = Arc::new(two_spaces::OnlyFamily::default());
    let components = build_storage_pipeline(
        &settings,
        BuildStoragePipelineOptions {
            remote: Some(switch.provider()),
            cache_grace_seconds,
            spaces: Some(SpaceAccess::new(family.clone())),
            ..BuildStoragePipelineOptions::default()
        },
    )
    .unwrap();
    Library {
        dir,
        switch,
        family,
        components,
    }
}

fn remote_library() -> (Arc<RecordingRemote>, Library) {
    let store = Arc::new(RecordingRemote::new());
    let library = library(Some(store.clone()), 600);
    (store, library)
}

impl Library {
    async fn ingest(&self, name: &str, content: &[u8]) -> UploadAssetResult {
        let source = self.dir.path().join("incoming").join(name);
        std::fs::create_dir_all(source.parent().unwrap()).unwrap();
        std::fs::write(&source, content).unwrap();
        self.components
            .ingestion
            .upload_file(UploadedAssetFile::new(&source, name))
            .await
            .unwrap()
    }

    /// Runs due jobs through the real dispatcher (failures retry with backoff).
    async fn run_all(&self, types: Option<HashSet<JobType>>) -> usize {
        let components = self.components.clone();
        let mut dispatcher = WorkerDispatcher::new(
            components.jobs.clone(),
            Arc::new(NoMedia),
            components.clock.clone(),
            "test-worker",
        );
        dispatcher.storage_pipeline = Some(Arc::new(StoragePipelineJobHandler::new(components)));
        let options = ProcessOptions {
            types,
            ..ProcessOptions::default()
        };
        let mut processed = 0;
        while processed < 100 && dispatcher.process_one(options.clone()).await.unwrap() {
            processed += 1;
        }
        processed
    }

    async fn run_uploads(&self) -> usize {
        self.run_all(Some(HashSet::from([JobType::RemoteUpload]))).await
    }

    /// `remote_upload` jobs, oldest first.
    async fn upload_jobs(&self) -> Vec<Job> {
        let (mut jobs, _) = self.components.jobs.list(None, 1000).await.unwrap();
        jobs.retain(|job| job.type_ == JobType::RemoteUpload);
        jobs.sort_by(|a, b| a.created_at.cmp(&b.created_at).then(a.id.cmp(&b.id)));
        jobs
    }

    async fn latest(&self, asset_id: &str, kind: BlobKind) -> BlobRef {
        self.components
            .blob_refs
            .latest_for_asset(asset_id, kind)
            .await
            .unwrap()
            .expect("a blob ref")
    }

    /// Make a waiting job due now.
    async fn make_due(&self, job: &Job) {
        let mut current = self.components.jobs.get(&job.id).await.unwrap().unwrap();
        current.run_after = None;
        self.components.jobs.save(&current).await.unwrap();
    }
}

fn local_blob(result: &UploadAssetResult) -> BlobRef {
    result.blob_ref.clone().expect("a local blob ref")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ingestion_is_local_first_and_the_job_uploads_and_keeps_the_local_copy_as_cache() {
    let (store, library) = remote_library();
    let content = b"factura confidencial ".repeat(2000);

    let result = library.ingest("factura.txt", &content).await;
    let local = local_blob(&result);

    assert_eq!(local.backend, StorageBackend::Local);
    assert!(store.stored().is_empty());
    let queued = library.upload_jobs().await;
    assert_eq!(queued.len(), 1);
    assert_eq!(queued[0].status, JobStatus::Queued);
    assert_eq!(queued[0].payload["blob_id"], json!(local.id));
    assert_eq!(queued[0].priority, 2);
    let local_path = library.components.local_resolver.resolve(&local).unwrap();

    assert_eq!(library.run_uploads().await, 1);

    let remote = library.latest(&result.asset.id, BlobKind::Original).await;
    assert_eq!(remote.backend, StorageBackend::Telegram);
    assert_eq!(remote.sha256.as_deref(), Some(result.asset.metadata.sha256.as_str()));
    assert_eq!(
        library.components.pipeline.upload(&local.id).await.unwrap().outcome,
        UploadOutcome::Missing
    );
    assert!(library.components.blob_refs.get(&local.id).await.unwrap().is_none());
    let cached = library
        .components
        .cache
        .lookup(&remote.id)
        .await
        .unwrap()
        .expect("cache entry");
    assert_eq!(cached, std::fs::canonicalize(&local_path).unwrap());
    assert_eq!(std::fs::read(&local_path).unwrap(), content);
    assert_eq!(
        library
            .components
            .content
            .materialize_original(&result.asset.id)
            .await
            .unwrap(),
        std::fs::canonicalize(&local_path).unwrap()
    );
    assert!(store.downloads().is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn vault_ready_backfill_enqueues_every_local_only_blob_once() {
    let library = library(None, 600);
    let first = library.ingest("a.txt", b"alpha").await;
    let second = library.ingest("b.txt", b"beta").await;
    let trashed = library.ingest("c.txt", b"gamma").await;
    library.components.files.delete_asset(&trashed.asset.id).await.unwrap();

    assert!(library.upload_jobs().await.is_empty());
    assert_eq!(library.components.pipeline.backfill(500).await.unwrap(), 0);

    library.switch.set(Some(Arc::new(RecordingRemote::new())));
    assert_eq!(library.components.pipeline.backfill(500).await.unwrap(), 2);
    assert_eq!(library.components.pipeline.backfill(500).await.unwrap(), 0);
    let queued: HashSet<String> = library
        .upload_jobs()
        .await
        .iter()
        .map(|job| job.payload["blob_id"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(queued, HashSet::from([local_blob(&first).id, local_blob(&second).id]));

    library.run_all(None).await;
    for result in [&first, &second] {
        assert_eq!(
            library.latest(&result.asset.id, BlobKind::Original).await.backend,
            StorageBackend::Telegram
        );
    }
    assert_eq!(
        library.latest(&trashed.asset.id, BlobKind::Original).await.backend,
        StorageBackend::Local
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn vault_not_ready_at_run_time_skips_and_backfill_retries() {
    let (store, library) = remote_library();
    let result = library.ingest("a.txt", b"alpha").await;
    let blob_id = local_blob(&result).id;

    library.switch.set(None);
    assert_eq!(
        library.components.pipeline.upload(&blob_id).await.unwrap().outcome,
        UploadOutcome::NotReady
    );
    store.fail_next(Some(DomainError::vault_locked()));
    library.switch.set(Some(store.clone()));
    assert_eq!(
        library.components.pipeline.upload(&blob_id).await.unwrap().outcome,
        UploadOutcome::NotReady
    );
    let missing = format!("local_original_{}", "0".repeat(64));
    assert_eq!(
        library.components.pipeline.upload(&missing).await.unwrap().outcome,
        UploadOutcome::Missing
    );
    assert!(store.stored().is_empty());
}

/// A fake media generator: a thumbnail and a preview per asset.
struct FakeMediaGenerator {
    root: std::path::PathBuf,
    /// Real media of the same bytes is the same; here it differs per asset unless this is set.
    same_for_same_bytes: bool,
}

#[async_trait]
impl MediaGeneratorPort for FakeMediaGenerator {
    async fn generate(&self, asset: &Asset, source_path: &Path) -> Result<Vec<GeneratedMediaFile>, DomainError> {
        let target = self.root.join(&asset.id);
        std::fs::create_dir_all(&target).unwrap();
        let head: Vec<u8> = std::fs::read(source_path).unwrap().into_iter().take(16).collect();
        let mut files = Vec::new();
        for (kind, label) in [(BlobKind::Thumbnail, "thumb"), (BlobKind::Preview, "preview")] {
            let path = target.join(format!("{label}.jpg"));
            let owner = if self.same_for_same_bytes {
                ""
            } else {
                asset.id.as_str()
            };
            let mut content = format!("{label}:{owner}:").into_bytes();
            content.extend_from_slice(&head);
            std::fs::write(&path, &content).unwrap();
            files.push(GeneratedMediaFile {
                sha256: sha256_file(&path).unwrap(),
                path,
                kind,
                filename: format!("{label}.jpg"),
                mime_type: "image/jpeg".into(),
                size_bytes: content.len() as i64,
                width: Some(32),
                height: Some(32),
                thumbhash: None,
            });
        }
        Ok(files)
    }

    async fn cleanup(&self, generated_files: &[GeneratedMediaFile]) -> Result<(), DomainError> {
        for generated in generated_files {
            let _ = std::fs::remove_file(&generated.path);
        }
        Ok(())
    }
}

struct Materializer(Arc<CachedBlobSourceMaterializer>);

#[async_trait]
impl BlobSourceMaterializerPort for Materializer {
    async fn materialize(&self, blob_ref: &BlobRef) -> Result<MaterializedPath, DomainError> {
        let materialized = self.0.materialize(blob_ref).await?;
        Ok(MaterializedPath::with_guard(
            materialized.path.clone(),
            Box::new(materialized),
        ))
    }
}

fn media_service(library: &Library, same_for_same_bytes: bool) -> MediaProcessingService {
    let components = &library.components;
    let clock: Arc<dyn ClockPort> = Arc::new(SystemClock);
    let blob_refs = SQLiteBlobRefCatalog::new(components.session_factory.clone(), clock.clone());
    MediaProcessingService::new(
        Arc::new(SQLiteAssetRepository::new(components.session_factory.clone())),
        Arc::new(blob_refs.clone()),
        Arc::new(SQLiteThumbnailCatalog::new(
            components.session_factory.clone(),
            clock.clone(),
            blob_refs,
        )),
        components.local_store.clone(),
        Arc::new(Materializer(components.materializer.clone())),
        Arc::new(FakeMediaGenerator {
            root: library.dir.path().join("generated"),
            same_for_same_bytes,
        }),
        components.manifest.clone(),
        clock,
        Some(components.pipeline.clone()),
    )
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn thumbnails_upload_before_originals_and_previews_and_rows_follow_remote_ref() {
    let (store, library) = remote_library();
    let components = &library.components;
    let media = media_service(&library, false);
    let mut jpeg = b"\xff\xd8\xff".to_vec();
    jpeg.extend_from_slice(&b"jpeg".repeat(100));
    let result = library.ingest("playa.jpg", &jpeg).await;
    media.process_asset_media(&result.asset.id).await.unwrap();

    let mut kinds: Vec<String> = library
        .upload_jobs()
        .await
        .iter()
        .map(|job| job.payload["kind"].as_str().unwrap().to_owned())
        .collect();
    kinds.sort();
    assert_eq!(kinds, ["original", "preview", "thumbnail"]);
    library.run_uploads().await;

    let stored: Vec<BlobKind> = store.stored().iter().map(|blob| blob.kind).collect();
    assert_eq!(stored, [BlobKind::Thumbnail, BlobKind::Original, BlobKind::Preview]);
    let asset_id = result.asset.id.clone();
    let (local_rows, thumbnail_backend, thumbnail_kind) = components
        .session_factory
        .with_conn(move |conn| {
            let local_rows: i64 =
                conn.query_row("SELECT COUNT(*) FROM blob_refs WHERE backend = 'local'", [], |row| {
                    row.get(0)
                })?;
            let (backend, kind): (String, String) = conn.query_row(
                "SELECT b.backend, b.kind FROM thumbnails t JOIN blob_refs b ON b.id = t.blob_ref_id \
                 WHERE t.asset_id = ?1",
                [asset_id.as_str()],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )?;
            Ok((local_rows, backend, kind))
        })
        .unwrap();
    assert_eq!(local_rows, 0);
    assert_eq!(
        (thumbnail_backend.as_str(), thumbnail_kind.as_str()),
        ("telegram", "thumbnail")
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn failures_retry_with_backoff_and_exhausted_uploads_stay_retryable() {
    let (store, library) = remote_library();
    let result = library.ingest("a.txt", b"alpha").await;
    store.fail_next(Some(DomainError::simple("upload_rejected", "upload rejected")));
    store.fail_next(Some(DomainError::simple("upload_rejected", "upload rejected")));

    library.run_all(None).await;
    let jobs = library.upload_jobs().await;
    assert_eq!(jobs.len(), 1);
    let job = jobs[0].clone();
    assert_eq!(job.status, JobStatus::Retrying);
    assert_eq!(job.attempts, 1);
    assert!(job.run_after.is_some());

    // Jump to the last attempt: the failure is parked as a FAILED job the user can retry.
    let mut last = library.components.jobs.get(&job.id).await.unwrap().unwrap();
    last.attempts = last.max_attempts - 1;
    last.run_after = None;
    library.components.jobs.save(&last).await.unwrap();
    library.run_all(None).await;
    let jobs = library.upload_jobs().await;
    assert_eq!(
        jobs.iter().find(|item| item.id == job.id).unwrap().status,
        JobStatus::Succeeded
    );
    let parked: Vec<&Job> = jobs.iter().filter(|item| item.status == JobStatus::Failed).collect();
    assert_eq!(parked.len(), 1);
    let parked = parked[0].clone();
    assert_eq!(parked.attempts, 0);
    assert!(parked.error.as_deref().is_some_and(|error| !error.is_empty()));
    let activity = library.components.activity.current().await.unwrap();
    let attention: Vec<(AttentionKind, Value, AttentionAction)> = activity
        .attention
        .iter()
        .map(|item| (item.kind, item.params["job_id"].clone(), item.action))
        .collect();
    assert_eq!(
        attention,
        [(AttentionKind::UploadFailed, json!(parked.id), AttentionAction::Retry)]
    );
    assert_eq!(activity.attention[0].title_key, "activity.attention.upload_failed");
    assert_eq!(library.components.pipeline.backfill(500).await.unwrap(), 0);

    JobsUseCases::new(library.components.jobs.clone(), library.components.clock.clone())
        .retry_failed_job(&parked.id)
        .await
        .unwrap();
    library.run_all(None).await;
    assert_eq!(
        library.latest(&result.asset.id, BlobKind::Original).await.backend,
        StorageBackend::Telegram
    );
    assert!(
        library
            .components
            .activity
            .current()
            .await
            .unwrap()
            .attention
            .is_empty()
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn unavailable_storage_retries_the_same_job_with_backoff() {
    let (store, library) = remote_library();
    let result = library.ingest("a.txt", b"alpha").await;
    for _ in 0..3 {
        store.fail_next(Some(DomainError::storage_unavailable("telegram")));
    }

    let id = library.upload_jobs().await[0].id.clone();
    for attempt in 1..=3 {
        library.run_all(None).await;
        let jobs = library.upload_jobs().await;
        assert_eq!(jobs.len(), 1);
        let job = &jobs[0];
        assert_eq!(job.id, id);
        assert_eq!(job.status, JobStatus::Retrying);
        assert_eq!(job.attempts, attempt);
        assert!(job.run_after.is_some());
        library.make_due(job).await;
    }

    library.run_all(None).await;
    assert_eq!(
        library.latest(&result.asset.id, BlobKind::Original).await.backend,
        StorageBackend::Telegram
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn flood_wait_reschedules_without_consuming_an_attempt() {
    let (store, library) = remote_library();
    library.ingest("a.txt", b"alpha").await;
    store.fail_next(Some(DomainError::telegram_flood_wait(600)));
    let before = Utc::now();

    library.run_all(None).await;

    let jobs = library.upload_jobs().await;
    assert_eq!(jobs.len(), 2);
    let (first, rescheduled) = (&jobs[0], &jobs[1]);
    assert_eq!(first.status, JobStatus::Succeeded);
    assert_eq!(rescheduled.status, JobStatus::Queued);
    assert_eq!(rescheduled.attempts, 0);
    let run_after = rescheduled.run_after.unwrap();
    assert!(before + TimeDelta::seconds(600) <= run_after);
    assert!(run_after <= Utc::now() + TimeDelta::seconds(606));
    assert_eq!(rescheduled.payload["retry_after_seconds"], json!(600));
    let activity = library.components.activity.current().await.unwrap();
    assert_eq!(activity.summary.as_str(), "attention");
    assert_eq!(activity.uploads.bytes_done, 0);
    assert_eq!(activity.uploads.bytes_total, 5);
    assert_eq!(activity.attention.len(), 1);
    let item = &activity.attention[0];
    assert_eq!(item.kind, AttentionKind::FloodWait);
    assert_eq!(item.title_key, "activity.attention.flood_wait");
    let seconds = item.params["retry_after_seconds"].as_i64().unwrap();
    assert!((595..=606).contains(&seconds), "{seconds}");
    assert_eq!(library.run_all(None).await, 0, "not due yet");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn long_waits_reported_by_the_telegram_client_reach_activity() {
    let library = library(None, 600);
    let state = SQLiteSyncStateStore::new(library.components.session_factory.clone());

    let until = (Utc::now() + TimeDelta::minutes(12)).to_rfc3339();
    state.set_value(FLOOD_WAIT_UNTIL_KEY, &until).await.unwrap();
    let attention = library.components.activity.current().await.unwrap().attention;
    assert_eq!(attention.len(), 1);
    assert_eq!(attention[0].kind, AttentionKind::FloodWait);
    assert_eq!(attention[0].params["retry_after_minutes"], json!(12));
    let seconds = attention[0].params["retry_after_seconds"].as_i64().unwrap();
    assert!((710..=720).contains(&seconds), "{seconds}");

    let past = (Utc::now() - TimeDelta::minutes(1)).to_rfc3339();
    state.set_value(FLOOD_WAIT_UNTIL_KEY, &past).await.unwrap();
    assert!(
        library
            .components
            .activity
            .current()
            .await
            .unwrap()
            .attention
            .is_empty()
    );
    state.set_value(FLOOD_WAIT_UNTIL_KEY, "not a time").await.unwrap();
    assert!(
        library
            .components
            .activity
            .current()
            .await
            .unwrap()
            .attention
            .is_empty()
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn trashed_assets_are_deferred_and_purged_refs_are_skipped() {
    let (store, library) = remote_library();
    let result = library.ingest("a.txt", b"alpha").await;
    let blob_id = local_blob(&result).id;
    library.components.files.delete_asset(&result.asset.id).await.unwrap();

    assert_eq!(
        library.components.pipeline.upload(&blob_id).await.unwrap().outcome,
        UploadOutcome::Deferred
    );
    library
        .components
        .trash
        .purge(std::slice::from_ref(&result.asset.id), false)
        .await
        .unwrap();
    assert_eq!(
        library.components.pipeline.upload(&blob_id).await.unwrap().outcome,
        UploadOutcome::Missing
    );
    assert!(store.stored().is_empty());
}

/// "Liberar espacio" evicts cached originals with temp files, driven from
/// a real upload: the local copy kept as cache is what "Liberar espacio" frees.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn liberar_espacio_evicts_cached_originals_with_temp_files() {
    let library = library(Some(Arc::new(RecordingRemote::new())), 0);
    let content = vec![b'x'; 1024 * 1024];
    let result = library.ingest("big.bin", &content).await;
    library.run_uploads().await;
    let remote = library.latest(&result.asset.id, BlobKind::Original).await;
    let cached = library
        .components
        .cache
        .lookup(&remote.id)
        .await
        .unwrap()
        .expect("cached copy");
    std::thread::sleep(std::time::Duration::from_millis(1100));

    let status = library.components.maintenance.status().await.unwrap();
    assert_eq!(status.reclaimable_bytes, content.len() as i64);
    assert_eq!(status.reclaimable_files, 1);
    assert!(status.can_reclaim);

    let reclaimed = library.components.maintenance.reclaim().await.unwrap();

    assert_eq!(reclaimed.freed_bytes, content.len() as i64);
    assert_eq!(reclaimed.deleted_files, 1);
    assert!(!cached.exists());
    assert!(library.components.cache.lookup(&remote.id).await.unwrap().is_none());
}
