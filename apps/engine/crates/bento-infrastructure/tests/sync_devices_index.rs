//! Device rows, keys rotation races, and `asset_index` propagation between two devices.
//!

mod sync_support;

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

use async_trait::async_trait;
use bento_adapters::embeddings::MockEmbeddingProvider;
use bento_adapters::media::catalog::SQLiteBlobRefCatalog;
use bento_adapters::ocr::MockOCRAdapter;
use bento_adapters::repositories::devices::SQLiteDeviceRepository;
use bento_adapters::search::sqlite_fts::SQLiteFTSSearchIndex;
use bento_adapters::search::sqlite_vec::{SQLiteVecSearchIndex, SQLiteVecSearchIndexOptions};
use bento_adapters::sync::{SQLiteSyncOutbox, SQLiteSyncStateStore};
use bento_application::drive::CreateFolderCommand;
use bento_application::indexing::embedding::{
    EmbeddingIndex, EmbeddingIndexingOptions, EmbeddingIndexingService, EmbeddingProvider,
};
use bento_application::indexing::ocr::{OCRIndexingOptions, OCRIndexingService};
use bento_application::sync::AssetIndexRecorder;
use bento_application::sync::keys::build_keys_message;
use bento_domain::devices::{Device, DevicePlatform};
use bento_domain::errors::DomainError;
use bento_domain::search::SearchQuery;
use bento_domain::storage::{BlobKind, BlobRef, StorageBackend};
use bento_domain::sync::{SyncEntity, SyncMessageKind};
use bento_infrastructure::db::migrate::run_migrations;
use bento_infrastructure::mtproto::wiring::try_session_factory;
use bento_infrastructure::settings::Settings;
use bento_ports::indexing::{ChunkVectorIndexPort, EmbeddingVectorIndexPort};
use bento_ports::media::{BlobPathResolverPort, BlobRefCatalogPort};
use bento_ports::pairing::DeviceRepositoryPort;
use bento_ports::repositories::ClockPort;
use bento_ports::sync::AssetIndexRecorderPort;
use bento_ports::vault::VaultSessionPort;
use chrono::{Duration, TimeZone, Utc};
use sync_support::*;

fn device(id: &str, name: &str, public_key: &str, current: bool) -> Device {
    Device {
        id: id.into(),
        name: name.into(),
        platform: DevicePlatform::Linux,
        public_key: public_key.into(),
        added_at: Utc.with_ymd_and_hms(2026, 3, 1, 12, 0, 0).unwrap(),
        telegram_auth_hash: None,
        last_seen_at: None,
        removed_at: None,
        current,
        introduced_by: None,
        first_seen_at: None,
        reviewed_at: None,
    }
}

fn folder(name: &str) -> CreateFolderCommand {
    CreateFolderCommand {
        name: name.into(),
        parent_id: None,
        space_id: None,
    }
}

#[tokio::test]
async fn device_ops_keep_local_columns_and_stamp_the_sender_last_seen() {
    let tmp = tempfile::tempdir().unwrap();
    let (first, second) = make_pair(tmp.path(), &SyncClock::new()).await;

    let now = first.clock.now();
    second
        .devices()
        .save(&Device {
            added_at: now,
            last_seen_at: Some(now - Duration::days(3)),
            ..device(&second.device_id(), "Escritorio", "cHVi", true)
        })
        .await
        .unwrap();
    for (target, current) in [(&first, true), (&second, false)] {
        target
            .devices()
            .save(&Device {
                added_at: now,
                last_seen_at: Some(now),
                ..device(&first.device_id(), "Portátil", "a2V5", current)
            })
            .await
            .unwrap();
    }
    // The laptop records the desktop too (as a pairing host does) and renames it; a device's own row only takes
    // `removed_at` from peers, so the desktop keeps its own name while every other device sees the new one.
    first
        .devices()
        .save(&Device {
            added_at: now,
            ..device(&second.device_id(), "Escritorio · Linux", "cHVi", false)
        })
        .await
        .unwrap();
    first.push().await;
    second.pull().await;

    let desktop = second.devices().get(&second.device_id()).await.unwrap().unwrap();
    let laptop = second.devices().get(&first.device_id()).await.unwrap().unwrap();
    assert_eq!(
        (desktop.name.as_str(), desktop.public_key.as_str()),
        ("Escritorio", "cHVi")
    );
    assert!(desktop.current);
    assert_eq!(desktop.last_seen_at, Some(now - Duration::days(3)));
    assert!(!laptop.current);
    assert!(laptop.last_seen_at.unwrap() > now - Duration::days(1));
}

