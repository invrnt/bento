//! The same bytes in the personal library and in a shared space are two assets, each with its own local blob, upload
//! and Telegram original (`docs/architecture/shared-spaces.md`). Both ways: a folder backup finds a photo that waits
//! to reach the space, and a photo the backup has not sent yet is added to the space.

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime};

use bento_adapters::spaces::SQLiteSpaceCleanup;
use bento_application::spaces::access::SharedSpacesPort;
use bento_domain::spaces::PERSONAL_SPACE_ID;
use bento_ports::blob_store::BlobStorePort;
use bento_ports::spaces::SpaceCleanupPort;

use super::*;

pub const SPACE: &str = "spc_FAMILYAAAAAAAAAAAAAAAA";
pub const PHOTO: &[u8] = b"\xff\xd8\xff\xe0photophotophotophotophotophotophotophotophotophoto";

/// The shared space open on this device, until a test ends it or takes its keys away.
#[derive(Default)]
pub struct OnlyFamily {
    pub ended: AtomicBool,
    pub locked: AtomicBool,
}

#[async_trait]
impl SharedSpacesPort for OnlyFamily {
    async fn mounted(&self) -> Result<Vec<String>, DomainError> {
        let open = !self.ended.load(Ordering::SeqCst);
        Ok(open.then(|| SPACE.to_owned()).into_iter().collect())
    }

    async fn require_open(&self, space_id: &str) -> Result<(), DomainError> {
        if space_id != SPACE || self.ended.load(Ordering::SeqCst) {
            Err(DomainError::space_not_found(space_id))
        } else if self.locked.load(Ordering::SeqCst) {
            Err(DomainError::space_not_ready(space_id))
        } else {
            Ok(())
        }
    }
}

pub fn library_with_space() -> (Arc<RecordingRemote>, Library) {
    let (store, library) = remote_library();
    library
        .components
        .session_factory
        .with_conn(|conn| {
            conn.execute_batch(&format!(
                "INSERT INTO spaces (id, kind, role, state, created_at, updated_at) \
                 VALUES ('{SPACE}', 'shared', 'member', 'active', '2026-01-01', '2026-01-01')"
            ))?;
            Ok(())
        })
        .unwrap();
    (store, library)
}

impl Library {
    /// Adds the photo to the shared space. Returns the asset id.
    pub async fn add_to_space(&self) -> String {
        let source = self.dir.path().join("incoming/familia.jpg");
        std::fs::create_dir_all(source.parent().unwrap()).unwrap();
        std::fs::write(&source, PHOTO).unwrap();
        let mut file = UploadedAssetFile::new(&source, "familia.jpg");
        file.space_id = Some(SPACE.to_owned());
        let result = self.components.ingestion.upload_file(file).await.unwrap();
        assert_eq!(result.asset.space_id, SPACE);
        result.asset.id
    }

    /// A folder backup brings the photo to the personal library. Returns the asset id.
    async fn back_up(&self) -> String {
        let folder = self.dir.path().join("camera");
        std::fs::create_dir_all(&folder).unwrap();
        let photo = folder.join("playa.jpg");
        std::fs::write(&photo, PHOTO).unwrap();
        // Settled: nobody is still writing it.
        std::fs::File::options()
            .write(true)
            .open(&photo)
            .unwrap()
            .set_modified(SystemTime::now() - Duration::from_secs(3600))
            .unwrap();
        self.components
            .backup
            .add_source(folder.to_str().unwrap(), None, None, false, None)
            .await
            .unwrap();
        self.run_all(Some(HashSet::from([JobType::BackupScan, JobType::BackupUpload])))
            .await;
        let (asset_id, state) = self.backed_up();
        assert_eq!(state, "done");
        asset_id.expect("the backup has its asset")
    }

    async fn add(&self, space_id: &str) -> String {
        if space_id == PERSONAL_SPACE_ID {
            self.back_up().await
        } else {
            self.add_to_space().await
        }
    }

    /// The asset and the state of the only `backup_files` row.
    fn backed_up(&self) -> (Option<String>, String) {
        self.components
            .session_factory
            .with_conn(|conn| {
                Ok(conn.query_row("SELECT asset_id, state FROM backup_files", [], |row| {
                    Ok((row.get(0)?, row.get(1)?))
                })?)
            })
            .unwrap()
    }

    /// How many originals of the personal library and of the space never left this device.
    async fn pending(&self) -> (i64, i64) {
        let cleanup = SQLiteSpaceCleanup::new(
            self.components.session_factory.clone(),
            self.components.data_dir.clone(),
        );
        (
            cleanup.pending_uploads(PERSONAL_SPACE_ID).await.unwrap(),
            cleanup.pending_uploads(SPACE).await.unwrap(),
        )
    }

