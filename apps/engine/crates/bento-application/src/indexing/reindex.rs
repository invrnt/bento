//! Port of `bento/application/indexing/reindex.py`. Owner: see docs/architecture/rust-migration.md.
//!
//! `reindex` job (`POST /api/admin/reindex`): queue text extraction, OCR and embeddings again for this device's
//! own files and, when `index_peer_assets` is enabled, OCR (preview-only) and embeddings for eligible peer files.
//! `payload.text_only` (the one-off backfill queued by migration 0010) queues only `text_extract` on this device's own
//! files; each extraction that finds text then queues the asset's embedding refresh itself.
//!
//! Files obtained from Telegram (Inbox, imports) and peer assets without a non-Telegram device source are always
//! skipped: Telegram's API terms forbid feeding its data to ML models.
//!
//! Space-aware: embedding jobs name the embedding space they fill (`payload.space_id`, the active space when one is
//! known), and `missing_only` skips assets that already have vectors in that space.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use async_trait::async_trait;
use serde_json::{Map, Value, json};

use bento_domain::assets::{Asset, AssetKind, supports_ocr};
use bento_domain::errors::DomainError;
use bento_domain::indexing::{can_index_asset, supports_text_extraction};
use bento_domain::jobs::{JobPriority, JobType, REPAIR_ID_KEY, TEXT_EXTRACT_PRIORITY};
use bento_domain::storage::BlobKind;
use bento_ports::indexing::{AssetSourceKindsPort, OCRCompletionPort};
use bento_ports::jobs::{ActiveJobsPort, EnqueueOptions, JobQueuePort};

use crate::indexing::{Flag, flag};
use crate::media::service::BlobRefCatalogPort;

pub use bento_ports::indexing::{ActiveSpacePort, IndexableAssetsPort, SpaceVectorsPort};

pub const REINDEX_PAGE_SIZE: i64 = 200;

/// Keyset pages of live assets that this device may index (`ai_indexing_allowed`); empty pages are skipped.
///
/// Python's async generator `own_indexable_pages`: call [`AssetPages::next_page`] until it returns `None`.
pub fn own_indexable_pages(assets: Arc<dyn IndexableAssetsPort>, page_size: i64) -> AssetPages {
    AssetPages {
        assets,
        source_kinds: None,
        allow_peer_assets: false,
        page_size,
        after: None,
        done: false,
    }
}

/// Keyset pages of live indexable assets (local own files, plus eligible peer files when enabled).
pub fn indexable_asset_pages(
    assets: Arc<dyn IndexableAssetsPort>,
    source_kinds: Option<Arc<dyn AssetSourceKindsPort>>,
    allow_peer_assets: bool,
    page_size: i64,
) -> AssetPages {
    AssetPages {
        assets,
        source_kinds,
        allow_peer_assets,
        page_size,
        after: None,
        done: false,
    }
}

pub struct AssetPages {
    assets: Arc<dyn IndexableAssetsPort>,
    source_kinds: Option<Arc<dyn AssetSourceKindsPort>>,
    allow_peer_assets: bool,
    page_size: i64,
    after: Option<String>,
    done: bool,
}

impl AssetPages {
    /// The next non-empty page of eligible assets, or None at the end.
    pub async fn next_page(&mut self) -> Result<Option<Vec<Asset>>, DomainError> {
        while !self.done {
            let page = self.assets.list_live(self.after.as_deref(), self.page_size).await?;
            if (page.len() as i64) < self.page_size {
                self.done = true;
            } else {
                self.after = page.last().map(|asset| asset.id.clone());
            }
            let eligible: Vec<Asset> = match (&self.source_kinds, self.allow_peer_assets) {
                (Some(source_kinds), true) => {
                    let peer_ids: Vec<String> = page
                        .iter()
                        .filter(|asset| asset.origin.is_none())
                        .map(|asset| asset.id.clone())
                        .collect();
                    let kinds = if peer_ids.is_empty() {
                        HashMap::new()
                    } else {
                        source_kinds.kinds_for_assets(&peer_ids).await?
                    };
                    page.into_iter()
                        .filter(|asset| can_index_asset(asset, kinds.get(&asset.id).cloned().unwrap_or_default(), true))
                        .collect()
                }
                _ => page.into_iter().filter(|asset| asset.ai_indexing_allowed()).collect(),
            };
            if !eligible.is_empty() {
                return Ok(Some(eligible));
            }
        }
        Ok(None)
    }
}