/// The pairing device session factory is `try_session_factory` (what
/// `bento_http::routes_pairing::device_session_factory` returns): a non-local catalog gets change capture.
#[tokio::test]
async fn pairing_device_factory_has_change_capture() {
    let tmp = tempfile::tempdir().unwrap();
    let settings = Settings {
        data_dir: tmp.path().join("data").to_string_lossy().into_owned(),
        storage_backend: "fake".to_owned(),
        ..Settings::default()
    };
    run_migrations(&settings).expect("migrations");
    let factory = try_session_factory(&settings).unwrap();

    SQLiteSyncStateStore::new(factory.clone())
        .set_value("capture", "{\"device_id\":\"dev_host\",\"vault_id\":\"vlt_x\"}")
        .await
        .unwrap();
    SQLiteDeviceRepository::new(factory.clone())
        .save(&Device {
            platform: DevicePlatform::Macos,
            added_at: Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).unwrap(),
            ..device("dev_guest", "Invitado", "cHVi", false)
        })
        .await
        .unwrap();
    let entries = SQLiteSyncOutbox::new(factory).page(0, 1000).await.unwrap();
    assert_eq!(entries.len(), 1);
    let entry = &entries[0];
    assert_eq!(
        (entry.operation.entity, entry.operation.entity_id.as_str()),
        (SyncEntity::Device, "dev_guest")
    );
    assert!(!entry.operation.fields.contains_key("is_current"));
    assert!(!entry.operation.fields.contains_key("last_seen_at"));
}

#[tokio::test]
async fn own_batch_sealed_with_an_old_epoch_after_rotation_is_published_again() {
    let tmp = tempfile::tempdir().unwrap();
    let (first, second) = make_pair(tmp.path(), &SyncClock::new()).await;

    first.register().await;
    first.push().await;
    second.pull().await;
    let stale_context = first.context().await;
    let crypto = crypto();
    let rotated = crypto.rotate_keyring(&stale_context.keyring).unwrap();
    let recipients: BTreeMap<String, Vec<u8>> = [&first, &second]
        .into_iter()
        .map(|device| (device.device_id(), device.vault.identity.public_key.clone()))
        .collect();
    // Another process of the laptop rotates the keys while its sync loop still holds the old keyring.
    first
        .runtime
        .transport
        .post_sync_document(
            &stale_context.layout,
            SyncMessageKind::Keys,
            &build_keys_message(&*crypto, &first.vault.identity, &rotated, &recipients, &[]).unwrap(),
        )
        .await
        .unwrap();
    let created = first
        .drive()
        .create_folder(folder("Durante la rotación"))
        .await
        .unwrap();
    // The vault session still answers epoch 1.
    first.engine.flush(&stale_context, true, None).await.unwrap();
    second.pull().await;
    assert!(!synced_state(&second.db).folders.contains_key(&created.id));

    first.vault.update_keyring(&rotated).await.unwrap();
    // Sees its own epoch-1 batch rejected by the floor and queues the ops again.
    first.pull().await;
    first.push().await;
    second.pull().await;
    assert!(synced_state(&second.db).folders.contains_key(&created.id));
    assert_eq!(synced_state(&first.db), synced_state(&second.db));
}

/// `BlobPathResolverPort` that always answers the local copy of the receipt.
struct Resolver(PathBuf);

impl BlobPathResolverPort for Resolver {
    fn resolve(&self, _blob_ref: &BlobRef) -> Result<PathBuf, DomainError> {
        Ok(self.0.clone())
    }
}

/// The latest original is the local blob (the remote one is what peers see).
struct LatestLocal(SQLiteBlobRefCatalog);

#[async_trait]
impl BlobRefCatalogPort for LatestLocal {
    async fn add(&self, blob_ref: &BlobRef) -> Result<(), DomainError> {
        self.0.add(blob_ref).await
    }

    async fn latest_for_asset(&self, _asset_id: &str, _kind: BlobKind) -> Result<Option<BlobRef>, DomainError> {
        self.0.get("blob_local_receipt").await
    }
}

async fn fts_hits(device: &SyncDevice, text: &str) -> Vec<String> {
    SQLiteFTSSearchIndex::new(device.db.clone(), device.clock.clone())
        .search(&SearchQuery::new(text))
        .await
        .unwrap()
        .items
        .into_iter()
        .map(|hit| hit.asset_id.unwrap_or_default())
        .collect()
}

fn vector_index(device: &SyncDevice) -> Arc<SQLiteVecSearchIndex> {
    Arc::new(
        SQLiteVecSearchIndex::new(
            device.db.clone(),
            device.clock.clone(),
            SQLiteVecSearchIndexOptions {
                dimensions: Some(8),
                ..SQLiteVecSearchIndexOptions::default()
            },
        )
        .unwrap(),
    )
}

