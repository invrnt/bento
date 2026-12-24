//! The vault blob store resolves the keyring and channel of each blob's space (shared-spaces contract § 10).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use async_trait::async_trait;
use chrono::{TimeZone, Utc};
use parking_lot::Mutex;

use bento_adapters::storage::telegram_vault_blob_store::{
    PartBatchUploader, PartStoreCapabilities, UploadSession, UploadState,
};
use bento_domain::errors::DomainError;
use bento_domain::security::{BlobCipherParams, VaultKeyring};
use bento_domain::spaces::{PERSONAL_SPACE, PERSONAL_SPACE_ID, SpaceInfo, SpaceKind, SpaceRole};
use bento_domain::storage::{BlobKind, BlobPart};
use bento_domain::telegram::RemotePart;
use bento_domain::vault::VaultLayout;
use bento_ports::blob_store::RemoteBlobUpload;
use bento_ports::spaces::{SpaceContext, SpaceSessionPort};
use bento_ports::telegram::RemotePartStorePort;

use crate::support::{MIB, StoreOptions, VaultDevice, path_str, ready_device, source};

const SHARED: &str = "spc_family";

/// `SpaceSessionPort` with the personal vault plus one shared space that has its own keyring.
struct TwoSpaces {
    vault: Arc<bento_application::vault::VaultService>,
    shared_keyring: VaultKeyring,
    required: Mutex<Vec<String>>,
}

impl TwoSpaces {
    fn context(&self, context: SpaceContext, space_id: &str) -> SpaceContext {
        if space_id == PERSONAL_SPACE_ID {
            return context;
        }
        SpaceContext {
            keyring: self.shared_keyring.clone(),
            space_id: SHARED.to_string(),
            kind: SpaceKind::Shared,
            ..context
        }
    }

    fn known(space_id: &str) -> bool {
        space_id == PERSONAL_SPACE_ID || space_id == SHARED
    }
}

#[async_trait]
impl SpaceSessionPort for TwoSpaces {
    async fn spaces(&self) -> Result<Vec<SpaceInfo>, DomainError> {
        Ok(vec![
            PERSONAL_SPACE.clone(),
            SpaceInfo::new(SHARED, SpaceKind::Shared, SpaceRole::Member),
        ])
    }

    async fn current(&self, space_id: &str) -> Result<Option<SpaceContext>, DomainError> {
        let context = self.vault.current().await?;
        match context {
            Some(context) if Self::known(space_id) => Ok(Some(self.context(context, space_id))),
            _ => Ok(None),
        }
    }

    async fn require(&self, space_id: &str) -> Result<SpaceContext, DomainError> {
        self.required.lock().push(space_id.to_string());
        if !Self::known(space_id) {
            return Err(DomainError::space_not_found(space_id));
        }
        Ok(self.context(self.vault.require().await?, space_id))
    }

    async fn update_keyring(&self, _: &str, _: &VaultKeyring) -> Result<(), DomainError> {
        unimplemented!()
    }
}

/// Delegates to the fake part store and records each album request.
struct AlbumParts {
    inner: Arc<dyn RemotePartStorePort>,
    albums: Mutex<Vec<usize>>,
}

#[async_trait]
impl PartBatchUploader for AlbumParts {
    async fn upload_parts(
        &self,
        layout: &VaultLayout,
        items: &[(PathBuf, String)],
    ) -> Result<Vec<RemotePart>, DomainError> {
        self.albums.lock().push(items.len());
        let mut parts = Vec::new();
        for (path, name) in items {
            parts.push(self.inner.upload_part(layout, path, name).await?);
        }
        Ok(parts)
    }
}

async fn two_spaces(device: &VaultDevice) -> Arc<TwoSpaces> {
    let layout = device.vault.require().await.unwrap().layout;
    Arc::new(TwoSpaces {
        vault: device.vault.clone(),
        shared_keyring: device.crypto.generate_keyring(&layout.vault_id).unwrap(),
        required: Mutex::new(Vec::new()),
    })
}

fn webp(root: &Path, size: usize, name: &str) -> (PathBuf, bento_domain::assets::AssetMetadata) {
    source(root, size, name, "image/webp")
}

fn upload(
    path: &Path,
    asset_id: &str,
    kind: BlobKind,
    metadata: &bento_domain::assets::AssetMetadata,
    space_id: &str,
) -> RemoteBlobUpload {
    RemoteBlobUpload {
        source_ref: path_str(path).to_string(),
        asset_id: Some(asset_id.to_string()),
        kind,
        metadata: metadata.clone(),
        space_id: space_id.to_string(),
    }
}

