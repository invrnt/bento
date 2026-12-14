//! Android `PlaybackSourcePort` (`docs/architecture/video-playback-copies.md` §3): the MediaStore video that was
//! backed up (`backup_files.source_key` is its MediaStore id) while it is still on the phone, else the original's
//! local blob ([`LocalPlaybackSource`]). Nothing is downloaded.

use std::sync::Arc;

use async_trait::async_trait;

use bento_domain::assets::Asset;
use bento_domain::backup::{BackupFileState, BackupSourceKind};
use bento_domain::errors::DomainError;
use bento_ports::playback::{PlaybackSource, PlaybackSourcePort};

use crate::android::media_store::BridgeMediaLibrary;
use crate::db::Database;
use crate::media::playback_source::LocalPlaybackSource;

/// MediaStore URI of a video by id (the id is shared by every MediaStore collection).
pub const MEDIA_STORE_VIDEO_URI: &str = "content://media/external/video/media/";

pub struct AndroidPlaybackSource {
    database: Database,
    library: Arc<BridgeMediaLibrary>,
    fallback: LocalPlaybackSource,
}

impl AndroidPlaybackSource {
    pub fn new(database: Database, library: Arc<BridgeMediaLibrary>, fallback: LocalPlaybackSource) -> Self {
        Self {
            database,
            library,
            fallback,
        }
    }

    /// MediaStore ids this asset was backed up from, most recently updated first.
    async fn backed_up_media_ids(&self, asset_id: &str) -> Result<Vec<String>, DomainError> {
        let asset_id = asset_id.to_string();
        let keys: Vec<String> = self
            .database
            .with_conn_async(move |conn| {
                let mut statement = conn.prepare(
                    "SELECT backup_files.source_key FROM backup_files \
                     JOIN backup_sources ON backup_sources.id = backup_files.source_id \
                     WHERE backup_files.asset_id = ?1 AND backup_files.state = ?2 AND backup_sources.kind = ?3 \
                     AND backup_files.source_key IS NOT NULL \
                     ORDER BY backup_files.updated_at DESC",
                )?;
                let keys = statement
                    .query_map(
                        rusqlite::params![
                            asset_id,
                            BackupFileState::Done.as_str(),
                            BackupSourceKind::MediaStore.as_str()
                        ],
                        |row| row.get::<_, String>(0),
                    )?
                    .collect::<rusqlite::Result<Vec<_>>>()?;
                Ok(keys)
            })
            .await
            .map_err(DomainError::from)?;
        let mut ids: Vec<String> = Vec::new();
        for key in keys {
            let key = key.trim().to_string();
            if key.parse::<i64>().is_ok_and(|id| id > 0) && !ids.contains(&key) {
                ids.push(key);
            }
        }
        Ok(ids)
    }

    /// The `content://` URI of the backed-up MediaStore item still on the phone, if any.
    pub async fn media_store_uri(&self, asset: &Asset) -> Result<Option<String>, DomainError> {
        let ids = self.backed_up_media_ids(&asset.id).await?;
        if ids.is_empty() {
            return Ok(None);
        }
        let library = Arc::clone(&self.library);
        let lookup = ids.clone();
        let present = match tokio::task::spawn_blocking(move || library.existing(&lookup)).await {
            Ok(Ok(present)) => present,
            Ok(Err(error)) => {
                tracing::debug!(target: "bento.android.playback", "MediaStore check failed ({})", error.code);
                return Ok(None);
            }
            Err(_) => return Ok(None),
        };
        Ok(ids
            .into_iter()
            .find(|id| present.contains(id))
            .map(|id| format!("{MEDIA_STORE_VIDEO_URI}{id}")))
    }
}