#[tokio::test]
async fn ocr_and_embedding_results_reach_peers_without_reindexing() {
    let tmp = tempfile::tempdir().unwrap();
    let (first, second) = make_pair(tmp.path(), &SyncClock::new()).await;

    first.add_asset("asset_receipt", "recibo.jpg").await;
    let local_original = tmp.path().join("uploads").join("originals").join("recibo.jpg");
    std::fs::create_dir_all(local_original.parent().unwrap()).unwrap();
    std::fs::write(&local_original, b"jpeg bytes").unwrap();
    first
        .blob_refs()
        .add(
            &BlobRef::new(
                "blob_local_receipt",
                Some("asset_receipt".into()),
                StorageBackend::Local,
                BlobKind::Original,
                "originals/recibo.jpg",
                10,
            )
            .unwrap(),
        )
        .await
        .unwrap();
    let recorder: Arc<dyn AssetIndexRecorderPort> = Arc::new(AssetIndexRecorder::new(
        first.adapters.outbox.clone(),
        first.adapters.hlc.clone(),
        first.adapters.state.clone(),
    ));
    let blob_refs = Arc::new(LatestLocal(first.blob_refs()));
    let resolver = Arc::new(Resolver(local_original.clone()));

    let ocr = OCRIndexingService::new(
        first.assets(),
        blob_refs.clone(),
        resolver.clone(),
        Arc::new(MockOCRAdapter::new(None, "Total factura panadería")),
        Arc::new(SQLiteFTSSearchIndex::new(first.db.clone(), first.clock.clone())),
        Arc::new(NoopManifest),
        first.clock.clone(),
        OCRIndexingOptions {
            index_recorder: Some(recorder.clone()),
            ..OCRIndexingOptions::default()
        },
    );
    let vectors = vector_index(&first);
    let embedding = EmbeddingIndexingService::new(
        first.assets(),
        blob_refs,
        resolver,
        EmbeddingProvider::Legacy(Arc::new(MockEmbeddingProvider::new(8, "mock").unwrap())),
        EmbeddingIndex {
            chunks: Some(vectors.clone() as Arc<dyn ChunkVectorIndexPort>),
            vectors: Some(vectors as Arc<dyn EmbeddingVectorIndexPort>),
        },
        Arc::new(NoopManifest),
        first.clock.clone(),
        EmbeddingIndexingOptions {
            index_recorder: Some(recorder),
            ..EmbeddingIndexingOptions::default()
        },
    );
    ocr.process_asset_ocr("asset_receipt").await.unwrap();
    embedding.process_asset_embedding("asset_receipt").await.unwrap();
    first.push().await;
    second.pull().await;

    assert_eq!(fts_hits(&second, "panadería").await, vec!["asset_receipt"]);
    assert_eq!(
        second.strings("SELECT text FROM ocr_blocks"),
        vec![Some("Total factura panadería".to_string())]
    );
    let (_, query) = MockEmbeddingProvider::new(8, "mock")
        .unwrap()
        .embed_image("asset_receipt", &local_original)
        .await
        .unwrap();
    let hits = vector_index(&second)
        .search_vectors(&query, 1, None, None)
        .await
        .unwrap();
    assert!(!hits.is_empty());
    assert_eq!(hits[0].asset_id, "asset_receipt");
    assert!(hits[0].distance < 1e-4, "{}", hits[0].distance);

    // A device bootstrapped from a snapshot gets the index data too (snapshots wait until caught up).
    assert!(!first.engine.maybe_snapshot(&first.context().await, true).await.unwrap());
    first.pull().await;
    assert!(first.engine.maybe_snapshot(&first.context().await, true).await.unwrap());
    let third = make_cloud_device(tmp.path(), &tmp.path().join("cloud"), "tablet", &first.clock);
    join_vault(&third, &first).await;
    third.sync().await;
    assert_eq!(fts_hits(&third, "panadería").await, vec!["asset_receipt"]);
}

#[tokio::test]
async fn pairing_messages_and_unknown_text_are_skipped_by_the_sync_cursor() {
    let tmp = tempfile::tempdir().unwrap();
    let (first, second) = make_pair(tmp.path(), &SyncClock::new()).await;

    let context = first.context().await;
    let transport = first.runtime.transport.clone();
    transport
        .post_sync_text(
            &context.layout,
            SyncMessageKind::Pairing,
            "{\"bento\": \"pair_request\", \"request_id\": \"r1\"}",
        )
        .await
        .unwrap();
    transport
        .post_sync_document(&context.layout, SyncMessageKind::Pairing, b"opaque pairing frame")
        .await
        .unwrap();
    let created = first
        .drive()
        .create_folder(folder("Después del emparejamiento"))
        .await
        .unwrap();
    first.push().await;
    second.pull().await;
    assert!(synced_state(&second.db).folders.contains_key(&created.id));
    let refs = transport.list_sync_messages(&context.layout, 0, 1000).await.unwrap();
    assert_eq!(
        state_value(&second, "last_applied_message_id").await,
        Some(refs.last().unwrap().message_id.to_string())
    );
}
