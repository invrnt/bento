//! Asset processing lifecycle through the real worker dispatcher (`_create_dispatcher`) on a migrated local data
//! dir: real SQLite queue, local blob store, real media generator and text extractors, AI indexing off.
//!
//! The processing lifecycle (AI-off cases; the OCR/embedding
//! and Telegram-origin cases run with fakes in `bento-application/src/indexing` and `media`) and
//! media processing (thumbnail records and files, unsupported thumbnails).

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

use bento_application::ingestion::assets::UploadedAssetFile;
use bento_domain::assets::{Asset, ProcessingState};
use bento_domain::jobs::{Job, JobStatus, JobType};
use bento_domain::storage::BlobKind;
use bento_infrastructure::db::migrate::run_migrations;
use bento_infrastructure::services::Services;
use bento_infrastructure::settings::Settings;
use bento_ports::jobs::{EnqueueOptions, JobQueuePort};
use bento_ports::repositories::AssetRepositoryPort;
use bento_worker::dispatch::{ProcessOptions, WorkerDispatcher};
use bento_worker::main_module::_create_dispatcher;
use serde_json::Map;

struct Worker {
    dir: tempfile::TempDir,
    services: Arc<Services>,
    dispatcher: WorkerDispatcher,
}

fn worker() -> Worker {
    let dir = tempfile::tempdir().unwrap();
    let settings = Settings {
        data_dir: dir.path().join("data").to_string_lossy().into_owned(),
        storage_backend: "local".to_owned(),
        ..Settings::default()
    };
    run_migrations(&settings).unwrap();
    let services = Services::shared(settings).unwrap();
    let dispatcher = _create_dispatcher("worker-test", &services).unwrap();
    Worker {
        dir,
        services,
        dispatcher,
    }
}

impl Worker {
    async fn ingest(&self, name: &str, mime: &str, content: &[u8]) -> Asset {
        let source = self.dir.path().join("incoming").join(name);
        std::fs::create_dir_all(source.parent().unwrap()).unwrap();
        std::fs::write(&source, content).unwrap();
        let mut file = UploadedAssetFile::new(&source, name);
        file.declared_mime_type = Some(mime.to_owned());
        let result = self
            .services
            .storage_pipeline
            .ingestion
            .upload_file(file)
            .await
            .unwrap();
        assert!(result.blob_ref.is_some());
        result.asset
    }

    async fn state(&self, asset_id: &str) -> ProcessingState {
        self.services
            .assets
            .get(asset_id)
            .await
            .unwrap()
            .unwrap()
            .processing_state
    }

    async fn drain(&self, limit: usize) -> usize {
        let mut processed = 0;
        while processed < limit && self.dispatcher.process_one(ProcessOptions::default()).await.unwrap() {
            processed += 1;
        }
        processed
    }

    async fn jobs_of(&self, asset_id: &str) -> Vec<Job> {
        let (jobs, _) = self.services.jobs_queue.list(None, 500).await.unwrap();
        let mut jobs: Vec<Job> = jobs
            .into_iter()
            .filter(|job| job.asset_id.as_deref() == Some(asset_id))
            .collect();
        jobs.sort_by_key(|job| job.priority);
        jobs
    }

    async fn job_types(&self, asset_id: &str) -> Vec<JobType> {
        self.jobs_of(asset_id).await.into_iter().map(|job| job.type_).collect()
    }

    fn document_text(&self, asset_id: &str) -> Vec<String> {
        let asset_id = asset_id.to_owned();
        self.services
            .database
            .with_conn(move |connection| {
                let mut statement =
                    connection.prepare("SELECT text FROM asset_text WHERE asset_id = ?1 AND source = 'document'")?;
                let rows = statement.query_map([asset_id.as_str()], |row| row.get::<_, String>(0))?;
                Ok(rows.collect::<Result<Vec<String>, _>>()?)
            })
            .unwrap()
    }

