//! Peer-asset OCR and embeddings: Telegram terms and fail-closed checks, preview-only OCR (no original reads),
//! idempotency and transient failures.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use parking_lot::Mutex;

use bento_domain::asset_sources::AssetSourceKind;
use bento_domain::assets::{Asset, AssetKind, AssetOrigin, MediaSubtype, ProcessingState};
use bento_domain::details;
use bento_domain::errors::{DomainError, STORAGE_UNAVAILABLE};
use bento_domain::indexing::{AssetIndexingMetadata, EmbeddingRecord, OCRBlock};
use bento_domain::jobs::{JobPriority, JobType};
use bento_domain::manifest::ManifestEventType;
use bento_domain::smart_search::{EmbeddingSpace, Modality, Vector, legacy_space_id, space_id_for};
use bento_domain::storage::{BlobKind, BlobRef, StorageBackend};
use bento_ports::indexing::{EmbeddingMetadataContextPort, OCRCompletionPort};
use bento_ports::providers::EmbeddingProviderPort;

use crate::indexing::embedding::{
    ChunkVector, ChunkVectorIndexPort, EmbeddingIndex, EmbeddingIndexingOptions, EmbeddingIndexingService,
    EmbeddingProvider, EmbeddingTextCatalogPort, EmbeddingVectorIndexPort, EmbeddingVectorProviderPort,
};
use crate::indexing::flag;
use crate::indexing::ocr::tests::{FakeOcrProvider, FakeSearchIndex};
use crate::indexing::ocr::{OCRIndexingOptions, OCRIndexingService};
use crate::media::service::{BlobPathResolverPort, BlobRefCatalogPort, BlobSourceMaterializerPort, MaterializedPath};
use crate::media::test_support::{
    FakeAssets, FakeClock, FakeJobs, FakeManifest, FakeRecorder, FakeSourceKinds, make_asset, make_peer_asset,
    make_ref, now,
};

const ASSET: &str = "asset_1";
const REVISION: &str = "6ea3e3a309d12a4779cfda98b8c19800d2d5da71";

fn space() -> EmbeddingSpace {
    EmbeddingSpace {
        id: space_id_for("embeddinggemma-2-q8_0", REVISION, 4),
        model_id: "embeddinggemma-2-q8_0".into(),
        revision: REVISION.into(),
        dims: 4,
        modalities: Default::default(),
    }
}

fn peer_image() -> Asset {
    make_peer_asset(ASSET, AssetKind::Image, ProcessingState::Indexed)
}

fn telegram_image(origin: AssetOrigin) -> Asset {
    let mut asset = make_asset(ASSET, AssetKind::Image, ProcessingState::Indexed);
    asset.origin = Some(origin);
    asset
}

fn blob(kind: BlobKind) -> BlobRef {
    make_ref(
        &format!("blob_{ASSET}_{}", kind.as_str()),
        Some(ASSET),
        kind,
        StorageBackend::Telegram,
    )
}

fn block(text: &str) -> OCRBlock {
    OCRBlock {
        id: "ocr_1".into(),
        asset_id: ASSET.into(),
        text: text.into(),
        page_number: None,
        confidence: None,
    }
}

fn source_kinds(kinds: &[AssetSourceKind]) -> Arc<FakeSourceKinds> {
    let fake = FakeSourceKinds::default();
    if !kinds.is_empty() {
        fake.kinds
            .lock()
            .insert(ASSET.to_string(), kinds.iter().copied().collect());
    }
    Arc::new(fake)
}

// Recording fakes ----------------------------------------------------------------------------------------------------

/// Blob refs per asset and kind (the latest added wins), recording every lookup.
struct BlobRefs {
    blobs: Mutex<Vec<BlobRef>>,
    lookups: Mutex<Vec<(String, BlobKind)>>,
}

impl BlobRefs {
    fn with(blobs: Vec<BlobRef>) -> Self {
        Self {
            blobs: Mutex::new(blobs),
            lookups: Mutex::new(Vec::new()),
        }
    }

    fn lookups(&self) -> Vec<(String, BlobKind)> {
        self.lookups.lock().clone()
    }
}

#[async_trait]
impl BlobRefCatalogPort for BlobRefs {
    async fn add(&self, blob_ref: &BlobRef) -> Result<(), DomainError> {
        self.blobs.lock().push(blob_ref.clone());
        Ok(())
    }

