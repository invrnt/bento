//! Content-addressed plaintext blobs under `uploads/`.
//!
//! Layout: `<root>/blobs/<kind>/<sha[0:2]>/<sha[2:4]>/<sha>`, blob id `local_<kind>_<sha>`. A shared space has files
//! and ids of its own, `blobs/<kind>/<space>/<sha[0:2]>/<sha[2:4]>/<sha>` and `local_<kind>_<space>_<sha>`: the same
//! bytes may be waiting in several spaces, and what happens to them in one never touches another.

use std::io;
use std::path::{Component, Path, PathBuf};

use async_trait::async_trait;
use bento_domain::assets::AssetMetadata;
use bento_domain::errors::DomainError;
use bento_domain::file_io::sha256_file;
use bento_domain::security::{EncryptionMetadata, EncryptionMode};
use bento_domain::spaces::{PERSONAL_SPACE_ID, SHARED_SPACE_PREFIX, is_shared_space_id};
use bento_domain::storage::{BlobKind, BlobRef, StorageBackend};
use bento_ports::blob_store::{BlobStorePort, StoreOptions};

use super::{is_relative_to, make_temp_file, resolve_path, to_thread};

#[derive(Debug, Clone)]
pub struct LocalBlobStoreAdapter {
    root_dir: PathBuf,
}

impl LocalBlobStoreAdapter {
    pub fn new(root_dir: impl Into<PathBuf>) -> Self {
        Self {
            root_dir: root_dir.into(),
        }
    }

    pub async fn probe(&self) -> Result<bool, DomainError> {
        let root = self.root_dir.clone();
        to_thread(move || std::fs::create_dir_all(root))
            .await?
            .map_err(|_| unavailable())?;
        Ok(true)
    }

    pub async fn store(
        &self,
        source_ref: &str,
        asset_id: Option<&str>,
        kind: BlobKind,
        metadata: &AssetMetadata,
        options: StoreOptions,
    ) -> Result<BlobRef, DomainError> {
        let StoreOptions { encryption, space_id } = options;
        let encryption = encryption.unwrap_or_else(none_encryption);
        if space_id != PERSONAL_SPACE_ID && !is_shared_space_id(&space_id) {
            return Err(DomainError::validation_failed("Invalid space id", None));
        }
        let source_path = PathBuf::from(source_ref);
        if !source_path.is_file() {
            return Err(unavailable());
        }

        let hashed = source_path.clone();
        let actual_sha256 = to_thread(move || sha256_file(&hashed))
            .await?
            .map_err(|_| unavailable())?;
        if actual_sha256 != metadata.sha256 {
            return Err(DomainError::validation_failed(
                "Blob sha256 does not match metadata",
                None,
            ));
        }

        let blob_id = blob_id(&space_id, kind, &metadata.sha256);
        let object_key = object_key(&space_id, kind, &metadata.sha256);
        let target_path = self.root_dir.join(&object_key);
        to_thread(move || copy_atomic(&source_path, &target_path))
            .await?
            .map_err(|_| unavailable())?;

        Ok(BlobRef {
            id: blob_id,
            asset_id: asset_id.map(str::to_owned),
            backend: StorageBackend::Local,
            kind,
            object_key: posix(&object_key),
            size_bytes: metadata.size_bytes,
            sha256: Some(metadata.sha256.clone()),
            chat_id: None,
            message_id: None,
            file_id: None,
            file_unique_id: None,
            encryption,
            parts: Default::default(),
            space_id,
        })
    }

    pub async fn get(&self, blob_id: &str) -> Result<Option<BlobRef>, DomainError> {
        let (space_id, kind, sha256) = parse_blob_id(blob_id)?;
        let object_key = object_key(&space_id, kind, &sha256);
        let path = self.root_dir.join(&object_key);
        let size = to_thread(move || {
            std::fs::metadata(&path)
                .ok()
                .filter(|info| info.is_file())
                .map(|info| info.len())
        })
        .await?;
        let Some(size_bytes) = size else {
            return Ok(None);
        };
        Ok(Some(BlobRef {
            id: blob_id.to_owned(),
            asset_id: None,
            backend: StorageBackend::Local,
            kind,
            object_key: posix(&object_key),
            size_bytes: i64::try_from(size_bytes).unwrap_or(i64::MAX),
            sha256: Some(sha256),
            chat_id: None,
            message_id: None,
            file_id: None,
            file_unique_id: None,
            encryption: none_encryption(),
            parts: Default::default(),
            space_id,
        }))
    }