    fn count(&self, sql: &'static str, asset_id: &str) -> i64 {
        let asset_id = asset_id.to_owned();
        self.services
            .database
            .with_conn(
                move |connection| Ok(connection.query_row(sql, [asset_id.as_str()], |row| row.get::<_, i64>(0))?),
            )
            .unwrap()
    }
}

const TEXT: &str = "text/plain";
const JPEG: &str = "image/jpeg";
const PNG: &str = "image/png";

/// A valid RGB PNG (stored deflate blocks), so the real generator can decode it.
fn png(width: u32, height: u32) -> Vec<u8> {
    fn crc32(bytes: &[u8]) -> u32 {
        let mut crc = 0xFFFF_FFFFu32;
        for byte in bytes {
            crc ^= u32::from(*byte);
            for _ in 0..8 {
                crc = if crc & 1 == 1 {
                    (crc >> 1) ^ 0xEDB8_8320
                } else {
                    crc >> 1
                };
            }
        }
        !crc
    }
    fn chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
        out.extend_from_slice(&(data.len() as u32).to_be_bytes());
        let mut tagged = kind.to_vec();
        tagged.extend_from_slice(data);
        out.extend_from_slice(&tagged);
        out.extend_from_slice(&crc32(&tagged).to_be_bytes());
    }
    let mut raw = Vec::new();
    for y in 0..height {
        raw.push(0); // filter: none
        for x in 0..width {
            raw.extend_from_slice(&[(x * 8) as u8, (y * 8) as u8, 160]);
        }
    }
    let mut zlib = vec![0x78, 0x01];
    let blocks: Vec<&[u8]> = raw.chunks(65_535).collect();
    for (index, block) in blocks.iter().enumerate() {
        zlib.push(u8::from(index + 1 == blocks.len()));
        let length = block.len() as u16;
        zlib.extend_from_slice(&length.to_le_bytes());
        zlib.extend_from_slice(&(!length).to_le_bytes());
        zlib.extend_from_slice(block);
    }
    let (mut a, mut b) = (1u32, 0u32);
    for byte in &raw {
        a = (a + u32::from(*byte)) % 65_521;
        b = (b + a) % 65_521;
    }
    zlib.extend_from_slice(&((b << 16) | a).to_be_bytes());

    let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
    let mut header = Vec::new();
    header.extend_from_slice(&width.to_be_bytes());
    header.extend_from_slice(&height.to_be_bytes());
    header.extend_from_slice(&[8, 2, 0, 0, 0]);
    chunk(&mut out, b"IHDR", &header);
    chunk(&mut out, b"IDAT", &zlib);
    chunk(&mut out, b"IEND", &[]);
    out
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_text_file_with_ai_indexing_off_is_ready_after_its_text_is_read() {
    let worker = worker();

    let note = worker.ingest("nota.txt", TEXT, b"nota.txt contents").await;

    assert_eq!(note.processing_state, ProcessingState::BlobStored);
    assert_eq!(worker.job_types(&note.id).await, vec![JobType::TextExtract]);
    assert_eq!(worker.drain(50).await, 1);
    assert_eq!(worker.state(&note.id).await, ProcessingState::Indexed);
    assert_eq!(worker.document_text(&note.id), vec!["nota.txt contents".to_owned()]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_image_with_ai_indexing_off_is_ready_after_its_thumbnail_with_its_records_and_files() {
    let worker = worker();

    let photo = worker.ingest("playa.png", PNG, &png(96, 64)).await;
    assert_eq!(photo.processing_state, ProcessingState::ThumbnailPending);
    assert_eq!(worker.job_types(&photo.id).await, vec![JobType::Thumbnail]);

    assert_eq!(worker.drain(50).await, 1);
    assert_eq!(worker.state(&photo.id).await, ProcessingState::Indexed);
    let pipeline = &worker.services.storage_pipeline;
    let mut kinds = BTreeMap::new();
    for kind in [BlobKind::Original, BlobKind::Thumbnail, BlobKind::Preview] {
        let blob_ref = pipeline.blob_refs.latest_for_asset(&photo.id, kind).await.unwrap();
        let path: Option<PathBuf> = blob_ref.map(|blob_ref| pipeline.local_resolver.resolve(&blob_ref).unwrap());
        kinds.insert(kind.as_str().to_owned(), path.is_some_and(|path| path.is_file()));
    }
    assert_eq!(
        kinds,
        BTreeMap::from([
            ("original".to_owned(), true),
            ("preview".to_owned(), true),
            ("thumbnail".to_owned(), true),
        ])
    );
    assert_eq!(
        worker.count("SELECT count(*) FROM thumbnails WHERE asset_id = ?1", &photo.id),
        1
    );
    assert_eq!(
        worker.count("SELECT count(*) FROM blob_refs WHERE asset_id = ?1", &photo.id),
        3
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_thumbnail_that_fails_for_good_settles_as_a_partial_failure() {
    let worker = worker();
    let photo = worker.ingest("rota.jpg", JPEG, b"not an image at all").await;
    let [job] = worker.jobs_of(&photo.id).await.try_into().unwrap();
    let mut job = job;
    job.max_attempts = 2;
    worker.services.jobs_queue.save(&job).await.unwrap();

    assert_eq!(worker.drain(50).await, 1);
    assert_eq!(worker.state(&photo.id).await, ProcessingState::ThumbnailPending); // retrying: not settled yet
    let mut job = worker.services.jobs_queue.get(&job.id).await.unwrap().unwrap();
    assert_eq!(job.status, JobStatus::Retrying);
    job.run_after = None;
    worker.services.jobs_queue.save(&job).await.unwrap();

    assert_eq!(worker.drain(50).await, 1);
    assert_eq!(worker.state(&photo.id).await, ProcessingState::FailedPartial);
    let job = worker.services.jobs_queue.get(&job.id).await.unwrap().unwrap();
    assert_eq!(job.status, JobStatus::Failed);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_malformed_pdf_fails_its_text_job_cleanly() {
    if bento_adapters::media::image_formats::pdfium().is_none() {
        return; // without PDFium the worker has no PDF text extractor: PDFs are skipped, not read
    }
    let worker = worker();
    let broken = worker
        .ingest("roto.pdf", "application/pdf", b"%PDF-1.4 not a pdf at all")
        .await;
    for mut job in worker.jobs_of(&broken.id).await {
        job.max_attempts = 1;
        worker.services.jobs_queue.save(&job).await.unwrap();
    }

    worker.drain(50).await;

    let text_job = worker
        .jobs_of(&broken.id)
        .await
        .into_iter()
        .find(|job| job.type_ == JobType::TextExtract)
        .expect("text_extract job");
    assert_eq!(text_job.status, JobStatus::Failed);
    assert_eq!(text_job.error.as_deref(), Some("The PDF could not be read"));
    assert!(worker.document_text(&broken.id).is_empty());
    assert_eq!(worker.state(&broken.id).await, ProcessingState::FailedPartial);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_unsupported_thumbnail_job_completes_without_media_generation() {
    let worker = worker();
    let note = worker.ingest("note.txt", TEXT, b"plain text").await;
    worker.drain(50).await;
    let before = worker.state(&note.id).await;
    let options = EnqueueOptions {
        asset_id: Some(note.id.clone()),
        ..EnqueueOptions::default()
    };
    let job = worker
        .services
        .jobs_queue
        .enqueue(JobType::Thumbnail, 1, Map::new(), options)
        .await
        .unwrap();

    assert_eq!(worker.drain(50).await, 1);

    let job = worker.services.jobs_queue.get(&job.id).await.unwrap().unwrap();
    assert_eq!(job.status, JobStatus::Succeeded);
    assert_eq!(worker.state(&note.id).await, before);
    let thumbnail = worker
        .services
        .storage_pipeline
        .blob_refs
        .latest_for_asset(&note.id, BlobKind::Thumbnail)
        .await
        .unwrap();
    assert!(thumbnail.is_none());
}
