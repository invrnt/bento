//! `OCRIndexingService` over the real SQLite catalog, local blob
//! store, FTS index and manifest journal, with the mock OCR provider (no model).
//!
//! Lives in `bento-infrastructure` because it needs both `bento-adapters` and `bento-application`.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use async_trait::async_trait;
use chrono::{DateTime, TimeZone, Utc};
use sha2::{Digest, Sha256};

use bento_adapters::db::Database;
use bento_adapters::manifest::SQLiteManifestJournal;
use bento_adapters::media::{LocalBlobPathResolver, SQLiteBlobRefCatalog};
use bento_adapters::ocr::{MockOCRAdapter, SQLitePDFPageTextCatalog};
use bento_adapters::repositories::SQLiteAssetRepository;
use bento_adapters::search::sqlite_fts::SQLiteFTSSearchIndex;
use bento_adapters::storage::local_blob_store::LocalBlobStoreAdapter;
use bento_application::indexing::ocr::{OCRIndexingOptions, OCRIndexingService, PDFPageRender, PDFPageRendererPort};
use bento_domain::assets::{Asset, AssetKind, AssetMetadata, AssetMode, ProcessingState};
use bento_domain::errors::DomainError;
use bento_domain::manifest::ManifestEventType;
use bento_domain::search::{SearchQuery, SearchResultType};
use bento_domain::storage::BlobKind;
use bento_ports::blob_store::StoreOptions;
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

struct FakePDFRenderer(Vec<PDFPageRender>);

#[async_trait]
impl PDFPageRendererPort for FakePDFRenderer {
    async fn render_pages(&self, _asset_id: &str, _source_path: &Path) -> Result<Vec<PDFPageRender>, DomainError> {
        Ok(self.0.clone())
    }
}

fn make_asset(source: &Path, kind: AssetKind, filename: &str) -> Asset {
    let content = std::fs::read(source).unwrap();
    let mime_type = if kind == AssetKind::Pdf {
        "application/pdf"
    } else {
        "image/jpeg"
    };
    let metadata = AssetMetadata::new(
        filename,
        mime_type,
        content.len() as i64,
        hex::encode(Sha256::digest(&content)),
    )
    .unwrap();
    Asset::new(
        format!("asset_{}", kind.as_str()),
        kind,
        if kind == AssetKind::Pdf {
            AssetMode::Drive
        } else {
            AssetMode::Photos
        },
        None,
        filename,
        metadata,
        ProcessingState::ThumbnailReady,
        false,
        now(),
        now(),
    )
    .unwrap()
}

struct Catalog {
    db: Database,
    assets: Arc<SQLiteAssetRepository>,
    blob_refs: Arc<SQLiteBlobRefCatalog>,
    index: Arc<SQLiteFTSSearchIndex>,
    manifest: Arc<SQLiteManifestJournal>,
    clock: Arc<dyn ClockPort>,
    uploads: PathBuf,
}

fn catalog(root: &Path) -> Catalog {
    let db = Database::open(root.join("bento.db")).unwrap();
    let clock: Arc<dyn ClockPort> = Arc::new(FixedClock);
    Catalog {
        assets: Arc::new(SQLiteAssetRepository::new(db.clone())),
        blob_refs: Arc::new(SQLiteBlobRefCatalog::new(db.clone(), clock.clone())),
        index: Arc::new(SQLiteFTSSearchIndex::new(db.clone(), clock.clone())),
        manifest: Arc::new(SQLiteManifestJournal::new(
            db.clone(),
            clock.clone(),
            root.join("journal"),
        )),
        clock,
        uploads: root.join("uploads"),
        db,
    }
}

impl Catalog {
    /// Add the asset and store `source` as its original in the local blob store.
    async fn add(&self, asset: &Asset, source: &Path) {
        self.assets.add(asset).await.unwrap();
        let blob = LocalBlobStoreAdapter::new(&self.uploads)
            .store(
                source.to_str().unwrap(),
                Some(asset.id.as_str()),
                BlobKind::Original,
                &asset.metadata,
                StoreOptions::default(),
            )
            .await
            .unwrap();
        self.blob_refs.add(&blob).await.unwrap();
    }