fn spaces_map(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
    pairs.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect()
}

#[tokio::test]
async fn personal_uploads_keep_the_personal_space() {
    let tmp = tempfile::tempdir().unwrap();
    let device = ready_device(tmp.path()).await;
    let store = device.blob_store();
    let (path, metadata) = webp(tmp.path(), 150_000, "video.mp4");

    let blob_ref = store
        .store(
            path_str(&path),
            Some("asset_1"),
            BlobKind::Original,
            &metadata,
            None,
            PERSONAL_SPACE_ID,
        )
        .await
        .unwrap();

    assert_eq!(blob_ref.space_id, PERSONAL_SPACE_ID);
    assert_eq!(
        device.session_spaces(),
        spaces_map(&[(&blob_ref.id, PERSONAL_SPACE_ID)])
    );
    assert!(store.probe().await.unwrap());
    let restored = tmp.path().join("restored.bin");
    store.download(&blob_ref, &restored).await.unwrap();
    assert_eq!(std::fs::read(&restored).unwrap(), std::fs::read(&path).unwrap());
}

#[tokio::test]
async fn a_space_upload_uses_that_space_keyring_and_carries_its_id() {
    let tmp = tempfile::tempdir().unwrap();
    let device = ready_device(tmp.path()).await;
    let spaces = two_spaces(&device).await;
    let store = device.blob_store_with(StoreOptions {
        spaces: Some(spaces.clone()),
        ..StoreOptions::default()
    });
    let (path, metadata) = webp(tmp.path(), 150_000, "video.mp4");

    let blob_ref = store
        .store(
            path_str(&path),
            Some("asset_1"),
            BlobKind::Original,
            &metadata,
            None,
            SHARED,
        )
        .await
        .unwrap();

    assert_eq!(blob_ref.space_id, SHARED);
    assert_eq!(*spaces.required.lock(), vec![SHARED.to_string()]);
    assert_eq!(device.session_spaces(), spaces_map(&[(&blob_ref.id, SHARED)]));
    let restored = tmp.path().join("restored.bin");
    store.download(&blob_ref, &restored).await.unwrap();
    let plaintext = std::fs::read(&path).unwrap();
    assert_eq!(std::fs::read(&restored).unwrap(), plaintext);
    assert_eq!(
        store.read_range(&blob_ref, 10, 20).await.unwrap(),
        plaintext[10..30].to_vec()
    );
    // The personal keyring cannot open it: the ref's space picks the key.
    let mut wrong = blob_ref.clone();
    wrong.space_id = PERSONAL_SPACE_ID.to_string();
    let error = store.download(&wrong, &tmp.path().join("wrong.bin")).await.unwrap_err();
    assert_eq!(error.code, "integrity_failed");
}

#[tokio::test]
async fn the_same_content_in_two_spaces_gets_two_sessions() {
    let tmp = tempfile::tempdir().unwrap();
    let device = ready_device(tmp.path()).await;
    let store = device.blob_store_with(StoreOptions {
        spaces: Some(two_spaces(&device).await),
        ..StoreOptions::default()
    });
    let (path, metadata) = webp(tmp.path(), 50_000, "photo.jpg");
    let file = path_str(&path);

    let personal = store
        .store(
            file,
            Some("asset_1"),
            BlobKind::Original,
            &metadata,
            None,
            PERSONAL_SPACE_ID,
        )
        .await
        .unwrap();
    let shared = store
        .store(file, Some("asset_1"), BlobKind::Original, &metadata, None, SHARED)
        .await
        .unwrap();
    let again = store
        .store(
            file,
            Some("asset_1"),
            BlobKind::Original,
            &metadata,
            None,
            PERSONAL_SPACE_ID,
        )
        .await
        .unwrap();

    assert_ne!(personal.id, shared.id);
    assert_eq!(again.id, personal.id); // the completed personal session is reused, not the shared one
    assert_eq!(
        device.session_spaces(),
        spaces_map(&[(&personal.id, PERSONAL_SPACE_ID), (&shared.id, SHARED)])
    );
}

