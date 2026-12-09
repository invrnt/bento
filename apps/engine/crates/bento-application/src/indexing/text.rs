//! `text_extract` job: index the text a document already contains, without OCR.
//!
//! Plain text files (`text/plain`, `text/markdown`, `text/csv`) and the text layer of PDFs are read through a
//! `TextExtractorPort` and stored as the asset's document text, which full-text search and the embedding text read.
//! It runs after thumbnails and before OCR and embeddings, whether OCR is enabled or not.
//!
//! PDFs: a text layer that is near-empty (`usable_text_layer`) is not stored while OCR is enabled, so OCR reads the
//! pages as before; when both exist the text layer wins (OCR skips PDFs that have document text, and FTS and the
//! embedding text prefer it). Only this device's own files are read, as for OCR (`Asset.ai_indexing_allowed`).

use std::collections::HashSet;
use std::sync::Arc;

use async_trait::async_trait;

use bento_domain::assets::{Asset, AssetKind};
use bento_domain::details;
use bento_domain::errors::DomainError;
use bento_domain::indexing::{ExtractedPage, ExtractedText, usable_text_layer};
use bento_domain::jobs::{JobPriority, JobType};
use bento_domain::storage::BlobKind;
use bento_ports::jobs::{ActiveJobsPort, EnqueueOptions, JobQueuePort};
use bento_ports::providers::{Checkpoint, TextExtractorPort};
use bento_ports::repositories::AssetRepositoryPort;

use crate::indexing::{Flag, flag};
use crate::media::service::{BlobPathResolverPort, BlobRefCatalogPort};
use crate::sync::ports::AssetIndexRecorderPort;
use crate::work_budget::check_safe_boundary;

pub use bento_ports::indexing::{DocumentTextStorePort, PDFPageTextPort};

pub(crate) fn embedding_types() -> HashSet<JobType> {
    HashSet::from([JobType::Embedding])
}

/// Optional collaborators of `TextExtractionService`.
#[derive(Clone)]
pub struct TextExtractionOptions {
    /// Default: `lambda: False`.
    pub ocr_enabled: Flag,
    /// Default: `lambda: False`.
    pub embeddings_enabled: Flag,
    pub jobs: Option<Arc<dyn JobQueuePort>>,
    pub active: Option<Arc<dyn ActiveJobsPort>>,
    pub pdf_pages: Option<Arc<dyn PDFPageTextPort>>,
    pub index_recorder: Option<Arc<dyn AssetIndexRecorderPort>>,
}

impl Default for TextExtractionOptions {
    fn default() -> Self {
        Self {
            ocr_enabled: flag(false),
            embeddings_enabled: flag(false),
            jobs: None,
            active: None,
            pdf_pages: None,
            index_recorder: None,
        }
    }
}

pub struct TextExtractionService {
    assets: Arc<dyn AssetRepositoryPort>,
    blob_refs: Arc<dyn BlobRefCatalogPort>,
    resolver: Arc<dyn BlobPathResolverPort>,
    extractor: Arc<dyn TextExtractorPort>,
    store: Arc<dyn DocumentTextStorePort>,
    options: TextExtractionOptions,
}

impl TextExtractionService {
    pub fn new(
        assets: Arc<dyn AssetRepositoryPort>,
        blob_refs: Arc<dyn BlobRefCatalogPort>,
        resolver: Arc<dyn BlobPathResolverPort>,
        extractor: Arc<dyn TextExtractorPort>,
        store: Arc<dyn DocumentTextStorePort>,
        options: TextExtractionOptions,
    ) -> Self {
        Self {
            assets,
            blob_refs,
            resolver,
            extractor,
            store,
            options,
        }
    }

    pub fn eligible(&self, asset: &Asset) -> bool {
        asset.ai_indexing_allowed() && !asset.is_deleted() && self.extractor.supports(&asset.metadata.mime_type)
    }

