use std::path::{Path, PathBuf};
use std::sync::Arc;

use async_trait::async_trait;

use bento_domain::assets::{Asset, AssetKind, AssetMetadata, ProcessingState};
use bento_domain::details;
use bento_domain::errors::DomainError;
use bento_domain::manifest::{ManifestEntityType, ManifestEventType};
use bento_domain::storage::{BlobKind, BlobRef};
use bento_ports::blob_store::{BlobStorePort, StoreOptions};
use bento_ports::manifest::ManifestJournalPort;
use bento_ports::media::GeneratedMediaFile;
use bento_ports::repositories::{AssetRepositoryPort, ClockPort};

use crate::media::completion::store_processing_state;

pub use bento_ports::media::{BlobRefCatalogPort, MediaGeneratorPort, ThumbnailCatalogPort};

pub use bento_ports::media::BlobPathResolverPort;

/// A local plaintext path lent by `BlobSourceMaterializerPort::materialize`.
///
/// The optional guard (a cache lease, a temporary download) is released when this value is dropped, which is
/// the end of the borrow.
pub struct MaterializedPath {
    pub path: PathBuf,
    guard: Option<Box<dyn Send + Sync>>,
}

impl MaterializedPath {
    pub fn new(path: PathBuf) -> Self {
        Self { path, guard: None }
    }