#[tokio::test]
async fn store_many_groups_uploads_by_space() {
    let tmp = tempfile::tempdir().unwrap();
    let device = ready_device(tmp.path()).await;
    let spaces = two_spaces(&device).await;
    let albums = Arc::new(AlbumParts {
        inner: device.runtime.parts.clone(),
        albums: Mutex::new(Vec::new()),
    });
    let store = device.blob_store_with(StoreOptions {
        spaces: Some(spaces.clone()),
        capabilities: PartStoreCapabilities {
            batch: Some(albums.clone()),
            ..PartStoreCapabilities::default()
        },
        part_size_bytes: MIB,
        ..StoreOptions::default()
    });
    let mut uploads = Vec::new();
    for index in 0..5 {
        let (path, metadata) = webp(tmp.path(), 2_000 + index, &format!("thumb_{index}.webp"));
        let space_id = if index % 2 == 1 { SHARED } else { PERSONAL_SPACE_ID };
        uploads.push(upload(
            &path,
            &format!("asset_{index}"),
            BlobKind::Thumbnail,
            &metadata,
            space_id,
        ));
    }

    let refs = store.store_many(&uploads).await.unwrap();

    assert_eq!(
        refs.iter().map(|r| r.space_id.clone()).collect::<Vec<_>>(),
        uploads.iter().map(|u| u.space_id.clone()).collect::<Vec<_>>()
    );
    let mut sizes = albums.albums.lock().clone();
    sizes.sort();
    assert_eq!(sizes, vec![2, 3]); // one album per space, never mixed
    let mut required = spaces.required.lock().clone();
    required.sort();
    required.dedup();
    assert_eq!(required, vec![PERSONAL_SPACE_ID.to_string(), SHARED.to_string()]);
    for (upload, blob_ref) in uploads.iter().zip(&refs) {
        let restored = tmp.path().join(format!("{}.out", blob_ref.id));
        store.download(blob_ref, &restored).await.unwrap();
        assert_eq!(
            std::fs::read(&restored).unwrap(),
            std::fs::read(&upload.source_ref).unwrap()
        );
    }
}

#[tokio::test]
async fn unknown_spaces_are_rejected() {
    let tmp = tempfile::tempdir().unwrap();
    let device = ready_device(tmp.path()).await;
    let store = device.blob_store();
    let (path, metadata) = webp(tmp.path(), 4_000, "photo.jpg");
    let file = path_str(&path);
    let blob_ref = store
        .store(
            file,
            Some("asset_1"),
            BlobKind::Original,
            &metadata,
            None,
            PERSONAL_SPACE_ID,
        )
        .await
        .unwrap();
    let mut stranger = blob_ref.clone();
    stranger.space_id = "spc_unknown".to_string();
    let not_found = |error: DomainError| assert_eq!(error.code, "space_not_found");

    not_found(
        store
            .store(
                file,
                Some("asset_1"),
                BlobKind::Original,
                &metadata,
                None,
                "spc_unknown",
            )
            .await
            .unwrap_err(),
    );
    not_found(
        store
            .store_many(&[upload(&path, "asset_1", BlobKind::Original, &metadata, "spc_unknown")])
            .await
            .unwrap_err(),
    );
    not_found(store.download(&stranger, &tmp.path().join("x")).await.unwrap_err());
    not_found(store.read_range(&stranger, 0, 10).await.unwrap_err());
    not_found(store.delete_ref(&stranger).await.unwrap_err());
    store.delete_ref(&blob_ref).await.unwrap();
    assert!(device.session_spaces().is_empty());
}

#[tokio::test]
async fn upload_sessions_persist_their_space() {
    let tmp = tempfile::tempdir().unwrap();
    let device = ready_device(tmp.path()).await;
    let sessions = device.upload_sessions();
    let now = Utc.with_ymd_and_hms(2026, 12, 1, 12, 0, 0).unwrap();
    let upload = UploadSession {
        id: "up_space".to_string(),
        blob_ref_id: "tgb_space".to_string(),
        asset_id: Some("asset_1".to_string()),
        source_path: path_str(&tmp.path().join("a.bin")).to_string(),
        blob_kind: BlobKind::Original,
        params: BlobCipherParams {
            epoch: 1,
            file_salt: vec![b's'; 16],
            nonce_prefix: vec![b'n'; 7],
            segment_size: 65536,
        },
        plaintext_size: 10,
        ciphertext_size: 100,
        completed_parts: Vec::new(),
        state: UploadState::UPLOADING.to_string(),
        created_at: now,
        updated_at: now,
        space_id: SHARED.to_string(),
        resumed: false,
    };

    sessions.save(&upload).await.unwrap();
    let loaded = sessions.get("up_space").await.unwrap().unwrap();

    assert_eq!(loaded.space_id, SHARED);
    assert_eq!(loaded, upload);
    let personal = UploadSession {
        id: "up_personal".to_string(),
        blob_ref_id: "tgb_personal".to_string(),
        space_id: PERSONAL_SPACE_ID.to_string(),
        ..upload
    };
    sessions.save(&personal).await.unwrap();
    assert_eq!(
        sessions.get("up_personal").await.unwrap().unwrap().space_id,
        PERSONAL_SPACE_ID
    );
}

