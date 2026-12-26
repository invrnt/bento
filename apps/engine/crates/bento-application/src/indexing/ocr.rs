use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use async_trait::async_trait;

use bento_domain::assets::{Asset, AssetKind, ProcessingState};
use bento_domain::details;
use bento_domain::errors::{DomainError, STORAGE_UNAVAILABLE};
use bento_domain::indexing::{OCRBlock, can_index_asset};
use bento_domain::jobs::{JobPriority, JobType};
use bento_domain::manifest::{ManifestEntityType, ManifestEventType};
use bento_domain::storage::BlobKind;
use bento_ports::indexing::{AssetSourceKindsPort, OCRCompletionPort};
use bento_ports::jobs::{ActiveJobsPort, EnqueueOptions, JobQueuePort};
use bento_ports::manifest::ManifestJournalPort;
use bento_ports::providers::OCRProviderPort;
use bento_ports::repositories::{AssetRepositoryPort, ClockPort};
use bento_ports::search::SearchIndexPort;

use crate::indexing::text::embedding_types;
use crate::indexing::{Flag, flag};
use crate::media::completion::store_processing_state;
use crate::media::service::{BlobPathResolverPort, BlobRefCatalogPort, BlobSourceMaterializerPort};
use crate::sync::ports::AssetIndexRecorderPort;
use crate::work_budget::is_work_budget_exceeded;

pub use bento_ports::indexing::{PDFPageRender, PDFPageRendererPort};

pub use bento_ports::indexing::{DocumentTextPresencePort, PDFPageTextCatalogPort};

/// Optional collaborators of `OCRIndexingService`.
#[derive(Clone)]
pub struct OCRIndexingOptions {
    pub pdf_renderer: Option<Arc<dyn PDFPageRendererPort>>,
    pub pdf_pages: Option<Arc<dyn PDFPageTextCatalogPort>>,
    pub index_recorder: Option<Arc<dyn AssetIndexRecorderPort>>,
    pub document_text: Option<Arc<dyn DocumentTextPresencePort>>,
    pub materializer: Option<Arc<dyn BlobSourceMaterializerPort>>,
    pub source_kinds: Option<Arc<dyn AssetSourceKindsPort>>,
    pub ocr_status: Option<Arc<dyn OCRCompletionPort>>,
    /// Default: `False`.
    pub allow_peer_assets: Flag,
    /// Default: `False`.
    pub embeddings_enabled: Flag,
    pub jobs: Option<Arc<dyn JobQueuePort>>,
    pub active: Option<Arc<dyn ActiveJobsPort>>,
}

impl Default for OCRIndexingOptions {
    fn default() -> Self {
        Self {
            pdf_renderer: None,
            pdf_pages: None,
            index_recorder: None,
            document_text: None,
            materializer: None,
            source_kinds: None,
            ocr_status: None,
            allow_peer_assets: flag(false),
            embeddings_enabled: flag(false),
            jobs: None,
            active: None,
        }
    }
}

pub struct OCRIndexingService {
    assets: Arc<dyn AssetRepositoryPort>,
    blob_refs: Arc<dyn BlobRefCatalogPort>,
    resolver: Arc<dyn BlobPathResolverPort>,
    provider: Arc<dyn OCRProviderPort>,
    index: Arc<dyn SearchIndexPort>,
    manifest: Arc<dyn ManifestJournalPort>,
    clock: Arc<dyn ClockPort>,
    options: OCRIndexingOptions,
}