    pub async fn exists(&self, blob_id: &str) -> Result<bool, DomainError> {
        let (space_id, kind, sha256) = parse_blob_id(blob_id)?;
        let path = self.root_dir.join(object_key(&space_id, kind, &sha256));
        to_thread(move || path.is_file()).await
    }

    pub async fn delete(&self, blob_id: &str) -> Result<(), DomainError> {
        let (space_id, kind, sha256) = parse_blob_id(blob_id)?;
        let path = self.root_dir.join(object_key(&space_id, kind, &sha256));
        to_thread(move || delete_if_present(&path))
            .await?
            .map_err(|_| unavailable())
    }

    pub async fn download(&self, blob_ref: &BlobRef, destination_path: &Path) -> Result<PathBuf, DomainError> {
        if blob_ref.backend != StorageBackend::Local {
            return Err(unavailable());
        }
        let object_path = Path::new(&blob_ref.object_key);
        if object_path.is_absolute()
            || object_path.has_root()
            || object_path
                .components()
                .any(|part| matches!(part, Component::ParentDir | Component::Prefix(_)))
        {
            return Err(DomainError::validation_failed("Invalid blob object key", None));
        }
        let source_path = resolve_path(&self.root_dir.join(object_path));
        let root = resolve_path(&self.root_dir);
        if !is_relative_to(&source_path, &root) || !source_path.is_file() {
            return Err(unavailable());
        }
        let target_path = destination_path.to_path_buf();
        let target = target_path.clone();
        to_thread(move || copy_atomic(&source_path, &target))
            .await?
            .map_err(|_| unavailable())?;
        Ok(target_path)
    }
}

#[async_trait]
impl BlobStorePort for LocalBlobStoreAdapter {
    async fn probe(&self) -> Result<bool, DomainError> {
        LocalBlobStoreAdapter::probe(self).await
    }

    async fn store(
        &self,
        source_ref: &str,
        asset_id: Option<&str>,
        kind: BlobKind,
        metadata: &AssetMetadata,
        options: StoreOptions,
    ) -> Result<BlobRef, DomainError> {
        LocalBlobStoreAdapter::store(self, source_ref, asset_id, kind, metadata, options).await
    }

    async fn get(&self, blob_id: &str) -> Result<Option<BlobRef>, DomainError> {
        LocalBlobStoreAdapter::get(self, blob_id).await
    }

    async fn download(&self, blob_ref: &BlobRef, destination_path: &Path) -> Result<PathBuf, DomainError> {
        LocalBlobStoreAdapter::download(self, blob_ref, destination_path).await
    }

    async fn delete(&self, blob_id: &str) -> Result<(), DomainError> {
        LocalBlobStoreAdapter::delete(self, blob_id).await
    }
}

fn unavailable() -> DomainError {
    DomainError::storage_unavailable(StorageBackend::Local.as_str())
}

fn none_encryption() -> EncryptionMetadata {
    EncryptionMetadata {
        mode: EncryptionMode::None,
        ..EncryptionMetadata::default()
    }
}

/// Sync drops ids by their `local_` prefix and the orphan sweep reads the sha256 at the end: keep both in place.
fn blob_id(space_id: &str, kind: BlobKind, sha256: &str) -> String {
    if space_id == PERSONAL_SPACE_ID {
        format!("local_{}_{sha256}", kind.as_str())
    } else {
        format!("local_{}_{space_id}_{sha256}", kind.as_str())
    }
}

/// `(space, kind, sha256)`.
fn parse_blob_id(blob_id: &str) -> Result<(String, BlobKind, String), DomainError> {
    if blob_id.contains('/') || blob_id.contains('\\') || blob_id.contains("..") {
        return Err(DomainError::validation_failed("Invalid local blob id", None));
    }
    // Split at most twice: the kind may itself contain `_` (`thumbnail_pack`), so the sha256 is the last 64
    // characters after the kind, and then fails the length check for such kinds.
    let parts: Vec<&str> = blob_id.splitn(3, '_').collect();
    if parts.len() != 3 || parts[0] != "local" {
        return Err(DomainError::validation_failed("Invalid local blob id", None));
    }
    let kind = parts[1]
        .parse::<BlobKind>()
        .map_err(|_| DomainError::validation_failed("Invalid local blob kind", None))?;
    let (space_id, sha256) = if parts[2].starts_with(SHARED_SPACE_PREFIX) {
        // The space id may contain `_`, the sha256 of these ids does not.
        parts[2]
            .rsplit_once('_')
            .filter(|(space_id, _)| is_shared_space_id(space_id))
            .ok_or_else(|| DomainError::validation_failed("Invalid local blob space", None))?
    } else {
        (PERSONAL_SPACE_ID, parts[2])
    };
    if sha256.chars().count() != 64 {
        return Err(DomainError::validation_failed("Invalid local blob sha256", None));
    }
    if !is_hex_int_literal(sha256) {
        return Err(DomainError::validation_failed("Invalid local blob sha256", None));
    }
    Ok((space_id.to_owned(), kind, sha256.to_owned()))
}

