//! Encrypted blobs in the vault Files channel (architecture/telegram-first.md § Blob format v2, § Rate and size).
//!
//! A blob is one continuous v2 ciphertext stream split into `<opaque>.bpart` documents of `part_size` bytes, so a
//! plaintext range maps to ciphertext segments and then to `(part, offset_in_part)`. Uploads are resumable at part
//! granularity through `upload_sessions`: the session id is derived from the source content, and its saved
//! `file_salt`/`nonce_prefix` are reused only for the very same bytes, which makes the re-encryption identical.
//!
//! Sends are idempotent across crashes: a part's document name is derived from its session (`part_filename`), so
//! when a resumed session is about to send a part again, a part store that can look documents up (`PartLocator`)
//! first checks whether the earlier attempt's message reached the channel (answer lost, or the process died before
//! the part was recorded) and adopts it when name and size match, instead of posting a duplicate.
//!
//! Every blob belongs to one space (`BlobRef.space_id`, `upload_sessions.space_id`): its parts go to that space's
//! Files channel, sealed with that space's keyring (`SpaceSessionPort`).
//!
//! What a ref says about its parts may come from somebody else, so it never chooses what is touched: a part of any
//! other channel is neither read nor deleted, and deleting leaves alone the messages another asset's blob points to
//! and, in a shared space, those whose document is not the part this very blob uploaded (`part_name`).
//!
//! Works with any `RemotePartStorePort` (MTProto or the fake cloud). The optional part-store
//! capabilities are explicit: the composition root hands them over in
//! `PartStoreCapabilities` (usually the same `Arc` as `parts`, coerced to each capability trait).

use std::collections::{HashMap, HashSet};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use async_trait::async_trait;
use bento_domain::assets::AssetMetadata;
use bento_domain::errors::DomainError;
use bento_domain::security::{BlobCipherParams, EncryptionMetadata, EncryptionMode, VaultKeyring};
use bento_domain::spaces::PERSONAL_SPACE_ID;
use bento_domain::storage::{BlobKind, BlobPart, BlobRef, MAX_BLOB_PARTS, StorageBackend};
use bento_domain::telegram::{ALBUM_MAX_DOCUMENTS, RemotePart, is_same_channel};
use bento_domain::vault::VaultLayout;
use bento_ports::blob_store::{BlobStorePort, RemoteBlobStorePort, RemoteBlobUpload, StoreOptions};
use bento_ports::repositories::ClockPort;
use bento_ports::security::{BlobCipherPort, ReadCiphertext};
use bento_ports::spaces::{SpaceContext, SpaceSessionPort};
use bento_ports::telegram::RemotePartStorePort;
use chrono::{DateTime, Duration, Utc};
use futures::future::BoxFuture;
use once_cell::sync::Lazy;
use rusqlite::OptionalExtension;
use serde_json::{Value as JsonValue, json};
use sha2::{Digest, Sha256};

use super::{TempPath, make_temp_dir, to_thread};
use crate::backup::sql::{DbExt, db_err, json_text, opt_text, opt_time, parse_enum, req_time, sql_err, to_db_time};
use crate::db::Database;
use rusqlite::types::Value;

pub const MIB: i64 = 1024 * 1024;
pub const MAX_PART_BYTES: i64 = 1950 * MIB;
pub const PREMIUM_MAX_PART_BYTES: i64 = 3900 * MIB;
pub const ALBUM_SIZE: usize = ALBUM_MAX_DOCUMENTS as usize;
pub const DEFAULT_SMALL_BLOB_BYTES: i64 = 8 * MIB;
pub const DEFAULT_PART_SIZE_BYTES: i64 = 512 * MIB;
pub const BLOB_FORMAT_VERSION: i64 = 2;
pub const PART_SUFFIX: &str = ".bpart";
pub static COMPLETED_SESSION_TTL: Lazy<Duration> = Lazy::new(|| Duration::days(7));
const COPY_CHUNK: usize = 4 * 1024 * 1024;

/// `upload_sessions.state` values.
pub struct UploadState;

impl UploadState {
    pub const UPLOADING: &'static str = "uploading";
    pub const COMPLETED: &'static str = "completed";
}

#[derive(Debug, Clone)]
pub struct UploadSession {
    pub id: String,
    pub blob_ref_id: String,
    pub asset_id: Option<String>,
    pub source_path: String,
    pub blob_kind: BlobKind,
    pub params: BlobCipherParams,
    pub plaintext_size: i64,
    pub ciphertext_size: i64,
    pub completed_parts: Vec<RemotePart>,
    pub state: String,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub space_id: String,
    /// Loaded from the store, not created by this attempt: an earlier attempt may have sent the next part.
    pub resumed: bool,
}

impl PartialEq for UploadSession {
    /// `resumed` is excluded from comparisons (`field(compare=False)`).
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id
            && self.blob_ref_id == other.blob_ref_id
            && self.asset_id == other.asset_id
            && self.source_path == other.source_path
            && self.blob_kind == other.blob_kind
            && self.params == other.params
            && self.plaintext_size == other.plaintext_size
            && self.ciphertext_size == other.ciphertext_size
            && self.completed_parts == other.completed_parts
            && self.state == other.state
            && self.created_at == other.created_at
            && self.updated_at == other.updated_at
            && self.space_id == other.space_id
    }
}

impl UploadSession {
    pub fn bytes_done(&self) -> i64 {
        self.completed_parts.iter().map(|part| part.size_bytes).sum()
    }
}

#[async_trait]
pub trait UploadSessionStorePort: Send + Sync {
    async fn get(&self, session_id: &str) -> Result<Option<UploadSession>, DomainError>;

    async fn save(&self, session: &UploadSession) -> Result<(), DomainError>;

    async fn delete(&self, session_id: &str) -> Result<(), DomainError>;

    async fn delete_for_blob(&self, blob_ref_id: &str) -> Result<(), DomainError>;

    async fn purge_completed(&self, before: DateTime<Utc>) -> Result<i64, DomainError>;
}

#[async_trait]
pub trait BlobRefLookupPort: Send + Sync {
    async fn get(&self, blob_id: &str) -> Result<Option<BlobRef>, DomainError>;

    /// Store the header digest of a ref that has none (local only, no sync op); never overwrite a set one.
    async fn pin_cipher_header(&self, blob_id: &str, cipher_header_sha256: &str) -> Result<bool, DomainError>;

    /// The Files channel this device recorded for the space, readable while the space is locked.
    async fn files_channel_id(&self, space_id: &str) -> Result<Option<i64>, DomainError>;

    /// Which of these messages (of the Files channel of its space) a blob of another asset also names as a part.
    async fn used_by_other_assets(&self, blob_ref: &BlobRef, message_ids: &[i64]) -> Result<HashSet<i64>, DomainError>;
}

/// Optional capability of a part store: one album request for up to 10 documents.
#[async_trait]
pub trait PartBatchUploader: Send + Sync {
    async fn upload_parts(
        &self,
        layout: &VaultLayout,
        items: &[(PathBuf, String)],
    ) -> Result<Vec<RemotePart>, DomainError>;
}

/// Optional capability of a part store: find an already sent part document by its unique name and size.
#[async_trait]
pub trait PartLocator: Send + Sync {
    async fn find_part(
        &self,
        layout: &VaultLayout,
        filename: &str,
        size_bytes: i64,
    ) -> Result<Option<RemotePart>, DomainError>;
}