    /// The asset has one Telegram original, its own and of its space, and opens here and from Telegram.
    async fn assert_uploaded(&self, store: &RecordingRemote, asset_id: &str, space_id: &str) {
        let remote = self.latest(asset_id, BlobKind::Original).await;
        assert_eq!(
            (remote.backend, remote.space_id.as_str()),
            (StorageBackend::Telegram, space_id)
        );
        let sent: Vec<BlobRef> = store
            .stored()
            .into_iter()
            .filter(|blob| blob.kind == BlobKind::Original && blob.space_id == space_id)
            .collect();
        assert_eq!(sent.len(), 1, "{space_id}: {sent:?}");
        assert_eq!((&sent[0].id, sent[0].asset_id.as_deref()), (&remote.id, Some(asset_id)));
        let opened = self.components.content.materialize_original(asset_id).await.unwrap();
        assert_eq!(std::fs::read(opened).unwrap(), PHOTO);
        let fetched = self.dir.path().join(format!("fetched_{asset_id}"));
        store.download(&remote, &fetched).await.unwrap();
        assert_eq!(std::fs::read(fetched).unwrap(), PHOTO);
    }
}

async fn both_assets_reach_their_own_space(first: &str, second: &str, while_running: bool) {
    let (store, library) = library_with_space();
    let first_id = library.add(first).await;
    let second_id = if while_running {
        let held = store.hold_next();
        let (_, second_id) = tokio::join!(library.run_uploads(), async {
            held.started.notified().await;
            let second_id = library.add(second).await;
            assert_eq!(library.pending().await, (1, 1));
            held.release.notify_one();
            second_id
        });
        second_id
    } else {
        let second_id = library.add(second).await;
        assert_eq!(library.pending().await, (1, 1));
        second_id
    };
    library.run_uploads().await;

    assert_ne!(first_id, second_id);
    for (asset_id, space_id) in [(&first_id, first), (&second_id, second)] {
        library.assert_uploaded(&store, asset_id, space_id).await;
    }
    assert_eq!(library.pending().await, (0, 0));
    let personal = if first == PERSONAL_SPACE_ID {
        first_id
    } else {
        second_id
    };
    assert_eq!(library.backed_up(), (Some(personal), "done".to_owned()));
    let jobs = library.upload_jobs().await;
    assert_eq!(jobs.len(), 2);
    assert!(jobs.iter().all(|job| job.status == JobStatus::Succeeded));
    assert_eq!(library.components.pipeline.backfill(500).await.unwrap(), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_backed_up_photo_waiting_for_its_upload_is_added_to_a_space() {
    both_assets_reach_their_own_space(PERSONAL_SPACE_ID, SPACE, false).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_backed_up_photo_being_uploaded_is_added_to_a_space() {
    both_assets_reach_their_own_space(PERSONAL_SPACE_ID, SPACE, true).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_photo_waiting_to_reach_a_space_is_backed_up() {
    both_assets_reach_their_own_space(SPACE, PERSONAL_SPACE_ID, false).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_photo_on_its_way_to_a_space_is_backed_up() {
    both_assets_reach_their_own_space(SPACE, PERSONAL_SPACE_ID, true).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn purging_the_personal_copy_before_its_upload_leaves_the_file_of_the_space() {
    let (store, library) = library_with_space();
    let personal = library.back_up().await;
    let shared = library.add_to_space().await;
    let components = &library.components;
    let local = |blob: &BlobRef| components.local_resolver.resolve(blob).unwrap();
    let personal_file = local(&library.latest(&personal, BlobKind::Original).await);
    let shared_file = local(&library.latest(&shared, BlobKind::Original).await);

    components.files.delete_asset(&personal).await.unwrap();
    let result = components.trash.purge(std::slice::from_ref(&personal), false).await;
    assert_eq!(result.unwrap().purged, 1);

    assert!(!personal_file.exists() && shared_file.is_file());
    assert_eq!(library.pending().await, (0, 1));
    library.run_uploads().await;
    library.assert_uploaded(&store, &shared, SPACE).await;
    assert_eq!(store.stored().len(), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn equal_thumbnails_are_uploaded_once_per_space() {
    let (store, library) = library_with_space();
    let media = media_service(&library, true);
    let ids = [library.back_up().await, library.add_to_space().await];
    for asset_id in &ids {
        media.process_asset_media(asset_id).await.unwrap();
    }
    library.run_uploads().await;

    for (asset_id, space_id) in ids.iter().zip([PERSONAL_SPACE_ID, SPACE]) {
        library.assert_uploaded(&store, asset_id, space_id).await;
        for kind in [BlobKind::Thumbnail, BlobKind::Preview] {
            let blob = library.latest(asset_id, kind).await;
            assert_eq!(
                (blob.backend, blob.space_id.as_str(), blob.asset_id.as_deref()),
                (StorageBackend::Telegram, space_id, Some(asset_id.as_str())),
                "{kind:?}"
            );
        }
    }
    assert_eq!(store.stored().len(), 6);
}
