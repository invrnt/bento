//! End-to-end peer device indexing over real SQLite adapters.
//!
//! 1. Live sync -> `SyncPeerIndexingTrigger` -> preview-only OCR + metadata/text embeddings + FTS/vec search
//!    + `asset_ocr_checks` + `sync_outbox` publication + `ReindexService` idempotency.
//! 2. Delayed phone OCR arrival triggering automatic re-embedding without re-running OCR.
//! 3. A second desktop receiving synced OCR + a matching-space embedding with zero ping-pong jobs.
//! 4. A synced `purge` cleaning `asset_ocr_checks`.
//!
//! The HTTP settings toggle test lives in
//! `bento-http/tests/sync_peer_indexing_toggle.rs`.

mod sync_support;

use std::collections::{BTreeSet, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use async_trait::async_trait;
use bento_adapters::db::engine::{Database, DbError};
use bento_adapters::embeddings::sqlite_text::{SQLiteEmbeddingMetadataContext, SQLiteEmbeddingTextCatalog};
use bento_adapters::jobs::sqlite_queue::SQLiteJobQueue;
use bento_adapters::media::catalog::SQLiteBlobRefCatalog;
use bento_adapters::ocr::sqlite_pages::SQLiteOCRCompletionStore;
use bento_adapters::repositories::{SQLiteAssetRepository, SqlAssetSourceRepository};
use bento_adapters::search::sqlite_fts::SQLiteFTSSearchIndex;
use bento_adapters::search::sqlite_vec::{SQLiteVecSearchIndex, SQLiteVecSearchIndexOptions};
use bento_adapters::sync::mapping::{asset_source_key, format_datetime};
use bento_adapters::sync::{SQLiteSyncAdapters, SQLiteSyncAdaptersOptions, install_change_capture_with};
use bento_application::indexing::embedding::{
    EmbeddingIndex, EmbeddingIndexingOptions, EmbeddingIndexingService, EmbeddingProvider,
};
use bento_application::indexing::flag;
use bento_application::indexing::ocr::{OCRIndexingOptions, OCRIndexingService};
use bento_application::indexing::peer_sync::{SyncPeerIndexingOptions, SyncPeerIndexingTrigger};
use bento_application::indexing::reindex::{ReindexOptions, ReindexService};
use bento_application::media::service::{BlobSourceMaterializerPort, MaterializedPath};
use bento_application::sync::AssetIndexRecorder;
use bento_domain::asset_sources::AssetSourceKind;
use bento_domain::errors::DomainError;
use bento_domain::indexing::{EmbeddingRecord, OCRBlock};
use bento_domain::jobs::JobType;
use bento_domain::search::SearchQuery;
use bento_domain::smart_search::{EmbeddingSpace, EmbeddingSpaceState, Modality, Vector, space_id_for};
use bento_domain::storage::{BlobKind, BlobRef};
use bento_domain::sync::{SyncEntity, SyncOpKind, SyncOperation};
use bento_domain::sync_index::{embedding_fields, ocr_fields};
use bento_ports::jobs::{ClaimOptions, JobQueuePort};
use bento_ports::media::BlobPathResolverPort;
use bento_ports::providers::{EmbeddingProviderPort, OCRProviderPort};
use bento_ports::repositories::ClockPort;
use parking_lot::Mutex;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use sync_support::{NoopManifest, SyncClock};

const PHONE_DEVICE_ID: &str = "dev_phone_e2e";
const DESKTOP_DEVICE_ID: &str = "dev_desktop_e2e";
const SECOND_DESKTOP_DEVICE_ID: &str = "dev_desktop_two";
const VAULT_ID: &str = "vlt_peer_indexing_e2e";

fn test_space() -> EmbeddingSpace {
    let revision = "a".repeat(40);
    EmbeddingSpace::new(
        space_id_for("test-embed", &revision, 8),
        "test-embed",
        revision,
        8,
        BTreeSet::from([Modality::Text]),
    )
    .unwrap()
}

fn unit(values: Vec<f64>) -> Vector {
    let norm = values.iter().map(|value| value * value).sum::<f64>().sqrt();
    values.into_iter().map(|value| value / norm).collect()
}

/// `tests/integration/search/vector_support.seeded_unit`.
fn seeded_unit(seed: &str, dims: i64) -> Vector {
    let dims = dims as usize;
    let mut values = Vec::with_capacity(dims);
    let mut counter = 0;
    while values.len() < dims {
        let digest = Sha256::digest(format!("{seed}:{counter}").as_bytes());
        for chunk in digest.chunks(4) {
            let number = u32::from_be_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
            values.push(number as f64 / 0xFFFF_FFFF_u32 as f64 * 2.0 - 1.0);
            if values.len() == dims {
                break;
            }
        }
        counter += 1;
    }
    unit(values)
}

/// Fails if peer indexing ever tries to read a local file path directly.
struct ForbiddenResolver;

impl BlobPathResolverPort for ForbiddenResolver {
    fn resolve(&self, blob_ref: &BlobRef) -> Result<PathBuf, DomainError> {
        panic!(
            "Unexpected local path resolution for peer blob {} ({})",
            blob_ref.id,
            blob_ref.kind.as_str()
        );
    }
}

/// `BlobSourceMaterializerPort` that records every materialized `(asset_id, kind, blob_id)`.
struct RecordingMaterializer {
    cache_dir: PathBuf,
    downloads: Mutex<Vec<(Option<String>, BlobKind, String)>>,
}

impl RecordingMaterializer {
    fn downloads(&self) -> Vec<(Option<String>, BlobKind, String)> {
        self.downloads.lock().clone()
    }
}

#[async_trait]
impl BlobSourceMaterializerPort for RecordingMaterializer {
    async fn materialize(&self, blob_ref: &BlobRef) -> Result<MaterializedPath, DomainError> {
        self.downloads
            .lock()
            .push((blob_ref.asset_id.clone(), blob_ref.kind, blob_ref.id.clone()));
        let path = self.cache_dir.join(format!("{}.jpg", blob_ref.id));
        std::fs::create_dir_all(&self.cache_dir).unwrap();
        std::fs::write(&path, b"\xff\xd8\xff\xd9").unwrap();
        Ok(MaterializedPath::new(path))
    }
}

/// Deterministic `OCRProviderPort` with no models or I/O.
struct FakeOCRProvider {
    texts_by_asset: Vec<(String, String)>,
    calls: Mutex<Vec<(String, String)>>,
}

#[async_trait]
impl OCRProviderPort for FakeOCRProvider {
    async fn is_enabled(&self) -> Result<bool, DomainError> {
        Ok(true)
    }

    async fn extract_text(&self, asset_id: &str, source_ref: &str) -> Result<Vec<OCRBlock>, DomainError> {
        self.calls.lock().push((asset_id.to_string(), source_ref.to_string()));
        let text = self
            .texts_by_asset
            .iter()
            .find(|(id, _)| id == asset_id)
            .map(|(_, text)| text.clone())
            .unwrap_or_default();
        if text.is_empty() {
            return Ok(Vec::new());
        }
        Ok(vec![OCRBlock {
            id: format!("ocr_{asset_id}_0"),
            asset_id: asset_id.to_string(),
            text,
            page_number: None,
            confidence: Some(0.95),
        }])
    }
}

/// Deterministic space embedding provider computing unit vectors directly from the input text.
struct FakeSpaceEmbeddingProvider {
    space: EmbeddingSpace,
    calls: Mutex<Vec<(Option<String>, Vec<String>)>>,
}

impl FakeSpaceEmbeddingProvider {
    fn calls(&self) -> Vec<(Option<String>, Vec<String>)> {
        self.calls.lock().clone()
    }
}

#[async_trait]
impl EmbeddingProviderPort for FakeSpaceEmbeddingProvider {
    async fn is_enabled(&self) -> Result<bool, DomainError> {
        Ok(true)
    }

    async fn embed_asset(&self, _asset_id: &str, _source_ref: &str) -> Result<EmbeddingRecord, DomainError> {
        panic!("peer indexing embeds text, never files");
    }

    fn space(&self) -> EmbeddingSpace {
        self.space.clone()
    }

    async fn embed_query(&self, text: &str) -> Result<Vector, DomainError> {
        Ok(seeded_unit(text, self.space.dims))
    }

    async fn embed_documents(&self, texts: &[String], title: Option<&str>) -> Result<Vec<Vector>, DomainError> {
        self.calls.lock().push((title.map(str::to_string), texts.to_vec()));
        Ok(texts.iter().map(|text| seeded_unit(text, self.space.dims)).collect())
    }

    async fn embed_image(&self, _path: &Path) -> Result<Vector, DomainError> {
        panic!("text-only space");
    }
}

struct DesktopNode {
    db: Database,
    clock: Arc<SyncClock>,
    space: EmbeddingSpace,
    jobs: Arc<SQLiteJobQueue>,
    fts: Arc<SQLiteFTSSearchIndex>,
    vectors: Arc<SQLiteVecSearchIndex>,
    sync: SQLiteSyncAdapters,
    materializer: Arc<RecordingMaterializer>,
    embedding_provider: Arc<FakeSpaceEmbeddingProvider>,
    ocr_service: OCRIndexingService,
    embedding_service: EmbeddingIndexingService,
}

impl DesktopNode {
    /// Run every queued OCR and EMBEDDING job in priority order until the queue is empty.
    async fn drain_indexing_jobs(&self) -> Vec<(JobType, String)> {
        let mut executed = Vec::new();
        loop {
            let job = self
                .jobs
                .claim_next(
                    "worker-e2e",
                    ClaimOptions {
                        types: Some(HashSet::from([JobType::Ocr, JobType::Embedding])),
                        deferral: None,
                    },
                )
                .await
                .unwrap();
            let Some(job) = job else { break };
            let asset_id = job
                .payload
                .get("asset_id")
                .and_then(Value::as_str)
                .map(str::to_string)
                .or(job.asset_id.clone())
                .unwrap_or_default();
            match job.type_ {
                JobType::Ocr => {
                    self.ocr_service.process_asset_ocr(&asset_id).await.unwrap();
                }
                JobType::Embedding => {
                    self.embedding_service.process_asset_embedding(&asset_id).await.unwrap();
                }
                other => panic!("unexpected job {other:?}"),
            }
            self.jobs.complete(&job.id).await.unwrap();
            executed.push((job.type_, asset_id));
        }
        executed
    }

    fn reindex_service(&self) -> ReindexService {
        // Fresh DB-backed adapters: no in-memory state carried over.
        let vectors = Arc::new(
            SQLiteVecSearchIndex::new(
                self.db.clone(),
                self.clock.clone(),
                SQLiteVecSearchIndexOptions {
                    dimensions: Some(self.space.dims),
                    ..Default::default()
                },
            )
            .unwrap(),
        );
        let jobs = Arc::new(SQLiteJobQueue::new(self.db.clone(), self.clock.clone()));
        ReindexService::new(
            Arc::new(SQLiteAssetRepository::new(self.db.clone())),
            jobs.clone(),
            jobs,
            flag(true),
            flag(true),
            ReindexOptions {
                spaces: Some(vectors.clone()),
                vectors: Some(vectors),
                source_kinds: Some(Arc::new(SqlAssetSourceRepository::new(self.db.clone()))),
                ocr_status: Some(Arc::new(SQLiteOCRCompletionStore::new(self.db.clone()))),
                blob_refs: Some(Arc::new(SQLiteBlobRefCatalog::new(self.db.clone(), self.clock.clone()))),
                allow_peer_assets: flag(true),
                ..Default::default()
            },
        )
    }

    fn queued_asset_ids(&self, job_type: JobType) -> Vec<String> {
        self.db
            .with_conn(|conn| {
                let mut statement = conn.prepare(
                    "SELECT asset_id FROM jobs WHERE type = ? AND status = 'queued' AND asset_id IS NOT NULL \
                     ORDER BY asset_id ASC",
                )?;
                let rows = statement.query_map([job_type.as_str()], |row| row.get::<_, String>(0))?;
                rows.collect::<Result<Vec<_>, _>>().map_err(DbError::from)
            })
            .unwrap()
    }

    fn count(&self, sql: &str) -> i64 {
        self.db
            .with_conn(|conn| conn.query_row(sql, [], |row| row.get(0)).map_err(DbError::from))
            .unwrap()
    }

    fn ocr_checked(&self, asset_id: &str) -> bool {
        self.count(&format!(
            "SELECT COUNT(*) FROM asset_ocr_checks WHERE asset_id = '{asset_id}'"
        )) == 1
    }

    fn stored_vector_bytes(&self, asset_id: &str) -> Option<Vec<u8>> {
        self.db
            .with_conn(|conn| {
                use rusqlite::OptionalExtension;
                conn.query_row(
                    "SELECT vector FROM asset_embedding_chunks WHERE space_id = ? AND asset_id = ? AND chunk_no = 0",
                    [self.space.id.as_str(), asset_id],
                    |row| row.get::<_, Vec<u8>>(0),
                )
                .optional()
                .map_err(DbError::from)
            })
            .unwrap()
    }

    async fn fts_asset_ids(&self, text: &str) -> Vec<Option<String>> {
        self.fts
            .search(&SearchQuery::new(text))
            .await
            .unwrap()
            .items
            .into_iter()
            .map(|hit| hit.asset_id)
            .collect()
    }

    async fn apply(&self, batch_id: &str, message_id: i64, operations: &[SyncOperation], sender: &str) -> i64 {
        self.sync
            .applier
            .apply_batch_from(batch_id, message_id, operations, Some(sender), Some(self.clock.now()))
            .await
            .unwrap()
    }
}

async fn make_desktop_node(
    root: &Path,
    device_id: &str,
    clock: &Arc<SyncClock>,
    ocr_texts: &[(&str, &str)],
) -> DesktopNode {
    std::fs::create_dir_all(root).unwrap();
    let db = Database::open(root.join("bento.sqlite3")).unwrap();
    let now_ms = {
        let clock = clock.clone();
        Arc::new(move || clock.now_ms()) as Arc<dyn Fn() -> i64 + Send + Sync>
    };
    let now = {
        let clock = clock.clone();
        Arc::new(move || clock.now()) as Arc<dyn Fn() -> chrono::DateTime<chrono::Utc> + Send + Sync>
    };
    install_change_capture_with(&db, now_ms.clone(), now.clone());
    let capture = json!({"vault_id": VAULT_ID, "device_id": device_id}).to_string();
    let updated_at = bento_adapters::sync::mapping::to_db_datetime(&clock.now());
    db.with_conn(|conn| {
        conn.execute(
            "INSERT INTO sync_state (key, value, updated_at) VALUES ('capture', ?, ?)",
            [capture.as_str(), updated_at.as_str()],
        )
        .map_err(DbError::from)
    })
    .unwrap();

    let space = test_space();
    let clock_port: Arc<dyn ClockPort> = clock.clone();
    let assets = Arc::new(SQLiteAssetRepository::new(db.clone()));
    let sources = Arc::new(SqlAssetSourceRepository::new(db.clone()));
    let ocr_status = Arc::new(SQLiteOCRCompletionStore::new(db.clone()));
    let metadata_context = Arc::new(SQLiteEmbeddingMetadataContext::new(db.clone()));
    let text_catalog = Arc::new(SQLiteEmbeddingTextCatalog::new(db.clone()));
    let blob_refs = Arc::new(SQLiteBlobRefCatalog::new(db.clone(), clock_port.clone()));
    let jobs = Arc::new(SQLiteJobQueue::new(db.clone(), clock_port.clone()));
    let fts = Arc::new(SQLiteFTSSearchIndex::new(db.clone(), clock_port.clone()));
    let vectors = Arc::new(
        SQLiteVecSearchIndex::new(
            db.clone(),
            clock_port.clone(),
            SQLiteVecSearchIndexOptions {
                dimensions: Some(space.dims),
                ..Default::default()
            },
        )
        .unwrap(),
    );
    vectors
        .register_space(&space, EmbeddingSpaceState::Building)
        .await
        .unwrap();
    vectors.activate_space(&space.id).await.unwrap();

    let trigger = Arc::new(SyncPeerIndexingTrigger::new(
        assets.clone(),
        sources.clone(),
        ocr_status.clone(),
        blob_refs.clone(),
        jobs.clone(),
        jobs.clone(),
        flag(true),
        flag(true),
        flag(true),
        SyncPeerIndexingOptions {
            spaces: Some(vectors.clone()),
            vectors: Some(vectors.clone()),
            backlog: Some(jobs.clone()),
            ..Default::default()
        },
    ));
    let sync = SQLiteSyncAdapters::create(
        db.clone(),
        clock_port.clone(),
        SQLiteSyncAdaptersOptions {
            vector_dimensions: Some(space.dims),
            on_applied: Some(trigger),
            now_ms,
            now,
            ..Default::default()
        },
    );
    let index_recorder = Arc::new(AssetIndexRecorder::new(
        sync.outbox.clone(),
        sync.hlc.clone(),
        sync.state.clone(),
    ));
    let materializer = Arc::new(RecordingMaterializer {
        cache_dir: root.join("materialized"),
        downloads: Mutex::new(Vec::new()),
    });
    let ocr_provider = Arc::new(FakeOCRProvider {
        texts_by_asset: ocr_texts
            .iter()
            .map(|(id, text)| (id.to_string(), text.to_string()))
            .collect(),
        calls: Mutex::new(Vec::new()),
    });
    let embedding_provider = Arc::new(FakeSpaceEmbeddingProvider {
        space: space.clone(),
        calls: Mutex::new(Vec::new()),
    });

    let ocr_service = OCRIndexingService::new(
        assets.clone(),
        blob_refs.clone(),
        Arc::new(ForbiddenResolver),
        ocr_provider,
        fts.clone(),
        Arc::new(NoopManifest),
        clock_port.clone(),
        OCRIndexingOptions {
            index_recorder: Some(index_recorder.clone()),
            materializer: Some(materializer.clone()),
            source_kinds: Some(sources.clone()),
            ocr_status: Some(ocr_status.clone()),
            allow_peer_assets: flag(true),
            embeddings_enabled: flag(true),
            jobs: Some(jobs.clone()),
            active: Some(jobs.clone()),
            ..Default::default()
        },
    );
    let embedding_service = EmbeddingIndexingService::new(
        assets.clone(),
        blob_refs.clone(),
        Arc::new(ForbiddenResolver),
        EmbeddingProvider::Space(embedding_provider.clone()),
        EmbeddingIndex {
            chunks: Some(vectors.clone()),
            vectors: Some(vectors.clone()),
        },
        Arc::new(NoopManifest),
        clock_port,
        EmbeddingIndexingOptions {
            text_catalog: Some(text_catalog),
            index_recorder: Some(index_recorder),
            source_kinds: Some(sources),
            allow_peer_assets: flag(true),
            metadata_context: Some(metadata_context),
            ..Default::default()
        },
    );
    DesktopNode {
        db,
        clock: clock.clone(),
        space,
        jobs,
        fts,
        vectors,
        sync,
        materializer,
        embedding_provider,
        ocr_service,
        embedding_service,
    }
}

/// Builds monotonically ordered `SyncOperation`s anchored to the clock.
struct OpBuilder {
    clock: Arc<SyncClock>,
    device_id: String,
    counter: i64,
}

impl OpBuilder {
    fn new(clock: &Arc<SyncClock>, device_id: &str) -> Self {
        Self {
            clock: clock.clone(),
            device_id: device_id.to_string(),
            counter: 0,
        }
    }

    fn op(&mut self, entity: SyncEntity, entity_id: &str, fields: Value, kind: SyncOpKind) -> SyncOperation {
        let hlc = format!("{:016}-{:06}-{}", self.clock.now_ms(), self.counter, self.device_id);
        self.counter += 1;
        SyncOperation {
            op_id: format!("op-{}-{}-{}-{entity_id}", self.device_id, self.counter, entity.as_str()),
            hlc,
            device_id: self.device_id.clone(),
            entity,
            entity_id: entity_id.to_string(),
            kind,
            fields: fields.as_object().cloned().unwrap_or_default(),
        }
    }

    fn photo_asset(&mut self, asset_id: &str, filename: &str) -> SyncOperation {
        let iso_now = format_datetime(&self.clock.now());
        self.op(
            SyncEntity::Asset,
            asset_id,
            json!({
                "kind": "image",
                "mode": "photos",
                "folder_id": null,
                "filename": filename,
                "original_filename": filename,
                "mime_type": "image/jpeg",
                "size_bytes": 204800,
                "sha256": hex::encode(Sha256::digest(asset_id.as_bytes())),
                "taken_at": iso_now,
                "taken_local": "2026-03-01T11:30:00",
                "camera_make": "Google",
                "camera_model": "Pixel 9",
                "media_subtype": "photo",
                "exif": {"camera": "Pixel 9"},
                "favorite": false,
                "placement": "auto",
                "rotation": 0,
                "created_at": iso_now,
                "deleted_at": null,
            }),
            SyncOpKind::Upsert,
        )
    }

    fn asset_source(
        &mut self,
        asset_id: &str,
        kind: AssetSourceKind,
        label: &str,
        bucket_kind: Option<&str>,
    ) -> SyncOperation {
        let entity_id = asset_source_key(asset_id, &self.device_id.clone(), kind.as_str(), label);
        let fields = json!({
            "asset_id": asset_id,
            "device_id": self.device_id,
            "kind": kind.as_str(),
            "label": label,
            "bucket_kind": bucket_kind,
            "added_at": format_datetime(&self.clock.now()),
        });
        self.op(SyncEntity::AssetSource, &entity_id, fields, SyncOpKind::Upsert)
    }

    fn remote_blob(&mut self, asset_id: &str, kind: BlobKind, blob_id: &str, message_id: i64) -> SyncOperation {
        let size: i64 = if kind == BlobKind::Original { 204800 } else { 12288 };
        let fields = json!({
            "asset_id": asset_id,
            "kind": kind.as_str(),
            "size_bytes": size,
            "sha256": hex::encode(Sha256::digest(format!("{blob_id}:{}", kind.as_str()).as_bytes())),
            "encryption_mode": "aes_gcm_stream",
            "key_epoch": 1,
            "format_version": 2,
            "parts": [{
                "index": 0,
                "channel_id": -1001000000001_i64,
                "message_id": message_id,
                "size_bytes": size + 64,
            }],
        });
        self.op(SyncEntity::Blob, blob_id, fields, SyncOpKind::Upsert)
    }

    fn asset_index(&mut self, asset_id: &str, fields: Map<String, Value>) -> SyncOperation {
        self.op(
            SyncEntity::AssetIndex,
            asset_id,
            Value::Object(fields),
            SyncOpKind::Upsert,
        )
    }

    fn purge_asset(&mut self, asset_id: &str) -> SyncOperation {
        self.op(SyncEntity::Asset, asset_id, json!({}), SyncOpKind::Purge)
    }

    /// A phone camera-roll photo: asset, source, original and preview.
    fn camera_photo(
        &mut self,
        asset_id: &str,
        filename: &str,
        original: (&str, i64),
        preview: (&str, i64),
    ) -> Vec<SyncOperation> {
        vec![
            self.photo_asset(asset_id, filename),
            self.asset_source(asset_id, AssetSourceKind::PhoneFolder, "Camera", Some("camera")),
            self.remote_blob(asset_id, BlobKind::Original, original.0, original.1),
            self.remote_blob(asset_id, BlobKind::Preview, preview.0, preview.1),
        ]
    }
}

fn strings(values: &[&str]) -> Vec<String> {
    values.iter().map(|value| value.to_string()).collect()
}

#[tokio::test]
async fn peer_sync_preview_only_ocr_embedding_and_reindex_idempotency() {
    let tmp = tempfile::tempdir().unwrap();
    let clock = SyncClock::new();
    let node = make_desktop_node(
        &tmp.path().join("desktop"),
        DESKTOP_DEVICE_ID,
        &clock,
        &[("asset_a", "Recibo farmacia 42 EUR")],
    )
    .await;
    let mut builder = OpBuilder::new(&clock, PHONE_DEVICE_ID);

    let mut ops = Vec::new();
    // Asset A: phone camera-roll photo with ORIGINAL + PREVIEW and no asset_index yet.
    ops.extend(builder.camera_photo("asset_a", "IMG_0001.jpg", ("blob_a_orig", 101), ("blob_a_prev", 102)));
    // Asset B: phone photo whose ML Kit already published ocr_text="" (zero text).
    ops.extend(builder.camera_photo("asset_b", "IMG_0002.jpg", ("blob_b_orig", 103), ("blob_b_prev", 104)));
    ops.push(builder.asset_index("asset_b", ocr_fields("", &[], None)));
    // Asset C: Telegram-imported photo (must never be indexed).
    ops.push(builder.photo_asset("asset_c", "tg_photo.jpg"));
    ops.push(builder.asset_source("asset_c", AssetSourceKind::Telegram, "Inbox", None));
    ops.push(builder.remote_blob("asset_c", BlobKind::Original, "blob_c_orig", 105));
    ops.push(builder.remote_blob("asset_c", BlobKind::Preview, "blob_c_prev", 106));
    // Asset D: peer photo with no asset_sources row (fail-closed: must never be indexed).
    ops.push(builder.photo_asset("asset_d", "orphan_peer.jpg"));
    ops.push(builder.remote_blob("asset_d", BlobKind::Original, "blob_d_orig", 107));
    ops.push(builder.remote_blob("asset_d", BlobKind::Preview, "blob_d_prev", 108));

    assert!(node.apply("batch-phone-1", 1, &ops, PHONE_DEVICE_ID).await > 0);

    // Asset B's empty ocr_text recorded its sync field clock.
    assert_eq!(
        node.count(
            "SELECT COUNT(*) FROM sync_field_clocks WHERE space_id = 'personal' AND entity = 'asset_index' \
             AND entity_id = 'asset_b' AND field = 'ocr_text'"
        ),
        1
    );

    // OCR only for A, EMBEDDING only for A and B.
    assert_eq!(node.queued_asset_ids(JobType::Ocr), strings(&["asset_a"]));
    assert_eq!(
        node.queued_asset_ids(JobType::Embedding),
        strings(&["asset_a", "asset_b"])
    );

    // OCR (priority 3) always runs before EMBEDDING (priority 4).
    clock.advance(1.0);
    let executed = node.drain_indexing_jobs().await;
    assert_eq!(executed.len(), 3);
    assert_eq!(executed[0], (JobType::Ocr, "asset_a".to_string()));
    assert_eq!(
        executed[1..].iter().cloned().collect::<HashSet<_>>(),
        HashSet::from([
            (JobType::Embedding, "asset_a".to_string()),
            (JobType::Embedding, "asset_b".to_string()),
        ])
    );

    // Preview-only: only A's preview was downloaded.
    assert_eq!(
        node.materializer.downloads(),
        vec![(
            Some("asset_a".to_string()),
            BlobKind::Preview,
            "blob_a_prev".to_string()
        )]
    );

    // A's OCR text is searchable.
    assert_eq!(node.fts_asset_ids("farmacia").await, vec![Some("asset_a".to_string())]);

    // A and B have vectors in the active space, C and D do not.
    let embedded = node
        .vectors
        .assets_with_vectors(&node.space.id, &strings(&["asset_a", "asset_b", "asset_c", "asset_d"]))
        .await
        .unwrap();
    assert_eq!(embedded, HashSet::from(["asset_a".to_string(), "asset_b".to_string()]));

    // Only A has a local OCR check.
    assert!(node.ocr_checked("asset_a"));
    for asset_id in ["asset_b", "asset_c", "asset_d"] {
        assert!(!node.ocr_checked(asset_id), "{asset_id}");
    }

    // The outbox got asset_index ops for A (OCR + embedding) and B (embedding), none for C or D.
    let pending = node.sync.outbox.pending(100).await.unwrap();
    let index_ops: Vec<SyncOperation> = pending
        .into_iter()
        .map(|entry| entry.operation)
        .filter(|operation| operation.entity == SyncEntity::AssetIndex)
        .collect();
    assert!(
        index_ops
            .iter()
            .any(|op| op.entity_id == "asset_a" && op.fields.get("ocr_text") == Some(&json!("Recibo farmacia 42 EUR")))
    );
    let embedded_in_space = |asset_id: &str| {
        index_ops.iter().any(|op| {
            op.entity_id == asset_id
                && op
                    .fields
                    .get("embedding")
                    .and_then(Value::as_object)
                    .is_some_and(|embedding| embedding.get("space") == Some(&json!(node.space.id)))
        })
    };
    assert!(embedded_in_space("asset_a"));
    assert!(embedded_in_space("asset_b"));
    assert!(
        !index_ops
            .iter()
            .any(|op| op.entity_id == "asset_c" || op.entity_id == "asset_d")
    );

    // Full idempotency with fresh DB-backed adapters: no new OCR or embedding jobs.
    assert_eq!(node.reindex_service().run(None, true, false).await.unwrap(), 0);
    assert!(node.queued_asset_ids(JobType::Ocr).is_empty());
    assert!(node.queued_asset_ids(JobType::Embedding).is_empty());
}

#[tokio::test]
async fn delayed_phone_ocr_triggers_automatic_reembedding() {
    let tmp = tempfile::tempdir().unwrap();
    let clock = SyncClock::new();
    let node = make_desktop_node(&tmp.path().join("desktop"), DESKTOP_DEVICE_ID, &clock, &[]).await;
    let mut builder = OpBuilder::new(&clock, PHONE_DEVICE_ID);

    // Batch 1: asset B arrives with ocr_text="" (metadata-only initial embedding).
    let mut batch_1 = builder.camera_photo("asset_b", "IMG_0002.jpg", ("blob_b_orig", 201), ("blob_b_prev", 202));
    batch_1.push(builder.asset_index("asset_b", ocr_fields("", &[], None)));
    node.apply("batch-1", 1, &batch_1, PHONE_DEVICE_ID).await;
    assert!(node.queued_asset_ids(JobType::Ocr).is_empty());
    assert_eq!(node.queued_asset_ids(JobType::Embedding), strings(&["asset_b"]));

    node.drain_indexing_jobs().await;
    let initial_vector = node.stored_vector_bytes("asset_b").expect("an initial vector");
    let calls = node.embedding_provider.calls();
    assert_eq!(calls.len(), 1);
    assert!(!calls[0].1.join("\n").contains("Factura de electricidad 2026"));

    // Batch 2: the phone later sends real OCR text for B without an embedding.
    clock.advance(5.0);
    let batch_2 = vec![builder.asset_index("asset_b", ocr_fields("Factura de electricidad 2026", &[], Some("es")))];
    node.apply("batch-2", 2, &batch_2, PHONE_DEVICE_ID).await;

    // A fresh EMBEDDING job for B and no OCR job.
    assert!(node.queued_asset_ids(JobType::Ocr).is_empty());
    assert_eq!(node.queued_asset_ids(JobType::Embedding), strings(&["asset_b"]));

    // Re-embedding uses the new OCR text, with no downloads.
    let executed = node.drain_indexing_jobs().await;
    assert_eq!(executed, vec![(JobType::Embedding, "asset_b".to_string())]);
    assert!(node.materializer.downloads().is_empty());
    let calls = node.embedding_provider.calls();
    assert_eq!(calls.len(), 2);
    let reembedded = calls[1].1.join("\n");
    assert!(reembedded.contains("Factura de electricidad 2026"), "{reembedded}");
    assert!(reembedded.contains("Camera"), "{reembedded}");

    let updated_vector = node.stored_vector_bytes("asset_b").expect("an updated vector");
    assert_ne!(updated_vector, initial_vector);

    // The new OCR text is searchable too.
    assert_eq!(
        node.fts_asset_ids("electricidad").await,
        vec![Some("asset_b".to_string())]
    );
}

#[tokio::test]
async fn second_desktop_receives_synced_ocr_and_matching_embedding_with_zero_ping_pong() {
    let tmp = tempfile::tempdir().unwrap();
    let clock = SyncClock::new();
    let desktop_two = make_desktop_node(&tmp.path().join("desktop_two"), SECOND_DESKTOP_DEVICE_ID, &clock, &[]).await;
    let mut builder = OpBuilder::new(&clock, DESKTOP_DEVICE_ID);

    let synced_vector = seeded_unit("Recibo farmacia 42 EUR", desktop_two.space.dims);
    let mut combined = ocr_fields("Recibo farmacia 42 EUR", &[], Some("es"));
    combined.extend(embedding_fields(
        &desktop_two.space.model_id,
        desktop_two.space.dims,
        &synced_vector,
        Some(desktop_two.space.id.as_str()),
        None,
        None,
    ));
    let mut ops = builder.camera_photo("asset_a", "IMG_0001.jpg", ("blob_a_orig", 301), ("blob_a_prev", 302));
    ops.push(builder.asset_index("asset_a", combined));
    desktop_two
        .apply("batch-from-desktop-1", 1, &ops, DESKTOP_DEVICE_ID)
        .await;

    // Zero ping-pong: neither OCR nor EMBEDDING is queued.
    assert!(desktop_two.queued_asset_ids(JobType::Ocr).is_empty());
    assert!(desktop_two.queued_asset_ids(JobType::Embedding).is_empty());
    assert!(desktop_two.materializer.downloads().is_empty());

    // The synced text and vector are searchable right away.
    assert_eq!(
        desktop_two
            .vectors
            .assets_with_vectors(&desktop_two.space.id, &strings(&["asset_a"]))
            .await
            .unwrap(),
        HashSet::from(["asset_a".to_string()])
    );
    assert_eq!(
        desktop_two.fts_asset_ids("farmacia").await,
        vec![Some("asset_a".to_string())]
    );
}

#[tokio::test]
async fn asset_purge_cleans_asset_ocr_checks() {
    let tmp = tempfile::tempdir().unwrap();
    let clock = SyncClock::new();
    let node = make_desktop_node(
        &tmp.path().join("desktop"),
        DESKTOP_DEVICE_ID,
        &clock,
        &[("asset_a", "Nota A"), ("asset_b", "Nota B")],
    )
    .await;
    let mut builder = OpBuilder::new(&clock, PHONE_DEVICE_ID);

    let mut ops = builder.camera_photo("asset_a", "A.jpg", ("blob_a_orig", 401), ("blob_a_prev", 402));
    ops.extend(builder.camera_photo("asset_b", "B.jpg", ("blob_b_orig", 403), ("blob_b_prev", 404)));
    node.apply("batch-1", 1, &ops, PHONE_DEVICE_ID).await;
    node.drain_indexing_jobs().await;
    assert!(node.ocr_checked("asset_a"));
    assert!(node.ocr_checked("asset_b"));

    clock.advance(2.0);
    let purge = builder.purge_asset("asset_a");
    assert_eq!(node.apply("batch-purge", 2, &[purge], PHONE_DEVICE_ID).await, 1);

    assert_eq!(node.count("SELECT COUNT(*) FROM assets WHERE id = 'asset_a'"), 0);
    assert!(!node.ocr_checked("asset_a"));
    assert!(node.ocr_checked("asset_b"));
}
