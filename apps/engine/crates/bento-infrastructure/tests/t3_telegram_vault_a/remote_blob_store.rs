use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use async_trait::async_trait;
use parking_lot::Mutex;

use bento_adapters::storage::telegram_vault_blob_store::{
    PartBatchUploader, PartStoreCapabilities, UploadState, map_ciphertext_range,
};
use bento_domain::assets::AssetMetadata;
use bento_domain::errors::DomainError;
use bento_domain::security::EncryptionMode;
use bento_domain::spaces::PERSONAL_SPACE_ID;
use bento_domain::storage::{BlobKind, BlobPart, StorageBackend};
use bento_domain::telegram::RemotePart;
use bento_domain::vault::VaultLayout;
use bento_ports::blob_store::RemoteBlobUpload;
use bento_ports::telegram::RemotePartStorePort;

use crate::support::{KIB, MIB, StoreOptions, VaultDevice, make_vault_device, path_str, ready_device, source};

const PERSONAL: &str = PERSONAL_SPACE_ID;

fn video(root: &Path, size: usize, name: &str) -> (PathBuf, AssetMetadata) {
    source(root, size, name, "video/mp4")
}

/// Delegates to the fake part store but fails the n-th upload, like a crash mid-transfer.
struct CrashingParts {
    inner: Arc<dyn RemotePartStorePort>,
    fail_at: Option<usize>,
    uploads: AtomicUsize,
}

impl CrashingParts {
    fn new(inner: Arc<dyn RemotePartStorePort>, fail_at: Option<usize>) -> Arc<Self> {
        Arc::new(Self {
            inner,
            fail_at,
            uploads: AtomicUsize::new(0),
        })
    }
}

fn network_vanished() -> DomainError {
    DomainError::simple("connection_error", "network vanished mid-part")
}

