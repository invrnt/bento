//! The embedding job against the real SQLite
//! catalog, local blob store, vector index and manifest journal, with the `mock` provider.
//!
//! Lives in `bento-infrastructure` because it needs both `bento-adapters` and `bento-application`.

use std::sync::Arc;

use chrono::{DateTime, TimeZone, Utc};
use sha2::{Digest, Sha256};

use bento_adapters::db::Database;
use bento_adapters::embeddings::mock::MockEmbeddingProvider;
use bento_adapters::manifest::SQLiteManifestJournal;
use bento_adapters::media::{LocalBlobPathResolver, SQLiteBlobRefCatalog};
use bento_adapters::repositories::SQLiteAssetRepository;
use bento_adapters::search::sqlite_vec::{SQLiteVecSearchIndex, SQLiteVecSearchIndexOptions};
use bento_adapters::storage::local_blob_store::LocalBlobStoreAdapter;
use bento_application::indexing::embedding::{
    EmbeddingIndex, EmbeddingIndexingOptions, EmbeddingIndexingService, EmbeddingProvider, EmbeddingVectorIndexPort,
};
use bento_domain::assets::{Asset, AssetKind, AssetMetadata, AssetMode, ProcessingState};
use bento_domain::manifest::ManifestEventType;
use bento_domain::storage::BlobKind;
use bento_ports::blob_store::StoreOptions;
use bento_ports::repositories::{AssetRepositoryPort, ClockPort};

fn now() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).unwrap()
}

struct FixedClock;

impl ClockPort for FixedClock {
    fn now(&self) -> DateTime<Utc> {
        now()
    }
}

fn image_asset(content: &[u8]) -> Asset {
    let sha256 = hex::encode(Sha256::digest(content));
    let metadata = AssetMetadata::new("source-photo.jpg", "image/jpeg", content.len() as i64, sha256).unwrap();
    Asset::new(
        "asset_image",
        AssetKind::Image,
        AssetMode::Photos,
        None,
        "source-photo.jpg",
        metadata,
        ProcessingState::ThumbnailReady,
        false,
        now(),
        now(),
    )
    .unwrap()
}

#[tokio::test]
async fn embedding_job_persists_vector_metadata_manifest_and_state() {
    let dir = tempfile::tempdir().unwrap();
    let db = Database::open(dir.path().join("bento.db")).unwrap();
    let clock: Arc<dyn ClockPort> = Arc::new(FixedClock);
    let assets = Arc::new(SQLiteAssetRepository::new(db.clone()));
    let blob_refs = Arc::new(SQLiteBlobRefCatalog::new(db.clone(), clock.clone()));
    let source = dir.path().join("source-photo.jpg");
    std::fs::write(&source, b"image bytes").unwrap();
    let asset = image_asset(b"image bytes");
    assets.add(&asset).await.unwrap();
    let blob = LocalBlobStoreAdapter::new(dir.path().join("uploads"))
        .store(
            &source.display().to_string(),
            Some(&asset.id),
            BlobKind::Original,
            &asset.metadata,
            StoreOptions::default(),
        )
        .await
        .unwrap();
    blob_refs.add(&blob).await.unwrap();
    let index = Arc::new(
        SQLiteVecSearchIndex::new(
            db.clone(),
            clock.clone(),
            SQLiteVecSearchIndexOptions {
                dimensions: Some(3),
                prefer_sqlite_vec: false,
                ..Default::default()
            },
        )
        .unwrap(),
    );
    let vector_index: Arc<dyn EmbeddingVectorIndexPort> = index.clone();
    let service = EmbeddingIndexingService::new(
        assets.clone(),
        blob_refs,
        Arc::new(LocalBlobPathResolver::new(dir.path().join("uploads"))),
        EmbeddingProvider::Legacy(Arc::new(MockEmbeddingProvider::new(3, "mock").unwrap())),
        EmbeddingIndex {
            chunks: None,
            vectors: Some(vector_index),
        },
        Arc::new(SQLiteManifestJournal::new(
            db.clone(),
            clock.clone(),
            dir.path().join("journal"),
        )),
        clock.clone(),
        EmbeddingIndexingOptions::default(),
    );

    let record = service.process_asset_embedding(&asset.id).await.unwrap();

    assert!(record.is_some());
    let hits = index.search_vectors(&[1.0, 0.0, 0.0], 10, None, None).await.unwrap();
    assert!(hits.iter().any(|hit| hit.asset_id == asset.id));
    let stored = assets.get(&asset.id).await.unwrap().unwrap();
    assert_eq!(stored.processing_state, ProcessingState::Indexed);
    let (embeddings, event_type) = db
        .with_conn(|conn| {
            let embeddings: i64 = conn.query_row("SELECT COUNT(*) FROM asset_embeddings", [], |row| row.get(0))?;
            let event_type: String = conn.query_row("SELECT type FROM manifest_events", [], |row| row.get(0))?;
            Ok((embeddings, event_type))
        })
        .unwrap();
    assert_eq!(embeddings, 1);
    assert_eq!(event_type, ManifestEventType::EmbeddingIndexed.as_str());
}