    async fn latest_for_asset(&self, asset_id: &str, kind: BlobKind) -> Result<Option<BlobRef>, DomainError> {
        self.lookups.lock().push((asset_id.to_string(), kind));
        Ok(self
            .blobs
            .lock()
            .iter()
            .rev()
            .find(|blob| blob.asset_id.as_deref() == Some(asset_id) && blob.kind == kind)
            .cloned())
    }
}

#[derive(Default)]
struct Resolver {
    calls: Mutex<Vec<BlobRef>>,
}

impl BlobPathResolverPort for Resolver {
    fn resolve(&self, blob_ref: &BlobRef) -> Result<PathBuf, DomainError> {
        self.calls.lock().push(blob_ref.clone());
        Ok(PathBuf::from("/data").join(&blob_ref.object_key))
    }
}

#[derive(Default)]
struct Materializer {
    error: Option<DomainError>,
    calls: Mutex<Vec<BlobRef>>,
}

fn cache_path(blob_ref: &BlobRef) -> PathBuf {
    PathBuf::from("/cache").join(&blob_ref.object_key)
}

#[async_trait]
impl BlobSourceMaterializerPort for Materializer {
    async fn materialize(&self, blob_ref: &BlobRef) -> Result<MaterializedPath, DomainError> {
        self.calls.lock().push(blob_ref.clone());
        if let Some(error) = &self.error {
            return Err(error.clone());
        }
        Ok(MaterializedPath::new(cache_path(blob_ref)))
    }
}

/// OCR completion that a check marks as completed (the shared fake only records the check).
#[derive(Default)]
struct Status {
    done: Mutex<HashSet<String>>,
    marked: Mutex<Vec<(String, DateTime<Utc>)>>,
}

#[async_trait]
impl OCRCompletionPort for Status {
    async fn has_ocr_completed(&self, asset_id: &str) -> Result<bool, DomainError> {
        Ok(self.done.lock().contains(asset_id))
    }

    async fn assets_with_ocr_completed(&self, asset_ids: &[String]) -> Result<HashSet<String>, DomainError> {
        let done = self.done.lock();
        Ok(asset_ids.iter().filter(|id| done.contains(*id)).cloned().collect())
    }

    async fn mark_ocr_checked(&self, asset_id: &str, at: DateTime<Utc>) -> Result<(), DomainError> {
        self.done.lock().insert(asset_id.to_string());
        self.marked.lock().push((asset_id.to_string(), at));
        Ok(())
    }
}

// OCR ----------------------------------------------------------------------------------------------------------------

struct OcrSetup {
    asset: Asset,
    blobs: Vec<BlobKind>,
    blocks: Vec<OCRBlock>,
    kinds: Vec<AssetSourceKind>,
    allow_peer: bool,
    completed: bool,
    materializer_error: Option<DomainError>,
}

impl OcrSetup {
    fn peer(blobs: &[BlobKind], blocks: Vec<OCRBlock>) -> Self {
        Self {
            asset: peer_image(),
            blobs: blobs.to_vec(),
            blocks,
            kinds: vec![AssetSourceKind::PhoneFolder],
            allow_peer: true,
            completed: false,
            materializer_error: None,
        }
    }
}

struct OcrKit {
    service: OCRIndexingService,
    assets: Arc<FakeAssets>,
    blob_refs: Arc<BlobRefs>,
    resolver: Arc<Resolver>,
    materializer: Arc<Materializer>,
    provider: Arc<FakeOcrProvider>,
    index: Arc<FakeSearchIndex>,
    manifest: Arc<FakeManifest>,
    status: Arc<Status>,
    recorder: Arc<FakeRecorder>,
    jobs: Arc<FakeJobs>,
}

impl OcrKit {
    async fn run(&self) -> Result<Vec<OCRBlock>, DomainError> {
        self.service.process_asset_ocr(ASSET).await
    }

    /// Nothing was read, recognised, recorded or queued.
    fn assert_untouched(&self) {
        assert!(self.blob_refs.lookups().is_empty());
        assert!(self.materializer.calls.lock().is_empty());
        assert!(self.resolver.calls.lock().is_empty());
        assert!(self.provider.calls.lock().is_empty());
        assert!(self.status.marked.lock().is_empty());
        assert!(self.recorder.ocr.lock().is_empty());
        assert!(self.jobs.calls().is_empty());
        assert!(self.assets.saved().is_empty());
    }
}

