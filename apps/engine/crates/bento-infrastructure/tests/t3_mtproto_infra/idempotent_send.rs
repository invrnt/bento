//! A retry adopts the part message an earlier
//! attempt posted (its answer lost) instead of sending it again.
//!
//! The blob
//! store (the code that decides when to look a part up and how parts are named) runs over the fake Telegram part
//! store, wrapped by `LossyParts`: it loses answers after posting, fails before posting, and is the part locator,
//! finding a part the way `MtprotoRemotePartStore::find_part` does (the newest `FIND_RECENT_LIMIT` messages of
//! the Files channel, same name and size, never edited; that rule is unit tested in `telegram_mtproto/parts.rs`).

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use async_trait::async_trait;
use parking_lot::Mutex;

use bento_adapters::fake_telegram::cloud::{FakeTelegramCloud, PostMessageOptions};
use bento_adapters::fake_telegram::model::DocumentUpload;
use bento_adapters::storage::telegram_vault_blob_store::{
    PartBatchUploader, PartLocator, PartStoreCapabilities, TelegramVaultBlobStore, UploadSession, UploadState,
    part_filename,
};
use bento_adapters::telegram_mtproto::parts::FIND_RECENT_LIMIT;
use bento_domain::assets::AssetMetadata;
use bento_domain::errors::DomainError;
use bento_domain::spaces::PERSONAL_SPACE_ID;
use bento_domain::storage::{BlobKind, BlobRef};
use bento_domain::telegram::RemotePart;
use bento_domain::vault::VaultLayout;
use bento_ports::blob_store::RemoteBlobUpload;
use bento_ports::telegram::RemotePartStorePort;

use crate::support::{KIB, StoreOptions, VaultDevice, path_str, ready_device, source};

fn answer_lost() -> DomainError {
    DomainError::telegram_account("telegram_network", "answer lost", None)
}

#[derive(Default)]
struct Faults {
    /// The n-th single upload reaches the channel, but its answer never comes back.
    lose_answer_at: Option<usize>,
    /// The n-th single upload fails before anything is posted.
    fail_before_send_at: Option<usize>,
}

struct LossyParts {
    inner: Arc<dyn RemotePartStorePort>,
    cloud: FakeTelegramCloud,
    faults: Mutex<Faults>,
    lose_album_answer: AtomicBool,
    /// Single sends attempted.
    sends: AtomicUsize,
    /// Album sends attempted.
    albums: AtomicUsize,
    /// `find_part` lookups.
    lookups: AtomicUsize,
}

impl LossyParts {
    fn new(device: &VaultDevice) -> Arc<Self> {
        Arc::new(Self {
            inner: device.runtime.parts.clone(),
            cloud: device.cloud(),
            faults: Mutex::new(Faults::default()),
            lose_album_answer: AtomicBool::new(false),
            sends: AtomicUsize::new(0),
            albums: AtomicUsize::new(0),
            lookups: AtomicUsize::new(0),
        })
    }
}

#[async_trait]
impl RemotePartStorePort for LossyParts {
    async fn upload_part(
        &self,
        layout: &VaultLayout,
        source: &Path,
        filename: &str,
    ) -> Result<RemotePart, DomainError> {
        let send = self.sends.fetch_add(1, Ordering::SeqCst) + 1;
        let (lose, fail) = {
            let faults = self.faults.lock();
            (
                faults.lose_answer_at == Some(send),
                faults.fail_before_send_at == Some(send),
            )
        };
        if fail {
            return Err(answer_lost());
        }
        let part = self.inner.upload_part(layout, source, filename).await?;
        if lose {
            return Err(answer_lost());
        }
        Ok(part)
    }

    async fn download_part(&self, part: &RemotePart, destination: &Path) -> Result<PathBuf, DomainError> {
        self.inner.download_part(part, destination).await
    }

    async fn read_part_range(&self, part: &RemotePart, offset: i64, length: i64) -> Result<Vec<u8>, DomainError> {
        self.inner.read_part_range(part, offset, length).await
    }

    async fn part_names(&self, parts: &[RemotePart]) -> Result<Vec<Option<String>>, DomainError> {
        self.inner.part_names(parts).await
    }

    async fn delete_parts(&self, parts: &[RemotePart]) -> Result<(), DomainError> {
        self.inner.delete_parts(parts).await
    }
}

#[async_trait]
impl PartBatchUploader for LossyParts {
    async fn upload_parts(
        &self,
        layout: &VaultLayout,
        items: &[(PathBuf, String)],
    ) -> Result<Vec<RemotePart>, DomainError> {
        self.albums.fetch_add(1, Ordering::SeqCst);
        let mut parts = Vec::new();
        for (path, name) in items {
            parts.push(self.inner.upload_part(layout, path, name).await?);
        }
        if self.lose_album_answer.swap(false, Ordering::SeqCst) {
            return Err(answer_lost());
        }
        Ok(parts)
    }
}

