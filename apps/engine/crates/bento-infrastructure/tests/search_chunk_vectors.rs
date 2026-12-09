//! The indexing service writes chunks through the SQLite store:
//! the indexing service and the SQLite vector store
//! agree on one contract (`ChunkVectorIndexPort`). The adapter-only cases are in
//! `bento-adapters/src/search/sqlite_vec_contract_tests.rs`.
//!
//! Lives in `bento-infrastructure` because it needs both `bento-adapters` and `bento-application`.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use async_trait::async_trait;
use chrono::{DateTime, TimeZone, Utc};

use bento_adapters::db::Database;
use bento_adapters::manifest::SQLiteManifestJournal;
use bento_adapters::media::SQLiteBlobRefCatalog;
use bento_adapters::repositories::SQLiteAssetRepository;
use bento_adapters::search::sqlite_vec::{CHUNKS_TABLE, SQLiteVecSearchIndex, SQLiteVecSearchIndexOptions};
use bento_application::indexing::embedding::{
    ChunkVectorIndexPort, EmbeddingIndex, EmbeddingIndexingOptions, EmbeddingIndexingService, EmbeddingProvider,
    EmbeddingTextCatalogPort,
};
use bento_domain::assets::{Asset, AssetKind, AssetMetadata, AssetMode, ProcessingState};
use bento_domain::errors::DomainError;
use bento_domain::indexing::EmbeddingRecord;
use bento_domain::smart_search::{EmbeddingSpace, Modality, Vector, space_id_for};
use bento_domain::storage::BlobRef;
use bento_ports::media::BlobPathResolverPort;
use bento_ports::providers::EmbeddingProviderPort;
use bento_ports::repositories::{AssetRepositoryPort, ClockPort};

fn now() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 1, 1, 12, 0, 0).unwrap()
}

struct FixedClock;

impl ClockPort for FixedClock {
    fn now(&self) -> DateTime<Utc> {
        now()
    }
}

fn model_a_space() -> EmbeddingSpace {
    let revision = "a".repeat(40);
    EmbeddingSpace {
        id: space_id_for("model-a", &revision, 3),
        model_id: "model-a".to_string(),
        revision,
        dims: 3,
        modalities: [Modality::Text].into_iter().collect(),
    }
}

fn unit(values: &[f64]) -> Vector {
    let norm = values.iter().map(|value| value * value).sum::<f64>().sqrt();
    values.iter().map(|value| value / norm).collect()
}

/// A smart search provider in `model_a_space()`: chunk `n` gets a distinct unit vector.
struct ThreeDimProvider {
    calls: AtomicUsize,
}

#[async_trait]
impl EmbeddingProviderPort for ThreeDimProvider {
    async fn is_enabled(&self) -> Result<bool, DomainError> {
        Ok(true)
    }

    async fn embed_asset(&self, _asset_id: &str, _source_ref: &str) -> Result<EmbeddingRecord, DomainError> {
        panic!("smart search providers embed chunks, not assets")
    }

    fn space(&self) -> EmbeddingSpace {
        model_a_space()
    }

    async fn embed_query(&self, _text: &str) -> Result<Vector, DomainError> {
        panic!("indexing does not embed queries")
    }

    async fn embed_documents(&self, texts: &[String], _title: Option<&str>) -> Result<Vec<Vector>, DomainError> {
        let start = self.calls.fetch_add(texts.len(), Ordering::SeqCst);
        Ok((0..texts.len())
            .map(|offset| {
                let axis_values: Vec<f64> = (0..3)
                    .map(|axis| if axis == (start + offset) % 3 { 1.0 } else { 0.1 })
                    .collect();
                unit(&axis_values)
            })
            .collect())
    }

    async fn embed_image(&self, _path: &Path) -> Result<Vector, DomainError> {
        panic!("text-only space")
    }
}

struct OneText(String);

#[async_trait]
impl EmbeddingTextCatalogPort for OneText {
    async fn text_for_asset(&self, _asset_id: &str) -> Result<Option<String>, DomainError> {
        Ok(Some(self.0.clone()))
    }
}