    fn service(&self, default_text: &str, options: OCRIndexingOptions) -> OCRIndexingService {
        OCRIndexingService::new(
            self.assets.clone(),
            self.blob_refs.clone(),
            Arc::new(LocalBlobPathResolver::new(&self.uploads)),
            Arc::new(MockOCRAdapter::new(None, default_text)),
            self.index.clone(),
            self.manifest.clone(),
            self.clock.clone(),
            options,
        )
    }

    async fn hits(&self, text: &str, result_type: SearchResultType) -> Vec<String> {
        let query = SearchQuery {
            result_type: Some(result_type),
            ..SearchQuery::new(text)
        };
        self.index
            .search(&query)
            .await
            .unwrap()
            .items
            .into_iter()
            .map(|hit| hit.asset_id.unwrap_or_default())
            .collect()
    }

    fn count(&self, table: &str) -> i64 {
        self.db
            .with_conn(|conn| Ok(conn.query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| row.get(0))?))
            .unwrap()
    }

    fn first_text(&self, sql: &str) -> Option<String> {
        self.db
            .with_conn(|conn| {
                let mut statement = conn.prepare(sql)?;
                let mut rows = statement.query([])?;
                let first = match rows.next()? {
                    Some(row) => Some(row.get::<_, String>(0)?),
                    None => None,
                };
                Ok(first)
            })
            .unwrap()
    }
}

#[tokio::test]
async fn mock_ocr_persists_text_blocks_manifest_and_fts_search() {
    let dir = tempfile::tempdir().unwrap();
    let catalog = catalog(dir.path());
    let source = dir.path().join("source-photo.jpg");
    std::fs::write(&source, b"image bytes").unwrap();
    let asset = make_asset(&source, AssetKind::Image, "photo.jpg");
    catalog.add(&asset, &source).await;
    let service = catalog.service("Numero de pasaporte ABC123", OCRIndexingOptions::default());

    service.process_asset_ocr(&asset.id).await.unwrap();

    assert_eq!(
        catalog.hits("pasaporte", SearchResultType::Photo).await,
        vec![asset.id.clone()]
    );
    assert_eq!(
        catalog.assets.get(&asset.id).await.unwrap().unwrap().processing_state,
        ProcessingState::OcrReady
    );
    assert_eq!(catalog.count("ocr_blocks"), 1);
    assert_eq!(catalog.count("asset_text"), 1);
    assert_eq!(
        catalog
            .first_text("SELECT type FROM manifest_events ORDER BY rowid")
            .as_deref(),
        Some(ManifestEventType::OcrIndexed.as_str())
    );
}

#[tokio::test]
async fn pdf_page_ocr_persists_pdf_page_text_and_is_searchable() {
    let dir = tempfile::tempdir().unwrap();
    let catalog = catalog(dir.path());
    let source = dir.path().join("source-scan.pdf");
    std::fs::write(&source, b"%PDF-1.4\n").unwrap();
    let page_image = dir.path().join("page-1.png");
    std::fs::write(&page_image, b"rendered page").unwrap();
    let asset = make_asset(&source, AssetKind::Pdf, "scan.pdf");
    catalog.add(&asset, &source).await;
    let service = catalog.service(
        "Contrato arrendamiento",
        OCRIndexingOptions {
            pdf_renderer: Some(Arc::new(FakePDFRenderer(vec![PDFPageRender {
                page_number: 1,
                image_path: page_image,
            }]))),
            pdf_pages: Some(Arc::new(SQLitePDFPageTextCatalog::new(
                catalog.db.clone(),
                catalog.clock.clone(),
            ))),
            ..OCRIndexingOptions::default()
        },
    );

    service.process_asset_ocr(&asset.id).await.unwrap();

    assert_eq!(
        catalog.hits("arrendamiento", SearchResultType::PdfPage).await,
        vec![asset.id.clone()]
    );
    assert_eq!(
        catalog.first_text("SELECT text FROM pdf_pages").as_deref(),
        Some("Contrato arrendamiento")
    );
}