/// Optional capability of a part store: route thumbnail downloads through a dedicated fast lane.
#[async_trait]
pub trait FastLanePartDownloader: Send + Sync {
    async fn download_part(
        &self,
        part: &RemotePart,
        destination: &Path,
        fast_lane: bool,
    ) -> Result<PathBuf, DomainError>;
}

/// Optional capability of a part store: upload a byte slice `[offset, offset + length)` directly from a ciphertext
/// file without copying it into a separate `.bpart` temporary file on disk.
#[async_trait]
pub trait PartSliceUploader: Send + Sync {
    async fn upload_part_slice(
        &self,
        layout: &VaultLayout,
        source: &Path,
        offset: i64,
        length: i64,
        filename: &str,
    ) -> Result<RemotePart, DomainError>;
}

/// The optional capabilities of the part store.
#[derive(Clone, Default)]
pub struct PartStoreCapabilities {
    pub batch: Option<Arc<dyn PartBatchUploader>>,
    pub locator: Option<Arc<dyn PartLocator>>,
    pub fast_lane: Option<Arc<dyn FastLanePartDownloader>>,
    pub slice: Option<Arc<dyn PartSliceUploader>>,
}

/// Upload `(path, filename)` pairs, in albums of up to 10 when the part store supports it.
pub async fn upload_part_batch(
    parts: &dyn RemotePartStorePort,
    batch: Option<&dyn PartBatchUploader>,
    layout: &VaultLayout,
    items: &[(PathBuf, String)],
) -> Result<Vec<RemotePart>, DomainError> {
    let mut uploaded = Vec::with_capacity(items.len());
    for chunk in items.chunks(ALBUM_SIZE) {
        match batch {
            Some(batch) if chunk.len() > 1 => {
                let result = batch.upload_parts(layout, chunk).await?;
                if result.len() != chunk.len() {
                    return Err(DomainError::storage_unavailable(StorageBackend::Telegram.as_str()));
                }
                uploaded.extend(result);
            }
            _ => {
                for (path, filename) in chunk {
                    uploaded.push(parts.upload_part(layout, path, filename).await?);
                }
            }
        }
    }
    Ok(uploaded)
}

pub fn part_size_limit(premium: bool) -> i64 {
    if premium {
        PREMIUM_MAX_PART_BYTES
    } else {
        MAX_PART_BYTES
    }
}

/// Ciphertext offset at which each part starts.
pub fn part_offsets(parts: &[BlobPart]) -> Vec<(i64, BlobPart)> {
    let mut offsets = Vec::with_capacity(parts.len());
    let mut position = 0;
    for part in parts {
        offsets.push((position, part.clone()));
        position += part.size_bytes;
    }
    offsets
}

/// `(part, offset_in_part, length)` slices covering ciphertext bytes `[offset, offset + length)`.
pub fn map_ciphertext_range(parts: &[BlobPart], offset: i64, length: i64) -> Vec<(BlobPart, i64, i64)> {
    let end = offset + length;
    let mut slices = Vec::new();
    for (start, part) in part_offsets(parts) {
        let stop = start + part.size_bytes;
        if stop <= offset || start >= end || part.size_bytes == 0 {
            continue;
        }
        let local_start = offset.max(start) - start;
        let local_stop = end.min(stop) - start;
        slices.push((part, local_start, local_stop - local_start));
    }
    slices
}

/// Collaborators of `TelegramVaultBlobStore`.
pub struct TelegramVaultBlobStoreDeps {
    pub spaces: Arc<dyn SpaceSessionPort>,
    pub parts: Arc<dyn RemotePartStorePort>,
    pub capabilities: PartStoreCapabilities,
    pub cipher: Arc<dyn BlobCipherPort>,
    pub sessions: Arc<dyn UploadSessionStorePort>,
    pub catalog: Arc<dyn BlobRefLookupPort>,
    pub clock: Arc<dyn ClockPort>,
    pub temp_dir: PathBuf,
}

/// `RemoteBlobStorePort` over a part store, the v2 cipher, and the unlocked spaces.
pub struct TelegramVaultBlobStore {
    spaces: Arc<dyn SpaceSessionPort>,
    parts: Arc<dyn RemotePartStorePort>,
    capabilities: PartStoreCapabilities,
    cipher: Arc<dyn BlobCipherPort>,
    sessions: Arc<dyn UploadSessionStorePort>,
    catalog: Arc<dyn BlobRefLookupPort>,
    clock: Arc<dyn ClockPort>,
    temp_dir: PathBuf,
    part_size: i64,
    small_blob_bytes: i64,
}

impl TelegramVaultBlobStore {
    /// `part_size_bytes` defaults to `DEFAULT_PART_SIZE_BYTES`, `small_blob_bytes` to `DEFAULT_SMALL_BLOB_BYTES`.
    pub fn new(
        deps: TelegramVaultBlobStoreDeps,
        part_size_bytes: Option<i64>,
        small_blob_bytes: Option<i64>,
    ) -> Result<Self, DomainError> {
        let part_size = part_size_bytes.unwrap_or(DEFAULT_PART_SIZE_BYTES);
        if part_size <= 0 {
            return Err(DomainError::validation_failed("Part size must be positive", None));
        }
        Ok(Self {
            spaces: deps.spaces,
            parts: deps.parts,
            capabilities: deps.capabilities,
            cipher: deps.cipher,
            sessions: deps.sessions,
            catalog: deps.catalog,
            clock: deps.clock,
            temp_dir: deps.temp_dir,
            part_size,
            small_blob_bytes: small_blob_bytes.unwrap_or(DEFAULT_SMALL_BLOB_BYTES),
        })
    }

    pub async fn probe(&self) -> Result<bool, DomainError> {
        Ok(self.spaces.current(PERSONAL_SPACE_ID).await?.is_some())
    }

    /// Encrypt with the space's current epoch and upload every missing part; resumes an interrupted upload.
    ///
    /// `encryption` is ignored: remote blobs are always v2 streaming AEAD.
    pub async fn store(
        &self,
        source_ref: &str,
        asset_id: Option<&str>,
        kind: BlobKind,
        metadata: &AssetMetadata,
        encryption: Option<EncryptionMetadata>,
        space_id: &str,
    ) -> Result<BlobRef, DomainError> {
        drop(encryption);
        let context = self.spaces.require(space_id).await?;
        self.sessions
            .purge_completed(self.clock.now() - *COMPLETED_SESSION_TTL)
            .await?;
        let source = PathBuf::from(source_ref);
        let session = self.session_for(&context, &source, asset_id, kind, metadata).await?;
        self.store_session(&context, session, &source, metadata).await
    }