#[async_trait]
impl RemotePartStorePort for CrashingParts {
    async fn upload_part(
        &self,
        layout: &VaultLayout,
        source: &Path,
        filename: &str,
    ) -> Result<RemotePart, DomainError> {
        let uploads = self.uploads.fetch_add(1, Ordering::SeqCst) + 1;
        if self.fail_at == Some(uploads) {
            return Err(network_vanished());
        }
        self.inner.upload_part(layout, source, filename).await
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

/// Records the filenames of each album request.
struct AlbumParts {
    inner: Arc<dyn RemotePartStorePort>,
    albums: Mutex<Vec<Vec<String>>>,
}

#[async_trait]
impl PartBatchUploader for AlbumParts {
    async fn upload_parts(
        &self,
        layout: &VaultLayout,
        items: &[(PathBuf, String)],
    ) -> Result<Vec<RemotePart>, DomainError> {
        self.albums
            .lock()
            .push(items.iter().map(|(_, name)| name.clone()).collect());
        let mut parts = Vec::new();
        for (path, name) in items {
            parts.push(self.inner.upload_part(layout, path, name).await?);
        }
        Ok(parts)
    }
}

fn crashing_store(
    device: &VaultDevice,
    fail_at: Option<usize>,
    part_size_bytes: i64,
) -> bento_adapters::storage::telegram_vault_blob_store::TelegramVaultBlobStore {
    device.blob_store_with(StoreOptions {
        parts: Some(CrashingParts::new(device.runtime.parts.clone(), fail_at)),
        part_size_bytes,
        ..StoreOptions::default()
    })
}

#[tokio::test]
async fn round_trip_in_parts_with_v2_metadata() {
    let tmp = tempfile::tempdir().unwrap();
    let device = ready_device(tmp.path()).await;
    let store = device.blob_store_sized(96 * KIB);
    let (path, metadata) = video(tmp.path(), 300_000, "video.mp4");

    let blob_ref = store
        .store(
            path_str(&path),
            Some("asset_1"),
            BlobKind::Original,
            &metadata,
            None,
            PERSONAL,
        )
        .await
        .unwrap();

    assert_eq!(blob_ref.backend, StorageBackend::Telegram);
    assert_eq!(blob_ref.size_bytes, 300_000);
    assert_eq!(blob_ref.sha256.as_deref(), Some(metadata.sha256.as_str()));
    assert_eq!(blob_ref.encryption.mode, EncryptionMode::AesGcmStream);
    assert_eq!(blob_ref.encryption.format_version, 2);
    assert_eq!(blob_ref.encryption.key_epoch, Some(1));
    assert_eq!(
        blob_ref.parts.iter().map(|p| p.index).collect::<Vec<_>>(),
        vec![0, 1, 2, 3]
    );
    assert_eq!(
        blob_ref.parts.iter().take(3).map(|p| p.size_bytes).collect::<Vec<_>>(),
        vec![96 * KIB; 3]
    );
    let layout = device.vault.require().await.unwrap().layout;
    let (_, messages) = device.cloud().read_chat(layout.files_channel_id, None).unwrap();
    let documents: Vec<_> = messages.into_iter().filter(|m| m.media.is_some()).collect();
    assert_eq!(documents.len(), 4);
    for message in &documents {
        let filename = &message.media.as_ref().unwrap().filename;
        assert!(filename.ends_with(".bpart"));
        assert!(!filename.contains(&metadata.original_filename));
    }
    // Telegram only ever holds ciphertext.
    let mut stored = Vec::new();
    for message in &documents {
        let document = device
            .cloud()
            .document_path(layout.files_channel_id, message.id, None)
            .unwrap();
        stored.extend(std::fs::read(document).unwrap());
    }
    let plaintext = std::fs::read(&path).unwrap();
    assert!(!stored.windows(64).any(|window| window == &plaintext[..64]));
    assert_eq!(&stored[..4], b"BNT2");

    let destination = tmp.path().join("restored.mp4");
    assert_eq!(store.download(&blob_ref, &destination).await.unwrap(), destination);
    assert_eq!(std::fs::read(&destination).unwrap(), plaintext);
    assert!(store.probe().await.unwrap());
}

#[tokio::test]
async fn upload_resumes_after_a_crash_mid_part_with_identical_ciphertext() {
    let tmp = tempfile::tempdir().unwrap();
    let device = ready_device(tmp.path()).await;
    let (path, metadata) = video(tmp.path(), 250_000, "video.mp4");
    let file = path_str(&path);
    let store = crashing_store(&device, Some(3), 64 * KIB);

    let error = store
        .store(file, Some("asset_1"), BlobKind::Original, &metadata, None, PERSONAL)
        .await
        .unwrap_err();
    assert_eq!(error.code, "connection_error");
    let sessions = device.upload_sessions();
    let rows = device.session_rows();
    assert_eq!(rows.len(), 1);
    let interrupted = sessions.get(&rows[0]).await.unwrap().unwrap();
    assert_eq!(interrupted.state, UploadState::UPLOADING);
    assert_eq!(interrupted.completed_parts.len(), 2);
    assert_eq!(interrupted.asset_id.as_deref(), Some("asset_1"));
    assert_eq!(interrupted.blob_kind, BlobKind::Original);

    let resumed = crashing_store(&device, None, 64 * KIB);
    let blob_ref = resumed
        .store(file, Some("asset_1"), BlobKind::Original, &metadata, None, PERSONAL)
        .await
        .unwrap();

    assert_eq!(blob_ref.id, interrupted.blob_ref_id);
    let first_two: Vec<RemotePart> = blob_ref.parts[..2].iter().map(|p| p.remote().unwrap()).collect();
    assert_eq!(first_two, interrupted.completed_parts);
    // Completed parts were not uploaded again.
    assert_eq!(device.file_documents().await.len(), 4);
    assert_eq!(blob_ref.parts.len(), 4);
    let restored = tmp.path().join("restored.bin");
    resumed.download(&blob_ref, &restored).await.unwrap();
    assert_eq!(std::fs::read(&restored).unwrap(), std::fs::read(&path).unwrap());
    assert_eq!(
        sessions.get(&rows[0]).await.unwrap().unwrap().state,
        UploadState::COMPLETED
    );
    // A retry after the upload finished returns the same ref without uploading anything.
    let again = resumed
        .store(file, Some("asset_1"), BlobKind::Original, &metadata, None, PERSONAL)
        .await
        .unwrap();
    assert_eq!(again, blob_ref);
    assert_eq!(device.file_documents().await.len(), 4);
}

#[tokio::test]
async fn changed_source_or_epoch_never_reuses_saved_nonces() {
    let tmp = tempfile::tempdir().unwrap();
    let device = ready_device(tmp.path()).await;
    let (path, metadata) = video(tmp.path(), 200_000, "video.mp4");
    let file = path_str(&path);
    let error = crashing_store(&device, Some(2), 64 * KIB)
        .store(file, Some("asset_1"), BlobKind::Original, &metadata, None, PERSONAL)
        .await
        .unwrap_err();
    assert_eq!(error.code, "connection_error");

    // The bytes on disk no longer match what the blob ref describes.
    std::fs::write(&path, crate::support::random_bytes(200_000)).unwrap();
    let changed = device
        .blob_store()
        .store(file, Some("asset_1"), BlobKind::Original, &metadata, None, PERSONAL)
        .await
        .unwrap_err();
    assert_eq!(changed.code, "validation_failed");

    // After a key rotation the half-done upload restarts under the new epoch and its old parts are deleted.
    let (path, metadata) = video(tmp.path(), 200_000, "other.mp4");
    let file = path_str(&path);
    let error = crashing_store(&device, Some(2), 64 * KIB)
        .store(file, Some("asset_2"), BlobKind::Original, &metadata, None, PERSONAL)
        .await
        .unwrap_err();
    assert_eq!(error.code, "connection_error");
    let context = device.vault.require().await.unwrap();
    let before: HashSet<i64> = device.file_documents().await.into_iter().collect();
    device
        .vault
        .update_keyring(&device.crypto.rotate_keyring(&context.keyring).unwrap())
        .await
        .unwrap();

    let blob_ref = device
        .blob_store_sized(64 * KIB)
        .store(file, Some("asset_2"), BlobKind::Original, &metadata, None, PERSONAL)
        .await
        .unwrap();

    assert_eq!(blob_ref.encryption.key_epoch, Some(2));
    let after: HashSet<i64> = device.file_documents().await.into_iter().collect();
    for part in &blob_ref.parts {
        assert!(after.contains(&part.message_id.parse::<i64>().unwrap()));
    }
    assert_eq!(before.difference(&after).count(), 1); // the stale epoch-1 part of asset_2 is gone
}

#[tokio::test]
async fn range_reads_decrypt_only_the_needed_segments() {
    let tmp = tempfile::tempdir().unwrap();
    let device = ready_device(tmp.path()).await;
    let store = device.blob_store_sized(700 * KIB);
    let (path, metadata) = video(tmp.path(), (5 * MIB / 2) as usize, "video.mp4");
    let blob_ref = store
        .store(
            path_str(&path),
            Some("asset_1"),
            BlobKind::Original,
            &metadata,
            None,
            PERSONAL,
        )
        .await
        .unwrap();
    let plaintext = std::fs::read(&path).unwrap();
    let size = plaintext.len() as i64;
    assert_eq!(blob_ref.parts.len(), 4);

    for (start, length) in [
        (0, 10),
        (MIB - 5, 10),
        (700 * KIB - 3, 9),
        (2 * MIB, 4096),
        (size - 7, 7),
    ] {
        let expected = plaintext[start as usize..(start + length) as usize].to_vec();
        assert_eq!(store.read_range(&blob_ref, start, length).await.unwrap(), expected);
    }
    assert_eq!(
        store.read_range(&blob_ref, size - 3, 100).await.unwrap(),
        plaintext[plaintext.len() - 3..].to_vec()
    );
    assert!(store.read_range(&blob_ref, size + 10, 5).await.unwrap().is_empty());
    assert!(store.read_range(&blob_ref, 5, 0).await.unwrap().is_empty());
    assert_eq!(
        store.read_range(&blob_ref, -1, 4).await.unwrap_err().code,
        "validation_failed"
    );
}

#[tokio::test]
async fn delete_ref_removes_every_part_and_the_session() {
    let tmp = tempfile::tempdir().unwrap();
    let device = ready_device(tmp.path()).await;
    let store = device.blob_store_sized(64 * KIB);
    let (path, metadata) = video(tmp.path(), 150_000, "video.mp4");
    let blob_ref = store
        .store(
            path_str(&path),
            Some("asset_1"),
            BlobKind::Original,
            &metadata,
            None,
            PERSONAL,
        )
        .await
        .unwrap();

    store.delete_ref(&blob_ref).await.unwrap();

    assert!(device.file_documents().await.is_empty());
    assert!(device.session_rows().is_empty());
    store.delete_ref(&blob_ref).await.unwrap(); // already gone: still fine
}

#[tokio::test]
async fn tampered_or_truncated_parts_fail_authentication() {
    let tmp = tempfile::tempdir().unwrap();
    let device = ready_device(tmp.path()).await;
    let store = device.blob_store_sized(64 * KIB);
    let (path, metadata) = video(tmp.path(), 100_000, "video.mp4");
    let blob_ref = store
        .store(
            path_str(&path),
            Some("asset_1"),
            BlobKind::Original,
            &metadata,
            None,
            PERSONAL,
        )
        .await
        .unwrap();
    let layout = device.vault.require().await.unwrap().layout;
    let document = device
        .cloud()
        .document_path(
            layout.files_channel_id,
            blob_ref.parts[1].message_id.parse().unwrap(),
            None,
        )
        .unwrap();
    let mut data = std::fs::read(&document).unwrap();
    data[100] ^= 0x01;
    std::fs::write(&document, data).unwrap();

    let out = tmp.path().join("out.bin");
    assert_eq!(
        store.download(&blob_ref, &out).await.unwrap_err().code,
        "integrity_failed"
    );
    assert!(!out.exists());
    assert_eq!(
        store.read_range(&blob_ref, 64 * KIB, 10).await.unwrap_err().code,
        "integrity_failed"
    );
    let mut truncated = blob_ref.clone();
    truncated.parts = blob_ref.parts[..1].to_vec().into();
    assert_eq!(
        store.download(&truncated, &out).await.unwrap_err().code,
        "integrity_failed"
    );
}

#[tokio::test]
async fn small_blobs_upload_in_albums_of_ten() {
    let tmp = tempfile::tempdir().unwrap();
    let device = ready_device(tmp.path()).await;
    let albums = Arc::new(AlbumParts {
        inner: device.runtime.parts.clone(),
        albums: Mutex::new(Vec::new()),
    });
    let store = device.blob_store_with(StoreOptions {
        capabilities: PartStoreCapabilities {
            batch: Some(albums.clone()),
            ..PartStoreCapabilities::default()
        },
        part_size_bytes: MIB,
        ..StoreOptions::default()
    });
    let mut uploads = Vec::new();
    for index in 0..12 {
        let (path, metadata) = source(tmp.path(), 2_000 + index, &format!("thumb-{index}.jpg"), "image/jpeg");
        uploads.push(RemoteBlobUpload {
            source_ref: path_str(&path).to_string(),
            asset_id: Some(format!("asset_{index}")),
            kind: BlobKind::Thumbnail,
            metadata,
            space_id: PERSONAL.to_string(),
        });
    }
    let (large_path, large_metadata) = video(tmp.path(), 3 * MIB as usize, "big.mp4");
    uploads.push(RemoteBlobUpload {
        source_ref: path_str(&large_path).to_string(),
        asset_id: Some("asset_big".to_string()),
        kind: BlobKind::Original,
        metadata: large_metadata,
        space_id: PERSONAL.to_string(),
    });

    let refs = store.store_many(&uploads).await.unwrap();

    let recorded = albums.albums.lock().clone();
    assert_eq!(recorded.iter().map(Vec::len).collect::<Vec<_>>(), vec![10, 2]);
    assert!(recorded.iter().flatten().all(|name| name.ends_with(".bpart")));
    assert_eq!(
        refs.iter().map(|r| r.asset_id.clone()).collect::<Vec<_>>(),
        uploads.iter().map(|u| u.asset_id.clone()).collect::<Vec<_>>()
    );
    assert!(refs[..12].iter().all(|r| r.parts.len() == 1));
    assert_eq!(refs[12].parts.len(), 4); // 3 MiB + v2 overhead
    for (upload, blob_ref) in uploads.iter().zip(&refs) {
        let restored = tmp.path().join(format!("restored-{}", blob_ref.id));
        store.download(blob_ref, &restored).await.unwrap();
        assert_eq!(
            std::fs::read(&restored).unwrap(),
            std::fs::read(&upload.source_ref).unwrap()
        );
    }
    // Completed sessions are reused.
    assert_eq!(store.store_many(&uploads[..3]).await.unwrap(), refs[..3].to_vec());
}

#[tokio::test]
async fn the_store_needs_an_unlocked_vault() {
    let tmp = tempfile::tempdir().unwrap();
    let first = ready_device(tmp.path()).await;
    let other = make_vault_device(tmp.path(), &tmp.path().join("cloud"), "other");
    other.sign_in().await;
    let (path, metadata) = video(tmp.path(), 1000, "video.mp4");
    let file = path_str(&path);

    assert!(!other.blob_store().probe().await.unwrap());
    assert_eq!(
        other
            .blob_store()
            .store(file, None, BlobKind::Original, &metadata, None, PERSONAL)
            .await
            .unwrap_err()
            .code,
        "vault_locked"
    );
    let blob_ref = first
        .blob_store()
        .store(file, None, BlobKind::Original, &metadata, None, PERSONAL)
        .await
        .unwrap();
    assert_eq!(
        other
            .blob_store()
            .download(&blob_ref, &tmp.path().join("x"))
            .await
            .unwrap_err()
            .code,
        "vault_locked"
    );
}

#[test]
fn ciphertext_ranges_map_to_part_offsets() {
    let parts = vec![
        BlobPart::new(0, "-1", "1", 100).unwrap(),
        BlobPart::new(1, "-1", "2", 100).unwrap(),
        BlobPart::new(2, "-1", "3", 40).unwrap(),
    ];
    let slices = |offset, length| -> Vec<(i64, i64, i64)> {
        map_ciphertext_range(&parts, offset, length)
            .into_iter()
            .map(|(part, start, len)| (part.index, start, len))
            .collect()
    };

    assert_eq!(slices(0, 36), vec![(0, 0, 36)]);
    assert_eq!(slices(90, 20), vec![(0, 90, 10), (1, 0, 10)]);
    assert_eq!(slices(100, 100), vec![(1, 0, 100)]);
    assert_eq!(slices(150, 500), vec![(1, 50, 50), (2, 0, 40)]);
    assert_eq!(slices(240, 10), vec![]);
}

/// Another file sealed with the same vault keys decrypts fine, so only the synced header digest can tell the swap
/// apart, also on range reads where the plaintext sha256 is never checked.
#[tokio::test]
async fn ciphertext_is_bound_to_its_blob_ref_by_the_header_digest() {
    let tmp = tempfile::tempdir().unwrap();
    let device = ready_device(tmp.path()).await;
    let store = device.blob_store_sized(64 * KIB);
    let (video_path, video_meta) = video(tmp.path(), 40_000, "video.mp4");
    let (other_path, other_meta) = video(tmp.path(), 40_000, "other.mp4");
    let blob_ref = store
        .store(
            path_str(&video_path),
            Some("asset_1"),
            BlobKind::Original,
            &video_meta,
            None,
            PERSONAL,
        )
        .await
        .unwrap();
    let other_ref = store
        .store(
            path_str(&other_path),
            Some("asset_2"),
            BlobKind::Original,
            &other_meta,
            None,
            PERSONAL,
        )
        .await
        .unwrap();
    let digest = blob_ref.encryption.cipher_header_sha256.clone().unwrap();
    assert_eq!(digest.len(), 43);
    assert_ne!(Some(&digest), other_ref.encryption.cipher_header_sha256.as_ref());
    if let Some(stored) = store.get(&blob_ref.id).await.unwrap() {
        assert_eq!(stored.encryption.cipher_header_sha256.as_ref(), Some(&digest));
    }

    let mut swapped = blob_ref.clone();
    swapped.parts = other_ref.parts.clone();
    swapped.sha256 = None;
    let error = store.read_range(&swapped, 0, 16).await.unwrap_err();
    assert_eq!(error.code, "integrity_failed");
    assert_eq!(error.details["what"], "blob_header");
    let swapped_out = tmp.path().join("swapped.bin");
    assert_eq!(
        store.download(&swapped, &swapped_out).await.unwrap_err().code,
        "integrity_failed"
    );
    assert!(!swapped_out.exists());

    // Refs synced before the digest existed keep working (nothing to compare against).
    let mut legacy = swapped.clone();
    legacy.encryption.cipher_header_sha256 = None;
    assert_eq!(
        store.read_range(&legacy, 0, 16).await.unwrap(),
        std::fs::read(&other_path).unwrap()[..16].to_vec()
    );
    assert_eq!(
        store.read_range(&blob_ref, 0, 16).await.unwrap(),
        std::fs::read(&video_path).unwrap()[..16].to_vec()
    );
}

/// A NULL-digest ref gets the digest of the ciphertext it fully authenticated, so range reads catch swaps.
#[tokio::test]
async fn a_full_download_pins_the_header_of_a_ref_synced_without_one() {
    let tmp = tempfile::tempdir().unwrap();
    let device = ready_device(tmp.path()).await;
    let store = device.blob_store_sized(64 * KIB);
    let catalog = device.catalog();
    let (video_path, video_meta) = video(tmp.path(), 40_000, "video.mp4");
    let (other_path, other_meta) = video(tmp.path(), 40_000, "other.mp4");
    let blob_ref = store
        .store(
            path_str(&video_path),
            None,
            BlobKind::Original,
            &video_meta,
            None,
            PERSONAL,
        )
        .await
        .unwrap();
    let other_ref = store
        .store(
            path_str(&other_path),
            None,
            BlobKind::Original,
            &other_meta,
            None,
            PERSONAL,
        )
        .await
        .unwrap();
    let digest = blob_ref.encryption.cipher_header_sha256.clone();
    let mut legacy = blob_ref.clone();
    legacy.encryption.cipher_header_sha256 = None;
    catalog.add(&legacy).await.unwrap();
    let mut swapped = legacy.clone();
    swapped.parts = other_ref.parts.clone();
    let stored_header = || async {
        catalog
            .get(&blob_ref.id)
            .await
            .unwrap()
            .unwrap()
            .encryption
            .cipher_header_sha256
    };
    let video_bytes = std::fs::read(&video_path).unwrap();
    let other_bytes = std::fs::read(&other_path).unwrap();

    // Before the backfill a swap is invisible to range reads (no plaintext sha256 to compare).
    assert_eq!(
        store.read_range(&swapped, 0, 16).await.unwrap(),
        other_bytes[..16].to_vec()
    );
    // A swapped full download fails the plaintext sha256 and pins nothing.
    let swapped_out = tmp.path().join("swapped.bin");
    assert_eq!(
        store.download(&swapped, &swapped_out).await.unwrap_err().code,
        "integrity_failed"
    );
    assert_eq!(stored_header().await, None);

    let video_out = tmp.path().join("video.out");
    store.download(&legacy, &video_out).await.unwrap();
    assert_eq!(std::fs::read(&video_out).unwrap(), video_bytes);
    assert_eq!(stored_header().await, digest);

    // The in-memory ref still says NULL; the store uses the pinned digest.
    assert_eq!(
        store.read_range(&legacy, 0, 16).await.unwrap(),
        video_bytes[..16].to_vec()
    );
    let error = store.read_range(&swapped, 0, 16).await.unwrap_err();
    assert_eq!(error.code, "integrity_failed");
    assert_eq!(error.details["what"], "blob_header");
    assert_eq!(
        store.download(&swapped, &swapped_out).await.unwrap_err().code,
        "integrity_failed"
    );

    // A set digest is never overwritten.
    let other_digest = other_ref.encryption.cipher_header_sha256.clone().unwrap_or_default();
    assert!(!catalog.pin_cipher_header(&blob_ref.id, &other_digest).await.unwrap());
    assert_eq!(stored_header().await, digest);
}