fn ocr_kit(setup: OcrSetup) -> OcrKit {
    let assets = Arc::new(FakeAssets::with(vec![setup.asset]));
    let blob_refs = Arc::new(BlobRefs::with(setup.blobs.into_iter().map(blob).collect()));
    let resolver = Arc::new(Resolver::default());
    let materializer = Arc::new(Materializer {
        error: setup.materializer_error,
        calls: Mutex::new(Vec::new()),
    });
    let provider = Arc::new(FakeOcrProvider::returning(setup.blocks));
    let index = Arc::new(FakeSearchIndex::default());
    let manifest = Arc::new(FakeManifest::default());
    let status = Arc::new(Status::default());
    if setup.completed {
        status.done.lock().insert(ASSET.to_string());
    }
    let recorder = Arc::new(FakeRecorder::default());
    let jobs = Arc::new(FakeJobs::default());
    let service = OCRIndexingService::new(
        assets.clone(),
        blob_refs.clone(),
        resolver.clone(),
        provider.clone(),
        index.clone(),
        manifest.clone(),
        Arc::new(FakeClock::default()),
        OCRIndexingOptions {
            index_recorder: Some(recorder.clone()),
            materializer: Some(materializer.clone()),
            source_kinds: Some(source_kinds(&setup.kinds)),
            ocr_status: Some(status.clone()),
            allow_peer_assets: flag(setup.allow_peer),
            embeddings_enabled: flag(true),
            jobs: Some(jobs.clone()),
            active: Some(jobs.clone()),
            ..OCRIndexingOptions::default()
        },
    );
    OcrKit {
        service,
        assets,
        blob_refs,
        resolver,
        materializer,
        provider,
        index,
        manifest,
        status,
        recorder,
        jobs,
    }
}

#[tokio::test]
async fn peer_ocr_skips_telegram_only_source() {
    let kit = ocr_kit(OcrSetup {
        kinds: vec![AssetSourceKind::Telegram],
        ..OcrSetup::peer(&[BlobKind::Original, BlobKind::Preview], vec![block("should not run")])
    });

    assert!(kit.run().await.unwrap().is_empty());
    kit.assert_untouched();
}

#[tokio::test]
async fn peer_ocr_skips_empty_asset_sources() {
    let kit = ocr_kit(OcrSetup {
        kinds: vec![],
        ..OcrSetup::peer(&[BlobKind::Preview], vec![block("should not run")])
    });

    assert!(kit.run().await.unwrap().is_empty());
    kit.assert_untouched();
}

#[tokio::test]
async fn peer_ocr_skips_when_allow_peer_assets_disabled() {
    let kit = ocr_kit(OcrSetup {
        allow_peer: false,
        ..OcrSetup::peer(&[BlobKind::Preview], vec![block("Factura")])
    });

    assert!(kit.run().await.unwrap().is_empty());
    kit.assert_untouched();
}

#[tokio::test]
async fn local_telegram_assets_skipped_even_when_peer_indexing_enabled() {
    for origin in [AssetOrigin::TelegramInbox, AssetOrigin::TelegramImport] {
        let kit = ocr_kit(OcrSetup {
            asset: telegram_image(origin),
            ..OcrSetup::peer(&[BlobKind::Original, BlobKind::Preview], vec![block("Telegram text")])
        });

        assert!(kit.run().await.unwrap().is_empty());
        kit.assert_untouched();
    }
}

#[tokio::test]
async fn peer_ocr_skips_pdf_even_with_phone_folder_source() {
    let mut asset = make_peer_asset(ASSET, AssetKind::Pdf, ProcessingState::Indexed);
    asset.filename = "contrato.pdf".into();
    let kit = ocr_kit(OcrSetup {
        asset,
        ..OcrSetup::peer(&[BlobKind::Original, BlobKind::Preview], vec![block("PDF text")])
    });

    assert!(kit.run().await.unwrap().is_empty());
    kit.assert_untouched();
}