    /// Like `store` for each item, but small single-part blobs (thumbnails, previews) go up in albums of 10.
    ///
    /// Albums never mix spaces: the uploads of each space (usually just one) go up as their own batch.
    pub async fn store_many(&self, uploads: &[RemoteBlobUpload]) -> Result<Vec<BlobRef>, DomainError> {
        let mut by_space: Vec<(String, Vec<usize>)> = Vec::new();
        for (index, upload) in uploads.iter().enumerate() {
            match by_space.iter_mut().find(|(space_id, _)| *space_id == upload.space_id) {
                Some((_, indexes)) => indexes.push(index),
                None => by_space.push((upload.space_id.clone(), vec![index])),
            }
        }
        let mut contexts = HashMap::new();
        for (space_id, _) in &by_space {
            contexts.insert(space_id.clone(), self.spaces.require(space_id).await?);
        }
        self.sessions
            .purge_completed(self.clock.now() - *COMPLETED_SESSION_TTL)
            .await?;
        let mut results: HashMap<usize, BlobRef> = HashMap::new();
        for (space_id, indexes) in &by_space {
            let batch: Vec<RemoteBlobUpload> = indexes.iter().map(|index| uploads[*index].clone()).collect();
            let refs = self.store_batch(&contexts[space_id], &batch).await?;
            for (index, blob_ref) in indexes.iter().zip(refs) {
                results.insert(*index, blob_ref);
            }
        }
        (0..uploads.len())
            .map(|index| {
                results
                    .remove(&index)
                    .ok_or_else(|| DomainError::storage_unavailable(StorageBackend::Telegram.as_str()))
            })
            .collect()
    }

    async fn store_batch(
        &self,
        context: &SpaceContext,
        uploads: &[RemoteBlobUpload],
    ) -> Result<Vec<BlobRef>, DomainError> {
        let batch_dir = self.new_temp_dir().await?;
        let outcome = self.store_batch_in(context, uploads, &batch_dir).await;
        let cleanup = batch_dir.clone();
        let _ = to_thread(move || std::fs::remove_dir_all(cleanup)).await;
        outcome
    }

    async fn store_batch_in(
        &self,
        context: &SpaceContext,
        uploads: &[RemoteBlobUpload],
        batch_dir: &Path,
    ) -> Result<Vec<BlobRef>, DomainError> {
        let mut results: HashMap<usize, BlobRef> = HashMap::new();
        let mut small: Vec<(usize, UploadSession, PathBuf, usize)> = Vec::new();
        let mut repeats: Vec<(usize, usize)> = Vec::new();
        let mut queued: HashMap<String, usize> = HashMap::new();
        let limit = self.small_blob_bytes.min(self.effective_part_size(context));
        for (index, upload) in uploads.iter().enumerate() {
            let source = PathBuf::from(&upload.source_ref);
            let session = self
                .session_for(
                    context,
                    &source,
                    upload.asset_id.as_deref(),
                    upload.kind,
                    &upload.metadata,
                )
                .await?;
            if let Some(first) = queued.get(&session.id) {
                repeats.push((index, *first)); // the same content twice: one document, one ref
            } else if session.state == UploadState::COMPLETED {
                results.insert(index, self.blob_ref(&session, &upload.metadata.sha256));
            } else if session.ciphertext_size <= limit && session.completed_parts.is_empty() {
                if let Some(adopted) = self
                    .adopt_sent_part(context, &session, 0, session.ciphertext_size)
                    .await?
                {
                    let mut with_part = session.clone();
                    with_part.completed_parts = vec![adopted];
                    let completed = self.complete(with_part);
                    self.sessions.save(&completed).await?;
                    results.insert(index, self.blob_ref(&completed, &upload.metadata.sha256));
                    continue;
                }
                let ciphertext = batch_dir.join(part_filename(&session, 0));
                self.encrypt(&context.keyring, &source, &ciphertext, &session, &upload.metadata)
                    .await?;
                queued.insert(session.id.clone(), index);
                small.push((index, session, ciphertext, index));
            } else {
                let blob_ref = self.store_session(context, session, &source, &upload.metadata).await?;
                results.insert(index, blob_ref);
            }
        }
        for chunk in small.chunks(ALBUM_SIZE) {
            let items: Vec<(PathBuf, String)> = chunk
                .iter()
                .map(|(_, _, path, _)| {
                    let name = path
                        .file_name()
                        .map(|name| name.to_string_lossy().into_owned())
                        .unwrap_or_default();
                    (path.clone(), name)
                })
                .collect();
            let remotes = upload_part_batch(
                self.parts.as_ref(),
                self.capabilities.batch.as_deref(),
                &context.layout,
                &items,
            )
            .await?;
            if remotes.len() != chunk.len() {
                return Err(DomainError::storage_unavailable(StorageBackend::Telegram.as_str()));
            }
            for ((index, session, _, upload_index), remote) in chunk.iter().zip(remotes) {
                check_part_size(&remote, session.ciphertext_size)?;
                let mut with_part = session.clone();
                with_part.completed_parts = vec![remote];
                let completed = self.complete(with_part);
                self.sessions.save(&completed).await?;
                results.insert(
                    *index,
                    self.blob_ref(&completed, &uploads[*upload_index].metadata.sha256),
                );
            }
        }
        for (index, first) in repeats {
            if let Some(blob_ref) = results.get(&first).cloned() {
                results.insert(index, blob_ref);
            }
        }
        (0..uploads.len())
            .map(|index| {
                results
                    .remove(&index)
                    .ok_or_else(|| DomainError::storage_unavailable(StorageBackend::Telegram.as_str()))
            })
            .collect()
    }

    pub async fn get(&self, blob_id: &str) -> Result<Option<BlobRef>, DomainError> {
        let blob_ref = self.catalog.get(blob_id).await?;
        Ok(blob_ref.filter(|blob_ref| blob_ref.backend == StorageBackend::Telegram))
    }

    /// Fetch every part, decrypt (each segment authenticated), and verify the plaintext sha256.
    pub async fn download(&self, blob_ref: &BlobRef, destination_path: &Path) -> Result<PathBuf, DomainError> {
        require_remote(blob_ref)?;
        let context = self.spaces.require(&blob_ref.space_id).await?;
        require_own_channel(blob_ref, context.layout.files_channel_id)?;
        let destination = destination_path.to_path_buf();
        if let Some(parent) = destination.parent() {
            let parent = parent.to_path_buf();
            to_thread(move || std::fs::create_dir_all(parent))
                .await?
                .map_err(|_| local_unavailable())?;
        }
        let fast_lane = matches!(blob_ref.kind, BlobKind::Thumbnail | BlobKind::ThumbnailPack);
        let ciphertext = self.temp_file(".bcipher")?;
        if blob_ref.parts.len() == 1 {
            self.download_part(&blob_ref.parts[0].remote()?, ciphertext.path(), fast_lane)
                .await?;
        } else {
            for part in blob_ref.parts.iter() {
                let part_file = self.temp_file(PART_SUFFIX)?;
                self.download_part(&part.remote()?, part_file.path(), fast_lane).await?;
                let (source, target) = (part_file.path().to_path_buf(), ciphertext.path().to_path_buf());
                to_thread(move || append(&source, &target)).await??;
            }
        }
        let expected: i64 = blob_ref.parts.iter().map(|part| part.size_bytes).sum();
        let measured = ciphertext.path().to_path_buf();
        let actual = to_thread(move || std::fs::metadata(measured).map(|info| info.len() as i64))
            .await?
            .map_err(|_| DomainError::integrity("blob"))?;
        if actual != expected {
            return Err(DomainError::integrity("blob"));
        }
        let pinned = self.pinned_header(blob_ref).await?;
        let digest = self
            .cipher
            .decrypt_file(ciphertext.path(), &destination, &context.keyring, pinned.as_deref())
            .await?;
        if let Some(expected_sha256) = blob_ref.sha256.as_deref() {
            if digest != expected_sha256 {
                let _ = std::fs::remove_file(&destination);
                return Err(DomainError::integrity("blob"));
            }
        }
        if pinned.is_none() && blob_ref.sha256.is_some() {
            // Every segment authenticated and the plaintext is the expected content: pin this ciphertext's
            // header so later range reads (which never see the plaintext sha256) reject a swapped file.
            if let Some(header_digest) = self.cipher.read_header_digest(ciphertext.path()).await? {
                self.catalog.pin_cipher_header(&blob_ref.id, &header_digest).await?;
            }
        }
        Ok(destination)
    }