impl OCRIndexingService {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        assets: Arc<dyn AssetRepositoryPort>,
        blob_refs: Arc<dyn BlobRefCatalogPort>,
        resolver: Arc<dyn BlobPathResolverPort>,
        provider: Arc<dyn OCRProviderPort>,
        index: Arc<dyn SearchIndexPort>,
        manifest: Arc<dyn ManifestJournalPort>,
        clock: Arc<dyn ClockPort>,
        options: OCRIndexingOptions,
    ) -> Self {
        Self {
            assets,
            blob_refs,
            resolver,
            provider,
            index,
            manifest,
            clock,
            options,
        }
    }

    pub async fn process_asset_ocr(&self, asset_id: &str) -> Result<Vec<OCRBlock>, DomainError> {
        let Some(asset) = self.assets.get(asset_id).await? else {
            return Err(DomainError::asset_not_found(asset_id));
        };
        if asset.origin.is_some() {
            if !asset.ai_indexing_allowed() {
                tracing::info!(
                    "Skipped OCR of asset {} (origin {:?}): only this device's own files are indexed",
                    asset.id,
                    asset.origin
                );
                return Ok(Vec::new());
            }
            return self.process_local_asset(&asset).await;
        }

        let Some(source_kinds) = self
            .options
            .source_kinds
            .as_ref()
            .filter(|_| self.peer_indexing_enabled())
        else {
            tracing::info!("Skipped peer OCR of asset {}: peer indexing is disabled", asset.id);
            return Ok(Vec::new());
        };
        let kinds = source_kinds.kinds_for_assets(std::slice::from_ref(&asset.id)).await?;
        let kinds = kinds.get(&asset.id).cloned().unwrap_or_default();
        if !can_index_asset(&asset, &kinds, true) {
            tracing::info!("Skipped peer OCR of asset {}: no eligible device source", asset.id);
            return Ok(Vec::new());
        }
        if asset.kind != AssetKind::Image {
            return Ok(Vec::new());
        }
        self.process_peer_image(&asset).await
    }

    async fn process_local_asset(&self, asset: &Asset) -> Result<Vec<OCRBlock>, DomainError> {
        if !matches!(asset.kind, AssetKind::Image | AssetKind::Pdf) {
            return Ok(Vec::new());
        }

        let pending_asset = self.mark_ocr_pending(asset).await?;
        let blocks = match self.index_local_asset(asset, &pending_asset).await {
            Ok(Some(blocks)) => blocks,
            Ok(None) => return Ok(Vec::new()),
            Err(error) => {
                self.mark_partial_failure(&pending_asset).await?;
                return Err(error);
            }
        };
        self.record_index(&asset.id, &blocks).await;
        Ok(blocks)
    }

    /// The fallible body of `_process_local_asset`; `None` when OCR is off or a text layer makes it needless.
    async fn index_local_asset(
        &self,
        asset: &Asset,
        pending_asset: &Asset,
    ) -> Result<Option<Vec<OCRBlock>>, DomainError> {
        if !self.provider.is_enabled().await? {
            self.mark_ocr_ready(pending_asset).await?;
            return Ok(None);
        }
        if self.has_text_layer(pending_asset).await? {
            self.mark_ocr_ready(pending_asset).await?;
            // Checked: its text comes from the text layer, so a "missing only" repair does not queue it again.
            self.mark_ocr_checked(&asset.id).await?;
            return Ok(None);
        }

        let Some(original_ref) = self.blob_refs.latest_for_asset(&asset.id, BlobKind::Original).await? else {
            return Err(DomainError::asset_not_found(asset.id.clone()));
        };
        let source_path = self.resolver.resolve(&original_ref)?;
        let blocks = self.extract_blocks(pending_asset, &source_path).await?;
        for block in &blocks {
            self.index.index_ocr(block).await?;
        }
        self.mark_ocr_ready(pending_asset).await?;
        self.mark_ocr_checked(&asset.id).await?;
        self.append_indexed(&asset.id, &blocks).await?;
        Ok(Some(blocks))
    }

    async fn process_peer_image(&self, asset: &Asset) -> Result<Vec<OCRBlock>, DomainError> {
        if !self.provider.is_enabled().await? {
            return Ok(Vec::new());
        }
        if let Some(ocr_status) = &self.options.ocr_status
            && ocr_status.has_ocr_completed(&asset.id).await?
        {
            tracing::info!("Skipped peer OCR of asset {}: OCR already completed", asset.id);
            return Ok(Vec::new());
        }

        let Some(preview_ref) = self.blob_refs.latest_for_asset(&asset.id, BlobKind::Preview).await? else {
            tracing::info!(
                "Skipped peer OCR: preview blob is not available yet (asset {})",
                asset.id
            );
            return Ok(Vec::new());
        };

        let blocks = match self.index_peer_preview(asset, &preview_ref).await {
            Ok(blocks) => blocks,
            Err(error) => {
                if error.code != STORAGE_UNAVAILABLE && !is_work_budget_exceeded(&error) {
                    tracing::warn!("Peer OCR failed for asset {}: {}", asset.id, error.code);
                }
                return Err(error);
            }
        };

        self.record_index(&asset.id, &blocks).await;
        if blocks.iter().any(|block| !block.text.trim().is_empty()) {
            self.refresh_embedding(&asset.id).await?;
        }
        Ok(blocks)
    }

    async fn index_peer_preview(
        &self,
        asset: &Asset,
        preview_ref: &bento_domain::storage::BlobRef,
    ) -> Result<Vec<OCRBlock>, DomainError> {
        let blocks = match &self.options.materializer {
            Some(materializer) => {
                let source = materializer.materialize(preview_ref).await?;
                self.provider
                    .extract_text(&asset.id, &source.path().to_string_lossy())
                    .await?
            }
            None => {
                let source_path = self.resolver.resolve(preview_ref)?;
                self.provider
                    .extract_text(&asset.id, &source_path.to_string_lossy())
                    .await?
            }
        };
        for block in &blocks {
            self.index.index_ocr(block).await?;
        }
        self.mark_ocr_checked(&asset.id).await?;
        self.append_indexed(&asset.id, &blocks).await?;
        Ok(blocks)
    }

    async fn append_indexed(&self, asset_id: &str, blocks: &[OCRBlock]) -> Result<(), DomainError> {
        let pages: HashSet<i64> = blocks.iter().filter_map(|block| block.page_number).collect();
        self.manifest
            .append(
                ManifestEventType::OcrIndexed,
                ManifestEntityType::Asset,
                asset_id,
                details! {"asset_id" => asset_id, "block_count" => blocks.len(), "page_count" => pages.len()},
            )
            .await?;
        Ok(())
    }

    fn peer_indexing_enabled(&self) -> bool {
        (self.options.allow_peer_assets)()
    }

    fn embeddings_enabled(&self) -> bool {
        (self.options.embeddings_enabled)()
    }

    async fn mark_ocr_checked(&self, asset_id: &str) -> Result<(), DomainError> {
        if let Some(ocr_status) = &self.options.ocr_status {
            ocr_status.mark_ocr_checked(asset_id, self.clock.now()).await?;
        }
        Ok(())
    }

    async fn refresh_embedding(&self, asset_id: &str) -> Result<(), DomainError> {
        let (Some(jobs), Some(active)) = (&self.options.jobs, &self.options.active) else {
            return Ok(());
        };
        if !self.embeddings_enabled() {
            return Ok(());
        }
        if active.has_active(asset_id, &embedding_types(), None).await? {
            return Ok(());
        }
        jobs.enqueue(
            JobType::Embedding,
            JobPriority::Embedding as i64,
            details! {"asset_id" => asset_id},
            EnqueueOptions {
                asset_id: Some(asset_id.to_string()),
                ..EnqueueOptions::default()
            },
        )
        .await?;
        Ok(())
    }

    /// A PDF whose text layer was extracted needs no OCR: the text layer is preferred when both exist.
    pub async fn has_text_layer(&self, asset: &Asset) -> Result<bool, DomainError> {
        let Some(document_text) = &self.options.document_text else {
            return Ok(false);
        };
        if asset.kind != AssetKind::Pdf {
            return Ok(false);
        }
        document_text.has_document_text(&asset.id).await
    }

    /// Publish the OCR result to other devices (`asset_index` op); sync failures never fail indexing.
    async fn record_index(&self, asset_id: &str, blocks: &[OCRBlock]) {
        let Some(recorder) = &self.options.index_recorder else {
            return;
        };
        let mut pages: BTreeMap<i64, Vec<&str>> = BTreeMap::new();
        for block in blocks {
            if let Some(page_number) = block.page_number
                && !block.text.trim().is_empty()
            {
                pages.entry(page_number).or_default().push(&block.text);
            }
        }
        let ocr_text = blocks
            .iter()
            .filter(|block| !block.text.trim().is_empty())
            .map(|block| block.text.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        let pdf_pages: Vec<(i64, String)> = pages
            .into_iter()
            .map(|(page, texts)| (page, texts.join("\n")))
            .collect();
        if let Err(error) = recorder.record_ocr(asset_id, &ocr_text, &pdf_pages, None).await {
            tracing::warn!("Could not queue the OCR result for sync: {}", error.code);
        }
    }

    async fn extract_blocks(&self, asset: &Asset, source_path: &Path) -> Result<Vec<OCRBlock>, DomainError> {
        if asset.kind != AssetKind::Pdf {
            return self
                .provider
                .extract_text(&asset.id, &source_path.to_string_lossy())
                .await;
        }
        let Some(pdf_renderer) = &self.options.pdf_renderer else {
            return Err(DomainError::validation_failed(
                "PDF OCR renderer is not configured",
                None,
            ));
        };

        let mut blocks: Vec<OCRBlock> = Vec::new();
        for page in pdf_renderer.render_pages(&asset.id, source_path).await? {
            let page_blocks = self
                .provider
                .extract_text(&asset.id, &page.image_path.to_string_lossy())
                .await?;
            let normalized: Vec<OCRBlock> = page_blocks
                .into_iter()
                .enumerate()
                .map(|(index, block)| {
                    let id = page_block_id(&block, page.page_number, index);
                    OCRBlock {
                        id,
                        page_number: Some(page.page_number),
                        ..block
                    }
                })
                .collect();
            if let Some(pdf_pages) = &self.options.pdf_pages {
                let text = normalized
                    .iter()
                    .filter(|block| !block.text.trim().is_empty())
                    .map(|block| block.text.as_str())
                    .collect::<Vec<_>>()
                    .join("\n");
                pdf_pages.save_page_text(&asset.id, page.page_number, &text).await?;
            }
            blocks.extend(normalized);
        }
        Ok(blocks)
    }

    async fn mark_ocr_pending(&self, asset: &Asset) -> Result<Asset, DomainError> {
        if matches!(
            asset.processing_state,
            ProcessingState::OcrPending | ProcessingState::OcrReady | ProcessingState::Indexed
        ) {
            return Ok(asset.clone());
        }
        let pending = asset.transition_to(ProcessingState::OcrPending, self.clock.now())?;
        store_processing_state(self.assets.as_ref(), &pending).await?;
        Ok(pending)
    }

    async fn mark_ocr_ready(&self, asset: &Asset) -> Result<(), DomainError> {
        if asset.processing_state == ProcessingState::Indexed {
            return Ok(());
        }
        let ready = asset.transition_to(ProcessingState::OcrReady, self.clock.now())?;
        store_processing_state(self.assets.as_ref(), &ready).await
    }

    /// Never fails because the asset is gone: the caller reports why the job failed.
    async fn mark_partial_failure(&self, asset: &Asset) -> Result<(), DomainError> {
        if asset.processing_state == ProcessingState::FailedPartial {
            return Ok(());
        }
        let failed = asset.transition_to(ProcessingState::FailedPartial, self.clock.now())?;
        self.assets
            .advance_processing_state(&failed.id, failed.processing_state, failed.updated_at)
            .await?;
        Ok(())
    }
}