/// `int(value, 16)` accepts hex digits with `_` between digits; the 64-char rule above bounds it.
fn is_hex_int_literal(value: &str) -> bool {
    let bytes = value.as_bytes();
    if bytes.is_empty() || bytes[0] == b'_' || bytes[bytes.len() - 1] == b'_' {
        return false;
    }
    let mut previous_underscore = false;
    for &byte in bytes {
        if byte == b'_' {
            if previous_underscore {
                return false;
            }
            previous_underscore = true;
        } else if byte.is_ascii_hexdigit() {
            previous_underscore = false;
        } else {
            return false;
        }
    }
    true
}

fn object_key(space_id: &str, kind: BlobKind, sha256: &str) -> PathBuf {
    let first = sha256.get(..2).unwrap_or("");
    let second = sha256.get(2..4).unwrap_or("");
    let mut root = PathBuf::from("blobs").join(kind.as_str());
    if space_id != PERSONAL_SPACE_ID {
        root.push(space_id);
    }
    root.join(first).join(second).join(sha256)
}

fn posix(path: &Path) -> String {
    path.components()
        .map(|part| part.as_os_str().to_string_lossy().into_owned())
        .collect::<Vec<_>>()
        .join("/")
}

pub(crate) fn copy_atomic(source_path: &Path, target_path: &Path) -> io::Result<()> {
    let parent = target_path
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."));
    std::fs::create_dir_all(&parent)?;
    let (mut temp_file, temp_path) = make_temp_file(&parent, "tmp", "")?;
    let result = (|| {
        let mut source = std::fs::File::open(source_path)?;
        io::copy(&mut source, &mut temp_file)?;
        drop(temp_file);
        std::fs::rename(&temp_path, target_path)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&temp_path);
    }
    result
}