#[tokio::test]
async fn parts_of_any_other_channel_are_neither_read_nor_deleted() {
    let tmp = tempfile::tempdir().unwrap();
    let device = ready_device(tmp.path()).await;
    let store = device.blob_store_with(StoreOptions {
        spaces: Some(two_spaces(&device).await),
        ..StoreOptions::default()
    });
    let layout = device.vault.require().await.unwrap().layout;
    let elsewhere = device.cloud().create_channel("Otro", "", true, None).unwrap().id;
    let (path, metadata) = webp(tmp.path(), 150_000, "video.mp4");
    for space_id in [PERSONAL_SPACE_ID, SHARED] {
        let blob_ref = store
            .store(
                path_str(&path),
                Some("asset_1"),
                BlobKind::Original,
                &metadata,
                None,
                space_id,
            )
            .await
            .unwrap();
        let before = device.file_documents().await;
        assert!(blob_ref.parts.len() > 1);
        for channel in [layout.sync_channel_id, elsewhere, 777_000] {
            let mut forged = blob_ref.clone();
            let mut parts = blob_ref.parts.clone();
            for part in &mut parts {
                part.channel_id = channel.to_string();
            }
            forged.parts = parts;
            let out = tmp.path().join("forged.bin");
            assert_eq!(
                store.download(&forged, &out).await.unwrap_err().code,
                "integrity_failed"
            );
            assert_eq!(
                store.read_range(&forged, 0, 10).await.unwrap_err().code,
                "integrity_failed"
            );
            // The blob counts as deleted, so its purge ends; no message went.
            store.delete_ref(&forged).await.unwrap();
        }
        assert_eq!(device.file_documents().await, before, "{space_id}");

        // One foreign part does not keep the good ones, and a bare channel id names the same channel.
        let mut mixed = blob_ref.clone();
        let mut parts = blob_ref.parts.clone();
        parts[0].channel_id = elsewhere.to_string();
        let bare = -layout.files_channel_id - 1_000_000_000_000;
        parts[1].channel_id = bare.to_string();
        mixed.parts = parts;
        store.delete_ref(&mixed).await.unwrap();
        assert_eq!(
            device.file_documents().await,
            [blob_ref.parts[0].message_id.parse::<i64>().unwrap()],
            "{space_id}"
        );
        store.delete_ref(&blob_ref).await.unwrap();
        assert!(device.file_documents().await.is_empty(), "{space_id}");
    }
}

#[tokio::test]
async fn deleting_a_blob_leaves_the_messages_of_others_alone() {
    let tmp = tempfile::tempdir().unwrap();
    let device = ready_device(tmp.path()).await;
    let store = device.blob_store_with(StoreOptions {
        spaces: Some(two_spaces(&device).await),
        ..StoreOptions::default()
    });
    let (path, metadata) = webp(tmp.path(), 4_000, "a.jpg");
    let (other_path, other_metadata) = webp(tmp.path(), 5_000, "b.jpg");
    let mut kept = Vec::new();
    for space_id in [PERSONAL_SPACE_ID, SHARED] {
        let theirs = store
            .store(
                path_str(&other_path),
                Some("asset_theirs"),
                BlobKind::Original,
                &other_metadata,
                None,
                space_id,
            )
            .await
            .unwrap();
        let mine = store
            .store(
                path_str(&path),
                Some("asset_mine"),
                BlobKind::Original,
                &metadata,
                None,
                space_id,
            )
            .await
            .unwrap();
        let mut forged = mine.clone();
        let mut parts = mine.parts.clone();
        parts.push(BlobPart {
            index: 1,
            ..theirs.parts[0].clone()
        });
        forged.parts = parts;
        if space_id == PERSONAL_SPACE_ID {
            // A row that points to the message keeps it.
            let mut row = theirs.clone();
            row.asset_id = None;
            device.catalog().add(&row).await.unwrap();
        }
        // In a shared space not even that is needed: no row names an upload that is still under way.
        store.delete_ref(&forged).await.unwrap();
        kept.push(theirs.parts[0].message_id.parse::<i64>().unwrap());
        assert_eq!(device.file_documents().await, kept, "{space_id}");
    }
}