#[tokio::test]
async fn peer_image_ocr_uses_preview_only_marks_checked_records_and_enqueues_embedding() {
    let extracted = vec![block("Factura Iberdrola 42 EUR")];
    let kit = ocr_kit(OcrSetup::peer(
        &[BlobKind::Original, BlobKind::Preview],
        extracted.clone(),
    ));

    let blocks = kit.run().await.unwrap();

    assert_eq!(blocks, extracted);
    assert_eq!(kit.blob_refs.lookups(), vec![(ASSET.to_string(), BlobKind::Preview)]);
    assert_eq!(*kit.materializer.calls.lock(), vec![blob(BlobKind::Preview)]);
    assert!(kit.resolver.calls.lock().is_empty());
    assert_eq!(
        *kit.provider.calls.lock(),
        vec![cache_path(&blob(BlobKind::Preview)).to_string_lossy().into_owned()]
    );
    assert_eq!(*kit.index.blocks.lock(), extracted);
    assert_eq!(*kit.status.marked.lock(), vec![(ASSET.to_string(), now())]);
    assert_eq!(
        *kit.recorder.ocr.lock(),
        vec![(ASSET.to_string(), "Factura Iberdrola 42 EUR".to_string(), Vec::new())]
    );
    assert_eq!(kit.manifest.types(), vec![ManifestEventType::OcrIndexed]);
    assert_eq!(
        kit.jobs.calls(),
        vec![(
            JobType::Embedding,
            details! {"asset_id" => ASSET},
            Some(ASSET.to_string())
        )]
    );
    assert_eq!(kit.jobs.queued.lock()[0].priority, JobPriority::Embedding as i64);
    assert!(kit.assets.saved().is_empty(), "peer assets keep their synced state");
}

#[tokio::test]
async fn peer_image_ocr_skips_cleanly_when_only_original_exists_without_preview() {
    let kit = ocr_kit(OcrSetup::peer(&[BlobKind::Original], vec![block("never")]));

    assert!(kit.run().await.unwrap().is_empty());

    assert_eq!(kit.blob_refs.lookups(), vec![(ASSET.to_string(), BlobKind::Preview)]);
    assert!(kit.materializer.calls.lock().is_empty());
    assert!(kit.resolver.calls.lock().is_empty());
    assert!(kit.provider.calls.lock().is_empty());
    assert!(kit.status.marked.lock().is_empty());
    assert!(kit.recorder.ocr.lock().is_empty());
    assert!(kit.jobs.calls().is_empty());
    assert!(kit.assets.saved().is_empty());
    assert_eq!(
        kit.assets.current(ASSET).unwrap().processing_state,
        ProcessingState::Indexed
    );
}

#[tokio::test]
async fn peer_image_ocr_skips_already_completed_asset_without_downloading() {
    let kit = ocr_kit(OcrSetup {
        completed: true,
        ..OcrSetup::peer(&[BlobKind::Preview], vec![block("dup")])
    });

    assert!(kit.run().await.unwrap().is_empty());
    kit.assert_untouched();
}

#[tokio::test]
async fn peer_image_ocr_zero_blocks_marks_checked_records_empty_no_embedding_and_is_idempotent() {
    let kit = ocr_kit(OcrSetup::peer(&[BlobKind::Preview], vec![]));

    assert!(kit.run().await.unwrap().is_empty());

    assert_eq!(*kit.materializer.calls.lock(), vec![blob(BlobKind::Preview)]);
    assert_eq!(kit.provider.calls.lock().len(), 1);
    assert_eq!(*kit.status.marked.lock(), vec![(ASSET.to_string(), now())]);
    assert!(kit.status.has_ocr_completed(ASSET).await.unwrap());
    assert_eq!(
        *kit.recorder.ocr.lock(),
        vec![(ASSET.to_string(), String::new(), Vec::new())]
    );
    assert!(kit.jobs.calls().is_empty());

    assert!(kit.run().await.unwrap().is_empty());

    assert_eq!(kit.materializer.calls.lock().len(), 1);
    assert_eq!(kit.provider.calls.lock().len(), 1);
    assert_eq!(kit.recorder.ocr.lock().len(), 1);
    assert!(kit.jobs.calls().is_empty());
}

#[tokio::test]
async fn peer_image_ocr_transient_storage_error_reraises_without_marking_failed_partial() {
    let kit = ocr_kit(OcrSetup {
        materializer_error: Some(DomainError::storage_unavailable("telegram")),
        ..OcrSetup::peer(&[BlobKind::Preview], vec![block("unreachable")])
    });

    assert_eq!(kit.run().await.unwrap_err().code, STORAGE_UNAVAILABLE);

    assert_eq!(*kit.materializer.calls.lock(), vec![blob(BlobKind::Preview)]);
    assert!(kit.provider.calls.lock().is_empty());
    assert!(kit.status.marked.lock().is_empty());
    assert!(kit.recorder.ocr.lock().is_empty());
    assert!(kit.jobs.calls().is_empty());
    assert!(kit.assets.saved().is_empty());
    assert_eq!(
        kit.assets.current(ASSET).unwrap().processing_state,
        ProcessingState::Indexed
    );
}

// Embeddings ---------------------------------------------------------------------------------------------------------

