//! An encrypted
//! thumbnail pack built on device A, synced to cold devices B and C, served from one coalesced download.
//!
//! This build's generator has no WebP encoder, so thumbnails (and pack entries) are
//! JPEG. The pack format itself is pinned by `apps/engine/conformance/thumbnail_pack.json`.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use async_trait::async_trait;

use bento_adapters::db::clock::SystemClock;
use bento_adapters::db::engine::Database;
use bento_adapters::fake_telegram::media::jpeg_bytes;
use bento_adapters::media::{SQLiteBlobRefCatalog, SQLiteThumbnailCatalog};
use bento_adapters::repositories::SQLiteAssetRepository;
use bento_adapters::repositories::photo_details::SQLitePhotoDetails;
use bento_adapters::storage::cache::CachedBlobSourceMaterializer;
use bento_adapters::sync::apply::SQLiteSyncApplier;
use bento_adapters::sync::install_change_capture;
use bento_adapters::sync::store::SQLiteSyncOutbox;
use bento_application::ingestion::assets::UploadedAssetFile;
use bento_application::media::MediaProcessingService;
use bento_application::media::service::{BlobSourceMaterializerPort, MaterializedPath};
use bento_application::thumbnail_packs::{PREFETCH_MAX_BYTES, PREFETCH_MAX_PACKS};
use bento_domain::assets::AssetMetadata;
use bento_domain::errors::DomainError;
use bento_domain::spaces::PERSONAL_SPACE_ID;
use bento_domain::storage::{BlobKind, BlobRef};
use bento_infrastructure::services::get_media_generator;
use bento_infrastructure::settings::Settings;
use bento_infrastructure::storage_pipeline::StoragePipelineComponents;
use bento_ports::blob_store::{BlobStorePort, RemoteBlobStorePort, RemoteBlobUpload, StoreOptions};
use bento_ports::repositories::ClockPort;

use crate::pipeline_for;
use crate::support::ready_device;

/// A real vault blob store that counts `download` calls.
struct CountingRemote {
    inner: Arc<dyn RemoteBlobStorePort>,
    downloads: AtomicUsize,
}

impl CountingRemote {
    fn new(inner: Arc<dyn RemoteBlobStorePort>) -> Arc<Self> {
        Arc::new(Self {
            inner,
            downloads: AtomicUsize::new(0),
        })
    }

    fn downloads(&self) -> usize {
        self.downloads.load(Ordering::SeqCst)
    }
}

#[async_trait]
impl BlobStorePort for CountingRemote {
    async fn probe(&self) -> Result<bool, DomainError> {
        self.inner.probe().await
    }

    async fn store(
        &self,
        source_ref: &str,
        asset_id: Option<&str>,
        kind: BlobKind,
        metadata: &AssetMetadata,
        options: StoreOptions,
    ) -> Result<BlobRef, DomainError> {
        self.inner.store(source_ref, asset_id, kind, metadata, options).await
    }

    async fn get(&self, blob_id: &str) -> Result<Option<BlobRef>, DomainError> {
        self.inner.get(blob_id).await
    }

    async fn download(&self, blob_ref: &BlobRef, destination_path: &Path) -> Result<PathBuf, DomainError> {
        self.downloads.fetch_add(1, Ordering::SeqCst);
        self.inner.download(blob_ref, destination_path).await
    }

    async fn delete(&self, blob_id: &str) -> Result<(), DomainError> {
        self.inner.delete(blob_id).await
    }
}

#[async_trait]
impl RemoteBlobStorePort for CountingRemote {
    async fn store_many(&self, uploads: &[RemoteBlobUpload]) -> Result<Vec<BlobRef>, DomainError> {
        self.inner.store_many(uploads).await
    }

    async fn delete_ref(&self, blob_ref: &BlobRef) -> Result<(), DomainError> {
        self.inner.delete_ref(blob_ref).await
    }