    /// Plaintext `[start, start + length)`, clamped to the blob; downloads only the needed segments.
    pub async fn read_range(&self, blob_ref: &BlobRef, start: i64, length: i64) -> Result<Vec<u8>, DomainError> {
        if start < 0 || length < 0 {
            return Err(DomainError::validation_failed("Invalid blob range", None));
        }
        require_remote(blob_ref)?;
        if length == 0 || start >= blob_ref.size_bytes {
            return Ok(Vec::new());
        }
        let length = length.min(blob_ref.size_bytes - start);
        let context = self.spaces.require(&blob_ref.space_id).await?;
        require_own_channel(blob_ref, context.layout.files_channel_id)?;
        let parts: Arc<Vec<BlobPart>> = Arc::new(blob_ref.parts.iter().cloned().collect());
        let store = Arc::clone(&self.parts);
        let ciphertext_size: i64 = parts.iter().map(|part| part.size_bytes).sum();
        let read: ReadCiphertext = Arc::new(
            move |offset: i64, size: i64| -> BoxFuture<'static, Result<Vec<u8>, DomainError>> {
                let parts = Arc::clone(&parts);
                let store = Arc::clone(&store);
                Box::pin(async move {
                    let mut chunks = Vec::new();
                    for (part, local_offset, local_length) in map_ciphertext_range(&parts, offset, size) {
                        chunks.extend(
                            store
                                .read_part_range(&part.remote()?, local_offset, local_length)
                                .await?,
                        );
                    }
                    Ok(chunks)
                })
            },
        );
        let pinned = self.pinned_header(blob_ref).await?;
        self.cipher
            .decrypt_range(
                read,
                ciphertext_size,
                start,
                length,
                &context.keyring,
                pinned.as_deref(),
            )
            .await
    }

    pub async fn delete(&self, blob_id: &str) -> Result<(), DomainError> {
        if let Some(blob_ref) = self.get(blob_id).await? {
            self.delete_ref(&blob_ref).await?;
        }
        Ok(())
    }

    /// Delete every part message of the blob (missing messages are ignored) and its upload session.
    ///
    /// Deleting needs no key, so a locked space can still be cleaned up; the space must be mounted, though. A part
    /// that is not this blob's to delete is skipped for good: the blob counts as deleted all the same.
    pub async fn delete_ref(&self, blob_ref: &BlobRef) -> Result<(), DomainError> {
        let mounted = self.spaces.spaces().await?;
        if !mounted.iter().any(|space| space.space_id == blob_ref.space_id) {
            return Err(DomainError::space_not_found(&blob_ref.space_id));
        }
        if !blob_ref.parts.is_empty() {
            let channel_id = self.files_channel(&blob_ref.space_id).await?;
            let remotes = self.deletable_parts(blob_ref, channel_id).await?;
            if remotes.len() < blob_ref.parts.len() {
                tracing::warn!(
                    "Left {} of {} messages named by blob {} alone",
                    blob_ref.parts.len() - remotes.len(),
                    blob_ref.parts.len(),
                    blob_ref.id
                );
            }
            if !remotes.is_empty() {
                self.parts.delete_parts(&remotes).await?;
            }
        }
        self.sessions.delete_for_blob(&blob_ref.id).await
    }

    // Internals

    async fn files_channel(&self, space_id: &str) -> Result<i64, DomainError> {
        if let Some(channel_id) = self.catalog.files_channel_id(space_id).await? {
            return Ok(channel_id);
        }
        match self.spaces.current(space_id).await? {
            Some(context) => Ok(context.layout.files_channel_id),
            None => Err(DomainError::vault_locked()),
        }
    }

    /// The parts of the blob whose messages may be deleted, all of them in `channel_id`.
    async fn deletable_parts(&self, blob_ref: &BlobRef, channel_id: i64) -> Result<Vec<RemotePart>, DomainError> {
        let mut own: Vec<(i64, RemotePart)> = blob_ref
            .parts
            .iter()
            .filter_map(|part| {
                let remote = part.remote().ok()?;
                is_same_channel(remote.channel_id, channel_id)
                    .then_some((part.index, RemotePart { channel_id, ..remote }))
            })
            .collect();
        if own.is_empty() {
            return Ok(Vec::new());
        }
        let message_ids: Vec<i64> = own.iter().map(|(_, part)| part.message_id).collect();
        let used = self.catalog.used_by_other_assets(blob_ref, &message_ids).await?;
        own.retain(|(_, part)| !used.contains(&part.message_id));
        if blob_ref.space_id != PERSONAL_SPACE_ID && !own.is_empty() {
            // Somebody else may have written this ref, and the message may be an upload no ref names yet: only the
            // name of the document tells whose part it is.
            let remotes: Vec<RemotePart> = own.iter().map(|(_, part)| *part).collect();
            let names = self.parts.part_names(&remotes).await?;
            own = own
                .into_iter()
                .zip(names)
                .filter(|((index, _), name)| {
                    let expected = expected_part_name(blob_ref, *index);
                    expected.is_some() && *name == expected
                })
                .map(|(part, _)| part)
                .collect();
        }
        Ok(own.into_iter().map(|(_, part)| part).collect())
    }

    /// The ref's header digest, or the one a full download backfilled for a ref synced before the field existed.
    async fn pinned_header(&self, blob_ref: &BlobRef) -> Result<Option<String>, DomainError> {
        if let Some(digest) = &blob_ref.encryption.cipher_header_sha256 {
            return Ok(Some(digest.clone()));
        }
        let stored = self.catalog.get(&blob_ref.id).await?;
        Ok(stored.and_then(|stored| stored.encryption.cipher_header_sha256))
    }

    async fn download_part(
        &self,
        part: &RemotePart,
        destination: &Path,
        fast_lane: bool,
    ) -> Result<PathBuf, DomainError> {
        if fast_lane {
            if let Some(downloader) = &self.capabilities.fast_lane {
                return downloader.download_part(part, destination, true).await;
            }
        }
        self.parts.download_part(part, destination).await
    }

    async fn store_session(
        &self,
        context: &SpaceContext,
        session: UploadSession,
        source: &Path,
        metadata: &AssetMetadata,
    ) -> Result<BlobRef, DomainError> {
        let mut session = session;
        if session.state != UploadState::COMPLETED {
            let ciphertext = self.temp_file(".bcipher")?;
            if let Err(error) = self
                .encrypt(&context.keyring, source, ciphertext.path(), &session, metadata)
                .await
            {
                if !session.resumed {
                    let _ = self.sessions.delete(&session.id).await;
                }
                return Err(error);
            }
            session = self.upload_missing_parts(context, session, ciphertext.path()).await?;
        }
        Ok(self.blob_ref(&session, &metadata.sha256))
    }

    async fn session_for(
        &self,
        context: &SpaceContext,
        source: &Path,
        asset_id: Option<&str>,
        kind: BlobKind,
        metadata: &AssetMetadata,
    ) -> Result<UploadSession, DomainError> {
        let path = source.to_path_buf();
        let size = to_thread(move || {
            std::fs::metadata(&path)
                .map(|info| info.len() as i64)
                .map_err(|_| local_unavailable())
        })
        .await??;
        if size != metadata.size_bytes {
            return Err(DomainError::validation_failed(
                "Blob sha256 does not match metadata",
                None,
            ));
        }
        let session_id = session_id(asset_id, kind, &metadata.sha256, size, &context.space_id);
        let mut existing = self.sessions.get(&session_id).await?;
        let keyring = &context.keyring;
        if existing
            .as_ref()
            .is_some_and(|session| session.space_id != context.space_id)
        {
            existing = None; // never resume (or delete the parts of) another space's upload
        }
        let files_channel_id = context.layout.files_channel_id;
        if let Some(stale) = existing.take_if(|session| {
            !session
                .completed_parts
                .iter()
                .all(|part| is_same_channel(part.channel_id, files_channel_id))
        }) {
            // Parts of a Files channel this space no longer has cannot be read back: start over in the right one.
            self.sessions.delete(&stale.id).await?;
        }
        if let Some(session) = existing {
            // Resume/dedup safety (GCM nonce reuse): verify the file bytes match `metadata.sha256` before reusing
            // a saved salt or returning an already-completed session. Fresh uploads verify sha256 during `encrypt`,
            // avoiding a redundant full-file disk read.
            let verify_path = source.to_path_buf();
            let (actual_size, digest) = to_thread(move || size_and_sha256(&verify_path)).await??;
            if digest != metadata.sha256 || actual_size != metadata.size_bytes {
                return Err(DomainError::validation_failed(
                    "Blob sha256 does not match metadata",
                    None,
                ));
            }
            if session.state == UploadState::COMPLETED && keyring.keys.contains_key(&session.params.epoch) {
                return Ok(session);
            }
            if session.plaintext_size == size && session.params.epoch == keyring.current_epoch {
                let mut resumed = session;
                resumed.source_path = source.to_string_lossy().into_owned();
                resumed.resumed = true;
                return Ok(resumed);
            }
            // Restart with the current epoch: never leave parts sealed with a superseded key behind.
            if !session.completed_parts.is_empty() {
                self.parts.delete_parts(&session.completed_parts).await?;
            }
            self.sessions.delete(&session.id).await?;
        }
        let params = self.cipher.new_params(keyring)?;
        let now = self.clock.now();
        let ciphertext_size = self.cipher.ciphertext_size(size, params.segment_size);
        let session = UploadSession {
            id: session_id,
            blob_ref_id: format!("tgb_{}", uuid::Uuid::new_v4().simple()),
            asset_id: asset_id.map(str::to_owned),
            source_path: source.to_string_lossy().into_owned(),
            blob_kind: kind,
            params,
            plaintext_size: size,
            ciphertext_size,
            completed_parts: Vec::new(),
            state: UploadState::UPLOADING.to_owned(),
            created_at: now,
            updated_at: now,
            space_id: context.space_id.clone(),
            resumed: false,
        };
        self.sessions.save(&session).await?;
        Ok(session)
    }

    async fn encrypt(
        &self,
        keyring: &VaultKeyring,
        source: &Path,
        ciphertext: &Path,
        session: &UploadSession,
        metadata: &AssetMetadata,
    ) -> Result<(), DomainError> {
        let result = self
            .cipher
            .encrypt_file(source, ciphertext, keyring, &session.params)
            .await?;
        if result.plaintext_sha256 != metadata.sha256 || result.ciphertext_size != session.ciphertext_size {
            return Err(DomainError::validation_failed(
                "Blob changed while it was being encrypted",
                None,
            ));
        }
        Ok(())
    }

    async fn upload_missing_parts(
        &self,
        context: &SpaceContext,
        session: UploadSession,
        ciphertext: &Path,
    ) -> Result<UploadSession, DomainError> {
        let mut session = session;
        let total = session.ciphertext_size;
        let mut completed = session.completed_parts.clone();
        // Parts are uploaded in order, so a resumed session keeps the split it started with.
        let part_size = completed
            .first()
            // Other devices refuse a blob of more parts than `MAX_BLOB_PARTS`.
            .map_or_else(
                || self.effective_part_size(context).max(total / MAX_BLOB_PARTS as i64 + 1),
                |part| part.size_bytes,
            );
        let part_size = part_size.max(1);
        let count = 1.max((total + part_size - 1) / part_size);
        let first_missing = completed.len() as i64;
        for index in first_missing..count {
            let start = index * part_size;
            let length = part_size.min(total - start);
            let filename = part_filename(&session, index);
            // Parts go up one after another, so only the first missing one can have been sent but not recorded.
            let mut remote = if index == first_missing {
                self.adopt_sent_part(context, &session, index, length).await?
            } else {
                None
            };
            if remote.is_none() && count == 1 {
                remote = Some(self.parts.upload_part(&context.layout, ciphertext, &filename).await?);
            } else if remote.is_none() {
                if let Some(slicer) = &self.capabilities.slice {
                    remote = Some(
                        slicer
                            .upload_part_slice(&context.layout, ciphertext, start, length, &filename)
                            .await?,
                    );
                } else {
                    let part_file = self.temp_file(PART_SUFFIX)?;
                    let (source, target) = (ciphertext.to_path_buf(), part_file.path().to_path_buf());
                    to_thread(move || copy_range(&source, &target, start, length)).await??;
                    remote = Some(
                        self.parts
                            .upload_part(&context.layout, part_file.path(), &filename)
                            .await?,
                    );
                }
            }
            let Some(remote) = remote else {
                return Err(DomainError::storage_unavailable(StorageBackend::Telegram.as_str()));
            };
            check_part_size(&remote, length)?;
            completed.push(remote);
            session.completed_parts = completed.clone();
            session.updated_at = self.clock.now();
            self.sessions.save(&session).await?;
        }
        let session = self.complete(session);
        self.sessions.save(&session).await?;
        Ok(session)
    }

    /// Part `index` of a resumed session already in the channel (sent, never recorded), or `None`.
    async fn adopt_sent_part(
        &self,
        context: &SpaceContext,
        session: &UploadSession,
        index: i64,
        length: i64,
    ) -> Result<Option<RemotePart>, DomainError> {
        let Some(locator) = &self.capabilities.locator else {
            return Ok(None);
        };
        if !session.resumed {
            return Ok(None);
        }
        locator
            .find_part(&context.layout, &part_filename(session, index), length)
            .await
    }

    fn blob_ref(&self, session: &UploadSession, sha256: &str) -> BlobRef {
        blob_ref(session, sha256, self.cipher.header_digest(&session.params))
    }

    fn complete(&self, session: UploadSession) -> UploadSession {
        let mut session = session;
        session.state = UploadState::COMPLETED.to_owned();
        session.updated_at = self.clock.now();
        session
    }

    fn effective_part_size(&self, context: &SpaceContext) -> i64 {
        self.part_size.min(part_size_limit(context.account.premium))
    }

    async fn new_temp_dir(&self) -> Result<PathBuf, DomainError> {
        let dir = self.temp_dir.clone();
        to_thread(move || {
            std::fs::create_dir_all(&dir)?;
            make_temp_dir(&dir, "batch-")
        })
        .await?
        .map_err(|_| local_unavailable())
    }

    fn temp_file(&self, suffix: &str) -> Result<TempPath, DomainError> {
        TempPath::create(&self.temp_dir, "blob-", suffix).map_err(|_| local_unavailable())
    }
}