#[derive(Default)]
struct SpaceProvider {
    fail: Option<String>,
    calls: Mutex<Vec<(Vec<String>, Option<String>)>>,
    /// The space includes images (the `mmproj` add-on is installed).
    multimodal: bool,
    images: Mutex<Vec<PathBuf>>,
}

#[async_trait]
impl EmbeddingProviderPort for SpaceProvider {
    async fn is_enabled(&self) -> Result<bool, DomainError> {
        Ok(true)
    }

    async fn embed_asset(&self, _: &str, _: &str) -> Result<EmbeddingRecord, DomainError> {
        Err(DomainError::validation_failed("not used", None))
    }

    fn space(&self) -> EmbeddingSpace {
        let mut space = space();
        if self.multimodal {
            space.modalities = [Modality::Text, Modality::Image].into_iter().collect();
        }
        space
    }

    async fn embed_query(&self, _: &str) -> Result<Vector, DomainError> {
        Err(DomainError::validation_failed("not used", None))
    }

    async fn embed_documents(&self, texts: &[String], title: Option<&str>) -> Result<Vec<Vector>, DomainError> {
        self.calls.lock().push((texts.to_vec(), title.map(str::to_string)));
        if let Some(message) = &self.fail {
            return Err(DomainError::simple("internal_error", message.clone()));
        }
        Ok(texts.iter().map(|_| vec![1.0, 0.0, 0.0, 0.0]).collect())
    }

    async fn embed_image(&self, path: &Path) -> Result<Vector, DomainError> {
        if !self.multimodal {
            return Err(DomainError::validation_failed("pixels are never embedded here", None));
        }
        self.images.lock().push(path.to_path_buf());
        Ok(vec![0.0, 1.0, 0.0, 0.0])
    }
}

/// Pre-Stage-24 provider (no space, no `embed_documents`).
#[derive(Default)]
struct LegacyProvider {
    text_calls: Mutex<Vec<(String, String)>>,
    image_calls: Mutex<Vec<PathBuf>>,
}

#[async_trait]
impl EmbeddingVectorProviderPort for LegacyProvider {
    async fn is_enabled(&self) -> Result<bool, DomainError> {
        Ok(true)
    }

    async fn embed_text(&self, asset_id: &str, text: &str) -> Result<(EmbeddingRecord, Vector), DomainError> {
        self.text_calls.lock().push((asset_id.to_string(), text.to_string()));
        let record = EmbeddingRecord {
            id: format!("emb_legacy_{asset_id}"),
            asset_id: asset_id.to_string(),
            provider: "mock".into(),
            vector_ref: format!("vec:{asset_id}"),
            dimensions: 4,
        };
        Ok((record, vec![1.0, 0.0, 0.0, 0.0]))
    }

    async fn embed_image(&self, _: &str, image_path: &Path) -> Result<(EmbeddingRecord, Vector), DomainError> {
        self.image_calls.lock().push(image_path.to_path_buf());
        Err(DomainError::validation_failed(
            "Peer assets must never embed original pixels",
            None,
        ))
    }
}

#[derive(Default)]
struct ChunkIndex {
    calls: Mutex<Vec<(String, EmbeddingRecord, Vec<ChunkVector>)>>,
}

#[async_trait]
impl ChunkVectorIndexPort for ChunkIndex {
    async fn index_chunk_vectors(
        &self,
        space_id: &str,
        record: &EmbeddingRecord,
        chunks: &[ChunkVector],
    ) -> Result<(), DomainError> {
        self.calls
            .lock()
            .push((space_id.to_string(), record.clone(), chunks.to_vec()));
        Ok(())
    }
}

#[derive(Default)]
struct VectorIndex {
    records: Mutex<Vec<EmbeddingRecord>>,
}

#[async_trait]
impl EmbeddingVectorIndexPort for VectorIndex {
    async fn index_embedding_vector(&self, record: &EmbeddingRecord, _vector: &[f64]) -> Result<(), DomainError> {
        self.records.lock().push(record.clone());
        Ok(())
    }
}

struct TextCatalog(String);

#[async_trait]
impl EmbeddingTextCatalogPort for TextCatalog {
    async fn text_for_asset(&self, _: &str) -> Result<Option<String>, DomainError> {
        Ok(Some(self.0.clone()))
    }
}

struct MetadataContext(AssetIndexingMetadata);

#[async_trait]
impl EmbeddingMetadataContextPort for MetadataContext {
    async fn metadata_context_for_asset(&self, _: &str) -> Result<AssetIndexingMetadata, DomainError> {
        Ok(self.0.clone())
    }
}