    /// The text stored for the asset, or None when the asset is not processed here.
    pub async fn process_asset_text(&self, asset_id: &str) -> Result<Option<ExtractedText>, DomainError> {
        let Some(asset) = self.assets.get(asset_id).await? else {
            return Err(DomainError::asset_not_found(asset_id));
        };
        if !asset.ai_indexing_allowed() {
            tracing::info!(
                "Skipped text extraction of asset {} (origin {:?}): only this device's own files are indexed",
                asset.id,
                asset.origin
            );
            return Ok(None);
        }
        if !self.eligible(&asset) {
            return Ok(None);
        }
        let Some(original_ref) = self.blob_refs.latest_for_asset(&asset.id, BlobKind::Original).await? else {
            return Err(DomainError::asset_not_found(asset_id));
        };
        let source_path = self.resolver.resolve(&original_ref)?;
        if !source_path.exists() {
            // An original that is only in the remote store (evicted from the cache): nothing to read locally.
            tracing::info!(
                "Skipped text extraction of asset {}: the original is not on this device",
                asset.id
            );
            return Ok(None);
        }

        let checkpoint: Checkpoint = Arc::new(|| check_safe_boundary().map_err(DomainError::from));
        let extracted = self
            .extractor
            .extract(&source_path, &asset.metadata.mime_type, Some(checkpoint))
            .await?;
        let kept = self.kept(&asset, extracted);
        self.store.replace_document_text(&asset.id, &kept.pages).await?;
        if kept.empty() {
            return Ok(Some(kept));
        }
        self.save_pdf_pages(&asset, &kept).await?;
        self.record_index(&asset.id, &kept).await;
        self.refresh_embedding(&asset).await?;
        Ok(Some(kept))
    }

    /// A PDF's near-empty text layer is dropped while OCR is enabled: OCR reads those pages instead.
    fn kept(&self, asset: &Asset, extracted: ExtractedText) -> ExtractedText {
        let drop_pages = extracted.empty()
            || (asset.kind == AssetKind::Pdf && !usable_text_layer(&extracted) && (self.options.ocr_enabled)());
        if drop_pages {
            return ExtractedText {
                pages: Vec::new(),
                pages_read: extracted.pages_read,
                truncated: extracted.truncated,
            };
        }
        extracted
    }

    async fn save_pdf_pages(&self, asset: &Asset, extracted: &ExtractedText) -> Result<(), DomainError> {
        let Some(pdf_pages) = &self.options.pdf_pages else {
            return Ok(());
        };
        if asset.kind != AssetKind::Pdf {
            return Ok(());
        }
        for page in &extracted.pages {
            if let Some(page_number) = page.page_number {
                pdf_pages.save_page_text(&asset.id, page_number, &page.text).await?;
            }
        }
        Ok(())
    }

    /// Publish the text to other devices like OCR text (`asset_index` op); sync failures never fail the job.
    async fn record_index(&self, asset_id: &str, extracted: &ExtractedText) {
        let Some(recorder) = &self.options.index_recorder else {
            return;
        };
        let pages: Vec<(i64, String)> = extracted
            .pages
            .iter()
            .filter_map(|page| page.page_number.map(|number| (number, page.text.clone())))
            .collect();
        if let Err(error) = recorder.record_ocr(asset_id, &extracted.text(), &pages, None).await {
            tracing::warn!("Could not queue the extracted text for sync: {}", error.code);
        }
    }