fn page_block_id(block: &OCRBlock, page_number: i64, index: usize) -> String {
    let suffix = format!("_p{page_number}_{index}");
    if block.id.ends_with(&suffix) {
        block.id.clone()
    } else {
        format!("{}{suffix}", block.id)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::media::service::MaterializedPath;
    use crate::media::test_support::{
        FakeAssets, FakeBlobRefs, FakeClock, FakeJobs, FakeManifest, FakeOcrStatus, FakeRecorder, FakeResolver,
        FakeSourceKinds, Meanwhile, make_asset, make_peer_asset, make_ref,
    };
    use bento_domain::asset_sources::AssetSourceKind;
    use bento_domain::assets::AssetOrigin;
    use bento_domain::indexing::EmbeddingRecord;
    use bento_domain::search::{SearchQuery, SearchResults};
    use bento_domain::storage::{BlobRef, StorageBackend};
    use parking_lot::Mutex;

    pub(crate) struct FakeOcrProvider {
        pub enabled: bool,
        pub blocks: Vec<OCRBlock>,
        pub error: Option<DomainError>,
        pub calls: Mutex<Vec<String>>,
        pub meanwhile: Meanwhile,
    }

    impl FakeOcrProvider {
        pub fn returning(blocks: Vec<OCRBlock>) -> Self {
            Self {
                enabled: true,
                blocks,
                error: None,
                calls: Mutex::new(Vec::new()),
                meanwhile: Meanwhile::default(),
            }
        }
    }

    #[async_trait]
    impl OCRProviderPort for FakeOcrProvider {
        async fn is_enabled(&self) -> Result<bool, DomainError> {
            Ok(self.enabled)
        }

        async fn extract_text(&self, asset_id: &str, source_ref: &str) -> Result<Vec<OCRBlock>, DomainError> {
            self.calls.lock().push(source_ref.to_string());
            self.meanwhile.run();
            if let Some(error) = &self.error {
                return Err(error.clone());
            }
            Ok(self
                .blocks
                .iter()
                .map(|block| OCRBlock {
                    asset_id: asset_id.to_string(),
                    ..block.clone()
                })
                .collect())
        }
    }

    #[derive(Default)]
    pub(crate) struct FakeSearchIndex {
        pub blocks: Mutex<Vec<OCRBlock>>,
    }

    #[async_trait]
    impl SearchIndexPort for FakeSearchIndex {
        async fn index_asset(&self, _asset: &Asset) -> Result<(), DomainError> {
            Ok(())
        }

        async fn index_ocr(&self, block: &OCRBlock) -> Result<(), DomainError> {
            self.blocks.lock().push(block.clone());
            Ok(())
        }

        async fn index_embedding(&self, _record: &EmbeddingRecord) -> Result<(), DomainError> {
            Ok(())
        }

        async fn remove_asset(&self, _asset_id: &str) -> Result<(), DomainError> {
            Ok(())
        }

        async fn search(&self, _query: &SearchQuery) -> Result<SearchResults, DomainError> {
            Err(DomainError::validation_failed(
                "search is not used by these tests",
                None,
            ))
        }
    }

    struct Renderer(Vec<PDFPageRender>);

    #[async_trait]
    impl PDFPageRendererPort for Renderer {
        async fn render_pages(&self, _: &str, _: &Path) -> Result<Vec<PDFPageRender>, DomainError> {
            Ok(self.0.clone())
        }
    }

    #[derive(Default)]
    struct Pages {
        items: Mutex<Vec<(String, i64, String)>>,
    }

    #[async_trait]
    impl PDFPageTextCatalogPort for Pages {
        async fn save_page_text(&self, asset_id: &str, page_number: i64, text: &str) -> Result<(), DomainError> {
            self.items
                .lock()
                .push((asset_id.to_string(), page_number, text.to_string()));
            Ok(())
        }
    }

    struct TextLayer(bool);

    #[async_trait]
    impl DocumentTextPresencePort for TextLayer {
        async fn has_document_text(&self, _: &str) -> Result<bool, DomainError> {
            Ok(self.0)
        }
    }

    struct Materializer {
        error: Option<DomainError>,
        reads: Mutex<Vec<BlobKind>>,
    }

    #[async_trait]
    impl BlobSourceMaterializerPort for Materializer {
        async fn materialize(&self, blob_ref: &BlobRef) -> Result<MaterializedPath, DomainError> {
            self.reads.lock().push(blob_ref.kind);
            if let Some(error) = &self.error {
                return Err(error.clone());
            }
            Ok(MaterializedPath::new(PathBuf::from("/cache/preview.jpg")))
        }
    }

    fn block(id: &str, text: &str) -> OCRBlock {
        OCRBlock {
            id: id.into(),
            asset_id: "asset_1".into(),
            text: text.into(),
            page_number: None,
            confidence: None,
        }
    }

    struct Kit {
        service: OCRIndexingService,
        assets: Arc<FakeAssets>,
        index: Arc<FakeSearchIndex>,
        manifest: Arc<FakeManifest>,
        provider: Arc<FakeOcrProvider>,
        recorder: Arc<FakeRecorder>,
        jobs: Arc<FakeJobs>,
        status: Arc<FakeOcrStatus>,
        materializer: Arc<Materializer>,
    }

    fn kit(asset: Asset, provider: FakeOcrProvider, refs: Vec<BlobRef>, options: OCRIndexingOptions) -> Kit {
        let assets = Arc::new(FakeAssets::with(vec![asset]));
        let index = Arc::new(FakeSearchIndex::default());
        let manifest = Arc::new(FakeManifest::default());
        let provider = Arc::new(provider);
        let recorder = Arc::new(FakeRecorder::default());
        let jobs = Arc::new(FakeJobs::default());
        let status = Arc::new(FakeOcrStatus::default());
        let materializer = Arc::new(Materializer {
            error: None,
            reads: Mutex::new(Vec::new()),
        });
        let options = OCRIndexingOptions {
            index_recorder: Some(recorder.clone()),
            jobs: Some(jobs.clone()),
            active: Some(jobs.clone()),
            ocr_status: Some(status.clone()),
            materializer: options.materializer.clone().or(Some(materializer.clone())),
            ..options
        };
        let service = OCRIndexingService::new(
            assets.clone(),
            Arc::new(FakeBlobRefs::with(refs)),
            Arc::new(FakeResolver {
                root: PathBuf::from("/data"),
            }),
            provider.clone(),
            index.clone(),
            manifest.clone(),
            Arc::new(FakeClock::default()),
            options,
        );
        Kit {
            service,
            assets,
            index,
            manifest,
            provider,
            recorder,
            jobs,
            status,
            materializer,
        }
    }

    fn original() -> BlobRef {
        make_ref("blob_1", Some("asset_1"), BlobKind::Original, StorageBackend::Local)
    }

    fn preview() -> BlobRef {
        make_ref("prev_1", Some("asset_1"), BlobKind::Preview, StorageBackend::Telegram)
    }

    fn kinds(entries: &[(&str, &[AssetSourceKind])]) -> Arc<FakeSourceKinds> {
        let fake = FakeSourceKinds::default();
        for (asset_id, values) in entries {
            fake.kinds
                .lock()
                .insert(asset_id.to_string(), values.iter().copied().collect());
        }
        Arc::new(fake)
    }

    #[tokio::test]
    async fn mock_ocr_marks_ready_indexes_blocks_and_manifest_event() {
        let kit = kit(
            make_asset("asset_1", AssetKind::Image, ProcessingState::ThumbnailReady),
            FakeOcrProvider::returning(vec![block("ocr_1", "Factura 123")]),
            vec![original()],
            OCRIndexingOptions::default(),
        );

        let blocks = kit.service.process_asset_ocr("asset_1").await.unwrap();

        assert_eq!(
            blocks.iter().map(|block| block.text.clone()).collect::<Vec<_>>(),
            vec!["Factura 123"]
        );
        assert_eq!(*kit.index.blocks.lock(), blocks);
        assert_eq!(
            kit.assets.saved().last().unwrap().processing_state,
            ProcessingState::OcrReady
        );
        assert_eq!(kit.manifest.types(), vec![ManifestEventType::OcrIndexed]);
        assert_eq!(kit.recorder.ocr.lock()[0].1, "Factura 123");
    }

    #[tokio::test]
    async fn disabled_ocr_does_not_fail_asset_processing() {
        let mut provider = FakeOcrProvider::returning(vec![]);
        provider.enabled = false;
        let kit = kit(
            make_asset("asset_1", AssetKind::Image, ProcessingState::ThumbnailReady),
            provider,
            vec![original()],
            OCRIndexingOptions::default(),
        );
        assert!(kit.service.process_asset_ocr("asset_1").await.unwrap().is_empty());
        assert_eq!(
            kit.assets.saved().last().unwrap().processing_state,
            ProcessingState::OcrReady
        );
    }

    #[tokio::test]
    async fn ocr_failure_marks_partial_failure_and_preserves_asset() {
        let mut provider = FakeOcrProvider::returning(vec![]);
        provider.error = Some(DomainError::validation_failed("ocr unavailable", None));
        let kit = kit(
            make_asset("asset_1", AssetKind::Image, ProcessingState::ThumbnailReady),
            provider,
            vec![original()],
            OCRIndexingOptions::default(),
        );
        let error = kit.service.process_asset_ocr("asset_1").await.unwrap_err();
        assert_eq!(error.message, "ocr unavailable");
        assert_eq!(
            kit.assets.current("asset_1").unwrap().processing_state,
            ProcessingState::FailedPartial
        );
    }

    /// An image waiting for OCR whose text recognition works, or fails with `ocr unavailable`.
    fn image_kit(works: bool) -> Kit {
        let mut provider = FakeOcrProvider::returning(vec![block("ocr_1", "Factura 123")]);
        provider.error = (!works).then(|| DomainError::validation_failed("ocr unavailable", None));
        kit(
            make_asset("asset_1", AssetKind::Image, ProcessingState::ThumbnailReady),
            provider,
            vec![original()],
            OCRIndexingOptions::default(),
        )
    }

    #[tokio::test]
    async fn changes_made_while_ocr_runs_survive_it() {
        for (works, state) in [
            (true, ProcessingState::OcrReady),
            (false, ProcessingState::FailedPartial),
        ] {
            let kit = image_kit(works);
            let assets = kit.assets.clone();
            kit.provider.meanwhile.set(move || assets.edit_by_user("asset_1"));

            assert_eq!(kit.service.process_asset_ocr("asset_1").await.is_ok(), works);

            kit.assets.assert_edit_survived("asset_1");
            assert_eq!(kit.assets.current("asset_1").unwrap().processing_state, state);
        }
    }

    #[tokio::test]
    async fn an_asset_purged_while_ocr_runs_is_not_created_again() {
        for (works, code, message) in [
            (true, "asset_not_found", None),
            (false, "validation_failed", Some("ocr unavailable")),
        ] {
            let kit = image_kit(works);
            let assets = kit.assets.clone();
            kit.provider.meanwhile.set(move || assets.purge("asset_1"));

            let result = kit.service.process_asset_ocr("asset_1").await;

            assert_eq!(kit.assets.current("asset_1"), None);
            let error = result.unwrap_err();
            assert_eq!(error.code, code);
            assert!(message.is_none_or(|message| error.message == message));
            assert!(kit.manifest.types().is_empty(), "nothing is announced for it");
            assert!(kit.recorder.ocr.lock().is_empty(), "nothing is synced for it");
        }
    }

    #[tokio::test]
    async fn pdf_page_ocr_uses_renderer_and_saves_page_text() {
        let pages = Arc::new(Pages::default());
        let renderer = Renderer(vec![
            PDFPageRender {
                page_number: 1,
                image_path: PathBuf::from("/tmp/page-1.png"),
            },
            PDFPageRender {
                page_number: 2,
                image_path: PathBuf::from("/tmp/page-2.png"),
            },
        ]);
        let kit = kit(
            make_asset("asset_1", AssetKind::Pdf, ProcessingState::ThumbnailReady),
            FakeOcrProvider::returning(vec![block("ocr_page", "uno"), block("ocr_page", "dos")]),
            vec![original()],
            OCRIndexingOptions {
                pdf_renderer: Some(Arc::new(renderer)),
                pdf_pages: Some(pages.clone()),
                ..Default::default()
            },
        );

        let blocks = kit.service.process_asset_ocr("asset_1").await.unwrap();

        assert_eq!(
            blocks.iter().map(|block| block.page_number).collect::<Vec<_>>(),
            vec![Some(1), Some(1), Some(2), Some(2)]
        );
        assert_eq!(blocks[1].id, "ocr_page_p1_1");
        assert_eq!(
            *pages.items.lock(),
            vec![
                ("asset_1".to_string(), 1, "uno\ndos".to_string()),
                ("asset_1".to_string(), 2, "uno\ndos".to_string())
            ]
        );
        assert_eq!(
            kit.recorder.ocr.lock()[0].2,
            vec![(1, "uno\ndos".to_string()), (2, "uno\ndos".to_string())]
        );
    }

    #[tokio::test]
    async fn ocr_skips_a_pdf_that_has_a_text_layer() {
        let kit = kit(
            make_asset("asset_1", AssetKind::Pdf, ProcessingState::ThumbnailReady),
            FakeOcrProvider::returning(vec![block("ocr_1", "ocr")]),
            vec![],
            OCRIndexingOptions {
                document_text: Some(Arc::new(TextLayer(true))),
                ..Default::default()
            },
        );
        assert!(kit.service.process_asset_ocr("asset_1").await.unwrap().is_empty());
        assert!(kit.provider.calls.lock().is_empty());
        assert_eq!(
            kit.assets.current("asset_1").unwrap().processing_state,
            ProcessingState::OcrReady
        );

        let image = make_asset("asset_1", AssetKind::Image, ProcessingState::ThumbnailReady);
        assert!(!kit.service.has_text_layer(&image).await.unwrap());
    }

    #[tokio::test]
    async fn telegram_assets_are_skipped_even_with_peer_indexing_enabled() {
        for origin in [AssetOrigin::TelegramInbox, AssetOrigin::TelegramImport] {
            let mut asset = make_asset("asset_1", AssetKind::Image, ProcessingState::ThumbnailReady);
            asset.origin = Some(origin);
            let kit = kit(
                asset,
                FakeOcrProvider::returning(vec![block("ocr_1", "x")]),
                vec![original()],
                OCRIndexingOptions {
                    allow_peer_assets: flag(true),
                    ..Default::default()
                },
            );
            assert!(kit.service.process_asset_ocr("asset_1").await.unwrap().is_empty());
            assert!(kit.provider.calls.lock().is_empty());
        }
    }

    #[tokio::test]
    async fn peer_ocr_skips_telegram_only_or_missing_sources_and_disabled_peer_indexing() {
        let source_kinds = kinds(&[("asset_1", &[AssetSourceKind::Telegram])]);
        for (allow, kinds) in [
            (true, source_kinds.clone()),
            (true, kinds(&[])),
            (false, kinds(&[("asset_1", &[AssetSourceKind::PhoneFolder])])),
        ] {
            let kit = kit(
                make_peer_asset("asset_1", AssetKind::Image, ProcessingState::Indexed),
                FakeOcrProvider::returning(vec![block("ocr_1", "x")]),
                vec![preview()],
                OCRIndexingOptions {
                    allow_peer_assets: flag(allow),
                    source_kinds: Some(kinds),
                    ..Default::default()
                },
            );
            assert!(kit.service.process_asset_ocr("asset_1").await.unwrap().is_empty());
            assert!(kit.provider.calls.lock().is_empty());
        }
    }

    #[tokio::test]
    async fn peer_ocr_skips_pdfs_even_with_a_phone_folder_source() {
        let kit = kit(
            make_peer_asset("asset_1", AssetKind::Pdf, ProcessingState::Indexed),
            FakeOcrProvider::returning(vec![block("ocr_1", "x")]),
            vec![preview()],
            OCRIndexingOptions {
                allow_peer_assets: flag(true),
                source_kinds: Some(kinds(&[("asset_1", &[AssetSourceKind::PhoneFolder])])),
                ..Default::default()
            },
        );
        assert!(kit.service.process_asset_ocr("asset_1").await.unwrap().is_empty());
        assert!(kit.provider.calls.lock().is_empty());
    }

    #[tokio::test]
    async fn peer_image_ocr_uses_preview_only_marks_checked_records_and_enqueues_embedding() {
        let kit = kit(
            make_peer_asset("asset_1", AssetKind::Image, ProcessingState::Indexed),
            FakeOcrProvider::returning(vec![block("ocr_1", "Recibo")]),
            vec![preview(), original()],
            OCRIndexingOptions {
                allow_peer_assets: flag(true),
                embeddings_enabled: flag(true),
                source_kinds: Some(kinds(&[("asset_1", &[AssetSourceKind::PhoneFolder])])),
                ..Default::default()
            },
        );

        let blocks = kit.service.process_asset_ocr("asset_1").await.unwrap();

        assert_eq!(blocks.len(), 1);
        assert_eq!(*kit.materializer.reads.lock(), vec![BlobKind::Preview]);
        assert_eq!(*kit.status.checked.lock(), vec!["asset_1".to_string()]);
        assert_eq!(kit.recorder.ocr.lock().len(), 1);
        assert_eq!(kit.jobs.calls()[0].0, JobType::Embedding);
        assert!(kit.assets.saved().is_empty(), "peer assets keep their synced state");
    }

    #[tokio::test]
    async fn peer_image_ocr_skips_without_preview_or_when_already_completed() {
        let no_preview = kit(
            make_peer_asset("asset_1", AssetKind::Image, ProcessingState::Indexed),
            FakeOcrProvider::returning(vec![block("ocr_1", "x")]),
            vec![original()],
            OCRIndexingOptions {
                allow_peer_assets: flag(true),
                source_kinds: Some(kinds(&[("asset_1", &[AssetSourceKind::Upload])])),
                ..Default::default()
            },
        );
        assert!(
            no_preview
                .service
                .process_asset_ocr("asset_1")
                .await
                .unwrap()
                .is_empty()
        );
        assert!(no_preview.materializer.reads.lock().is_empty());

        let done = kit(
            make_peer_asset("asset_1", AssetKind::Image, ProcessingState::Indexed),
            FakeOcrProvider::returning(vec![block("ocr_1", "x")]),
            vec![preview()],
            OCRIndexingOptions {
                allow_peer_assets: flag(true),
                source_kinds: Some(kinds(&[("asset_1", &[AssetSourceKind::Upload])])),
                ..Default::default()
            },
        );
        done.status.done.lock().insert("asset_1".into());
        assert!(done.service.process_asset_ocr("asset_1").await.unwrap().is_empty());
        assert!(done.materializer.reads.lock().is_empty());
    }

    #[tokio::test]
    async fn peer_image_ocr_zero_blocks_marks_checked_without_embedding() {
        let kit = kit(
            make_peer_asset("asset_1", AssetKind::Image, ProcessingState::Indexed),
            FakeOcrProvider::returning(vec![]),
            vec![preview()],
            OCRIndexingOptions {
                allow_peer_assets: flag(true),
                embeddings_enabled: flag(true),
                source_kinds: Some(kinds(&[("asset_1", &[AssetSourceKind::Share])])),
                ..Default::default()
            },
        );
        assert!(kit.service.process_asset_ocr("asset_1").await.unwrap().is_empty());
        assert_eq!(kit.status.checked.lock().len(), 1);
        assert_eq!(kit.recorder.ocr.lock()[0].1, "");
        assert!(kit.jobs.calls().is_empty());
    }

    #[tokio::test]
    async fn peer_image_ocr_transient_storage_error_reraises_without_marking_failed_partial() {
        let materializer = Arc::new(Materializer {
            error: Some(DomainError::storage_unavailable("telegram")),
            reads: Mutex::new(Vec::new()),
        });
        let kit = kit(
            make_peer_asset("asset_1", AssetKind::Image, ProcessingState::Indexed),
            FakeOcrProvider::returning(vec![block("ocr_1", "x")]),
            vec![preview()],
            OCRIndexingOptions {
                allow_peer_assets: flag(true),
                source_kinds: Some(kinds(&[("asset_1", &[AssetSourceKind::PhoneFolder])])),
                materializer: Some(materializer),
                ..Default::default()
            },
        );
        assert_eq!(
            kit.service.process_asset_ocr("asset_1").await.unwrap_err().code,
            STORAGE_UNAVAILABLE
        );
        assert!(kit.assets.saved().is_empty());
        assert!(kit.status.checked.lock().is_empty());
    }
}