pub fn embedding_payload(asset_id: &str, space_id: Option<&str>) -> Map<String, Value> {
    let mut payload = Map::new();
    payload.insert("asset_id".into(), json!(asset_id));
    if let Some(space_id) = space_id {
        payload.insert("space_id".into(), json!(space_id));
    }
    payload
}

fn asset_payload(asset_id: &str) -> Map<String, Value> {
    embedding_payload(asset_id, None)
}

/// Optional collaborators of `ReindexService` (Python keyword arguments with defaults).
#[derive(Clone)]
pub struct ReindexOptions {
    pub spaces: Option<Arc<dyn ActiveSpacePort>>,
    pub vectors: Option<Arc<dyn SpaceVectorsPort>>,
    pub source_kinds: Option<Arc<dyn AssetSourceKindsPort>>,
    pub ocr_status: Option<Arc<dyn OCRCompletionPort>>,
    pub blob_refs: Option<Arc<dyn BlobRefCatalogPort>>,
    /// Python default: `False`.
    pub allow_peer_assets: Flag,
    pub page_size: i64,
}

impl Default for ReindexOptions {
    fn default() -> Self {
        Self {
            spaces: None,
            vectors: None,
            source_kinds: None,
            ocr_status: None,
            blob_refs: None,
            allow_peer_assets: flag(false),
            page_size: REINDEX_PAGE_SIZE,
        }
    }
}

/// What a reindex run queues (resolved once per run).
struct Plan {
    ocr: bool,
    embeddings: bool,
    peer_allowed: bool,
    missing_only: bool,
    images_only: bool,
    target: Option<String>,
}

/// `(index in page, job type, priority, payload)`.
type PlannedJob = (usize, JobType, i64, Map<String, Value>);

pub struct ReindexService {
    assets: Arc<dyn IndexableAssetsPort>,
    jobs: Arc<dyn JobQueuePort>,
    active: Arc<dyn ActiveJobsPort>,
    ocr_enabled: Flag,
    embeddings_enabled: Flag,
    options: ReindexOptions,
}

impl ReindexService {
    pub fn new(
        assets: Arc<dyn IndexableAssetsPort>,
        jobs: Arc<dyn JobQueuePort>,
        active: Arc<dyn ActiveJobsPort>,
        ocr_enabled: Flag,
        embeddings_enabled: Flag,
        options: ReindexOptions,
    ) -> Self {
        let options = ReindexOptions {
            page_size: options.page_size.max(1),
            ..options
        };
        Self {
            assets,
            jobs,
            active,
            ocr_enabled,
            embeddings_enabled,
            options,
        }
    }

    /// Returns how many jobs were queued. Assets that already wait for a job of that type are not queued twice.
    ///
    /// `space_id` defaults to the active space. `missing_only` (needs a vector port and a space) queues
    /// embeddings only for assets without vectors in that space, OCR only for images and PDFs whose OCR has not
    /// completed (when the OCR status port is wired), and no text extraction. `text_only` queues only text
    /// extraction on this device's own files.
    pub async fn run(&self, space_id: Option<&str>, missing_only: bool, text_only: bool) -> Result<i64, DomainError> {
        self.run_repair(space_id, missing_only, text_only, None).await
    }