    /// Assets embedded before their text was known (existing libraries) get a fresh embedding job; a new
    /// upload already has one queued, which reads this text when it runs.
    async fn refresh_embedding(&self, asset: &Asset) -> Result<(), DomainError> {
        let (Some(jobs), Some(active)) = (&self.options.jobs, &self.options.active) else {
            return Ok(());
        };
        if !(self.options.embeddings_enabled)() {
            return Ok(());
        }
        if active.has_active(&asset.id, &embedding_types(), None).await? {
            return Ok(());
        }
        jobs.enqueue(
            JobType::Embedding,
            JobPriority::Embedding as i64,
            details! {"asset_id" => asset.id},
            EnqueueOptions {
                asset_id: Some(asset.id.clone()),
                ..EnqueueOptions::default()
            },
        )
        .await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::media::test_support::{
        FakeAssets, FakeBlobRefs, FakeJobs, FakeRecorder, FakeResolver, make_asset, make_ref,
    };
    use bento_domain::assets::{AssetOrigin, ProcessingState};
    use bento_domain::indexing::{cap_extracted_pages, supports_text_extraction};
    use bento_domain::storage::StorageBackend;
    use parking_lot::Mutex;
    use serde_json::json;
    use std::collections::HashMap;
    use std::path::{Path, PathBuf};

    const LONG_PAGE: &str = "Factura de la luz de enero, consumo 245 kWh, importe 45,20 EUR.";

    struct FakeExtractor {
        result: Result<ExtractedText, DomainError>,
        calls: Mutex<Vec<(PathBuf, String)>>,
    }

    #[async_trait]
    impl TextExtractorPort for FakeExtractor {
        fn supports(&self, mime_type: &str) -> bool {
            let base = mime_type.split(';').next().unwrap_or("").trim().to_lowercase();
            base == "text/plain" || base == "application/pdf"
        }

        async fn extract(
            &self,
            source_path: &Path,
            mime_type: &str,
            checkpoint: Option<Checkpoint>,
        ) -> Result<ExtractedText, DomainError> {
            self.calls
                .lock()
                .push((source_path.to_path_buf(), mime_type.to_string()));
            if let Some(checkpoint) = checkpoint {
                checkpoint()?;
            }
            self.result.clone()
        }
    }

    #[derive(Default)]
    pub(crate) struct FakeStore {
        pub pages: Mutex<HashMap<String, Vec<ExtractedPage>>>,
        pub writes: Mutex<usize>,
    }

    #[async_trait]
    impl DocumentTextStorePort for FakeStore {
        async fn replace_document_text(&self, asset_id: &str, pages: &[ExtractedPage]) -> Result<(), DomainError> {
            *self.writes.lock() += 1;
            if pages.is_empty() {
                self.pages.lock().remove(asset_id);
            } else {
                self.pages.lock().insert(asset_id.to_string(), pages.to_vec());
            }
            Ok(())
        }
    }

    #[derive(Default)]
    struct FakePages {
        saved: Mutex<Vec<(String, i64, String)>>,
    }

    #[async_trait]
    impl PDFPageTextPort for FakePages {
        async fn save_page_text(&self, asset_id: &str, page_number: i64, text: &str) -> Result<(), DomainError> {
            self.saved
                .lock()
                .push((asset_id.to_string(), page_number, text.to_string()));
            Ok(())
        }
    }

    struct Kit {
        service: TextExtractionService,
        extractor: Arc<FakeExtractor>,
        store: Arc<FakeStore>,
        jobs: Arc<FakeJobs>,
        pages: Arc<FakePages>,
        recorder: Arc<FakeRecorder>,
        _dir: tempfile::TempDir,
    }

    fn asset(kind: AssetKind, origin: Option<AssetOrigin>, state: ProcessingState) -> Asset {
        let mut asset = make_asset("asset_1", kind, state);
        asset.origin = origin;
        asset
    }

    fn kit(
        asset: Asset,
        result: Result<ExtractedText, DomainError>,
        ocr: bool,
        embeddings: bool,
        busy: &[JobType],
        write_original: bool,
    ) -> Kit {
        let dir = tempfile::tempdir().unwrap();
        let mut original = make_ref("blob_1", Some("asset_1"), BlobKind::Original, StorageBackend::Local);
        original.object_key = "original.bin".into();
        if write_original {
            std::fs::write(dir.path().join("original.bin"), b"x").unwrap();
        }
        let extractor = Arc::new(FakeExtractor {
            result,
            calls: Mutex::new(Vec::new()),
        });
        let store = Arc::new(FakeStore::default());
        let jobs = Arc::new(FakeJobs::default());
        jobs.busy.lock().extend(busy.iter().copied());
        let pages = Arc::new(FakePages::default());
        let recorder = Arc::new(FakeRecorder::default());
        let service = TextExtractionService::new(
            Arc::new(FakeAssets::with(vec![asset])),
            Arc::new(FakeBlobRefs::with(vec![original])),
            Arc::new(FakeResolver {
                root: dir.path().to_path_buf(),
            }),
            extractor.clone(),
            store.clone(),
            TextExtractionOptions {
                ocr_enabled: flag(ocr),
                embeddings_enabled: flag(embeddings),
                jobs: Some(jobs.clone()),
                active: Some(jobs.clone()),
                pdf_pages: Some(pages.clone()),
                index_recorder: Some(recorder.clone()),
            },
        );
        Kit {
            service,
            extractor,
            store,
            jobs,
            pages,
            recorder,
            _dir: dir,
        }
    }

    fn page(text: &str, page_number: Option<i64>) -> ExtractedPage {
        ExtractedPage {
            text: text.to_string(),
            page_number,
        }
    }

    /// Pages numbered from 1; `None` entries are blank pages (read, not kept).
    fn text(pages: &[Option<&str>]) -> ExtractedText {
        ExtractedText {
            pages: pages
                .iter()
                .enumerate()
                .filter_map(|(index, value)| value.map(|value| page(value, Some(index as i64 + 1))))
                .collect(),
            pages_read: pages.len() as i64,
            truncated: false,
        }
    }

    fn doc() -> Asset {
        asset(
            AssetKind::Document,
            Some(AssetOrigin::Device),
            ProcessingState::BlobStored,
        )
    }

    fn pdf(state: ProcessingState) -> Asset {
        asset(AssetKind::Pdf, Some(AssetOrigin::Device), state)
    }

    #[test]
    fn text_extraction_types_ignore_mime_parameters_and_case() {
        assert!(supports_text_extraction("Text/Plain; charset=ISO-8859-1"));
        assert!(supports_text_extraction("text/markdown") && supports_text_extraction("text/csv"));
        assert!(supports_text_extraction("application/pdf"));
        assert!(!supports_text_extraction("image/png") && !supports_text_extraction("text/html"));
    }

    #[test]
    fn a_text_layer_is_usable_only_with_real_text_per_page() {
        assert!(usable_text_layer(&text(&[Some(LONG_PAGE)])));
        assert!(!usable_text_layer(&text(&[])));
        let scan = ExtractedText {
            pages: (1..=10).map(|n| page(&format!("- {n} -"), Some(n))).collect(),
            pages_read: 10,
            truncated: false,
        };
        assert!(!usable_text_layer(&scan));
        assert!(usable_text_layer(&text(&[Some(LONG_PAGE), None, Some(LONG_PAGE)])));
    }

    #[test]
    fn extracted_pages_are_capped_in_order() {
        let pages = vec![
            page(&"a".repeat(6), Some(1)),
            page(&"b".repeat(6), Some(2)),
            page(&"c".repeat(6), Some(3)),
        ];
        let (kept, cut) = cap_extracted_pages(pages.clone(), 9);
        assert_eq!(
            kept.iter().map(|page| page.text.clone()).collect::<Vec<_>>(),
            vec!["a".repeat(6), "b".repeat(3)]
        );
        assert!(cut);
        let (all, cut) = cap_extracted_pages(pages.clone(), 18);
        assert_eq!(all, pages);
        assert!(!cut);
    }

    /// Regression (the `.txt` bug): text files stay in `blob_stored` until their first indexing step.
    #[test]
    fn a_file_without_thumbnails_can_go_straight_to_embedding_or_ocr() {
        let stored = doc();
        let at = stored.updated_at;
        for target in [ProcessingState::EmbeddingPending, ProcessingState::OcrPending] {
            assert_eq!(stored.transition_to(target, at).unwrap().processing_state, target);
        }
        let waiting_thumbnail = asset(
            AssetKind::Document,
            Some(AssetOrigin::Device),
            ProcessingState::ThumbnailPending,
        );
        assert_eq!(
            waiting_thumbnail
                .transition_to(ProcessingState::EmbeddingPending, at)
                .unwrap()
                .processing_state,
            ProcessingState::EmbeddingPending
        );
    }

    #[tokio::test]
    async fn plain_text_is_stored_published_and_its_embedding_refreshed() {
        let single = ExtractedText {
            pages: vec![page("hola mundo", None)],
            pages_read: 1,
            truncated: false,
        };
        let kit = kit(doc(), Ok(single), false, true, &[], true);

        let stored = kit.service.process_asset_text("asset_1").await.unwrap().unwrap();

        assert_eq!(stored.text(), "hola mundo");
        assert_eq!(kit.store.pages.lock()["asset_1"], vec![page("hola mundo", None)]);
        assert_eq!(
            *kit.recorder.ocr.lock(),
            vec![("asset_1".to_string(), "hola mundo".to_string(), vec![])]
        );
        assert!(kit.pages.saved.lock().is_empty());
        assert_eq!(
            kit.jobs.calls(),
            vec![(
                JobType::Embedding,
                details! {"asset_id" => "asset_1"},
                Some("asset_1".to_string())
            )]
        );
    }

    #[tokio::test]
    async fn no_second_embedding_job_while_one_waits_and_none_with_embeddings_off() {
        let waiting = kit(
            doc(),
            Ok(text(&[Some("hola")])),
            false,
            true,
            &[JobType::Embedding],
            true,
        );
        waiting.service.process_asset_text("asset_1").await.unwrap();
        assert!(waiting.jobs.calls().is_empty());

        let off = kit(doc(), Ok(text(&[Some("hola")])), false, false, &[], true);
        off.service.process_asset_text("asset_1").await.unwrap();
        assert!(off.jobs.calls().is_empty());
        assert!(!off.store.pages.lock().is_empty());
    }

    #[tokio::test]
    async fn telegram_and_peer_assets_are_never_read() {
        for origin in [
            Some(AssetOrigin::TelegramInbox),
            Some(AssetOrigin::TelegramImport),
            None,
        ] {
            let kit = kit(
                asset(AssetKind::Document, origin, ProcessingState::BlobStored),
                Ok(text(&[Some("secreto")])),
                false,
                true,
                &[],
                true,
            );
            assert!(kit.service.process_asset_text("asset_1").await.unwrap().is_none());
            assert!(kit.extractor.calls.lock().is_empty());
            assert_eq!(*kit.store.writes.lock(), 0);
            assert!(kit.jobs.calls().is_empty());
        }
    }

    #[tokio::test]
    async fn unsupported_types_and_missing_originals_are_skipped() {
        let image = kit(
            asset(AssetKind::Image, Some(AssetOrigin::Device), ProcessingState::BlobStored),
            Ok(text(&[Some("x")])),
            false,
            false,
            &[],
            true,
        );
        assert!(image.service.process_asset_text("asset_1").await.unwrap().is_none());
        assert!(image.extractor.calls.lock().is_empty());

        let evicted = kit(doc(), Ok(text(&[Some("x")])), false, false, &[], false);
        assert!(evicted.service.process_asset_text("asset_1").await.unwrap().is_none());
        assert!(evicted.extractor.calls.lock().is_empty());
    }

    #[tokio::test]
    async fn a_pdf_text_layer_is_stored_per_page_and_preferred() {
        let kit = kit(
            pdf(ProcessingState::ThumbnailReady),
            Ok(text(&[Some(LONG_PAGE), None, Some("Página tres: total")])),
            true,
            false,
            &[],
            true,
        );

        let stored = kit.service.process_asset_text("asset_1").await.unwrap().unwrap();

        assert_eq!(
            stored.pages.iter().map(|page| page.page_number).collect::<Vec<_>>(),
            vec![Some(1), Some(3)]
        );
        assert_eq!(
            *kit.pages.saved.lock(),
            vec![
                ("asset_1".to_string(), 1, LONG_PAGE.to_string()),
                ("asset_1".to_string(), 3, "Página tres: total".to_string())
            ]
        );
        assert_eq!(
            *kit.recorder.ocr.lock(),
            vec![(
                "asset_1".to_string(),
                format!("{LONG_PAGE}\nPágina tres: total"),
                vec![(1, LONG_PAGE.to_string()), (3, "Página tres: total".to_string())]
            )]
        );
    }

    #[tokio::test]
    async fn a_near_empty_text_layer_is_left_to_ocr_when_ocr_is_on() {
        let scan = text(&[Some("1"), Some("2"), Some("3")]);
        let with_ocr = kit(
            pdf(ProcessingState::BlobStored),
            Ok(scan.clone()),
            true,
            true,
            &[],
            true,
        );
        let stored = with_ocr.service.process_asset_text("asset_1").await.unwrap().unwrap();
        assert!(stored.empty());
        assert!(with_ocr.store.pages.lock().is_empty());
        assert_eq!(*with_ocr.store.writes.lock(), 1);
        assert!(with_ocr.recorder.ocr.lock().is_empty());
        assert!(with_ocr.jobs.calls().is_empty());

        let without_ocr = kit(pdf(ProcessingState::BlobStored), Ok(scan), false, false, &[], true);
        without_ocr.service.process_asset_text("asset_1").await.unwrap();
        let texts: Vec<String> = without_ocr.store.pages.lock()["asset_1"]
            .iter()
            .map(|page| page.text.clone())
            .collect();
        assert_eq!(texts, vec!["1", "2", "3"]);
    }

    #[tokio::test]
    async fn an_unreadable_file_fails_the_job_without_storing_anything() {
        let kit = kit(
            pdf(ProcessingState::BlobStored),
            Err(DomainError::validation_failed("The PDF could not be read", None)),
            false,
            false,
            &[],
            true,
        );
        let error = kit.service.process_asset_text("asset_1").await.unwrap_err();
        assert!(error.message.contains("could not be read"));
        assert_eq!(*kit.store.writes.lock(), 0);
        assert!(kit.recorder.ocr.lock().is_empty());
        assert!(kit.jobs.calls().is_empty());
    }

    #[tokio::test]
    async fn bounded_runs_stop_at_the_extractor_checkpoints() {
        let kit = kit(doc(), Ok(text(&[Some("hola")])), false, false, &[], true);
        let clock: crate::work_budget::MonotonicFn = Arc::new(|| 1.0);
        let error =
            crate::work_budget::work_deadline(Some(0.0), Some(clock), kit.service.process_asset_text("asset_1"))
                .await
                .unwrap_err();
        assert!(crate::work_budget::is_work_budget_exceeded(&error));
        assert_eq!(*kit.store.writes.lock(), 0);
        assert_eq!(json!(error.code), json!("work_budget_exceeded"));
    }
}