#[async_trait]
impl PlaybackSourcePort for AndroidPlaybackSource {
    async fn resolve(&self, asset: &Asset) -> Result<Option<PlaybackSource>, DomainError> {
        if let Some(uri) = self.media_store_uri(asset).await? {
            return Ok(Some(PlaybackSource::ContentUri(uri)));
        }
        PlaybackSourcePort::resolve(&self.fallback, asset).await
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;
    use std::path::PathBuf;

    use bento_domain::assets::{AssetKind, AssetMetadata, AssetMode, ProcessingState};
    use bento_domain::storage::{BlobKind, BlobRef, StorageBackend};
    use bento_ports::media::{BlobPathResolverPort, BlobRefCatalogPort};
    use parking_lot::Mutex;
    use serde_json::json;

    use super::*;
    use crate::android::bridge::BridgeException;
    use crate::android::media_store::MediaStoreBridge;

    /// Only `exists` matters here; `present` lists the ids still on the phone.
    struct FakeMediaStore {
        present: Mutex<HashSet<i64>>,
        fail: bool,
        exists_calls: Mutex<Vec<String>>,
    }

    impl FakeMediaStore {
        fn new(present: &[i64]) -> Self {
            Self {
                present: Mutex::new(present.iter().copied().collect()),
                fail: false,
                exists_calls: Mutex::default(),
            }
        }
    }

    impl MediaStoreBridge for FakeMediaStore {
        fn access(&self) -> Result<String, BridgeException> {
            Ok(json!({"full": true, "partial": false, "location": false}).to_string())
        }

        fn buckets(&self) -> Result<String, BridgeException> {
            Ok("[]".into())
        }

        fn scan(&self, _: String, _: i64, _: i64) -> Result<String, BridgeException> {
            Ok(json!({"items": [], "next_after": null}).to_string())
        }

        fn media_changes(&self, since: i64) -> Result<String, BridgeException> {
            Ok(json!({"generation": since, "volume_version": "v1", "items": [], "deleted_ids": []}).to_string())
        }

        fn exists(&self, ids_json: String) -> Result<String, BridgeException> {
            self.exists_calls.lock().push(ids_json.clone());
            if self.fail {
                return Err(BridgeException::new("permission_denied", "no access"));
            }
            let ids: Vec<i64> = serde_json::from_str(&ids_json).map_err(|_| BridgeException::new("io", ""))?;
            let present = self.present.lock();
            Ok(json!(ids.into_iter().filter(|id| present.contains(id)).collect::<Vec<_>>()).to_string())
        }

        fn open_fd(&self, _: String, _: bool) -> Result<i64, BridgeException> {
            Err(BridgeException::new("unsupported", ""))
        }
    }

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

    struct Resolver(PathBuf);

    impl BlobPathResolverPort for Resolver {
        fn resolve(&self, blob_ref: &BlobRef) -> Result<PathBuf, DomainError> {
            Ok(self.0.join(&blob_ref.object_key))
        }
    }

    struct World {
        dir: tempfile::TempDir,
        database: Database,
        refs: Arc<Refs>,
    }

    impl World {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let database = Database::open(dir.path().join("bento.sqlite3")).unwrap();
            let now = "2026-12-01 10:00:00.000000";
            database
                .with_conn(|conn| {
                    conn.execute(
                        "INSERT INTO backup_sources (id, path, label, created_at, updated_at, kind, bucket_id) \
                         VALUES ('src_cam', 'media_store:cam', 'Camera', ?1, ?1, 'media_store', 'cam'), \
                         ('src_dir', '/home/me/Videos', 'Videos', ?1, ?1, 'folder', NULL)",
                        [now],
                    )?;
                    Ok(())
                })
                .unwrap();
            Self {
                dir,
                database,
                refs: Arc::new(Refs::default()),
            }
        }

        fn backed_up(&self, source_id: &str, name: &str, source_key: Option<&str>, state: &str, updated_at: &str) {
            let (name, source_id, source_key, state, updated_at) = (
                name.to_string(),
                source_id.to_string(),
                source_key.map(str::to_string),
                state.to_string(),
                updated_at.to_string(),
            );
            self.database
                .with_conn(move |conn| {
                    conn.execute(
                        "INSERT INTO backup_files (source_id, relative_path, size_bytes, mtime_ns, sha256, asset_id, \
                         state, updated_at, source_key) VALUES (?1, ?2, 100, 0, NULL, 'asset_1', ?3, ?4, ?5)",
                        rusqlite::params![source_id, name, state, updated_at, source_key],
                    )?;
                    Ok(())
                })
                .unwrap();
        }

        fn source(&self, store: Arc<FakeMediaStore>) -> AndroidPlaybackSource {
            let fallback =
                LocalPlaybackSource::new(self.refs.clone(), Arc::new(Resolver(self.dir.path().to_path_buf())));
            AndroidPlaybackSource::new(
                self.database.clone(),
                Arc::new(BridgeMediaLibrary::new(store)),
                fallback,
            )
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
            AssetMetadata::unchecked("clip.mp4", "video/mp4", 100, "a".repeat(64)),
            ProcessingState::Created,
            false,
            now,
            now,
        )
        .unwrap()
    }