    /// [`run`](Self::run), tagging every queued job with `payload.repair_id` so the repair can be followed and
    /// cancelled (`POST /api/admin/reindex/{repair_id}/cancel`).
    pub async fn run_repair(
        &self,
        space_id: Option<&str>,
        missing_only: bool,
        text_only: bool,
        repair_id: Option<&str>,
    ) -> Result<i64, DomainError> {
        let plan = self.plan_options(space_id, missing_only, text_only).await?;
        let mut queued = 0;
        let mut pages = self.pages(&plan);
        while let Some(page) = pages.next_page().await? {
            for (index, job_type, priority, mut payload) in self.plan_page(&plan, &page).await? {
                if let Some(repair_id) = repair_id {
                    payload.insert(REPAIR_ID_KEY.into(), json!(repair_id));
                }
                queued += self.queue(&page[index], job_type, priority, payload).await?;
            }
        }
        Ok(queued)
    }

    /// Queue `embedding` jobs for images only (used when the visual `mmproj` add-on finishes installing).
    pub async fn run_images_only(&self, space_id: Option<&str>, repair_id: Option<&str>) -> Result<i64, DomainError> {
        let mut plan = self.plan_options(space_id, false, false).await?;
        plan.ocr = false;
        plan.images_only = true;
        let mut queued = 0;
        let mut pages = self.pages(&plan);
        while let Some(page) = pages.next_page().await? {
            for (index, job_type, priority, mut payload) in self.plan_page(&plan, &page).await? {
                if let Some(repair_id) = repair_id {
                    payload.insert(REPAIR_ID_KEY.into(), json!(repair_id));
                }
                queued += self.queue(&page[index], job_type, priority, payload).await?;
            }
        }
        Ok(queued)
    }

    /// How many files a repair would give work to now (`GET /api/admin/reindex/estimate`). With `missing_only`,
    /// the files missing a derived artifact (OCR, vectors in the active space).
    pub async fn estimate(&self, missing_only: bool) -> Result<i64, DomainError> {
        Ok(self.planned_counts(missing_only).await?.0)
    }

    /// `(files, jobs)` a repair would queue now (jobs already waiting are counted too).
    pub(crate) async fn planned_counts(&self, missing_only: bool) -> Result<(i64, i64), DomainError> {
        let plan = self.plan_options(None, missing_only, false).await?;
        let (mut files, mut jobs) = (0, 0);
        let mut pages = self.pages(&plan);
        while let Some(page) = pages.next_page().await? {
            let planned = self.plan_page(&plan, &page).await?;
            jobs += planned.len() as i64;
            files += planned
                .iter()
                .map(|(index, ..)| *index)
                .collect::<HashSet<usize>>()
                .len() as i64;
        }
        Ok((files, jobs))
    }

    async fn plan_options(
        &self,
        space_id: Option<&str>,
        missing_only: bool,
        text_only: bool,
    ) -> Result<Plan, DomainError> {
        let ocr = (self.ocr_enabled)() && !text_only;
        let embeddings = (self.embeddings_enabled)() && !text_only;
        let peer_allowed = (self.options.allow_peer_assets)() && !text_only;
        let mut target = space_id.map(str::to_string);
        if target.is_none()
            && embeddings
            && let Some(spaces) = &self.options.spaces
        {
            target = spaces.active_space_id().await?;
        }
        Ok(Plan {
            ocr,
            embeddings,
            peer_allowed,
            missing_only,
            images_only: false,
            target,
        })
    }

    fn pages(&self, plan: &Plan) -> AssetPages {
        indexable_asset_pages(
            self.assets.clone(),
            self.options.source_kinds.clone(),
            plan.peer_allowed,
            self.options.page_size,
        )
    }