#[async_trait]
impl BlobStorePort for TelegramVaultBlobStore {
    async fn probe(&self) -> Result<bool, DomainError> {
        TelegramVaultBlobStore::probe(self).await
    }

    async fn store(
        &self,
        source_ref: &str,
        asset_id: Option<&str>,
        kind: BlobKind,
        metadata: &AssetMetadata,
        options: StoreOptions,
    ) -> Result<BlobRef, DomainError> {
        TelegramVaultBlobStore::store(
            self,
            source_ref,
            asset_id,
            kind,
            metadata,
            options.encryption,
            &options.space_id,
        )
        .await
    }

    async fn get(&self, blob_id: &str) -> Result<Option<BlobRef>, DomainError> {
        TelegramVaultBlobStore::get(self, blob_id).await
    }

    async fn download(&self, blob_ref: &BlobRef, destination_path: &Path) -> Result<PathBuf, DomainError> {
        TelegramVaultBlobStore::download(self, blob_ref, destination_path).await
    }

    async fn delete(&self, blob_id: &str) -> Result<(), DomainError> {
        TelegramVaultBlobStore::delete(self, blob_id).await
    }
}

#[async_trait]
impl RemoteBlobStorePort for TelegramVaultBlobStore {
    async fn store_many(&self, uploads: &[RemoteBlobUpload]) -> Result<Vec<BlobRef>, DomainError> {
        TelegramVaultBlobStore::store_many(self, uploads).await
    }