#[async_trait]
impl PartLocator for LossyParts {
    async fn find_part(
        &self,
        layout: &VaultLayout,
        filename: &str,
        size_bytes: i64,
    ) -> Result<Option<RemotePart>, DomainError> {
        self.lookups.fetch_add(1, Ordering::SeqCst);
        let channel_id = layout.files_channel_id;
        let (_, messages) = self.cloud.read_chat(channel_id, None)?;
        Ok(messages
            .iter()
            .rev()
            .take(FIND_RECENT_LIMIT as usize)
            .find(|message| {
                message.edit_date.is_none()
                    && message
                        .media
                        .as_ref()
                        .is_some_and(|media| media.filename == filename && media.size_bytes == size_bytes)
            })
            .map(|message| RemotePart {
                channel_id,
                message_id: message.id,
                size_bytes,
            }))
    }
}

struct World {
    _tmp: tempfile::TempDir,
    root: PathBuf,
    device: VaultDevice,
    parts: Arc<LossyParts>,
    store: TelegramVaultBlobStore,
    layout: VaultLayout,
}

async fn world() -> World {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().to_path_buf();
    let device = ready_device(&root).await;
    let parts = LossyParts::new(&device);
    let store = device.blob_store_with(StoreOptions {
        parts: Some(parts.clone()),
        capabilities: PartStoreCapabilities {
            batch: Some(parts.clone()),
            locator: Some(parts.clone()),
            ..PartStoreCapabilities::default()
        },
        part_size_bytes: 64 * KIB,
        ..StoreOptions::default()
    });
    let layout = device.vault.require().await.unwrap().layout;
    World {
        _tmp: tmp,
        root,
        device,
        parts,
        store,
        layout,
    }
}

impl World {
    fn video(&self, size: usize) -> (PathBuf, AssetMetadata) {
        source(&self.root, size, "video.mp4", "video/mp4")
    }

    async fn store_once(&self, path: &Path, metadata: &AssetMetadata) -> Result<BlobRef, DomainError> {
        self.store
            .store(
                path_str(path),
                Some("asset_1"),
                BlobKind::Original,
                metadata,
                None,
                PERSONAL_SPACE_ID,
            )
            .await
    }

    /// `(message id, filename)` of every document in the Files channel, oldest first.
    fn documents(&self) -> Vec<(i64, String)> {
        let (_, messages) = self
            .device
            .cloud()
            .read_chat(self.layout.files_channel_id, None)
            .unwrap();
        messages
            .into_iter()
            .filter_map(|message| message.media.map(|media| (message.id, media.filename)))
            .collect()
    }

    async fn sessions(&self) -> Vec<UploadSession> {
        let store = self.device.upload_sessions();
        let mut sessions = Vec::new();
        for id in self.device.session_rows() {
            sessions.push(store.get(&id).await.unwrap().unwrap());
        }
        sessions
    }

    async fn restored(&self, blob_ref: &BlobRef) -> Vec<u8> {
        let destination = self.root.join("restored.bin");
        self.store.download(blob_ref, &destination).await.unwrap();
        std::fs::read(destination).unwrap()
    }
}

fn message_id(blob_ref: &BlobRef, index: usize) -> i64 {
    blob_ref.parts[index].remote().unwrap().message_id
}

#[tokio::test]
async fn a_retry_after_a_lost_send_answer_adopts_the_posted_part() {
    let w = world().await;
    let (path, metadata) = w.video(150_000); // three parts of 64 KiB
    w.parts.faults.lock().lose_answer_at = Some(2);

    assert!(w.store_once(&path, &metadata).await.is_err());
    let [interrupted] = <[UploadSession; 1]>::try_from(w.sessions().await).unwrap();
    assert_eq!(interrupted.completed_parts.len(), 1);
    assert_eq!(w.documents().len(), 2);

    let blob_ref = w.store_once(&path, &metadata).await.unwrap();

    assert_eq!(
        w.parts.sends.load(Ordering::SeqCst),
        3,
        "the second part was not sent again"
    );
    let documents = w.documents();
    assert_eq!(documents.len(), 3);
    assert_eq!(blob_ref.parts.len(), 3);
    assert_eq!(message_id(&blob_ref, 1), documents[1].0);
    assert_eq!(documents[1].1, part_filename(&interrupted, 1));
    assert_eq!(w.restored(&blob_ref).await, std::fs::read(&path).unwrap());
    let [completed] = <[UploadSession; 1]>::try_from(w.sessions().await).unwrap();
    assert_eq!(completed.id, interrupted.id);
    assert_eq!(completed.state, UploadState::COMPLETED);
}