    /// The jobs `plan` gives the assets of one page: `(index in page, type, priority, payload)`, in queue order.
    async fn plan_page(&self, plan: &Plan, page: &[Asset]) -> Result<Vec<PlannedJob>, DomainError> {
        let (ocr, embeddings, missing_only) = (plan.ocr, plan.embeddings, plan.missing_only);
        let embedded = if missing_only && embeddings {
            self.embedded(plan.target.as_deref(), page).await?
        } else {
            HashSet::new()
        };
        // Peer images always skip completed OCR; a missing-only repair skips it for own files too.
        let ocr_candidates: Vec<String> = page
            .iter()
            .filter(|asset| asset.origin.is_none() || missing_only)
            .map(|asset| asset.id.clone())
            .collect();
        let ocr_done = match &self.options.ocr_status {
            Some(ocr_status) if ocr && !ocr_candidates.is_empty() => {
                ocr_status.assets_with_ocr_completed(&ocr_candidates).await?
            }
            _ => HashSet::new(),
        };
        let mut planned = Vec::new();
        for (index, asset) in page.iter().enumerate() {
            if plan.images_only {
                if embeddings && asset.kind == AssetKind::Image {
                    planned.push((
                        index,
                        JobType::Embedding,
                        JobPriority::Embedding as i64,
                        embedding_payload(&asset.id, plan.target.as_deref()),
                    ));
                }
                continue;
            }
            if asset.origin.is_some() {
                if !missing_only && supports_text_extraction(&asset.metadata.mime_type) {
                    planned.push((
                        index,
                        JobType::TextExtract,
                        TEXT_EXTRACT_PRIORITY,
                        asset_payload(&asset.id),
                    ));
                }
                if ocr && supports_ocr(asset.kind) && !(missing_only && ocr_done.contains(&asset.id)) {
                    planned.push((index, JobType::Ocr, JobPriority::Ocr as i64, asset_payload(&asset.id)));
                }
            } else if ocr
                && asset.kind == AssetKind::Image
                && !ocr_done.contains(&asset.id)
                && self.has_preview(asset).await?
            {
                planned.push((index, JobType::Ocr, JobPriority::Ocr as i64, asset_payload(&asset.id)));
            }
            if embeddings && !embedded.contains(&asset.id) {
                planned.push((
                    index,
                    JobType::Embedding,
                    JobPriority::Embedding as i64,
                    embedding_payload(&asset.id, plan.target.as_deref()),
                ));
            }
        }
        Ok(planned)
    }

    async fn has_preview(&self, asset: &Asset) -> Result<bool, DomainError> {
        match &self.options.blob_refs {
            None => Ok(true),
            Some(blob_refs) => Ok(blob_refs
                .latest_for_asset(&asset.id, BlobKind::Preview)
                .await?
                .is_some()),
        }
    }

    async fn embedded(&self, space_id: Option<&str>, page: &[Asset]) -> Result<HashSet<String>, DomainError> {
        let (Some(space_id), Some(vectors)) = (space_id, &self.options.vectors) else {
            return Ok(HashSet::new());
        };
        let ids: Vec<String> = page.iter().map(|asset| asset.id.clone()).collect();
        vectors.assets_with_vectors(space_id, &ids).await
    }