    async fn delete_ref(&self, blob_ref: &BlobRef) -> Result<(), DomainError> {
        TelegramVaultBlobStore::delete_ref(self, blob_ref).await
    }

    async fn read_range(&self, blob_ref: &BlobRef, start: i64, length: i64) -> Result<Vec<u8>, DomainError> {
        TelegramVaultBlobStore::read_range(self, blob_ref, start, length).await
    }
}

/// `upload_sessions` rows (`UploadSessionStorePort`).
pub struct SQLiteUploadSessionStore {
    db: Database,
}

impl SQLiteUploadSessionStore {
    pub fn new(db: Database) -> Self {
        Self { db }
    }

    pub async fn get(&self, session_id: &str) -> Result<Option<UploadSession>, DomainError> {
        self.db.read(|conn| {
            conn.query_row(
                "SELECT id, asset_id, blob_ref_id, source_path, blob_kind, epoch, file_salt, nonce_prefix, \
                 segment_size, plaintext_size, ciphertext_size, completed_parts, state, created_at, updated_at, \
                 space_id FROM upload_sessions WHERE id = ?",
                [session_id],
                session_from_row,
            )
            .optional()
            .map_err(sql_err)
        })
    }

    pub async fn save(&self, upload: &UploadSession) -> Result<(), DomainError> {
        let parts: Vec<JsonValue> = upload
            .completed_parts
            .iter()
            .enumerate()
            .map(|(index, part)| part_to_json(index as i64, part))
            .collect();
        let parts = json_text(&JsonValue::Array(parts));
        self.db.write(|session| {
            session
                .upsert(
                    "upload_sessions",
                    &[
                        ("id", Value::Text(upload.id.clone())),
                        ("asset_id", opt_text(upload.asset_id.as_deref())),
                        ("blob_ref_id", Value::Text(upload.blob_ref_id.clone())),
                        ("source_path", Value::Text(upload.source_path.clone())),
                        ("blob_kind", Value::Text(upload.blob_kind.as_str().to_owned())),
                        ("epoch", Value::Integer(upload.params.epoch)),
                        ("file_salt", Value::Blob(upload.params.file_salt.clone())),
                        ("nonce_prefix", Value::Blob(upload.params.nonce_prefix.clone())),
                        ("segment_size", Value::Integer(upload.params.segment_size)),
                        ("plaintext_size", Value::Integer(upload.plaintext_size)),
                        ("ciphertext_size", Value::Integer(upload.ciphertext_size)),
                        ("completed_parts", Value::Text(parts)),
                        ("state", Value::Text(upload.state.clone())),
                        ("error_code", Value::Null),
                        ("created_at", Value::Text(to_db_time(&upload.created_at))),
                        ("updated_at", Value::Text(to_db_time(&upload.updated_at))),
                        ("space_id", Value::Text(upload.space_id.clone())),
                    ],
                )
                .map_err(db_err)
        })
    }

    pub async fn delete(&self, session_id: &str) -> Result<(), DomainError> {
        self.db.write(|conn| {
            conn.delete_where("upload_sessions", "id = ?", &[Value::Text(session_id.to_owned())])
                .map_err(db_err)?;
            Ok(())
        })
    }

    pub async fn delete_for_blob(&self, blob_ref_id: &str) -> Result<(), DomainError> {
        self.db.write(|conn| {
            conn.delete_where(
                "upload_sessions",
                "blob_ref_id = ?",
                &[Value::Text(blob_ref_id.to_owned())],
            )
            .map_err(db_err)?;
            Ok(())
        })
    }

    pub async fn purge_completed(&self, before: DateTime<Utc>) -> Result<i64, DomainError> {
        let before = to_db_time(&before);
        self.db.write(|conn| {
            let removed = conn
                .delete_where(
                    "upload_sessions",
                    "state = ? AND updated_at < ?",
                    &[Value::Text(UploadState::COMPLETED.to_owned()), Value::Text(before)],
                )
                .map_err(db_err)?;
            Ok(removed as i64)
        })
    }
}

#[async_trait]
impl UploadSessionStorePort for SQLiteUploadSessionStore {
    async fn get(&self, session_id: &str) -> Result<Option<UploadSession>, DomainError> {
        SQLiteUploadSessionStore::get(self, session_id).await
    }

    async fn save(&self, session: &UploadSession) -> Result<(), DomainError> {
        SQLiteUploadSessionStore::save(self, session).await
    }

    async fn delete(&self, session_id: &str) -> Result<(), DomainError> {
        SQLiteUploadSessionStore::delete(self, session_id).await
    }

    async fn delete_for_blob(&self, blob_ref_id: &str) -> Result<(), DomainError> {
        SQLiteUploadSessionStore::delete_for_blob(self, blob_ref_id).await
    }

    async fn purge_completed(&self, before: DateTime<Utc>) -> Result<i64, DomainError> {
        SQLiteUploadSessionStore::purge_completed(self, before).await
    }
}

fn session_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<UploadSession> {
    let raw_parts: Option<String> = row.get("completed_parts")?;
    let mut items: Vec<serde_json::Map<String, JsonValue>> = raw_parts
        .and_then(|text| serde_json::from_str::<Vec<JsonValue>>(&text).ok())
        .unwrap_or_default()
        .into_iter()
        .filter_map(|item| match item {
            JsonValue::Object(map) => Some(map),
            _ => None,
        })
        .collect();
    items.sort_by_key(|item| json_int(item.get("index")));
    let blob_kind: String = row.get("blob_kind")?;
    let created_at = req_time(row, "created_at")?;
    let updated_at = opt_time(row, "updated_at")?.unwrap_or(created_at);
    let space_id: Option<String> = row.get("space_id")?;
    let blob_ref_id: Option<String> = row.get("blob_ref_id")?;
    Ok(UploadSession {
        id: row.get("id")?,
        blob_ref_id: blob_ref_id.unwrap_or_default(),
        asset_id: row.get("asset_id")?,
        source_path: row.get("source_path")?,
        blob_kind: parse_enum::<BlobKind>(&blob_kind)?,
        params: BlobCipherParams {
            epoch: row.get("epoch")?,
            file_salt: row.get("file_salt")?,
            nonce_prefix: row.get("nonce_prefix")?,
            segment_size: row.get("segment_size")?,
        },
        plaintext_size: row.get("plaintext_size")?,
        ciphertext_size: row.get("ciphertext_size")?,
        completed_parts: items
            .iter()
            .map(|item| RemotePart {
                channel_id: json_int(item.get("channel_id")),
                message_id: json_int(item.get("message_id")),
                size_bytes: json_int(item.get("size_bytes")),
            })
            .collect(),
        state: row.get("state")?,
        created_at,
        updated_at,
        space_id: space_id
            .filter(|value| !value.is_empty())
            .unwrap_or_else(|| PERSONAL_SPACE_ID.to_owned()),
        resumed: false,
    })
}