    #[tokio::test]
    async fn the_backed_up_media_store_video_is_the_source_while_it_exists() {
        let world = World::new();
        world.backed_up("src_cam", "old.mp4", Some("7"), "done", "2026-12-01 10:00:00.000000");
        world.backed_up("src_cam", "new.mp4", Some("9"), "done", "2026-12-02 10:00:00.000000");
        world.backed_up(
            "src_cam",
            "queued.mp4",
            Some("11"),
            "pending",
            "2026-12-03 10:00:00.000000",
        );
        let store = Arc::new(FakeMediaStore::new(&[7, 9, 11]));

        let resolved = world.source(store.clone()).resolve(&video()).await.unwrap();
        assert_eq!(
            resolved,
            Some(PlaybackSource::ContentUri(
                "content://media/external/video/media/9".into()
            ))
        );
        assert_eq!(store.exists_calls.lock().as_slice(), ["[9,7]".to_string()]);

        store.present.lock().remove(&9);
        let resolved = world.source(store).resolve(&video()).await.unwrap();
        assert_eq!(
            resolved,
            Some(PlaybackSource::ContentUri(
                "content://media/external/video/media/7".into()
            ))
        );
    }

    #[tokio::test]
    async fn without_the_media_store_item_the_local_original_is_used() {
        let world = World::new();
        world.backed_up("src_cam", "gone.mp4", Some("7"), "done", "2026-12-01 10:00:00.000000");
        world.backed_up("src_dir", "folder.mp4", Some("8"), "done", "2026-12-01 10:00:00.000000");
        let store = Arc::new(FakeMediaStore::new(&[8]));
        assert_eq!(world.source(store.clone()).resolve(&video()).await.unwrap(), None);

        std::fs::create_dir_all(world.dir.path().join("original")).unwrap();
        std::fs::write(world.dir.path().join("original/clip.mp4"), b"mp4").unwrap();
        world
            .refs
            .add(
                &BlobRef::new(
                    "b_orig",
                    Some("asset_1".into()),
                    StorageBackend::Local,
                    BlobKind::Original,
                    "original/clip.mp4",
                    3,
                )
                .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(
            world.source(store).resolve(&video()).await.unwrap(),
            Some(PlaybackSource::Path(world.dir.path().join("original/clip.mp4")))
        );

        let failing = Arc::new(FakeMediaStore {
            fail: true,
            ..FakeMediaStore::new(&[7])
        });
        assert_eq!(
            world.source(failing).resolve(&video()).await.unwrap(),
            Some(PlaybackSource::Path(world.dir.path().join("original/clip.mp4"))),
            "a failed MediaStore check falls back to the local original"
        );
    }

    #[tokio::test]
    async fn assets_never_backed_up_from_the_phone_skip_the_media_store() {
        let world = World::new();
        let store = Arc::new(FakeMediaStore::new(&[1]));
        assert_eq!(world.source(store.clone()).resolve(&video()).await.unwrap(), None);
        assert!(store.exists_calls.lock().is_empty());
    }
}