    async fn queue(
        &self,
        asset: &Asset,
        job_type: JobType,
        priority: i64,
        payload: Map<String, Value>,
    ) -> Result<i64, DomainError> {
        if self
            .active
            .has_active(&asset.id, &HashSet::from([job_type]), None)
            .await?
        {
            return Ok(0);
        }
        self.jobs
            .enqueue(
                job_type,
                priority,
                payload,
                EnqueueOptions {
                    asset_id: Some(asset.id.clone()),
                    ..EnqueueOptions::default()
                },
            )
            .await?;
        Ok(1)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::media::test_support::{FakeJobs, make_asset};
    use bento_domain::assets::{AssetOrigin, ProcessingState};
    use bento_domain::smart_search::space_id_for;
    use parking_lot::Mutex;

    pub(crate) struct Assets(pub Vec<Asset>);

    #[async_trait]
    impl IndexableAssetsPort for Assets {
        async fn list_live(&self, after_id: Option<&str>, limit: i64) -> Result<Vec<Asset>, DomainError> {
            let mut ordered = self.0.clone();
            ordered.sort_by(|a, b| a.id.cmp(&b.id));
            Ok(ordered
                .into_iter()
                .filter(|asset| after_id.is_none_or(|after| asset.id.as_str() > after))
                .take(limit as usize)
                .collect())
        }
    }

    pub(crate) struct Spaces(pub Option<String>);

    #[async_trait]
    impl ActiveSpacePort for Spaces {
        async fn active_space_id(&self) -> Result<Option<String>, DomainError> {
            Ok(self.0.clone())
        }
    }

    pub(crate) struct Vectors(pub Mutex<HashMap<String, HashSet<String>>>);

    #[async_trait]
    impl SpaceVectorsPort for Vectors {
        async fn assets_with_vectors(
            &self,
            space_id: &str,
            asset_ids: &[String],
        ) -> Result<HashSet<String>, DomainError> {
            let embedded = self.0.lock().get(space_id).cloned().unwrap_or_default();
            Ok(asset_ids.iter().filter(|id| embedded.contains(*id)).cloned().collect())
        }
    }

    fn space() -> String {
        space_id_for("model-a", &"a".repeat(40), 512)
    }

    fn asset(id: &str, origin: Option<AssetOrigin>, kind: AssetKind) -> Asset {
        let mut asset = make_asset(id, AssetKind::Pdf, ProcessingState::Indexed);
        asset.kind = kind;
        asset.origin = origin;
        if kind == AssetKind::Video {
            asset.metadata.mime_type = "video/mp4".into();
        }
        asset
    }

    fn library() -> Vec<Asset> {
        vec![
            asset("asset_1", Some(AssetOrigin::Device), AssetKind::Pdf),
            asset("asset_2", Some(AssetOrigin::Device), AssetKind::Pdf),
            asset("asset_3", Some(AssetOrigin::Device), AssetKind::Video),
            asset("asset_inbox", Some(AssetOrigin::TelegramInbox), AssetKind::Pdf),
            asset("asset_peer", None, AssetKind::Pdf),
        ]
    }

    fn service(jobs: &Arc<FakeJobs>, ocr: bool, embeddings: bool, options: ReindexOptions) -> ReindexService {
        ReindexService::new(
            Arc::new(Assets(library())),
            jobs.clone(),
            jobs.clone(),
            flag(ocr),
            flag(embeddings),
            options,
        )
    }

    fn with_space(asset_id: &str) -> Map<String, Value> {
        embedding_payload(asset_id, Some(&space()))
    }

    #[tokio::test]
    async fn embedding_jobs_name_the_active_space() {
        let jobs = Arc::new(FakeJobs::default());
        let service = service(
            &jobs,
            false,
            true,
            ReindexOptions {
                spaces: Some(Arc::new(Spaces(Some(space())))),
                page_size: 2,
                ..Default::default()
            },
        );

        assert_eq!(service.run(None, false, false).await.unwrap(), 5);
        let calls: Vec<(JobType, Map<String, Value>)> = jobs.calls().into_iter().map(|(t, p, _)| (t, p)).collect();
        assert_eq!(
            calls,
            vec![
                (JobType::TextExtract, asset_payload("asset_1")),
                (JobType::Embedding, with_space("asset_1")),
                (JobType::TextExtract, asset_payload("asset_2")),
                (JobType::Embedding, with_space("asset_2")),
                (JobType::Embedding, with_space("asset_3")),
            ]
        );
    }

    #[tokio::test]
    async fn missing_only_skips_assets_already_in_the_space() {
        let jobs = Arc::new(FakeJobs::default());
        let vectors = Vectors(Mutex::new(HashMap::from([(
            space(),
            HashSet::from(["asset_1".to_string()]),
        )])));
        let service = service(
            &jobs,
            false,
            true,
            ReindexOptions {
                spaces: Some(Arc::new(Spaces(Some(space())))),
                vectors: Some(Arc::new(vectors)),
                ..Default::default()
            },
        );
        assert_eq!(service.run(None, true, false).await.unwrap(), 2);
        let ids: Vec<Option<String>> = jobs.calls().into_iter().map(|(_, _, id)| id).collect();
        assert_eq!(ids, vec![Some("asset_2".to_string()), Some("asset_3".to_string())]);
    }

    #[tokio::test]
    async fn without_spaces_the_payload_is_unchanged_and_ocr_still_runs() {
        let jobs = Arc::new(FakeJobs::default());
        jobs.busy_assets.lock().insert(("asset_2".into(), JobType::Embedding));
        let service = service(&jobs, true, true, ReindexOptions::default());

        assert_eq!(service.run(None, false, false).await.unwrap(), 6);
        let calls: Vec<(JobType, Map<String, Value>)> = jobs.calls().into_iter().map(|(t, p, _)| (t, p)).collect();
        assert_eq!(
            calls,
            vec![
                (JobType::TextExtract, asset_payload("asset_1")),
                (JobType::Ocr, asset_payload("asset_1")),
                (JobType::Embedding, asset_payload("asset_1")),
                (JobType::TextExtract, asset_payload("asset_2")),
                (JobType::Ocr, asset_payload("asset_2")),
                (JobType::Embedding, asset_payload("asset_3")),
            ]
        );
    }

    #[tokio::test]
    async fn text_only_queues_text_extraction_for_own_documents_whatever_ocr_and_embeddings_say() {
        let jobs = Arc::new(FakeJobs::default());
        jobs.busy_assets.lock().insert(("asset_2".into(), JobType::TextExtract));
        let service = service(
            &jobs,
            true,
            true,
            ReindexOptions {
                spaces: Some(Arc::new(Spaces(Some(space())))),
                ..Default::default()
            },
        );
        assert_eq!(service.run(None, false, true).await.unwrap(), 1);
        assert_eq!(
            jobs.calls(),
            vec![(
                JobType::TextExtract,
                asset_payload("asset_1"),
                Some("asset_1".to_string())
            )]
        );
    }

    #[tokio::test]
    async fn text_extraction_is_queued_even_with_ocr_and_embeddings_off() {
        let jobs = Arc::new(FakeJobs::default());
        let service = service(&jobs, false, false, ReindexOptions::default());
        assert_eq!(service.run(None, false, false).await.unwrap(), 2);
        assert!(
            jobs.calls()
                .iter()
                .all(|(job_type, _, _)| *job_type == JobType::TextExtract)
        );
    }

    #[tokio::test]
    async fn own_pages_skip_telegram_and_peer_assets() {
        let mut pages = own_indexable_pages(Arc::new(Assets(library())), 2);
        let mut ids = Vec::new();
        while let Some(page) = pages.next_page().await.unwrap() {
            ids.extend(page.into_iter().map(|asset| asset.id));
        }
        assert_eq!(ids, vec!["asset_1", "asset_2", "asset_3"]);
    }

    #[tokio::test]
    async fn a_repair_tags_its_jobs_and_the_estimate_counts_files() {
        let jobs = Arc::new(FakeJobs::default());
        let vectors = Vectors(Mutex::new(HashMap::from([(
            space(),
            HashSet::from(["asset_1".to_string()]),
        )])));
        let service = service(
            &jobs,
            false,
            true,
            ReindexOptions {
                spaces: Some(Arc::new(Spaces(Some(space())))),
                vectors: Some(Arc::new(vectors)),
                ..Default::default()
            },
        );
        assert_eq!(service.estimate(true).await.unwrap(), 2);
        assert_eq!(service.planned_counts(false).await.unwrap(), (3, 5));
        assert!(jobs.calls().is_empty());

        assert_eq!(
            service.run_repair(None, true, false, Some("job_repair")).await.unwrap(),
            2
        );
        for (_, payload, _) in jobs.calls() {
            assert_eq!(payload.get(REPAIR_ID_KEY), Some(&json!("job_repair")));
        }
    }
}
