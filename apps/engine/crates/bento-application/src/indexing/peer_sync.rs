//! Post-sync indexing trigger for peer-device assets (`SyncIndexTriggerPort`).
//!
//! After sync applies a batch or full snapshot, desktop workers inspect newly synced or updated peer assets
//! (`asset.origin is None`) that have at least one non-Telegram device source (`can_index_asset`) and enqueue:
//! - Preview-only image OCR (`JobType::Ocr`) when OCR has not already completed and `BlobKind::Preview` exists.
//! - Text/metadata embeddings (`JobType::Embedding`) when the asset has no vector in the active space or received
//!   updated OCR text without a matching embedding in the same batch.
//! - A single deduplicated `JobType::Reindex` sweep after a full snapshot bootstrap.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use async_trait::async_trait;
use futures::future::BoxFuture;

use bento_domain::assets::{Asset, AssetKind};
use bento_domain::details;
use bento_domain::errors::DomainError;
use bento_domain::indexing::can_index_asset;
use bento_domain::jobs::{JobPriority, JobType};
use bento_domain::storage::BlobKind;
use bento_ports::indexing::{AssetSourceKindsPort, OCRCompletionPort, SyncIndexTriggerPort};
use bento_ports::jobs::{ActiveJobsPort, ClaimOptions, EnqueueOptions, JobQueuePort, SelectiveJobQueuePort};

use crate::indexing::Flag;
use crate::indexing::reindex::{ActiveSpacePort, SpaceVectorsPort, embedding_payload};
use crate::media::service::BlobRefCatalogPort;

pub use bento_ports::indexing::PeerAssetsLookupPort;

pub const SNAPSHOT_REINDEX_PRIORITY: i64 = JobPriority::Embedding as i64 + 1;

/// Resolves the active space when none is given (`None`: no active space).
pub type ActiveSpaceFallback = Arc<dyn Fn() -> BoxFuture<'static, Result<Option<String>, DomainError>> + Send + Sync>;

/// Optional collaborators of `SyncPeerIndexingTrigger`.
#[derive(Clone, Default)]
pub struct SyncPeerIndexingOptions {
    pub spaces: Option<Arc<dyn ActiveSpacePort>>,
    pub vectors: Option<Arc<dyn SpaceVectorsPort>>,
    pub active_space_fallback: Option<ActiveSpaceFallback>,
    pub embeddings_provider: Option<Arc<dyn Fn() -> String + Send + Sync>>,
    /// The queue's backlog view; None: never deduplicated.
    pub backlog: Option<Arc<dyn SelectiveJobQueuePort>>,
}

/// Implements `SyncIndexTriggerPort` to schedule local OCR and embeddings for eligible peer assets.
pub struct SyncPeerIndexingTrigger {
    assets: Arc<dyn PeerAssetsLookupPort>,
    source_kinds: Arc<dyn AssetSourceKindsPort>,
    ocr_status: Arc<dyn OCRCompletionPort>,
    blob_refs: Arc<dyn BlobRefCatalogPort>,
    jobs: Arc<dyn JobQueuePort>,
    active: Arc<dyn ActiveJobsPort>,
    allow_peer_assets: Flag,
    ocr_enabled: Flag,
    embeddings_enabled: Flag,
    options: SyncPeerIndexingOptions,
}