fn delete_if_present(path: &Path) -> io::Result<()> {
    match std::fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(err),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sha2::{Digest, Sha256};

    fn metadata(content: &[u8], sha256: &str) -> AssetMetadata {
        AssetMetadata {
            original_filename: "upload.txt".to_owned(),
            mime_type: "text/plain".to_owned(),
            size_bytes: content.len() as i64,
            sha256: sha256.to_owned(),
            taken_at: None,
            exif: None,
            taken_offset_min: None,
            taken_local: None,
            taken_source: None,
            width: None,
            height: None,
            duration_ms: None,
            gps_lat: None,
            gps_lon: None,
            camera_make: None,
            camera_model: None,
            media_subtype: None,
            motion_video_bytes: None,
            thumbhash: None,
        }
    }

    #[tokio::test]
    async fn local_blob_store_put_get_exists_delete() {
        let tmp = tempfile::tempdir().unwrap();
        let source = tmp.path().join("upload.txt");
        let content = b"private document";
        std::fs::write(&source, content).unwrap();
        let sha256 = hex::encode(Sha256::digest(content));
        let store = LocalBlobStoreAdapter::new(tmp.path().join("storage"));

        let blob_ref = store
            .store(
                source.to_str().unwrap(),
                Some("asset_1"),
                BlobKind::Original,
                &metadata(content, &sha256),
                StoreOptions::default(),
            )
            .await
            .unwrap();

        assert_eq!(blob_ref.backend, StorageBackend::Local);
        assert_eq!(
            blob_ref.object_key,
            format!("blobs/original/{}/{}/{}", &sha256[..2], &sha256[2..4], sha256)
        );
        assert_eq!(
            std::fs::read(tmp.path().join("storage").join(&blob_ref.object_key)).unwrap(),
            content
        );
        assert!(store.exists(&blob_ref.id).await.unwrap());
        let fetched = store.get(&blob_ref.id).await.unwrap().unwrap();
        assert_eq!(fetched.asset_id, None);
        assert_eq!(fetched.object_key, blob_ref.object_key);
        assert_eq!(fetched.size_bytes, content.len() as i64);
        assert_eq!(fetched.sha256.as_deref(), Some(sha256.as_str()));

        store.delete(&blob_ref.id).await.unwrap();

        assert!(!store.exists(&blob_ref.id).await.unwrap());
        assert!(store.get(&blob_ref.id).await.unwrap().is_none());
    }

    #[tokio::test]
    async fn each_space_has_its_own_id_and_file_for_the_same_bytes() {
        let tmp = tempfile::tempdir().unwrap();
        let source = tmp.path().join("upload.txt");
        let content = b"the same photo";
        std::fs::write(&source, content).unwrap();
        let sha256 = hex::encode(Sha256::digest(content));
        let store = LocalBlobStoreAdapter::new(tmp.path().join("storage"));
        let spaces = [
            PERSONAL_SPACE_ID,
            "spc_aaaaaaaaaaaaaaaaaaaaaa",
            "spc__b-b_b-b_b-b_b-b_b-b__",
        ];
        let mut stored = Vec::new();
        for space_id in spaces {
            let options = StoreOptions {
                space_id: space_id.to_owned(),
                ..StoreOptions::default()
            };
            let blob_ref = store
                .store(
                    source.to_str().unwrap(),
                    Some("asset_1"),
                    BlobKind::Original,
                    &metadata(content, &sha256),
                    options,
                )
                .await
                .unwrap();
            assert_eq!(blob_ref.space_id, space_id);
            assert!(blob_ref.id.starts_with("local_original_") && blob_ref.id.ends_with(&sha256));
            let fetched = store.get(&blob_ref.id).await.unwrap().unwrap();
            assert_eq!(
                (fetched.space_id, fetched.object_key, fetched.sha256),
                (space_id.to_owned(), blob_ref.object_key.clone(), Some(sha256.clone()))
            );
            stored.push(blob_ref);
        }
        assert_eq!(
            stored[0].id,
            format!("local_original_{sha256}"),
            "personal ids never change"
        );

        for deleted in 0..stored.len() {
            store.delete(&stored[deleted].id).await.unwrap();
            for (index, blob_ref) in stored.iter().enumerate() {
                assert_eq!(
                    store.exists(&blob_ref.id).await.unwrap(),
                    index > deleted,
                    "{}",
                    blob_ref.id
                );
            }
        }
        let options = StoreOptions {
            space_id: "../elsewhere".to_owned(),
            ..StoreOptions::default()
        };
        let refused = store
            .store(
                source.to_str().unwrap(),
                None,
                BlobKind::Original,
                &metadata(content, &sha256),
                options,
            )
            .await;
        assert_eq!(refused.unwrap_err().code, "validation_failed");
    }

    #[tokio::test]
    async fn local_blob_store_rejects_path_traversal_blob_ids() {
        let tmp = tempfile::tempdir().unwrap();
        let store = LocalBlobStoreAdapter::new(tmp.path().join("storage"));
        for blob_id in ["../outside", "local_original_../outside", r"local_original_aa\outside"] {
            let err = store.exists(blob_id).await.unwrap_err();
            assert_eq!(err.code, "validation_failed");
        }
        let sha256 = "a".repeat(64);
        for blob_id in [
            "local_original_xyz".to_owned(),
            format!("local_original_spc_short_{sha256}"),
            format!("local_original_spc_{}", "a".repeat(22)),
            format!("local_original_spc_{}_{}", "a".repeat(22), "a".repeat(63)),
        ] {
            let err = store.get(&blob_id).await.unwrap_err();
            assert_eq!(err.code, "validation_failed", "{blob_id}");
        }
        assert_eq!(
            store
                .delete(&format!("local_bogus_{}", "a".repeat(64)))
                .await
                .unwrap_err()
                .code,
            "validation_failed"
        );
    }

    #[tokio::test]
    async fn download_rejects_object_keys_outside_the_root() {
        let tmp = tempfile::tempdir().unwrap();
        let store = LocalBlobStoreAdapter::new(tmp.path().join("storage"));
        let mut blob_ref = BlobRef {
            id: "local_original_x".to_owned(),
            asset_id: None,
            backend: StorageBackend::Local,
            kind: BlobKind::Original,
            object_key: "../secret".to_owned(),
            size_bytes: 1,
            sha256: None,
            chat_id: None,
            message_id: None,
            file_id: None,
            file_unique_id: None,
            encryption: none_encryption(),
            parts: Default::default(),
            space_id: PERSONAL_SPACE_ID.to_owned(),
        };
        let target = tmp.path().join("out");
        assert_eq!(
            store.download(&blob_ref, &target).await.unwrap_err().code,
            "validation_failed"
        );
        blob_ref.object_key = "/etc/passwd".to_owned();
        assert_eq!(
            store.download(&blob_ref, &target).await.unwrap_err().code,
            "validation_failed"
        );
        blob_ref.object_key = "blobs/missing".to_owned();
        assert_eq!(
            store.download(&blob_ref, &target).await.unwrap_err().code,
            "storage_unavailable"
        );
    }
}