struct EmbeddingSetup {
    asset: Asset,
    provider: EmbeddingProvider,
    index: EmbeddingIndex,
    text: &'static str,
    kinds: Vec<AssetSourceKind>,
    allow_peer: bool,
    metadata: Option<AssetIndexingMetadata>,
    materializer: Option<Arc<Materializer>>,
}

struct EmbeddingKit {
    service: EmbeddingIndexingService,
    assets: Arc<FakeAssets>,
    blob_refs: Arc<BlobRefs>,
    resolver: Arc<Resolver>,
    manifest: Arc<FakeManifest>,
    recorder: Arc<FakeRecorder>,
}

impl EmbeddingKit {
    async fn run(&self) -> Result<Option<EmbeddingRecord>, DomainError> {
        self.service.process_asset_embedding(ASSET).await
    }

    fn assert_no_blob_reads(&self) {
        assert!(self.blob_refs.lookups().is_empty());
        assert!(self.resolver.calls.lock().is_empty());
    }
}

fn embedding_kit(setup: EmbeddingSetup) -> EmbeddingKit {
    let assets = Arc::new(FakeAssets::with(vec![setup.asset]));
    let blob_refs = Arc::new(BlobRefs::with(vec![blob(BlobKind::Original), blob(BlobKind::Preview)]));
    let resolver = Arc::new(Resolver::default());
    let manifest = Arc::new(FakeManifest::default());
    let recorder = Arc::new(FakeRecorder::default());
    let metadata_context: Option<Arc<dyn EmbeddingMetadataContextPort>> = match setup.metadata {
        Some(metadata) => Some(Arc::new(MetadataContext(metadata))),
        None => None,
    };
    let service = EmbeddingIndexingService::new(
        assets.clone(),
        blob_refs.clone(),
        resolver.clone(),
        setup.provider,
        setup.index,
        manifest.clone(),
        Arc::new(FakeClock::default()),
        EmbeddingIndexingOptions {
            text_catalog: Some(Arc::new(TextCatalog(setup.text.to_string()))),
            index_recorder: Some(recorder.clone()),
            source_kinds: Some(source_kinds(&setup.kinds)),
            allow_peer_assets: flag(setup.allow_peer),
            metadata_context,
            materializer: setup
                .materializer
                .map(|materializer| materializer as Arc<dyn BlobSourceMaterializerPort>),
            ..EmbeddingIndexingOptions::default()
        },
    );
    EmbeddingKit {
        service,
        assets,
        blob_refs,
        resolver,
        manifest,
        recorder,
    }
}

fn chunk_index_setup(asset: Asset, provider: &Arc<SpaceProvider>, index: &Arc<ChunkIndex>) -> EmbeddingSetup {
    EmbeddingSetup {
        asset,
        provider: EmbeddingProvider::Space(provider.clone()),
        index: EmbeddingIndex {
            chunks: Some(index.clone()),
            vectors: None,
        },
        text: "Texto",
        kinds: vec![AssetSourceKind::PhoneFolder],
        allow_peer: true,
        metadata: None,
        materializer: None,
    }
}

#[tokio::test]
async fn peer_image_space_embedding_uses_ocr_text_and_enriched_metadata_with_zero_blob_reads() {
    let mut asset = peer_image();
    asset.filename = "IMG_20250714.jpg".into();
    asset.metadata.original_filename = "boarding_pass_bcn.jpg".into();
    asset.metadata.taken_local = Some("2025-07-14T18:30:00".into());
    asset.metadata.media_subtype = Some(MediaSubtype::Screenshot);
    asset.metadata.camera_make = Some("Google".into());
    asset.metadata.camera_model = Some("Pixel 8".into());
    let provider = Arc::new(SpaceProvider::default());
    let index = Arc::new(ChunkIndex::default());
    let kit = embedding_kit(EmbeddingSetup {
        text: "Boarding pass BCN-MAD asiento 12A",
        metadata: Some(AssetIndexingMetadata {
            folder_name: Some("Viajes".into()),
            album_titles: vec!["Verano 2025".into()],
            source_labels: vec!["Screenshots".into()],
            source_bucket_kinds: vec!["screenshots".into()],
        }),
        ..chunk_index_setup(asset, &provider, &index)
    });

    let record = kit.run().await.unwrap().expect("an embedding record");

    kit.assert_no_blob_reads();
    let calls = provider.calls.lock().clone();
    assert_eq!(calls.len(), 1);
    let (batch, title) = &calls[0];
    assert_eq!(title.as_deref(), Some("IMG_20250714.jpg"));
    assert_eq!(batch.len(), 1);
    for expected in [
        "Boarding pass BCN-MAD asiento 12A",
        "Viajes",
        "Verano 2025",
        "Screenshots",
        "2025-07-14",
        "Captura de pantalla",
        "Google Pixel 8",
    ] {
        assert!(batch[0].contains(expected), "{expected:?} missing from {:?}", batch[0]);
    }
    let indexed = index.calls.lock().clone();
    assert_eq!(indexed.len(), 1);
    assert_eq!(indexed[0].0, space().id);
    assert_eq!(indexed[0].1, record);
    assert_eq!(indexed[0].2.len(), 1);
    let synced = kit.recorder.embeddings.lock().clone();
    assert_eq!(synced.len(), 1);
    assert_eq!(synced[0].0, ASSET);
    assert_eq!(synced[0].1.space.as_deref(), Some(space().id.as_str()));
    assert_eq!(synced[0].1.provider, space().model_id);
    assert_eq!(synced[0].1.dimensions, space().dims);
    assert_eq!(kit.manifest.types(), vec![ManifestEventType::EmbeddingIndexed]);
    assert_eq!(
        kit.assets.current(ASSET).unwrap().processing_state,
        ProcessingState::Indexed
    );
}

