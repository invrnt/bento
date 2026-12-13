//! Desktop/CLI `PlaybackSourcePort` (`docs/architecture/video-playback-copies.md` §3): the original's local blob or
//! its cached copy, resolved without fetching anything.

use std::path::PathBuf;
use std::sync::Arc;

use async_trait::async_trait;

use bento_domain::assets::Asset;
use bento_domain::errors::{DomainError, STORAGE_UNAVAILABLE, VALIDATION_FAILED};
use bento_domain::security::EncryptionMode;
use bento_domain::storage::{BlobKind, StorageBackend};
use bento_ports::media::{BlobPathResolverPort, BlobRefCatalogPort};
use bento_ports::playback::{PlaybackSource, PlaybackSourcePort};

#[derive(Clone)]
pub struct LocalPlaybackSource {
    blob_refs: Arc<dyn BlobRefCatalogPort>,
    resolver: Arc<dyn BlobPathResolverPort>,
}

impl LocalPlaybackSource {
    pub fn new(blob_refs: Arc<dyn BlobRefCatalogPort>, resolver: Arc<dyn BlobPathResolverPort>) -> Self {
        Self { blob_refs, resolver }
    }

    /// The readable local file of the asset's latest original, or None when only a remote copy exists.
    pub async fn resolve_path(&self, asset: &Asset) -> Result<Option<PathBuf>, DomainError> {
        let Some(original) = self.blob_refs.latest_for_asset(&asset.id, BlobKind::Original).await? else {
            return Ok(None);
        };
        // A local blob stored encrypted is not readable as a video; remote refs resolve to plaintext cached copies.
        if original.backend == StorageBackend::Local && original.encryption.mode != EncryptionMode::None {
            return Ok(None);
        }
        let resolver = Arc::clone(&self.resolver);
        tokio::task::spawn_blocking(move || match resolver.resolve(&original) {
            Ok(path) => Ok(path.is_file().then_some(path)),
            Err(error) if error.is(STORAGE_UNAVAILABLE) || error.is(VALIDATION_FAILED) => Ok(None),
            Err(error) => Err(error),
        })
        .await
        .map_err(|_| DomainError::simple(STORAGE_UNAVAILABLE, "the source lookup was interrupted"))?
    }
}

#[async_trait]
impl PlaybackSourcePort for LocalPlaybackSource {
    async fn resolve(&self, asset: &Asset) -> Result<Option<PlaybackSource>, DomainError> {
        Ok(self.resolve_path(asset).await?.map(PlaybackSource::Path))
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use bento_domain::assets::{AssetKind, AssetMetadata, AssetMode, ProcessingState};
    use bento_domain::storage::BlobRef;
    use parking_lot::Mutex;

    use super::*;

    #[derive(Default)]
    struct Refs(Mutex<Vec<BlobRef>>);

    #[async_trait]
    impl BlobRefCatalogPort for Refs {
        async fn add(&self, blob_ref: &BlobRef) -> Result<(), DomainError> {
            self.0.lock().push(blob_ref.clone());
            Ok(())
        }

        async fn latest_for_asset(&self, asset_id: &str, kind: BlobKind) -> Result<Option<BlobRef>, DomainError> {
            Ok(self
                .0
                .lock()
                .iter()
                .rev()
                .find(|blob| blob.asset_id.as_deref() == Some(asset_id) && blob.kind == kind)
                .cloned())
        }
    }

    /// Local refs live under `root`; Telegram refs resolve only when `cached` holds their id.
    struct Resolver {
        root: PathBuf,
        cached: Option<String>,
        broken: bool,
    }

    impl BlobPathResolverPort for Resolver {
        fn resolve(&self, blob_ref: &BlobRef) -> Result<PathBuf, DomainError> {
            if self.broken {
                return Err(DomainError::simple("database_error", "locked"));
            }
            match blob_ref.backend {
                StorageBackend::Local => Ok(self.root.join(&blob_ref.object_key)),
                _ if self.cached.as_deref() == Some(blob_ref.id.as_str()) => {
                    Ok(self.root.join("cache").join(&blob_ref.id))
                }
                _ => Err(DomainError::storage_unavailable(blob_ref.backend.as_str())),
            }
        }
    }

    fn video() -> Asset {
        let now = chrono::Utc::now();
        Asset::new(
            "asset_1",
            AssetKind::Video,
            AssetMode::Photos,
            None,
            "clip.mp4",
            AssetMetadata::unchecked("clip.mp4", "video/mp4", 3, "a".repeat(64)),
            ProcessingState::Created,
            false,
            now,
            now,
        )
        .unwrap()
    }

    fn blob(id: &str, backend: StorageBackend, kind: BlobKind, object_key: &str) -> BlobRef {
        BlobRef::new(id, Some("asset_1".into()), backend, kind, object_key, 3).unwrap()
    }

    fn source(root: &Path, refs: Arc<Refs>, cached: Option<&str>, broken: bool) -> LocalPlaybackSource {
        LocalPlaybackSource::new(
            refs,
            Arc::new(Resolver {
                root: root.to_path_buf(),
                cached: cached.map(str::to_string),
                broken,
            }),
        )
    }

    #[tokio::test]
    async fn the_local_original_is_the_source() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("original")).unwrap();
        std::fs::write(dir.path().join("original/clip.mp4"), b"mp4").unwrap();
        let refs = Arc::new(Refs::default());
        refs.add(&blob(
            "b_prev",
            StorageBackend::Local,
            BlobKind::Preview,
            "preview/p.jpg",
        ))
        .await
        .unwrap();
        refs.add(&blob(
            "b_orig",
            StorageBackend::Local,
            BlobKind::Original,
            "original/clip.mp4",
        ))
        .await
        .unwrap();

        let resolved = source(dir.path(), refs, None, false).resolve(&video()).await.unwrap();
        assert_eq!(
            resolved,
            Some(PlaybackSource::Path(dir.path().join("original/clip.mp4")))
        );
    }

    #[tokio::test]
    async fn a_cached_remote_original_is_a_source_and_an_uncached_one_is_not() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("cache")).unwrap();
        std::fs::write(dir.path().join("cache/tg_1"), b"mp4").unwrap();
        let refs = Arc::new(Refs::default());
        refs.add(&blob("tg_1", StorageBackend::Telegram, BlobKind::Original, "tg/1"))
            .await
            .unwrap();

        let cached = source(dir.path(), refs.clone(), Some("tg_1"), false);
        assert_eq!(
            cached.resolve(&video()).await.unwrap(),
            Some(PlaybackSource::Path(dir.path().join("cache/tg_1")))
        );
        let remote_only = source(dir.path(), refs, None, false);
        assert_eq!(remote_only.resolve(&video()).await.unwrap(), None);
    }

    #[tokio::test]
    async fn missing_files_and_assets_without_an_original_have_no_source() {
        let dir = tempfile::tempdir().unwrap();
        let refs = Arc::new(Refs::default());
        assert_eq!(
            source(dir.path(), refs.clone(), None, false)
                .resolve(&video())
                .await
                .unwrap(),
            None
        );

        refs.add(&blob(
            "b_orig",
            StorageBackend::Local,
            BlobKind::Original,
            "original/evicted.mp4",
        ))
        .await
        .unwrap();
        assert_eq!(
            source(dir.path(), refs.clone(), None, false)
                .resolve(&video())
                .await
                .unwrap(),
            None
        );

        let error = source(dir.path(), refs, None, true)
            .resolve(&video())
            .await
            .unwrap_err();
        assert_eq!(error.code, "database_error", "other failures are not hidden");
    }
}