struct NoResolver;

impl BlobPathResolverPort for NoResolver {
    fn resolve(&self, _blob_ref: &BlobRef) -> Result<PathBuf, DomainError> {
        panic!("smart search providers read indexed text, not originals")
    }
}

fn pdf_asset(id: &str) -> Asset {
    let filename = format!("{id}.pdf");
    let metadata = AssetMetadata::new(filename.as_str(), "application/pdf", 128, "b".repeat(64)).unwrap();
    Asset::new(
        id,
        AssetKind::Pdf,
        AssetMode::Drive,
        None,
        filename.as_str(),
        metadata,
        ProcessingState::Indexed,
        false,
        now(),
        now(),
    )
    .unwrap()
}

/// `(asset_id, chunk_no, page)` of a space, ordered by asset and chunk.
fn chunk_rows(db: &Database, space_id: &str) -> Vec<(String, i64, Option<i64>)> {
    db.with_conn(|conn| {
        let mut statement = conn.prepare(&format!(
            "SELECT asset_id, chunk_no, page FROM {CHUNKS_TABLE} WHERE space_id = ?1 ORDER BY asset_id, chunk_no"
        ))?;
        let rows = statement.query_map([space_id], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, i64>(1)?,
                row.get::<_, Option<i64>>(2)?,
            ))
        })?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    })
    .unwrap()
}

#[tokio::test]
async fn indexing_service_writes_chunks_through_the_sqlite_store() {
    for use_sqlite_vec in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let db = Database::open(dir.path().join("bento.db")).unwrap();
        let clock: Arc<dyn ClockPort> = Arc::new(FixedClock);
        let index = Arc::new(
            SQLiteVecSearchIndex::new(
                db.clone(),
                clock.clone(),
                SQLiteVecSearchIndexOptions {
                    prefer_sqlite_vec: use_sqlite_vec,
                    ..Default::default()
                },
            )
            .unwrap(),
        );
        let assets = Arc::new(SQLiteAssetRepository::new(db.clone()));
        assets.add(&pdf_asset("asset_long")).await.unwrap();
        let text: Vec<String> = (0..400)
            .map(|n| format!("Frase número {n} sobre la factura de la luz."))
            .collect();
        let chunk_index: Arc<dyn ChunkVectorIndexPort> = index.clone();
        let service = EmbeddingIndexingService::new(
            assets,
            Arc::new(SQLiteBlobRefCatalog::new(db.clone(), clock.clone())),
            Arc::new(NoResolver),
            EmbeddingProvider::Space(Arc::new(ThreeDimProvider {
                calls: AtomicUsize::new(0),
            })),
            EmbeddingIndex {
                chunks: Some(chunk_index),
                vectors: None,
            },
            Arc::new(SQLiteManifestJournal::new(
                db.clone(),
                clock.clone(),
                dir.path().join("journal"),
            )),
            clock.clone(),
            EmbeddingIndexingOptions {
                text_catalog: Some(Arc::new(OneText(text.join(" ")))),
                chunk_tokens: 128,
                ..Default::default()
            },
        );

        let indexed = service.process_asset_embedding("asset_long").await.unwrap();

        assert_eq!(indexed.map(|record| record.dimensions), Some(3));
        let space_id = model_a_space().id;
        let rows = chunk_rows(&db, &space_id);
        assert!(rows.len() > 1);
        assert_eq!(
            rows.iter().map(|(_, chunk_no, _)| *chunk_no).collect::<Vec<_>>(),
            (0..rows.len() as i64).collect::<Vec<_>>()
        );
        let hits = index
            .search_vectors(&unit(&[1.0, 0.1, 0.1]), 5, None, Some(space_id.as_str()))
            .await
            .unwrap();
        assert_eq!(
            hits.iter().map(|hit| hit.asset_id.as_str()).collect::<Vec<_>>(),
            vec!["asset_long"]
        );
    }
}