/// `int(item[...])`: JSON numbers or numeric strings.
fn json_int(value: Option<&JsonValue>) -> i64 {
    match value {
        Some(JsonValue::Number(number)) => number
            .as_i64()
            .or_else(|| number.as_f64().map(|float| float as i64))
            .unwrap_or(0),
        Some(JsonValue::String(text)) => text.trim().parse().unwrap_or(0),
        Some(JsonValue::Bool(flag)) => i64::from(*flag),
        _ => 0,
    }
}

fn part_to_json(index: i64, part: &RemotePart) -> JsonValue {
    json!({
        "index": index,
        "channel_id": part.channel_id,
        "message_id": part.message_id,
        "size_bytes": part.size_bytes,
    })
}

fn blob_ref(session: &UploadSession, sha256: &str, cipher_header_sha256: String) -> BlobRef {
    BlobRef {
        id: session.blob_ref_id.clone(),
        asset_id: session.asset_id.clone(),
        backend: StorageBackend::Telegram,
        kind: session.blob_kind,
        object_key: format!("vault/{}", session.blob_ref_id),
        size_bytes: session.plaintext_size,
        sha256: Some(sha256.to_owned()),
        chat_id: None,
        message_id: None,
        file_id: None,
        file_unique_id: None,
        encryption: EncryptionMetadata {
            mode: EncryptionMode::AesGcmStream,
            key_id: None,
            nonce: None,
            tag: None,
            key_epoch: Some(session.params.epoch),
            format_version: BLOB_FORMAT_VERSION,
            cipher_header_sha256: Some(cipher_header_sha256),
        },
        parts: session
            .completed_parts
            .iter()
            .enumerate()
            .map(|(index, part)| BlobPart {
                index: index as i64,
                channel_id: part.channel_id.to_string(),
                message_id: part.message_id.to_string(),
                size_bytes: part.size_bytes,
            })
            .collect(),
        space_id: session.space_id.clone(),
    }
}

fn require_remote(blob_ref: &BlobRef) -> Result<(), DomainError> {
    if blob_ref.backend != StorageBackend::Telegram || blob_ref.parts.is_empty() {
        return Err(DomainError::storage_unavailable(StorageBackend::Telegram.as_str()));
    }
    if blob_ref.encryption.format_version != BLOB_FORMAT_VERSION {
        let mut err = DomainError::validation_failed("Only blob format v2 is stored in the vault", None);
        err.details
            .insert("blob_id".to_owned(), JsonValue::String(blob_ref.id.clone()));
        return Err(err);
    }
    Ok(())
}

/// A part of any other channel is not this blob's, whoever wrote it: nothing is fetched.
fn require_own_channel(blob_ref: &BlobRef, files_channel_id: i64) -> Result<(), DomainError> {
    for part in blob_ref.parts.iter() {
        if !is_same_channel(part.remote()?.channel_id, files_channel_id) {
            return Err(DomainError::integrity("blob"));
        }
    }
    Ok(())
}

fn check_part_size(remote: &RemotePart, expected: i64) -> Result<(), DomainError> {
    if remote.size_bytes != expected {
        return Err(DomainError::integrity("blob_part"));
    }
    Ok(())
}

fn local_unavailable() -> DomainError {
    DomainError::storage_unavailable(StorageBackend::Local.as_str())
}

fn sha256_hex(text: &str) -> String {
    hex::encode(Sha256::digest(text.as_bytes()))
}

/// Opaque, unique name of part `index` of this session, the same on every attempt.
///
/// `blob_ref_id` is random per session (a restarted session gets a new one), so a name never points at a part of
/// another blob or of an abandoned session.
pub fn part_filename(session: &UploadSession, index: i64) -> String {
    part_name(&session.id, &session.blob_ref_id, index)
}

fn part_name(session_id: &str, blob_ref_id: &str, index: i64) -> String {
    let digest = sha256_hex(&format!("bento/v1/part:{session_id}:{blob_ref_id}:{index}"));
    format!("{}{PART_SUFFIX}", &digest[..24])
}

/// The name under which this blob uploaded part `index`, worked out from the ref alone.
fn expected_part_name(blob_ref: &BlobRef, index: i64) -> Option<String> {
    let session = session_id(
        blob_ref.asset_id.as_deref(),
        blob_ref.kind,
        blob_ref.sha256.as_deref()?,
        blob_ref.size_bytes,
        &blob_ref.space_id,
    );
    Some(part_name(&session, &blob_ref.id, index))
}

/// Personal ids keep their pre-spaces form so interrupted uploads still resume after the upgrade.
pub fn session_id(asset_id: Option<&str>, kind: BlobKind, sha256: &str, size: i64, space_id: &str) -> String {
    let scope = if space_id == PERSONAL_SPACE_ID {
        String::new()
    } else {
        format!("{space_id}:")
    };
    let digest = sha256_hex(&format!(
        "{scope}{}:{}:{sha256}:{size}",
        asset_id.unwrap_or(""),
        kind.as_str()
    ));
    format!("up_{}", &digest[..32])
}

fn size_and_sha256(path: &Path) -> Result<(i64, String), DomainError> {
    let mut handle = std::fs::File::open(path).map_err(|_| local_unavailable())?;
    let mut digest = Sha256::new();
    let mut size: i64 = 0;
    let mut buffer = vec![0_u8; COPY_CHUNK];
    loop {
        let read = handle.read(&mut buffer).map_err(|_| local_unavailable())?;
        if read == 0 {
            break;
        }
        digest.update(&buffer[..read]);
        size += read as i64;
    }
    Ok((size, hex::encode(digest.finalize())))
}

fn copy_range(source: &Path, destination: &Path, start: i64, length: i64) -> Result<(), DomainError> {
    let io_error = |_| local_unavailable();
    let mut reader = std::fs::File::open(source).map_err(io_error)?;
    let mut writer = std::fs::File::create(destination).map_err(io_error)?;
    reader
        .seek(SeekFrom::Start(u64::try_from(start).unwrap_or(0)))
        .map_err(io_error)?;
    let mut remaining = length;
    let mut buffer = vec![0_u8; COPY_CHUNK];
    while remaining > 0 {
        let want = usize::try_from(remaining).unwrap_or(COPY_CHUNK).min(COPY_CHUNK);
        let read = reader.read(&mut buffer[..want]).map_err(io_error)?;
        if read == 0 {
            return Err(DomainError::integrity("blob"));
        }
        writer.write_all(&buffer[..read]).map_err(io_error)?;
        remaining -= read as i64;
    }
    Ok(())
}