impl SyncPeerIndexingTrigger {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        assets: Arc<dyn PeerAssetsLookupPort>,
        source_kinds: Arc<dyn AssetSourceKindsPort>,
        ocr_status: Arc<dyn OCRCompletionPort>,
        blob_refs: Arc<dyn BlobRefCatalogPort>,
        jobs: Arc<dyn JobQueuePort>,
        active: Arc<dyn ActiveJobsPort>,
        allow_peer_assets: Flag,
        ocr_enabled: Flag,
        embeddings_enabled: Flag,
        options: SyncPeerIndexingOptions,
    ) -> Self {
        Self {
            assets,
            source_kinds,
            ocr_status,
            blob_refs,
            jobs,
            active,
            allow_peer_assets,
            ocr_enabled,
            embeddings_enabled,
            options,
        }
    }

    async fn batch_applied(
        &self,
        touched_assets: &HashSet<String>,
        preview_assets: &HashSet<String>,
        text_updated_assets: &HashSet<String>,
        embedded_assets: &HashSet<String>,
    ) -> Result<(), DomainError> {
        if !(self.allow_peer_assets)() {
            return Ok(());
        }
        let ocr_on = (self.ocr_enabled)();
        let emb_on = (self.embeddings_enabled)();
        if !ocr_on && !emb_on {
            return Ok(());
        }
        let mut candidate_ids: Vec<String> = touched_assets
            .iter()
            .chain(preview_assets)
            .chain(text_updated_assets)
            .cloned()
            .collect();
        candidate_ids.sort();
        candidate_ids.dedup();
        if candidate_ids.is_empty() {
            return Ok(());
        }

        let assets_by_id = self.assets.get_many(&candidate_ids).await?;
        if assets_by_id.is_empty() {
            return Ok(());
        }
        let found: Vec<String> = assets_by_id.keys().cloned().collect();
        let kinds_by_id = self.source_kinds.kinds_for_assets(&found).await?;
        let eligible: Vec<Asset> = candidate_ids
            .iter()
            .filter_map(|asset_id| assets_by_id.get(asset_id))
            .filter(|asset| {
                !asset.is_deleted()
                    && asset.origin.is_none()
                    && can_index_asset(asset, kinds_by_id.get(&asset.id).cloned().unwrap_or_default(), true)
            })
            .cloned()
            .collect();
        if eligible.is_empty() {
            return Ok(());
        }

        if ocr_on {
            self.schedule_ocr(&eligible, touched_assets, preview_assets).await?;
        }
        if emb_on {
            self.schedule_embeddings(&eligible, text_updated_assets, embedded_assets)
                .await?;
        }
        Ok(())
    }

    async fn snapshot_applied(&self) -> Result<(), DomainError> {
        if !(self.allow_peer_assets)() {
            return Ok(());
        }
        if !(self.ocr_enabled)() && !(self.embeddings_enabled)() {
            return Ok(());
        }
        if self.has_pending_reindex().await? {
            return Ok(());
        }
        self.jobs
            .enqueue(
                JobType::Reindex,
                SNAPSHOT_REINDEX_PRIORITY,
                details! {"missing_only" => true},
                EnqueueOptions::default(),
            )
            .await?;
        Ok(())
    }

    async fn schedule_ocr(
        &self,
        eligible: &[Asset],
        touched_assets: &HashSet<String>,
        preview_assets: &HashSet<String>,
    ) -> Result<(), DomainError> {
        let ocr_candidates: Vec<&Asset> = eligible
            .iter()
            .filter(|asset| {
                asset.kind == AssetKind::Image
                    && (touched_assets.contains(&asset.id) || preview_assets.contains(&asset.id))
            })
            .collect();
        if ocr_candidates.is_empty() {
            return Ok(());
        }
        let ids: Vec<String> = ocr_candidates.iter().map(|asset| asset.id.clone()).collect();
        let ocr_done = self.ocr_status.assets_with_ocr_completed(&ids).await?;
        let ocr_types = HashSet::from([JobType::Ocr]);
        for asset in ocr_candidates {
            if ocr_done.contains(&asset.id) {
                continue;
            }
            if self
                .blob_refs
                .latest_for_asset(&asset.id, BlobKind::Preview)
                .await?
                .is_none()
            {
                continue;
            }
            if self.active.has_active(&asset.id, &ocr_types, None).await? {
                continue;
            }
            self.jobs
                .enqueue(
                    JobType::Ocr,
                    JobPriority::Ocr as i64,
                    details! {"asset_id" => asset.id},
                    EnqueueOptions {
                        asset_id: Some(asset.id.clone()),
                        ..EnqueueOptions::default()
                    },
                )
                .await?;
        }
        Ok(())
    }

    async fn schedule_embeddings(
        &self,
        eligible: &[Asset],
        text_updated_assets: &HashSet<String>,
        embedded_assets: &HashSet<String>,
    ) -> Result<(), DomainError> {
        let space_id = self.resolve_space_id().await?;
        if let Some(provider) = &self.options.embeddings_provider
            && provider().trim().to_lowercase() == "managed"
            && space_id.is_none()
        {
            return Ok(());
        }
        let already_embedded = match (&space_id, &self.options.vectors) {
            (Some(space_id), Some(vectors)) => {
                let ids: Vec<String> = eligible.iter().map(|asset| asset.id.clone()).collect();
                vectors.assets_with_vectors(space_id, &ids).await?
            }
            _ => HashSet::new(),
        };
        let embedding_types = HashSet::from([JobType::Embedding]);
        for asset in eligible {
            let needs_embedding = !already_embedded.contains(&asset.id)
                || (text_updated_assets.contains(&asset.id) && !embedded_assets.contains(&asset.id));
            if !needs_embedding {
                continue;
            }
            if self.active.has_active(&asset.id, &embedding_types, None).await? {
                continue;
            }
            self.jobs
                .enqueue(
                    JobType::Embedding,
                    JobPriority::Embedding as i64,
                    embedding_payload(&asset.id, space_id.as_deref()),
                    EnqueueOptions {
                        asset_id: Some(asset.id.clone()),
                        ..EnqueueOptions::default()
                    },
                )
                .await?;
        }
        Ok(())
    }

    async fn resolve_space_id(&self) -> Result<Option<String>, DomainError> {
        if let Some(spaces) = &self.options.spaces
            && let Some(space_id) = spaces.active_space_id().await?
        {
            return Ok(Some(space_id));
        }
        if let Some(fallback) = &self.options.active_space_fallback {
            return fallback().await;
        }
        Ok(None)
    }

    async fn has_pending_reindex(&self) -> Result<bool, DomainError> {
        let Some(backlog) = &self.options.backlog else {
            return Ok(false);
        };
        let backlog = backlog
            .backlog(ClaimOptions {
                types: Some(HashSet::from([JobType::Reindex])),
                deferral: None,
            })
            .await?;
        Ok(backlog.remaining() > 0)
    }
}

