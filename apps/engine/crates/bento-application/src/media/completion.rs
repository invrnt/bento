//! Settle an asset's processing state once no thumbnail, OCR, or embedding work is left for it.
//!
//! Without this, assets with nothing (more) to process would keep showing "Indexando": a text file with AI indexing
//! off never leaves `blob_stored`, a photo stops at `thumbnail_ready`. Peers receive every asset as `indexed`, so the
//! uploading device must end there too.

use std::collections::HashSet;
use std::sync::Arc;

use bento_domain::assets::Asset;
use bento_domain::errors::DomainError;
use bento_domain::jobs::JobType;
use bento_ports::jobs::ActiveJobsPort;
use bento_ports::repositories::{AssetRepositoryPort, ClockPort};

pub const PROCESSING_JOB_TYPES: [JobType; 7] = [
    JobType::Thumbnail,
    JobType::PdfThumbnail,
    JobType::VideoThumbnail,
    JobType::Metadata,
    JobType::Ocr,
    JobType::Embedding,
    JobType::TextExtract,
];

/// `PROCESSING_JOB_TYPES` as the set `ActiveJobsPort::has_active` takes.
pub fn processing_job_types() -> HashSet<JobType> {
    PROCESSING_JOB_TYPES.iter().cloned().collect()
}

/// Stores the processing state of `asset` and nothing else: the stored asset may have changed since a job read it.
/// `asset_not_found` when it was purged meanwhile.
pub(crate) async fn store_processing_state(assets: &dyn AssetRepositoryPort, asset: &Asset) -> Result<(), DomainError> {
    let exists = assets
        .advance_processing_state(&asset.id, asset.processing_state, asset.updated_at)
        .await?;
    if exists {
        Ok(())
    } else {
        Err(DomainError::asset_not_found(asset.id.clone()))
    }
}

pub struct ProcessingCompletionService {
    assets: Arc<dyn AssetRepositoryPort>,
    jobs: Arc<dyn ActiveJobsPort>,
    clock: Arc<dyn ClockPort>,
}

impl ProcessingCompletionService {
    pub fn new(assets: Arc<dyn AssetRepositoryPort>, jobs: Arc<dyn ActiveJobsPort>, clock: Arc<dyn ClockPort>) -> Self {
        Self { assets, jobs, clock }
    }

    /// Call when a processing job of the asset finished (`failed`: for good). No-op while other work is left.
    pub async fn settle(
        &self,
        asset_id: &str,
        finished_job_id: Option<&str>,
        failed: bool,
    ) -> Result<Option<Asset>, DomainError> {
        let Some(asset) = self.assets.get(asset_id).await? else {
            return Ok(None);
        };
        if self
            .jobs
            .has_active(&asset.id, &processing_job_types(), finished_job_id)
            .await?
        {
            return Ok(Some(asset));
        }
        let settled = asset.finish_processing(self.clock.now(), failed);
        if settled != asset {
            // Only the state: the asset may have changed, or been purged, since it was read.
            let exists = self
                .assets
                .advance_processing_state(&settled.id, settled.processing_state, settled.updated_at)
                .await?;
            if !exists {
                return Ok(None);
            }
        }
        Ok(Some(settled))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::media::test_support::{FakeAssets, FakeClock, FakeJobs, make_asset};
    use async_trait::async_trait;
    use bento_domain::assets::{AssetKind, ProcessingState};

    /// No job is left, and someone edits the asset (or it is purged) while that is being checked.
    struct EditingJobs {
        assets: Arc<FakeAssets>,
        purge: bool,
    }

    #[async_trait]
    impl ActiveJobsPort for EditingJobs {
        async fn has_active(
            &self,
            asset_id: &str,
            _types: &HashSet<JobType>,
            _exclude_job_id: Option<&str>,
        ) -> Result<bool, DomainError> {
            if self.purge {
                self.assets.purge(asset_id);
            } else {
                self.assets.edit_by_user(asset_id);
            }
            Ok(false)
        }
    }

    #[tokio::test]
    async fn settling_keeps_changes_made_meanwhile_and_never_recreates_a_purged_asset() {
        for purge in [false, true] {
            let asset = make_asset("asset_1", AssetKind::Image, ProcessingState::ThumbnailReady);
            let assets = Arc::new(FakeAssets::with(vec![asset]));
            let jobs = Arc::new(EditingJobs {
                assets: assets.clone(),
                purge,
            });
            let service = ProcessingCompletionService::new(assets.clone(), jobs, Arc::new(FakeClock::default()));

            let settled = service.settle("asset_1", None, false).await.unwrap();

            if purge {
                assert_eq!(assets.current("asset_1"), None);
                assert_eq!(settled, None);
            } else {
                assets.assert_edit_survived("asset_1");
                assert_eq!(
                    assets.current("asset_1").unwrap().processing_state,
                    ProcessingState::Indexed
                );
            }
        }
    }

    #[tokio::test]
    async fn settles_to_indexed_once_no_processing_job_is_left() {
        let asset = make_asset("asset_1", AssetKind::Document, ProcessingState::BlobStored);
        let assets = Arc::new(FakeAssets::with(vec![asset]));
        let jobs = Arc::new(FakeJobs::default());
        let service = ProcessingCompletionService::new(assets.clone(), jobs.clone(), Arc::new(FakeClock::default()));

        let settled = service.settle("asset_1", None, false).await.unwrap().unwrap();

        assert_eq!(settled.processing_state, ProcessingState::Indexed);
        assert_eq!(assets.saved().len(), 1);
    }

    #[tokio::test]
    async fn waits_while_other_processing_work_is_active() {
        let asset = make_asset("asset_1", AssetKind::Image, ProcessingState::ThumbnailReady);
        let assets = Arc::new(FakeAssets::with(vec![asset]));
        let jobs = Arc::new(FakeJobs::default());
        jobs.busy.lock().insert(JobType::Ocr);
        let service = ProcessingCompletionService::new(assets.clone(), jobs, Arc::new(FakeClock::default()));

        let unchanged = service.settle("asset_1", Some("job_1"), false).await.unwrap().unwrap();

        assert_eq!(unchanged.processing_state, ProcessingState::ThumbnailReady);
        assert!(assets.saved().is_empty());
    }

    #[tokio::test]
    async fn a_failed_step_settles_to_failed_partial_and_unknown_assets_are_ignored() {
        let asset = make_asset("asset_1", AssetKind::Image, ProcessingState::ThumbnailReady);
        let assets = Arc::new(FakeAssets::with(vec![asset]));
        let service = ProcessingCompletionService::new(
            assets.clone(),
            Arc::new(FakeJobs::default()),
            Arc::new(FakeClock::default()),
        );

        let settled = service.settle("asset_1", None, true).await.unwrap().unwrap();
        assert_eq!(settled.processing_state, ProcessingState::FailedPartial);
        assert!(service.settle("missing", None, false).await.unwrap().is_none());
    }
}