#[tokio::test]
async fn peer_image_legacy_embedding_uses_embed_text_with_zero_original_reads() {
    let mut asset = peer_image();
    asset.filename = "recibo.jpg".into();
    asset.metadata.original_filename = "recibo.jpg".into();
    asset.metadata.taken_local = Some("2025-09-02T09:15:00".into());
    let provider = Arc::new(LegacyProvider::default());
    let index = Arc::new(VectorIndex::default());
    let kit = embedding_kit(EmbeddingSetup {
        asset,
        provider: EmbeddingProvider::Legacy(provider.clone()),
        index: EmbeddingIndex {
            chunks: None,
            vectors: Some(index.clone()),
        },
        text: "Recibo farmacia",
        kinds: vec![AssetSourceKind::PhoneFolder],
        allow_peer: true,
        metadata: Some(AssetIndexingMetadata {
            folder_name: Some("Salud".into()),
            ..AssetIndexingMetadata::default()
        }),
        materializer: None,
    });

    let record = kit.run().await.unwrap().expect("an embedding record");

    kit.assert_no_blob_reads();
    assert!(provider.image_calls.lock().is_empty());
    let texts = provider.text_calls.lock().clone();
    assert_eq!(texts.len(), 1);
    assert_eq!(texts[0].0, ASSET);
    for expected in ["Recibo farmacia", "Salud", "2025-09-02"] {
        assert!(
            texts[0].1.contains(expected),
            "{expected:?} missing from {:?}",
            texts[0].1
        );
    }
    assert_eq!(*index.records.lock(), vec![record]);
    let synced = kit.recorder.embeddings.lock().clone();
    assert_eq!(synced.len(), 1);
    assert_eq!(synced[0].0, ASSET);
    assert_eq!(synced[0].1.space, Some(legacy_space_id("mock", 4)));
}

#[tokio::test]
async fn peer_embedding_skips_telegram_only_and_empty_sources() {
    for kinds in [vec![AssetSourceKind::Telegram], vec![]] {
        let provider = Arc::new(SpaceProvider::default());
        let index = Arc::new(ChunkIndex::default());
        let kit = embedding_kit(EmbeddingSetup {
            text: "Texto de telegram",
            kinds,
            ..chunk_index_setup(peer_image(), &provider, &index)
        });

        assert!(kit.run().await.unwrap().is_none());

        assert!(provider.calls.lock().is_empty());
        assert!(index.calls.lock().is_empty());
        assert!(kit.recorder.embeddings.lock().is_empty());
        kit.assert_no_blob_reads();
    }
}

#[tokio::test]
async fn peer_embedding_skips_when_allow_peer_assets_disabled() {
    let provider = Arc::new(SpaceProvider::default());
    let index = Arc::new(ChunkIndex::default());
    let kit = embedding_kit(EmbeddingSetup {
        allow_peer: false,
        ..chunk_index_setup(peer_image(), &provider, &index)
    });

    assert!(kit.run().await.unwrap().is_none());

    assert!(provider.calls.lock().is_empty());
    assert!(index.calls.lock().is_empty());
}