#[async_trait]
impl SyncIndexTriggerPort for SyncPeerIndexingTrigger {
    async fn on_batch_applied(
        &self,
        touched_assets: &HashSet<String>,
        preview_assets: &HashSet<String>,
        text_updated_assets: &HashSet<String>,
        embedded_assets: &HashSet<String>,
    ) -> Result<(), DomainError> {
        self.batch_applied(touched_assets, preview_assets, text_updated_assets, embedded_assets)
            .await
    }

    async fn on_snapshot_applied(&self) -> Result<(), DomainError> {
        self.snapshot_applied().await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::indexing::flag;
    use crate::indexing::reindex::tests::{Spaces, Vectors};
    use crate::media::test_support::{
        FakeBlobRefs, FakeJobs, FakeOcrStatus, FakeSourceKinds, make_peer_asset, make_ref,
    };
    use bento_domain::asset_sources::AssetSourceKind;
    use bento_domain::assets::ProcessingState;
    use bento_domain::storage::StorageBackend;
    use parking_lot::Mutex;

    const SPACE: &str = "model-a@aaaaaaa/512";

    struct Assets(Vec<Asset>);

    #[async_trait]
    impl PeerAssetsLookupPort for Assets {
        async fn get_many(&self, asset_ids: &[String]) -> Result<HashMap<String, Asset>, DomainError> {
            Ok(self
                .0
                .iter()
                .filter(|asset| asset_ids.contains(&asset.id))
                .map(|a| (a.id.clone(), a.clone()))
                .collect())
        }
    }

    struct Setup {
        assets: Vec<Asset>,
        kinds: Vec<(&'static str, AssetSourceKind)>,
        ocr_done: Vec<&'static str>,
        previews: bool,
        embedded: Vec<&'static str>,
        allow_peer: bool,
    }

    fn trigger(setup: Setup, jobs: &Arc<FakeJobs>) -> SyncPeerIndexingTrigger {
        let kinds = FakeSourceKinds::default();
        for (asset_id, kind) in setup.kinds {
            kinds.kinds.lock().entry(asset_id.to_string()).or_default().insert(kind);
        }
        let status = FakeOcrStatus::default();
        status
            .done
            .lock()
            .extend(setup.ocr_done.iter().map(|id| id.to_string()));
        let refs = if setup.previews {
            FakeBlobRefs::with(vec![make_ref(
                "prev",
                None,
                BlobKind::Preview,
                StorageBackend::Telegram,
            )])
        } else {
            FakeBlobRefs::default()
        };
        let vectors = Vectors(Mutex::new(HashMap::from([(
            SPACE.to_string(),
            setup.embedded.iter().map(|id| id.to_string()).collect(),
        )])));
        SyncPeerIndexingTrigger::new(
            Arc::new(Assets(setup.assets)),
            Arc::new(kinds),
            Arc::new(status),
            Arc::new(refs),
            jobs.clone(),
            jobs.clone(),
            flag(setup.allow_peer),
            flag(true),
            flag(true),
            SyncPeerIndexingOptions {
                spaces: Some(Arc::new(Spaces(Some(SPACE.to_string())))),
                vectors: Some(Arc::new(vectors)),
                backlog: Some(jobs.clone()),
                ..Default::default()
            },
        )
    }

    fn set(ids: &[&str]) -> HashSet<String> {
        ids.iter().map(|id| id.to_string()).collect()
    }

    fn image(id: &str) -> Asset {
        make_peer_asset(id, AssetKind::Image, ProcessingState::Indexed)
    }

    #[tokio::test]
    async fn new_peer_image_with_preview_queues_ocr_and_embedding() {
        let jobs = Arc::new(FakeJobs::default());
        let trigger = trigger(
            Setup {
                assets: vec![image("peer_img_1")],
                kinds: vec![("peer_img_1", AssetSourceKind::PhoneFolder)],
                ocr_done: vec![],
                previews: true,
                embedded: vec![],
                allow_peer: true,
            },
            &jobs,
        );
        trigger
            .on_batch_applied(&set(&["peer_img_1"]), &set(&["peer_img_1"]), &set(&[]), &set(&[]))
            .await
            .unwrap();

        assert_eq!(
            jobs.calls(),
            vec![
                (
                    JobType::Ocr,
                    details! {"asset_id" => "peer_img_1"},
                    Some("peer_img_1".to_string())
                ),
                (
                    JobType::Embedding,
                    details! {"asset_id" => "peer_img_1", "space_id" => SPACE},
                    Some("peer_img_1".to_string())
                ),
            ]
        );
        let priorities: Vec<i64> = jobs.queued.lock().iter().map(|job| job.priority).collect();
        assert_eq!(priorities, vec![JobPriority::Ocr as i64, JobPriority::Embedding as i64]);
    }

    #[tokio::test]
    async fn completed_ocr_queues_embedding_only_and_delayed_ocr_requeues_it() {
        let jobs = Arc::new(FakeJobs::default());
        let done = trigger(
            Setup {
                assets: vec![image("img")],
                kinds: vec![("img", AssetSourceKind::PhoneFolder)],
                ocr_done: vec!["img"],
                previews: true,
                embedded: vec![],
                allow_peer: true,
            },
            &jobs,
        );
        done.on_batch_applied(&set(&["img"]), &set(&["img"]), &set(&[]), &set(&[]))
            .await
            .unwrap();
        assert_eq!(
            jobs.calls().iter().map(|call| call.0).collect::<Vec<_>>(),
            vec![JobType::Embedding]
        );

        let delayed_jobs = Arc::new(FakeJobs::default());
        let delayed = trigger(
            Setup {
                assets: vec![image("img")],
                kinds: vec![("img", AssetSourceKind::PhoneFolder)],
                ocr_done: vec!["img"],
                previews: true,
                embedded: vec!["img"],
                allow_peer: true,
            },
            &delayed_jobs,
        );
        delayed
            .on_batch_applied(&set(&[]), &set(&[]), &set(&["img"]), &set(&[]))
            .await
            .unwrap();
        assert_eq!(
            delayed_jobs.calls(),
            vec![(
                JobType::Embedding,
                details! {"asset_id" => "img", "space_id" => SPACE},
                Some("img".to_string())
            )]
        );

        let synced_jobs = Arc::new(FakeJobs::default());
        let synced = trigger(
            Setup {
                assets: vec![image("img")],
                kinds: vec![("img", AssetSourceKind::PhoneFolder)],
                ocr_done: vec!["img"],
                previews: true,
                embedded: vec!["img"],
                allow_peer: true,
            },
            &synced_jobs,
        );
        synced
            .on_batch_applied(&set(&["img"]), &set(&["img"]), &set(&["img"]), &set(&["img"]))
            .await
            .unwrap();
        assert!(synced_jobs.calls().is_empty());
    }

    #[tokio::test]
    async fn disabled_or_telegram_only_enqueues_nothing() {
        let jobs = Arc::new(FakeJobs::default());
        let disabled = trigger(
            Setup {
                assets: vec![image("phone")],
                kinds: vec![("phone", AssetSourceKind::PhoneFolder)],
                ocr_done: vec![],
                previews: true,
                embedded: vec![],
                allow_peer: false,
            },
            &jobs,
        );
        disabled
            .on_batch_applied(&set(&["phone"]), &set(&["phone"]), &set(&["phone"]), &set(&[]))
            .await
            .unwrap();
        assert!(jobs.calls().is_empty());

        let tg = trigger(
            Setup {
                assets: vec![image("tg"), image("no_src")],
                kinds: vec![("tg", AssetSourceKind::Telegram)],
                ocr_done: vec![],
                previews: true,
                embedded: vec![],
                allow_peer: true,
            },
            &jobs,
        );
        let ids = set(&["tg", "no_src"]);
        tg.on_batch_applied(&ids, &ids, &ids, &set(&[])).await.unwrap();
        assert!(jobs.calls().is_empty());
    }

    #[tokio::test]
    async fn snapshot_applied_enqueues_a_single_deduplicated_reindex() {
        let jobs = Arc::new(FakeJobs::default());
        let setup = || Setup {
            assets: vec![],
            kinds: vec![],
            ocr_done: vec![],
            previews: false,
            embedded: vec![],
            allow_peer: true,
        };
        let enabled = trigger(setup(), &jobs);
        enabled.on_snapshot_applied().await.unwrap();
        enabled.on_snapshot_applied().await.unwrap();
        assert_eq!(
            jobs.calls(),
            vec![(JobType::Reindex, details! {"missing_only" => true}, None)]
        );
        assert_eq!(jobs.queued.lock()[0].priority, SNAPSHOT_REINDEX_PRIORITY);

        let disabled_jobs = Arc::new(FakeJobs::default());
        let disabled = trigger(
            Setup {
                allow_peer: false,
                ..setup()
            },
            &disabled_jobs,
        );
        disabled.on_snapshot_applied().await.unwrap();
        assert!(disabled_jobs.calls().is_empty());
    }
}

#[cfg(test)]
#[path = "peer_ocr_embedding_tests.rs"]
mod peer_ocr_embedding_tests;