    /// `guard` is dropped together with this value.
    pub fn with_guard(path: PathBuf, guard: Box<dyn Send + Sync>) -> Self {
        Self {
            path,
            guard: Some(guard),
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl std::fmt::Debug for MaterializedPath {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MaterializedPath").field("path", &self.path).finish()
    }
}

#[async_trait]
pub trait BlobSourceMaterializerPort: Send + Sync {
    /// A local plaintext copy of the blob (served from the cache or downloaded), valid while the result lives.
    async fn materialize(&self, blob_ref: &BlobRef) -> Result<MaterializedPath, DomainError>;
}

#[async_trait]
pub trait RemoteUploadSchedulerPort: Send + Sync {
    async fn schedule_many(&self, blob_refs: &[BlobRef]) -> Result<i64, DomainError>;
}

pub struct MediaProcessingService {
    assets: Arc<dyn AssetRepositoryPort>,
    blob_refs: Arc<dyn BlobRefCatalogPort>,
    thumbnails: Arc<dyn ThumbnailCatalogPort>,
    blob_store: Arc<dyn BlobStorePort>,
    materializer: Arc<dyn BlobSourceMaterializerPort>,
    generator: Arc<dyn MediaGeneratorPort>,
    manifest: Arc<dyn ManifestJournalPort>,
    clock: Arc<dyn ClockPort>,
    remote_uploads: Option<Arc<dyn RemoteUploadSchedulerPort>>,
}

impl MediaProcessingService {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        assets: Arc<dyn AssetRepositoryPort>,
        blob_refs: Arc<dyn BlobRefCatalogPort>,
        thumbnails: Arc<dyn ThumbnailCatalogPort>,
        blob_store: Arc<dyn BlobStorePort>,
        materializer: Arc<dyn BlobSourceMaterializerPort>,
        generator: Arc<dyn MediaGeneratorPort>,
        manifest: Arc<dyn ManifestJournalPort>,
        clock: Arc<dyn ClockPort>,
        remote_uploads: Option<Arc<dyn RemoteUploadSchedulerPort>>,
    ) -> Self {
        Self {
            assets,
            blob_refs,
            thumbnails,
            blob_store,
            materializer,
            generator,
            manifest,
            clock,
            remote_uploads,
        }
    }

    pub async fn process_asset_media(&self, asset_id: &str) -> Result<Vec<BlobRef>, DomainError> {
        let Some(mut asset) = self.assets.get(asset_id).await? else {
            return Err(DomainError::asset_not_found(asset_id));
        };
        let Some(original_ref) = self.blob_refs.latest_for_asset(&asset.id, BlobKind::Original).await? else {
            return Err(DomainError::asset_not_found(asset_id));
        };
        if !matches!(asset.kind, AssetKind::Image | AssetKind::Pdf | AssetKind::Video) {
            return Ok(Vec::new());
        }

        let generated_files = {
            let source = self.materializer.materialize(&original_ref).await?;
            self.generator.generate(&asset, source.path()).await?
        };
        let mut stored_refs: Vec<BlobRef> = Vec::new();
        let mut thumbnail_ready = asset.processing_state != ProcessingState::ThumbnailPending;
        let outcome = self
            .store_generated(&mut asset, &generated_files, &mut stored_refs, &mut thumbnail_ready)
            .await;
        let cleanup = self.generator.cleanup(&generated_files).await;
        outcome?;
        cleanup?;

        if let Some(remote_uploads) = &self.remote_uploads
            && !stored_refs.is_empty()
        {
            remote_uploads.schedule_many(&stored_refs).await?;
        }
        Ok(stored_refs)
    }

    async fn store_generated(
        &self,
        asset: &mut Asset,
        generated_files: &[GeneratedMediaFile],
        stored_refs: &mut Vec<BlobRef>,
        thumbnail_ready: &mut bool,
    ) -> Result<(), DomainError> {
        for generated in generated_files {
            let mut metadata: AssetMetadata = crate::storage_pipeline::plain_asset_metadata(
                &generated.filename,
                &generated.mime_type,
                generated.size_bytes,
                &generated.sha256,
            );
            metadata.taken_at = asset.metadata.taken_at;
            metadata.exif = asset.metadata.exif.clone();
            let source_ref = generated.path.to_string_lossy().into_owned();
            let blob_ref = self
                .blob_store
                .store(
                    &source_ref,
                    Some(&asset.id),
                    generated.kind,
                    &metadata,
                    StoreOptions {
                        space_id: asset.space_id.clone(),
                        ..StoreOptions::default()
                    },
                )
                .await?;
            if generated.kind == BlobKind::Thumbnail {
                self.thumbnails
                    .add(&asset.id, &blob_ref, generated.width, generated.height)
                    .await?;
                self.manifest
                    .append(
                        ManifestEventType::ThumbnailCreated,
                        ManifestEntityType::Blob,
                        &blob_ref.id,
                        details! {"asset_id" => asset.id, "width" => generated.width, "height" => generated.height},
                    )
                    .await?;
                if !*thumbnail_ready {
                    *asset = asset.transition_to(ProcessingState::ThumbnailReady, self.clock.now())?;
                    // Only the state (and below, the thumbhash): the asset may have changed since it was read.
                    store_processing_state(self.assets.as_ref(), asset).await?;
                    *thumbnail_ready = true;
                }
                if let Some(thumbhash) = &generated.thumbhash
                    && !thumbhash.is_empty()
                    && asset.metadata.thumbhash.as_deref() != Some(thumbhash.as_str())
                {
                    *asset = self.save_thumbhash(asset, thumbhash).await?;
                }
            } else if generated.kind == BlobKind::Preview {
                self.blob_refs.add(&blob_ref).await?;
                self.manifest
                    .append(
                        ManifestEventType::BlobStored,
                        ManifestEntityType::Blob,
                        &blob_ref.id,
                        details! {"asset_id" => asset.id, "kind" => blob_ref.kind.as_str()},
                    )
                    .await?;
            }
            stored_refs.push(blob_ref);
        }
        Ok(())
    }

    async fn save_thumbhash(&self, asset: &Asset, thumbhash: &str) -> Result<Asset, DomainError> {
        let mut updated = asset.clone();
        updated.metadata.thumbhash = Some(thumbhash.to_string());
        updated.updated_at = self.clock.now();
        let exists = self
            .assets
            .set_thumbhash(&updated.id, thumbhash, updated.updated_at)
            .await?;
        if !exists {
            return Err(DomainError::asset_not_found(updated.id));
        }
        self.manifest
            .append(
                ManifestEventType::AssetUpdated,
                ManifestEntityType::Asset,
                &updated.id,
                details! {"thumbhash" => thumbhash},
            )
            .await?;
        Ok(updated)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::media::test_support::{
        FakeAssets, FakeBlobStore, FakeClock, FakeManifest, Meanwhile, make_asset, make_ref,
    };
    use bento_domain::storage::StorageBackend;
    use parking_lot::Mutex;

    struct Refs {
        added: Mutex<Vec<BlobRef>>,
    }

    #[async_trait]
    impl BlobRefCatalogPort for Refs {
        async fn add(&self, blob_ref: &BlobRef) -> Result<(), DomainError> {
            self.added.lock().push(blob_ref.clone());
            Ok(())
        }

        async fn latest_for_asset(&self, asset_id: &str, kind: BlobKind) -> Result<Option<BlobRef>, DomainError> {
            Ok(Some(make_ref("orig", Some(asset_id), kind, StorageBackend::Local)))
        }
    }

    struct Thumbnails;

    #[async_trait]
    impl ThumbnailCatalogPort for Thumbnails {
        async fn add(&self, _: &str, _: &BlobRef, _: Option<i64>, _: Option<i64>) -> Result<(), DomainError> {
            Ok(())
        }
    }

    struct Materializer;

    #[async_trait]
    impl BlobSourceMaterializerPort for Materializer {
        async fn materialize(&self, _blob_ref: &BlobRef) -> Result<MaterializedPath, DomainError> {
            Ok(MaterializedPath::new(PathBuf::from("source.jpg")))
        }
    }

    struct Generator {
        files: Vec<GeneratedMediaFile>,
        cleaned: Mutex<usize>,
        meanwhile: Meanwhile,
    }

    #[async_trait]
    impl MediaGeneratorPort for Generator {
        async fn generate(&self, _: &Asset, _: &Path) -> Result<Vec<GeneratedMediaFile>, DomainError> {
            self.meanwhile.run();
            Ok(self.files.clone())
        }

        async fn cleanup(&self, generated: &[GeneratedMediaFile]) -> Result<(), DomainError> {
            *self.cleaned.lock() += generated.len();
            Ok(())
        }
    }

    struct Scheduler {
        scheduled: Mutex<Vec<BlobRef>>,
    }

    #[async_trait]
    impl RemoteUploadSchedulerPort for Scheduler {
        async fn schedule_many(&self, blob_refs: &[BlobRef]) -> Result<i64, DomainError> {
            self.scheduled.lock().extend_from_slice(blob_refs);
            Ok(blob_refs.len() as i64)
        }
    }

    fn generated(kind: BlobKind, thumbhash: Option<&str>) -> GeneratedMediaFile {
        GeneratedMediaFile {
            path: PathBuf::from(format!("{}.webp", kind.as_str())),
            kind,
            filename: format!("{}.webp", kind.as_str()),
            mime_type: "image/webp".into(),
            size_bytes: 5,
            sha256: "b".repeat(64),
            width: Some(256),
            height: Some(192),
            thumbhash: thumbhash.map(str::to_string),
        }
    }

    #[tokio::test]
    async fn thumbnail_marks_ready_saves_thumbhash_and_schedules_uploads() {
        let assets = Arc::new(FakeAssets::with(vec![make_asset(
            "asset_1",
            AssetKind::Image,
            ProcessingState::ThumbnailPending,
        )]));
        let refs = Arc::new(Refs {
            added: Mutex::new(Vec::new()),
        });
        let manifest = Arc::new(FakeManifest::default());
        let generator = Arc::new(Generator {
            files: vec![
                generated(BlobKind::Thumbnail, Some("aGFzaA==")),
                generated(BlobKind::Preview, None),
            ],
            cleaned: Mutex::new(0),
            meanwhile: Meanwhile::default(),
        });
        let scheduler = Arc::new(Scheduler {
            scheduled: Mutex::new(Vec::new()),
        });
        let store = Arc::new(FakeBlobStore::default());
        *store.local_refs.lock() = true;
        let service = MediaProcessingService::new(
            assets.clone(),
            refs.clone(),
            Arc::new(Thumbnails),
            store,
            Arc::new(Materializer),
            generator.clone(),
            manifest.clone(),
            Arc::new(FakeClock::default()),
            Some(scheduler.clone()),
        );

        let stored = service.process_asset_media("asset_1").await.unwrap();

        assert_eq!(stored.len(), 2);
        let asset = assets.current("asset_1").unwrap();
        assert_eq!(asset.processing_state, ProcessingState::ThumbnailReady);
        assert_eq!(asset.metadata.thumbhash.as_deref(), Some("aGFzaA=="));
        assert_eq!(
            manifest.types(),
            vec![
                ManifestEventType::ThumbnailCreated,
                ManifestEventType::AssetUpdated,
                ManifestEventType::BlobStored
            ]
        );
        assert_eq!(refs.added.lock().len(), 1);
        assert_eq!(*generator.cleaned.lock(), 2);
        assert_eq!(scheduler.scheduled.lock().len(), 2);
    }

    fn image_kit() -> (
        MediaProcessingService,
        Arc<FakeAssets>,
        Arc<Generator>,
        Arc<FakeManifest>,
    ) {
        let assets = Arc::new(FakeAssets::with(vec![make_asset(
            "asset_1",
            AssetKind::Image,
            ProcessingState::ThumbnailPending,
        )]));
        let generator = Arc::new(Generator {
            files: vec![generated(BlobKind::Thumbnail, Some("aGFzaA=="))],
            cleaned: Mutex::new(0),
            meanwhile: Meanwhile::default(),
        });
        let manifest = Arc::new(FakeManifest::default());
        let service = MediaProcessingService::new(
            assets.clone(),
            Arc::new(Refs {
                added: Mutex::new(Vec::new()),
            }),
            Arc::new(Thumbnails),
            Arc::new(FakeBlobStore::default()),
            Arc::new(Materializer),
            generator.clone(),
            manifest.clone(),
            Arc::new(FakeClock::default()),
            None,
        );
        (service, assets, generator, manifest)
    }

    #[tokio::test]
    async fn changes_made_while_thumbnails_are_generated_survive() {
        let (service, assets, generator, _) = image_kit();
        let edited = assets.clone();
        generator.meanwhile.set(move || edited.edit_by_user("asset_1"));

        service.process_asset_media("asset_1").await.unwrap();

        assets.assert_edit_survived("asset_1");
        let asset = assets.current("asset_1").unwrap();
        assert_eq!(asset.processing_state, ProcessingState::ThumbnailReady);
        assert_eq!(asset.metadata.thumbhash.as_deref(), Some("aGFzaA=="));
    }

    #[tokio::test]
    async fn an_asset_purged_while_thumbnails_are_generated_is_not_created_again() {
        let (service, assets, generator, manifest) = image_kit();
        let purged = assets.clone();
        generator.meanwhile.set(move || purged.purge("asset_1"));

        let result = service.process_asset_media("asset_1").await;

        assert_eq!(assets.current("asset_1"), None);
        assert_eq!(result.unwrap_err().code, "asset_not_found");
        assert_eq!(*generator.cleaned.lock(), 1);
        assert!(!manifest.types().contains(&ManifestEventType::AssetUpdated));
    }

    #[tokio::test]
    async fn an_unchanged_thumbhash_is_not_saved_again_and_documents_are_skipped() {
        let mut image = make_asset("asset_1", AssetKind::Image, ProcessingState::ThumbnailReady);
        image.metadata.thumbhash = Some("same".into());
        let assets = Arc::new(FakeAssets::with(vec![
            image,
            make_asset("doc", AssetKind::Document, ProcessingState::BlobStored),
        ]));
        let manifest = Arc::new(FakeManifest::default());
        let service = MediaProcessingService::new(
            assets.clone(),
            Arc::new(Refs {
                added: Mutex::new(Vec::new()),
            }),
            Arc::new(Thumbnails),
            Arc::new(FakeBlobStore::default()),
            Arc::new(Materializer),
            Arc::new(Generator {
                files: vec![generated(BlobKind::Thumbnail, Some("same"))],
                cleaned: Mutex::new(0),
                meanwhile: Meanwhile::default(),
            }),
            manifest.clone(),
            Arc::new(FakeClock::default()),
            None,
        );

        service.process_asset_media("asset_1").await.unwrap();
        assert_eq!(manifest.types(), vec![ManifestEventType::ThumbnailCreated]);
        assert!(assets.saved().is_empty());
        assert!(service.process_asset_media("doc").await.unwrap().is_empty());
        assert_eq!(
            service.process_asset_media("missing").await.unwrap_err().code,
            "asset_not_found"
        );
    }
}