#[tokio::test]
async fn local_telegram_embedding_skipped_even_when_peer_indexing_enabled() {
    for origin in [AssetOrigin::TelegramInbox, AssetOrigin::TelegramImport] {
        let provider = Arc::new(SpaceProvider::default());
        let index = Arc::new(ChunkIndex::default());
        let kit = embedding_kit(EmbeddingSetup {
            text: "Mensaje reenviado",
            ..chunk_index_setup(telegram_image(origin), &provider, &index)
        });

        assert!(kit.run().await.unwrap().is_none());

        assert!(provider.calls.lock().is_empty());
        assert!(index.calls.lock().is_empty());
        kit.assert_no_blob_reads();
    }
}

#[tokio::test]
async fn peer_embedding_transient_error_reraises_without_marking_failed_partial() {
    let provider = Arc::new(SpaceProvider {
        fail: Some("llama server restarting".into()),
        ..SpaceProvider::default()
    });
    let index = Arc::new(ChunkIndex::default());
    let kit = embedding_kit(EmbeddingSetup {
        text: "Factura luz",
        ..chunk_index_setup(peer_image(), &provider, &index)
    });

    let error = kit.run().await.unwrap_err();

    assert!(error.message.contains("llama server restarting"));
    assert!(index.calls.lock().is_empty());
    assert!(kit.recorder.embeddings.lock().is_empty());
    assert!(kit.assets.saved().is_empty());
    assert_eq!(
        kit.assets.current(ASSET).unwrap().processing_state,
        ProcessingState::Indexed
    );
}

// Visual search (`mmproj`): peer previews are fetched from the vault ---------------------------------------------------

fn visual_kit(materializer: Materializer) -> (EmbeddingKit, Arc<SpaceProvider>, Arc<ChunkIndex>, Arc<Materializer>) {
    let provider = Arc::new(SpaceProvider {
        multimodal: true,
        ..SpaceProvider::default()
    });
    let index = Arc::new(ChunkIndex::default());
    let materializer = Arc::new(materializer);
    let kit = embedding_kit(EmbeddingSetup {
        materializer: Some(materializer.clone()),
        ..chunk_index_setup(peer_image(), &provider, &index)
    });
    (kit, provider, index, materializer)
}

#[tokio::test]
async fn peer_image_visual_embedding_downloads_the_preview_never_the_original() {
    let (kit, provider, index, materializer) = visual_kit(Materializer::default());

    kit.run().await.unwrap().expect("an embedding record");

    let fetched = materializer.calls.lock().clone();
    assert_eq!(fetched.len(), 1);
    assert_eq!(fetched[0].kind, BlobKind::Preview);
    assert_eq!(
        provider.images.lock().clone(),
        vec![cache_path(&blob(BlobKind::Preview))]
    );
    assert!(kit.resolver.calls.lock().is_empty());
    let calls = index.calls.lock();
    let chunks = &calls[0].2;
    assert_eq!(chunks.len(), 2, "one text chunk plus the image vector");
    assert_eq!(chunks[1].vector, vec![0.0, 1.0, 0.0, 0.0]);
}

#[tokio::test]
async fn peer_image_visual_embedding_reraises_transient_download_errors() {
    let (kit, provider, index, _) = visual_kit(Materializer {
        error: Some(DomainError::storage_unavailable("telegram")),
        ..Materializer::default()
    });

    let error = kit.run().await.unwrap_err();

    assert_eq!(error.code, STORAGE_UNAVAILABLE);
    assert!(provider.images.lock().is_empty());
    assert!(index.calls.lock().is_empty());
    assert!(kit.assets.saved().is_empty());
}

#[tokio::test]
async fn peer_image_visual_embedding_keeps_text_when_the_preview_is_gone() {
    let (kit, provider, index, _) = visual_kit(Materializer {
        error: Some(DomainError::validation_failed("blob not found", None)),
        ..Materializer::default()
    });

    kit.run().await.unwrap().expect("an embedding record");

    assert!(provider.images.lock().is_empty());
    assert_eq!(index.calls.lock()[0].2.len(), 1, "text chunk only");
}

#[tokio::test]
async fn text_only_space_never_downloads_previews() {
    let provider = Arc::new(SpaceProvider::default());
    let index = Arc::new(ChunkIndex::default());
    let materializer = Arc::new(Materializer::default());
    let kit = embedding_kit(EmbeddingSetup {
        materializer: Some(materializer.clone()),
        ..chunk_index_setup(peer_image(), &provider, &index)
    });

    kit.run().await.unwrap().expect("an embedding record");

    assert!(materializer.calls.lock().is_empty());
    kit.assert_no_blob_reads();
}