    async fn read_range(&self, blob_ref: &BlobRef, start: i64, length: i64) -> Result<Vec<u8>, DomainError> {
        self.inner.read_range(blob_ref, start, length).await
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

fn media_service(components: &StoragePipelineComponents, generated: &Path) -> MediaProcessingService {
    let clock: Arc<dyn ClockPort> = Arc::new(SystemClock);
    let db = components.session_factory.clone();
    let blob_refs = SQLiteBlobRefCatalog::new(db.clone(), clock.clone());
    let settings = Settings {
        data_dir: components.data_dir.to_string_lossy().into_owned(),
        ..Settings::default()
    };
    MediaProcessingService::new(
        Arc::new(SQLiteAssetRepository::new(db.clone())),
        Arc::new(blob_refs.clone()),
        Arc::new(SQLiteThumbnailCatalog::new(db, clock.clone(), blob_refs)),
        components.local_store.clone(),
        Arc::new(Materializer(components.materializer.clone())),
        get_media_generator(&settings, generated),
        components.manifest.clone(),
        clock,
        Some(components.pipeline.clone()),
    )
}

fn cold_device(root: &Path, name: &str, store: Arc<CountingRemote>) -> (Database, Arc<StoragePipelineComponents>) {
    let data_dir = root.join(name);
    let db = Database::open(data_dir.join("db").join("bento.sqlite3")).unwrap();
    let components = pipeline_for(&data_dir, db.clone(), store);
    (db, components)
}

fn count(db: &Database, sql: &str) -> i64 {
    db.with_conn(|conn| Ok(conn.query_row(sql, [], |row| row.get::<_, i64>(0))?))
        .unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn pack_build_sync_coalesced_single_download_and_slice_serving() {
    let tmp = tempfile::tempdir().unwrap();
    let device = ready_device(tmp.path()).await;
    let raw_store: Arc<dyn RemoteBlobStorePort> = Arc::new(device.blob_store());
    let store_a = CountingRemote::new(raw_store.clone());
    let db_a = device.db.clone();
    install_change_capture(&db_a);
    let capture = serde_json::json!({"vault_id": "vlt_pack", "device_id": "dev_a"}).to_string();
    db_a.with_conn(|conn| {
        conn.execute(
            "INSERT OR REPLACE INTO sync_state (key, value, updated_at) VALUES ('capture', ?1, '2026-12-08 00:00:00.000000')",
            [capture.as_str()],
        )?;
        Ok(())
    })
    .unwrap();
    let data_a = tmp.path().join("device_a");
    let components_a = pipeline_for(&data_a, db_a.clone(), store_a.clone());
    let media_a = media_service(&components_a, &data_a.join("cache").join("gen"));

    let mut asset_ids = Vec::new();
    for idx in 0..12u32 {
        let source = tmp.path().join("incoming").join(format!("photo-{idx:02}.jpg"));
        std::fs::create_dir_all(source.parent().unwrap()).unwrap();
        let color = ((idx * 20 % 255) as u8, 110, 210);
        std::fs::write(&source, jpeg_bytes(600, 448, &[color, (240, 240, 16)]).unwrap()).unwrap();
        let uploaded = components_a
            .ingestion
            .upload_file(UploadedAssetFile::new(&source, format!("photo-{idx:02}.jpg")))
            .await
            .unwrap();
        media_a.process_asset_media(&uploaded.asset.id).await.unwrap();
        asset_ids.push(uploaded.asset.id);
    }

    assert_eq!(
        components_a
            .pack_builder
            .pack_pending(true, PERSONAL_SPACE_ID)
            .await
            .unwrap(),
        1
    );

    assert_eq!(count(&db_a, "SELECT COUNT(*) FROM thumbnail_packs"), 1);
    assert_eq!(count(&db_a, "SELECT entry_count FROM thumbnail_packs"), 12);
    assert_eq!(
        count(
            &db_a,
            "SELECT COUNT(*) FROM thumbnail_packs p JOIN blob_refs b ON b.id = p.blob_ref_id \
             WHERE b.kind = 'thumbnail_pack'"
        ),
        1
    );
    assert_eq!(count(&db_a, "SELECT COUNT(*) FROM thumbnail_pack_entries"), 12);

    // Collect device A's synced ops and apply them on a cold device B.
    let ops: Vec<_> = SQLiteSyncOutbox::new(db_a.clone())
        .pending(1000)
        .await
        .unwrap()
        .into_iter()
        .map(|entry| entry.operation)
        .collect();
    assert!(ops.iter().any(|op| op.entity.as_str() == "thumbnail_pack"));

    let store_b = CountingRemote::new(raw_store.clone());
    let (db_b, components_b) = cold_device(tmp.path(), "device_b", store_b.clone());
    SQLiteSyncApplier::new(db_b.clone(), PERSONAL_SPACE_ID, None, None)
        .apply_batch_from("batch_pack_1", 1, &ops, Some("dev_a"), None)
        .await
        .unwrap();

    // Device B reports a thumbnail etag for all 12 assets from the pack alone.
    let details = SQLitePhotoDetails::new(db_b.clone()).details(&asset_ids).unwrap();
    for asset_id in &asset_ids {
        assert!(details[asset_id].thumbnail_etag.is_some(), "{asset_id}");
    }

    // All 12 concurrent grid reads coalesce into ONE remote download and do not inflate the transfer tracker.
    let reads = asset_ids
        .iter()
        .map(|asset_id| components_b.pack_reader.read_thumbnail(asset_id));
    let results: Vec<_> = futures::future::join_all(reads)
        .await
        .into_iter()
        .map(|item| item.unwrap().expect("a packed thumbnail"))
        .collect();
    assert_eq!(store_b.downloads(), 1);
    assert_eq!(components_b.content.tracker().snapshot().active, 0);
    for item in &results {
        assert!(item.data.len() > 20);
        assert!(item.mime_type.starts_with("image/"), "{}", item.mime_type);
    }

    // A later read hits the cached pack slice with zero remote downloads.
    let again = components_b
        .pack_reader
        .read_thumbnail(&asset_ids[0])
        .await
        .unwrap()
        .unwrap();
    assert_eq!(again.data, results[0].data);
    assert_eq!(store_b.downloads(), 1);

    // Cold device C prefetches the newest pack in one call before any grid request arrives.
    let store_c = CountingRemote::new(raw_store);
    let (db_c, components_c) = cold_device(tmp.path(), "device_c", store_c.clone());
    SQLiteSyncApplier::new(db_c, PERSONAL_SPACE_ID, None, None)
        .apply_batch_from("batch_pack_1", 1, &ops, Some("dev_a"), None)
        .await
        .unwrap();
    assert_eq!(
        components_c
            .pack_reader
            .prefetch_newest(PREFETCH_MAX_PACKS, PREFETCH_MAX_BYTES)
            .await
            .unwrap(),
        1
    );
    assert_eq!(store_c.downloads(), 1);
    let hit = components_c
        .pack_reader
        .read_thumbnail(asset_ids.last().unwrap())
        .await
        .unwrap();
    assert!(hit.is_some());
    assert_eq!(store_c.downloads(), 1);
    assert_eq!(store_a.downloads(), 0);
}