fn append(source: &Path, destination: &Path) -> Result<(), DomainError> {
    let io_error = |_| local_unavailable();
    let mut reader = std::fs::File::open(source).map_err(io_error)?;
    let mut writer = std::fs::OpenOptions::new()
        .append(true)
        .create(true)
        .open(destination)
        .map_err(io_error)?;
    std::io::copy(&mut reader, &mut writer).map_err(io_error)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn part(index: i64, size: i64) -> BlobPart {
        BlobPart {
            index,
            channel_id: "-1001".to_owned(),
            message_id: (index + 1).to_string(),
            size_bytes: size,
        }
    }

    fn session() -> UploadSession {
        let now = Utc::now();
        UploadSession {
            id: "up_1".to_owned(),
            blob_ref_id: "tgb_1".to_owned(),
            asset_id: None,
            source_path: "/x".to_owned(),
            blob_kind: BlobKind::Original,
            params: BlobCipherParams {
                epoch: 1,
                file_salt: vec![0; 16],
                nonce_prefix: vec![0; 7],
                segment_size: 4096,
            },
            plaintext_size: 10,
            ciphertext_size: 62,
            completed_parts: vec![RemotePart {
                channel_id: 1,
                message_id: 2,
                size_bytes: 3,
            }],
            state: UploadState::UPLOADING.to_owned(),
            created_at: now,
            updated_at: now,
            space_id: PERSONAL_SPACE_ID.to_owned(),
            resumed: false,
        }
    }

    #[test]
    fn ciphertext_ranges_map_to_part_slices() {
        let parts = vec![part(0, 10), part(1, 10), part(2, 5)];
        assert_eq!(
            part_offsets(&parts)
                .iter()
                .map(|(offset, _)| *offset)
                .collect::<Vec<_>>(),
            vec![0, 10, 20]
        );
        let slices = map_ciphertext_range(&parts, 8, 14);
        let simple: Vec<(i64, i64, i64)> = slices
            .iter()
            .map(|(part, start, len)| (part.index, *start, *len))
            .collect();
        assert_eq!(simple, vec![(0, 8, 2), (1, 0, 10), (2, 0, 2)]);
        assert!(map_ciphertext_range(&parts, 25, 10).is_empty());
        assert_eq!(map_ciphertext_range(&parts, 0, 25).len(), 3);
    }

    #[test]
    fn session_ids_keep_the_pre_spaces_form_for_personal() {
        let sha = "a".repeat(64);
        let personal = session_id(Some("asset_1"), BlobKind::Original, &sha, 10, PERSONAL_SPACE_ID);
        let expected = format!("up_{}", &sha256_hex(&format!("asset_1:original:{sha}:10"))[..32]);
        assert_eq!(personal, expected);
        let shared = session_id(Some("asset_1"), BlobKind::Original, &sha, 10, "sp_family");
        assert_eq!(
            shared,
            format!(
                "up_{}",
                &sha256_hex(&format!("sp_family:asset_1:original:{sha}:10"))[..32]
            )
        );
        assert_ne!(personal, shared);
        assert_eq!(
            session_id(None, BlobKind::Thumbnail, &sha, 1, PERSONAL_SPACE_ID).len(),
            35
        );
    }

    #[test]
    fn part_filenames_are_opaque_and_stable() {
        let first = part_filename(&session(), 0);
        assert_eq!(
            first,
            format!("{}.bpart", &sha256_hex("bento/v1/part:up_1:tgb_1:0")[..24])
        );
        assert_eq!(first, part_filename(&session(), 0));
        assert_ne!(first, part_filename(&session(), 1));
    }

    #[test]
    fn a_ref_tells_the_names_its_parts_were_uploaded_under() {
        let sha = "c".repeat(64);
        let mut upload = session();
        upload.asset_id = Some("asset_1".to_owned());
        upload.space_id = "spc_family".to_owned();
        upload.id = session_id(Some("asset_1"), upload.blob_kind, &sha, 10, "spc_family");
        let mut stored = blob_ref(&upload, &sha, "digest".to_owned());
        assert_eq!(expected_part_name(&stored, 0), Some(part_filename(&upload, 0)));
        stored.id = "tgb_2".to_owned();
        assert_ne!(expected_part_name(&stored, 0), Some(part_filename(&upload, 0)));
        stored.sha256 = None;
        assert_eq!(expected_part_name(&stored, 0), None);
    }

    #[test]
    fn a_part_of_another_channel_is_refused() {
        let stored = blob_ref(&session(), &"b".repeat(64), "digest".to_owned());
        assert!(require_own_channel(&stored, 1).is_ok());
        assert!(
            require_own_channel(&stored, -1_000_000_000_001).is_ok(),
            "bare and marked ids"
        );
        assert_eq!(require_own_channel(&stored, 2).unwrap_err().code, "integrity_failed");
    }

    #[test]
    fn session_equality_ignores_resumed_and_counts_bytes_done() {
        let fresh = session();
        let mut resumed = fresh.clone();
        resumed.resumed = true;
        assert_eq!(resumed, fresh);
        assert_eq!(session().bytes_done(), 3);
    }

    #[test]
    fn part_size_limits_follow_premium() {
        assert_eq!(part_size_limit(false), 1950 * MIB);
        assert_eq!(part_size_limit(true), 3900 * MIB);
    }

    #[test]
    fn copy_range_and_append_move_exact_bytes() {
        let tmp = tempfile::tempdir().unwrap();
        let source = tmp.path().join("cipher");
        std::fs::write(&source, b"0123456789").unwrap();
        let slice = tmp.path().join("slice");
        copy_range(&source, &slice, 3, 4).unwrap();
        assert_eq!(std::fs::read(&slice).unwrap(), b"3456");
        assert_eq!(copy_range(&source, &slice, 8, 5).unwrap_err().code, "integrity_failed");
        append(&source, &slice).unwrap();
        assert_eq!(std::fs::read(&slice).unwrap(), b"890123456789");
        assert_eq!(size_and_sha256(&source).unwrap().0, 10);
        assert_eq!(
            size_and_sha256(&tmp.path().join("missing")).unwrap_err().code,
            "storage_unavailable"
        );
    }

    #[test]
    fn remote_refs_must_be_v2_with_parts() {
        let mut blob_ref = blob_ref(&session(), &"b".repeat(64), "digest".to_owned());
        assert!(require_remote(&blob_ref).is_ok());
        assert_eq!(blob_ref.object_key, "vault/tgb_1");
        assert_eq!(blob_ref.parts[0].channel_id, "1");
        blob_ref.encryption.format_version = 1;
        assert_eq!(require_remote(&blob_ref).unwrap_err().code, "validation_failed");
        blob_ref.parts = Default::default();
        assert_eq!(require_remote(&blob_ref).unwrap_err().code, "storage_unavailable");
    }

    #[test]
    fn session_rows_round_trip_parts_json() {
        let item = json!({"index": "1", "channel_id": -1001, "message_id": 7, "size_bytes": 3.0});
        assert_eq!(json_int(item.get("index")), 1);
        assert_eq!(json_int(item.get("channel_id")), -1001);
        assert_eq!(json_int(item.get("size_bytes")), 3);
        assert_eq!(
            part_to_json(
                0,
                &RemotePart {
                    channel_id: 1,
                    message_id: 2,
                    size_bytes: 3
                }
            )["size_bytes"],
            3
        );
    }
}