#[tokio::test]
async fn the_first_attempt_never_searches_and_names_parts_after_the_session() {
    let w = world().await;
    let (path, metadata) = w.video(150_000);

    let blob_ref = w.store_once(&path, &metadata).await.unwrap();

    assert_eq!(w.parts.lookups.load(Ordering::SeqCst), 0);
    let [session] = <[UploadSession; 1]>::try_from(w.sessions().await).unwrap();
    let names: Vec<String> = w.documents().into_iter().map(|(_, name)| name).collect();
    assert_eq!(
        names,
        (0..3).map(|index| part_filename(&session, index)).collect::<Vec<_>>()
    );
    assert_eq!(names.iter().collect::<std::collections::HashSet<_>>().len(), 3);
    assert!(names.iter().all(|name| name.ends_with(".bpart") && name.len() == 30));
    assert_eq!(w.restored(&blob_ref).await, std::fs::read(&path).unwrap());
}

#[tokio::test]
async fn a_resumed_upload_whose_part_never_arrived_sends_it() {
    let w = world().await;
    let (path, metadata) = w.video(150_000);
    w.parts.faults.lock().fail_before_send_at = Some(1);

    assert!(w.store_once(&path, &metadata).await.is_err());
    assert!(w.documents().is_empty());
    let blob_ref = w.store_once(&path, &metadata).await.unwrap();

    assert_eq!(
        w.parts.lookups.load(Ordering::SeqCst),
        1,
        "only the first missing part is looked up"
    );
    assert_eq!(w.documents().len(), 3);
    assert_eq!(blob_ref.parts.len(), 3);
    assert_eq!(w.restored(&blob_ref).await, std::fs::read(&path).unwrap());
}

#[tokio::test]
async fn a_name_match_of_another_size_or_an_edited_message_is_not_adopted() {
    let w = world().await;
    let (path, metadata) = w.video(150_000);
    w.parts.faults.lock().fail_before_send_at = Some(1);
    assert!(w.store_once(&path, &metadata).await.is_err());
    let [interrupted] = <[UploadSession; 1]>::try_from(w.sessions().await).unwrap();
    let name = part_filename(&interrupted, 0);
    let cloud = w.device.cloud();
    let channel = w.layout.files_channel_id;
    let post = |data: Vec<u8>| PostMessageOptions {
        document: Some(DocumentUpload::from_bytes(data, name.clone())),
        ..PostMessageOptions::default()
    };
    cloud.post_message(channel, &post(vec![b'x'; 100]), None).unwrap();
    let same_size = cloud.post_message(channel, &post(vec![b'y'; 64 * 1024]), None).unwrap();
    cloud
        .edit_message(channel, same_size.id, Some("edited"), None, None)
        .unwrap();

    let blob_ref = w.store_once(&path, &metadata).await.unwrap();

    let documents = w.documents();
    assert_eq!(documents.len(), 5);
    assert_eq!(message_id(&blob_ref, 0), documents[2].0);
    assert_eq!(w.restored(&blob_ref).await, std::fs::read(&path).unwrap());
}

#[tokio::test]
async fn an_album_answer_lost_is_adopted_item_by_item() {
    let w = world().await;
    let sources: Vec<(PathBuf, AssetMetadata)> = (0..3)
        .map(|index| source(&w.root, 2_000 + index, &format!("thumb{index}.webp"), "image/webp"))
        .collect();
    let uploads: Vec<RemoteBlobUpload> = sources
        .iter()
        .enumerate()
        .map(|(index, (path, metadata))| RemoteBlobUpload {
            source_ref: path_str(path).to_string(),
            asset_id: Some(format!("asset_{index}")),
            kind: BlobKind::Thumbnail,
            metadata: metadata.clone(),
            space_id: PERSONAL_SPACE_ID.to_string(),
        })
        .collect();
    w.parts.lose_album_answer.store(true, Ordering::SeqCst);

    assert!(w.store.store_many(&uploads).await.is_err());
    assert_eq!(w.documents().len(), 3);
    let interrupted = w.sessions().await;
    assert_eq!(interrupted.len(), 3);
    assert!(interrupted.iter().all(|row| row.state == UploadState::UPLOADING));

    let refs = w.store.store_many(&uploads).await.unwrap();

    assert_eq!(w.parts.albums.load(Ordering::SeqCst), 1, "one album send in all");
    assert_eq!(w.parts.sends.load(Ordering::SeqCst), 0);
    let documents = w.documents();
    assert_eq!(documents.len(), 3);
    let mut adopted: Vec<i64> = refs.iter().map(|blob_ref| message_id(blob_ref, 0)).collect();
    adopted.sort_unstable();
    assert_eq!(adopted, documents.iter().map(|(id, _)| *id).collect::<Vec<_>>());
    for (blob_ref, (path, _)) in refs.iter().zip(&sources) {
        assert_eq!(w.restored(blob_ref).await, std::fs::read(path).unwrap());
    }
}
