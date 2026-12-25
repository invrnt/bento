//! Plaintext access to asset content from the local cache, the backup source, or the remote store.

use std::collections::HashMap;
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use async_trait::async_trait;
use futures::future::BoxFuture;
use parking_lot::Mutex;
use sha2::{Digest, Sha256};

use bento_domain::activity::TransferStats;
use bento_domain::assets::Asset;
use bento_domain::errors::{DomainError, INTEGRITY_FAILED};
use bento_domain::file_io::IO_CHUNK_BYTES;
use bento_domain::spaces::PERSONAL_SPACE_ID;
use bento_domain::storage::{BlobKind, BlobRef, StorageBackend};
use bento_ports::blob_store::{BlobStorePort, RemoteBlobStorePort};
use bento_ports::content::AssetContentPort;

use crate::content_chunks::ChunkedRemoteReader;
pub use crate::content_chunks::{STREAM_CHUNK_BYTES, StreamChunkCachePort};
use crate::spaces::access::SpaceAccess;
use crate::storage_pipeline::{LocalBlobFilesPort, RemoteStoreProvider, SourceFilesPort};
use crate::work::DISK_FULL_CODE;

/// Remote originals up to this size are downloaded whole on first open; larger ones stream by range.
pub const FULL_FETCH_THRESHOLD_BYTES: i64 = 32 * 1024 * 1024;

/// Error code when an asset has no playback copy (`GET /assets/{id}/playback` answers 404).
pub const PLAYBACK_UNAVAILABLE: &str = "playback_unavailable";

/// The asset has no playback copy (`docs/architecture/video-playback-copies.md` §5).
pub fn playback_unavailable(asset_id: &str) -> DomainError {
    DomainError::new(
        PLAYBACK_UNAVAILABLE,
        "This video has no playback copy",
        bento_domain::details! {"asset_id" => asset_id.to_string()},
    )
}

/// Background grid fetches that must not inflate the user-visible 'Downloading N files' counter.
fn is_background_download(kind: &BlobKind) -> bool {
    matches!(kind, BlobKind::Thumbnail | BlobKind::ThumbnailPack)
}

#[async_trait]
pub trait ContentAssetsPort: Send + Sync {
    async fn get(&self, asset_id: &str) -> Result<Option<Asset>, DomainError>;
}

#[async_trait]
pub trait ContentBlobCatalogPort: Send + Sync {
    async fn latest_for_asset(&self, asset_id: &str, kind: BlobKind) -> Result<Option<BlobRef>, DomainError>;
}

/// Held while a cached file is read so cache eviction leaves it alone; dropping it releases the lease.
pub type ContentLease = Box<dyn Send + Sync>;

#[async_trait]
pub trait ContentCachePort: Send + Sync {
    async fn lookup(&self, blob_id: &str) -> Result<Option<PathBuf>, DomainError>;

    async fn touch(&self, blob_id: &str) -> Result<(), DomainError>;

    async fn register(&self, blob_id: &str, path: &Path, size_bytes: i64) -> Result<(), DomainError>;

    fn path_for(&self, blob_id: &str) -> PathBuf;

    /// Leases `blob_id`: the lease lasts until the returned guard is dropped.
    fn lease(&self, blob_id: &str) -> ContentLease;
}

#[derive(Debug, Clone, PartialEq)]
pub struct ContentSource {
    pub asset: Asset,
    pub blob_ref: BlobRef,
    pub size_bytes: i64,
    /// Local plaintext file when available; otherwise ranges are fetched from the remote store.
    pub path: Option<PathBuf>,
}

/// An original as a file of this device whose bytes were checked. Keep it while the file is read: dropping it lets the
/// cache evict the file, or deletes it when it was only downloaded for this.
pub struct CheckedOriginal {
    pub asset: Asset,
    pub path: PathBuf,
    _downloaded: Option<PartialFile>,
    _lease: ContentLease,
}

/// Disk space left alone when an original is copied.
pub const COPY_DISK_RESERVE_BYTES: i64 = 200 * 1024 * 1024;

#[derive(Default)]
struct TrackerState {
    next_id: i64,
    active: HashMap<i64, (i64, i64)>,
}

/// In-process transfer progress (downloads served by this API process).
#[derive(Default)]
pub struct TransferTracker {
    state: Mutex<TrackerState>,
}

impl TransferTracker {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn start(&self, total_bytes: i64) -> i64 {
        let mut state = self.state.lock();
        state.next_id += 1;
        let token = state.next_id;
        state.active.insert(token, (total_bytes.max(0), 0));
        token
    }

    pub fn advance(&self, token: i64, size: i64) {
        if let Some(entry) = self.state.lock().active.get_mut(&token) {
            entry.1 += size;
        }
    }

    pub fn finish(&self, token: i64) {
        self.state.lock().active.remove(&token);
    }

    pub fn snapshot(&self) -> TransferStats {
        let values: Vec<(i64, i64)> = self.state.lock().active.values().copied().collect();
        TransferStats {
            active: values.len() as i64,
            queued: 0,
            bytes_total: values.iter().map(|(total, _)| total).sum(),
            bytes_done: values.iter().map(|(total, done)| (*done).min(*total)).sum(),
            ..TransferStats::default()
        }
    }
}

/// Called after a download grows the cache (the cache budget enforcement).
pub type CacheGrowthCallback = Arc<dyn Fn() -> BoxFuture<'static, Result<(), DomainError>> + Send + Sync>;

/// Keyword arguments of `AssetContentService` that have defaults.
#[derive(Clone)]
pub struct AssetContentOptions {
    pub sources: Option<Arc<dyn SourceFilesPort>>,
    pub tracker: Option<Arc<TransferTracker>>,
    pub on_cache_growth: Option<CacheGrowthCallback>,
    /// Default: [`FULL_FETCH_THRESHOLD_BYTES`].
    pub full_fetch_threshold: i64,
    /// Plaintext chunk cache for ranged reads of remote originals. Default `None`: every range goes to the store.
    pub stream_chunks: Option<Arc<dyn StreamChunkCachePort>>,
}

impl Default for AssetContentOptions {
    fn default() -> Self {
        Self {
            sources: None,
            tracker: None,
            on_cache_growth: None,
            full_fetch_threshold: FULL_FETCH_THRESHOLD_BYTES,
            stream_chunks: None,
        }
    }
}

/// Removes a partial download unless it was moved into place (also on cancellation or any other
/// failure).
struct PartialFile {
    path: PathBuf,
    armed: bool,
}

impl Drop for PartialFile {
    fn drop(&mut self) {
        if self.armed {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

/// Ends a tracked transfer when dropped.
pub(crate) struct TrackedTransfer<'a> {
    pub(crate) tracker: &'a TransferTracker,
    pub(crate) token: Option<i64>,
}

impl Drop for TrackedTransfer<'_> {
    fn drop(&mut self) {
        if let Some(token) = self.token {
            self.tracker.finish(token);
        }
    }
}

/// `AssetContentPort` implementation shared by downloads, streaming, thumbnails, sharing, and media jobs.
pub struct AssetContentService {
    assets: Arc<dyn ContentAssetsPort>,
    blob_refs: Arc<dyn ContentBlobCatalogPort>,
    cache: Arc<dyn ContentCachePort>,
    local_files: Arc<dyn LocalBlobFilesPort>,
    remote: RemoteStoreProvider,
    sources: Option<Arc<dyn SourceFilesPort>>,
    tracker: Arc<TransferTracker>,
    on_cache_growth: Option<CacheGrowthCallback>,
    full_fetch_threshold: i64,
    locks: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
    chunks: Option<ChunkedRemoteReader>,
    spaces: SpaceAccess,
}

impl AssetContentService {
    pub fn new(
        assets: Arc<dyn ContentAssetsPort>,
        blob_refs: Arc<dyn ContentBlobCatalogPort>,
        cache: Arc<dyn ContentCachePort>,
        local_files: Arc<dyn LocalBlobFilesPort>,
        remote: RemoteStoreProvider,
        options: AssetContentOptions,
    ) -> Self {
        Self {
            assets,
            blob_refs,
            cache,
            local_files,
            remote,
            sources: options.sources,
            tracker: options.tracker.unwrap_or_default(),
            on_cache_growth: options.on_cache_growth,
            full_fetch_threshold: options.full_fetch_threshold,
            locks: Mutex::new(HashMap::new()),
            chunks: options.stream_chunks.map(ChunkedRemoteReader::new),
            spaces: SpaceAccess::default(),
        }
    }

    pub fn with_spaces(mut self, spaces: SpaceAccess) -> Self {
        self.spaces = spaces;
        self
    }

    pub fn tracker(&self) -> Arc<TransferTracker> {
        self.tracker.clone()
    }

    pub async fn materialize_original(&self, asset_id: &str) -> Result<PathBuf, DomainError> {
        let (_, blob_ref) = self.original(asset_id).await?;
        self.blob_path(&blob_ref).await
    }

    /// The playback copy, whole on this device (downloaded once when it is only in the vault).
    pub async fn materialize_playback(&self, asset_id: &str) -> Result<PathBuf, DomainError> {
        let asset = self.asset(asset_id).await?;
        let Some(blob_ref) = self.blob_refs.latest_for_asset(&asset.id, BlobKind::Playback).await? else {
            return Err(playback_unavailable(asset_id));
        };
        self.blob_path(&blob_ref).await
    }

    pub async fn read_range(&self, asset_id: &str, start: i64, length: i64) -> Result<Vec<u8>, DomainError> {
        let source = self.open_original(asset_id).await?;
        self.read_source_range(&source, start, length).await
    }

    pub async fn open_original(&self, asset_id: &str) -> Result<ContentSource, DomainError> {
        let (asset, blob_ref) = self.original(asset_id).await?;
        let mut path = self.local_path(&blob_ref).await?;
        if path.is_none() && blob_ref.size_bytes <= self.full_fetch_threshold {
            path = Some(self.blob_path(&blob_ref).await?);
        }
        let size_bytes = blob_ref.size_bytes;
        Ok(ContentSource {
            asset,
            blob_ref,
            size_bytes,
            path,
        })
    }

    /// The asset's playback copy (`video/mp4`). Unlike [`Self::open_original`] it is never fetched whole: when the
    /// copy is not on this device every range streams from the remote store through the stream chunk cache. Fails
    /// with [`PLAYBACK_UNAVAILABLE`] when the asset has no copy.
    pub async fn open_playback(&self, asset_id: &str) -> Result<ContentSource, DomainError> {
        let asset = self.asset(asset_id).await?;
        let Some(blob_ref) = self.blob_refs.latest_for_asset(&asset.id, BlobKind::Playback).await? else {
            return Err(playback_unavailable(asset_id));
        };
        let path = self.local_path(&blob_ref).await?;
        let size_bytes = blob_ref.size_bytes;
        Ok(ContentSource {
            asset,
            blob_ref,
            size_bytes,
            path,
        })
    }

    pub async fn read_source_range(
        &self,
        source: &ContentSource,
        start: i64,
        length: i64,
    ) -> Result<Vec<u8>, DomainError> {
        if start < 0 || length < 0 {
            return Err(DomainError::invalid("Range start and length cannot be negative"));
        }
        let length = length.min(source.size_bytes - start).max(0);
        if length == 0 {
            return Ok(Vec::new());
        }
        if let Some(path) = &source.path {
            let _lease = self.cache.lease(&source.blob_ref.id);
            let path = path.clone();
            return tokio::task::spawn_blocking(move || read_file_range(&path, start, length))
                .await
                .map_err(|error| io_error("read", io::Error::other(error)))?
                .map_err(|error| io_error("read", error));
        }
        let store = self.require_remote()?;
        if let Some(chunks) = &self.chunks {
            let data = chunks
                .read(
                    &*store,
                    &self.tracker,
                    &source.blob_ref,
                    source.size_bytes,
                    start,
                    length,
                )
                .await?;
            self.cache.touch(&source.blob_ref.id).await?;
            return Ok(data);
        }
        let token = self.tracker.start(length);
        let transfer = TrackedTransfer {
            tracker: &self.tracker,
            token: Some(token),
        };
        let data = store.read_range(&source.blob_ref, start, length).await?;
        self.tracker.advance(token, data.len() as i64);
        drop(transfer);
        self.cache.touch(&source.blob_ref.id).await?;
        Ok(data)
    }

    /// Local plaintext path without network access, or `None`.
    pub async fn local_path(&self, blob_ref: &BlobRef) -> Result<Option<PathBuf>, DomainError> {
        if blob_ref.backend == StorageBackend::Local {
            return self.local_files.resolve(blob_ref).map(Some);
        }
        if let Some(cached) = self.cache.lookup(&blob_ref.id).await? {
            return Ok(Some(cached));
        }
        if blob_ref.kind == BlobKind::Original {
            if let (Some(asset_id), Some(sources)) = (&blob_ref.asset_id, &self.sources) {
                return sources.find_source(asset_id, blob_ref.size_bytes).await;
            }
        }
        Ok(None)
    }

    /// Local plaintext path of any blob, downloading a remote-only blob into the cache.
    pub async fn blob_path(&self, blob_ref: &BlobRef) -> Result<PathBuf, DomainError> {
        if let Some(path) = self.local_path(blob_ref).await? {
            return Ok(path);
        }
        let lock = self.locks.lock().entry(blob_ref.id.clone()).or_default().clone();
        let result = async {
            let _guard = lock.lock().await;
            if let Some(path) = self.local_path(blob_ref).await? {
                return Ok((path, false));
            }
            Ok::<_, DomainError>((self.download(blob_ref).await?, true))
        }
        .await;
        {
            let mut locks = self.locks.lock();
            // The map and this call hold the only references: nobody else waits on it.
            if Arc::strong_count(&lock) <= 2 {
                locks.remove(&blob_ref.id);
            }
        }
        let (path, downloaded) = result?;
        if downloaded {
            if let Some(callback) = &self.on_cache_growth {
                callback().await?;
            }
        }
        Ok(path)
    }

    async fn download(&self, blob_ref: &BlobRef) -> Result<PathBuf, DomainError> {
        let store = self.require_remote()?;
        let destination = self.cache.path_for(&blob_ref.id);
        if let Some(parent) = destination.parent() {
            tokio::fs::create_dir_all(parent)
                .await
                .map_err(|error| io_error("cache", error))?;
        }
        let name = destination
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        let partial_path = destination.with_file_name(format!(".{name}.{}.partial", uuid::Uuid::new_v4().simple()));
        let mut partial = PartialFile {
            path: partial_path.clone(),
            armed: true,
        };
        let track = !is_background_download(&blob_ref.kind);
        let token = if track {
            Some(self.tracker.start(blob_ref.size_bytes))
        } else {
            None
        };
        let _transfer = TrackedTransfer {
            tracker: &self.tracker,
            token,
        };

        let downloaded = store.download(blob_ref, &partial_path).await?;
        if downloaded != partial_path {
            partial = PartialFile {
                path: downloaded.clone(),
                armed: true,
            };
        }
        let hashed = downloaded.clone();
        let (size, sha256) = tokio::task::spawn_blocking(move || size_and_sha256(&hashed))
            .await
            .map_err(|error| io_error("hash", io::Error::other(error)))?
            .map_err(|error| io_error("hash", error))?;
        let sha_mismatch = blob_ref.sha256.as_deref().is_some_and(|expected| expected != sha256);
        if size != blob_ref.size_bytes || sha_mismatch {
            return Err(DomainError::integrity("blob"));
        }
        if let Some(token) = token {
            self.tracker.advance(token, size);
        }
        tokio::fs::rename(&downloaded, &destination)
            .await
            .map_err(|error| io_error("cache", error))?;
        partial.armed = false;
        drop(partial);
        drop(_transfer);
        self.cache
            .register(&blob_ref.id, &destination, blob_ref.size_bytes)
            .await?;
        if let (Some(chunks), BlobKind::Original | BlobKind::Playback) = (&self.chunks, blob_ref.kind) {
            // The whole plaintext is cached now: its streamed chunks are redundant.
            chunks.forget(&blob_ref.id).await;
        }
        Ok(destination)
    }

    /// The original of a live asset to copy it once: from this device when its bytes are still the recorded ones,
    /// else downloaded into `temp_dir`, outside the cache. `free_bytes` is the free disk space, if known: with too
    /// little for what the copy writes it fails with `disk_full` before anything is written.
    pub async fn checked_original(
        &self,
        asset_id: &str,
        temp_dir: &Path,
        free_bytes: Option<i64>,
    ) -> Result<CheckedOriginal, DomainError> {
        let (asset, blob_ref) = self.original(asset_id).await?;
        let lease = self.cache.lease(&blob_ref.id);
        if let Some(path) = self.local_path(&blob_ref).await?
            && matches_original(&path, &asset).await
        {
            require_space(free_bytes, blob_ref.size_bytes)?;
            return Ok(CheckedOriginal {
                asset,
                path,
                _downloaded: None,
                _lease: lease,
            });
        }
        if blob_ref.backend == StorageBackend::Local {
            return Err(DomainError::integrity("blob"));
        }
        // The download and the copy are on disk together for a while.
        require_space(free_bytes, blob_ref.size_bytes.saturating_mul(2))?;
        let downloaded = self.download_checked(&blob_ref, &asset, temp_dir).await?;
        Ok(CheckedOriginal {
            asset,
            path: downloaded.path.clone(),
            _downloaded: Some(downloaded),
            _lease: lease,
        })
    }

    /// Whether the original of `asset_id` holds the bytes of `source`. What the cloud has is downloaded again, whatever
    /// this device keeps of it: it is what every other device will read.
    pub async fn holds_original_of(
        &self,
        asset_id: &str,
        source: &Asset,
        temp_dir: &Path,
        free_bytes: Option<i64>,
    ) -> Result<bool, DomainError> {
        let asset = self.asset(asset_id).await?;
        let Some(blob_ref) = self.blob_refs.latest_for_asset(&asset.id, BlobKind::Original).await? else {
            return Ok(false);
        };
        if blob_ref.size_bytes != source.metadata.size_bytes {
            return Ok(false);
        }
        if blob_ref.backend == StorageBackend::Local {
            return Ok(match self.local_files.resolve(&blob_ref) {
                Ok(path) => matches_original(&path, source).await,
                Err(_) => false,
            });
        }
        require_space(free_bytes, blob_ref.size_bytes)?;
        match self.download_checked(&blob_ref, source, temp_dir).await {
            Ok(_) => Ok(true),
            Err(error) if error.is(INTEGRITY_FAILED) => Ok(false),
            Err(error) => Err(error),
        }
    }

    /// Downloads into `temp_dir`, outside the cache, and compares the bytes with the ones recorded for `asset`.
    async fn download_checked(
        &self,
        blob_ref: &BlobRef,
        asset: &Asset,
        temp_dir: &Path,
    ) -> Result<PartialFile, DomainError> {
        let store = self.require_remote()?;
        tokio::fs::create_dir_all(temp_dir)
            .await
            .map_err(|error| io_error("download", error))?;
        let path = temp_dir.join(format!("{}.original", uuid::Uuid::new_v4().simple()));
        let mut downloaded = PartialFile {
            path: path.clone(),
            armed: true,
        };
        let token = self.tracker.start(blob_ref.size_bytes);
        let transfer = TrackedTransfer {
            tracker: &self.tracker,
            token: Some(token),
        };
        let stored = store.download(blob_ref, &path).await?;
        if stored != path {
            downloaded = PartialFile {
                path: stored.clone(),
                armed: true,
            };
        }
        self.tracker.advance(token, blob_ref.size_bytes);
        drop(transfer);
        if !matches_original(&stored, asset).await {
            return Err(DomainError::integrity("blob"));
        }
        Ok(downloaded)
    }

    async fn asset(&self, asset_id: &str) -> Result<Asset, DomainError> {
        let asset = self
            .assets
            .get(asset_id)
            .await?
            .ok_or_else(|| DomainError::asset_not_found(asset_id))?;
        self.spaces.require_mounted(&asset.space_id).await?;
        Ok(asset)
    }

    async fn original(&self, asset_id: &str) -> Result<(Asset, BlobRef), DomainError> {
        let asset = self.asset(asset_id).await?;
        let Some(mut blob_ref) = self.blob_refs.latest_for_asset(&asset.id, BlobKind::Original).await? else {
            return Err(DomainError::asset_not_found(asset_id));
        };
        if asset.space_id != PERSONAL_SPACE_ID && blob_ref.sha256.is_none() {
            // What is downloaded is compared with what the item names, also when the row of the file says nothing.
            blob_ref.sha256 = Some(asset.metadata.sha256.clone());
        }
        Ok((asset, blob_ref))
    }

    fn require_remote(&self) -> Result<Arc<dyn RemoteBlobStorePort>, DomainError> {
        (self.remote)().ok_or_else(|| DomainError::storage_unavailable(StorageBackend::Telegram.as_str()))
    }
}

#[async_trait]
impl AssetContentPort for AssetContentService {
    async fn materialize_original(&self, asset_id: &str) -> Result<PathBuf, DomainError> {
        AssetContentService::materialize_original(self, asset_id).await
    }

    async fn read_range(&self, asset_id: &str, start: i64, length: i64) -> Result<Vec<u8>, DomainError> {
        AssetContentService::read_range(self, asset_id, start, length).await
    }

    async fn materialize_playback(&self, asset_id: &str) -> Result<PathBuf, DomainError> {
        AssetContentService::materialize_playback(self, asset_id).await
    }
}

fn require_space(free_bytes: Option<i64>, needed: i64) -> Result<(), DomainError> {
    match free_bytes {
        Some(free) if free < needed.saturating_add(COPY_DISK_RESERVE_BYTES) => Err(DomainError::new(
            DISK_FULL_CODE,
            "Not enough space on this device",
            bento_domain::details! {"free_bytes" => free, "needed_bytes" => needed},
        )),
        _ => Ok(()),
    }
}

/// Whether the file holds the bytes recorded for the asset.
async fn matches_original(path: &Path, asset: &Asset) -> bool {
    let path = path.to_path_buf();
    let read = tokio::task::spawn_blocking(move || size_and_sha256(&path)).await;
    matches!(read, Ok(Ok((size, sha256)))
        if size == asset.metadata.size_bytes && sha256 == asset.metadata.sha256)
}

/// An OS error while reading or caching content (reported as a domain error).
fn io_error(stage: &str, error: io::Error) -> DomainError {
    DomainError::new(
        "content_io_error",
        "Content could not be read",
        bento_domain::details! {"stage" => stage, "error" => error.kind().to_string()},
    )
}

fn read_file_range(path: &Path, start: i64, length: i64) -> io::Result<Vec<u8>> {
    let mut handle = File::open(path)?;
    handle.seek(SeekFrom::Start(u64::try_from(start).unwrap_or(0)))?;
    let mut buffer = Vec::with_capacity(usize::try_from(length).unwrap_or(0));
    handle
        .take(u64::try_from(length).unwrap_or(0))
        .read_to_end(&mut buffer)?;
    Ok(buffer)
}

fn size_and_sha256(path: &Path) -> io::Result<(i64, String)> {
    let mut digest = Sha256::new();
    let mut size: i64 = 0;
    let mut handle = File::open(path)?;
    let mut buffer = vec![0_u8; IO_CHUNK_BYTES];
    loop {
        let read = handle.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        size += read as i64;
        digest.update(&buffer[..read]);
    }
    Ok((size, hex::encode(digest.finalize())))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tracker_reports_active_transfers() {
        let tracker = TransferTracker::new();
        let first = tracker.start(100);
        let second = tracker.start(-5);
        tracker.advance(first, 40);
        tracker.advance(second, 10);
        let stats = tracker.snapshot();
        assert_eq!(stats.active, 2);
        assert_eq!(stats.bytes_total, 100);
        assert_eq!(stats.bytes_done, 40);
        tracker.finish(first);
        tracker.finish(second);
        tracker.advance(first, 1);
        assert_eq!(tracker.snapshot().active, 0);
    }

    #[test]
    fn file_range_and_hash_helpers() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("blob");
        std::fs::write(&path, b"hello world").unwrap();
        assert_eq!(read_file_range(&path, 6, 5).unwrap(), b"world");
        assert_eq!(read_file_range(&path, 6, 50).unwrap(), b"world");
        let (size, sha) = size_and_sha256(&path).unwrap();
        assert_eq!(size, 11);
        assert_eq!(sha, "b94d27b9934d3e08a52e52d7da7dabfac484efe37a5380ee9088f7ace2efcde9");
    }

    #[test]
    fn partial_files_are_removed_unless_disarmed() {
        let directory = tempfile::tempdir().unwrap();
        let kept = directory.path().join("kept");
        let removed = directory.path().join("removed");
        std::fs::write(&kept, b"x").unwrap();
        std::fs::write(&removed, b"x").unwrap();
        drop(PartialFile {
            path: removed.clone(),
            armed: true,
        });
        drop(PartialFile {
            path: kept.clone(),
            armed: false,
        });
        assert!(!removed.exists());
        assert!(kept.exists());
    }

    mod stream_chunks {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::time::Duration;

        use bento_domain::assets::{AssetKind, AssetMetadata, ProcessingState};
        use bento_ports::blob_store::{RemoteBlobUpload, StoreOptions};

        use super::*;
        use crate::media::test_support::{make_asset, make_ref};

        const CHUNK: i64 = STREAM_CHUNK_BYTES;
        const SIZE: i64 = 3 * CHUNK + 1000;

        struct NoAssets;

        #[async_trait]
        impl ContentAssetsPort for NoAssets {
            async fn get(&self, _: &str) -> Result<Option<Asset>, DomainError> {
                Ok(None)
            }
        }

        struct NoBlobs;

        #[async_trait]
        impl ContentBlobCatalogPort for NoBlobs {
            async fn latest_for_asset(&self, _: &str, _: BlobKind) -> Result<Option<BlobRef>, DomainError> {
                Ok(None)
            }
        }

        struct NullCache;

        #[async_trait]
        impl ContentCachePort for NullCache {
            async fn lookup(&self, _: &str) -> Result<Option<PathBuf>, DomainError> {
                Ok(None)
            }

            async fn touch(&self, _: &str) -> Result<(), DomainError> {
                Ok(())
            }

            async fn register(&self, _: &str, _: &Path, _: i64) -> Result<(), DomainError> {
                Ok(())
            }

            fn path_for(&self, blob_id: &str) -> PathBuf {
                PathBuf::from(blob_id)
            }

            fn lease(&self, _: &str) -> ContentLease {
                Box::new(())
            }
        }

        struct NoLocalFiles;

        impl LocalBlobFilesPort for NoLocalFiles {
            fn resolve(&self, _: &BlobRef) -> Result<PathBuf, DomainError> {
                Err(DomainError::invalid("No local files in this test"))
            }
        }

        #[derive(Default)]
        struct MemoryChunks {
            chunks: Mutex<HashMap<(String, u64), Vec<u8>>>,
            puts: AtomicUsize,
            removed: Mutex<Vec<String>>,
        }

        #[async_trait]
        impl StreamChunkCachePort for MemoryChunks {
            async fn get(&self, blob_id: &str, index: u64) -> Result<Option<Vec<u8>>, DomainError> {
                Ok(self.chunks.lock().get(&(blob_id.to_string(), index)).cloned())
            }

            async fn put(&self, blob_id: &str, index: u64, bytes: &[u8]) -> Result<(), DomainError> {
                self.puts.fetch_add(1, Ordering::SeqCst);
                self.chunks.lock().insert((blob_id.to_string(), index), bytes.to_vec());
                Ok(())
            }

            async fn remove_blob(&self, blob_id: &str) -> Result<(), DomainError> {
                self.chunks.lock().retain(|(id, _), _| id != blob_id);
                self.removed.lock().push(blob_id.to_string());
                Ok(())
            }
        }

        /// Serves `[start, start + length)` of an in-memory plaintext, optionally slowly or failing first.
        struct RangeStore {
            data: Vec<u8>,
            calls: Mutex<Vec<(i64, i64)>>,
            failures: Mutex<u32>,
            delay: Duration,
        }

        impl RangeStore {
            fn new(delay: Duration) -> Arc<Self> {
                Arc::new(Self {
                    data: (0..SIZE).map(|value| (value % 251) as u8).collect(),
                    calls: Mutex::new(Vec::new()),
                    failures: Mutex::new(0),
                    delay,
                })
            }

            fn calls(&self) -> Vec<(i64, i64)> {
                self.calls.lock().clone()
            }

            fn slice(&self, start: i64, length: i64) -> Vec<u8> {
                let end = (start + length).min(self.data.len() as i64);
                self.data[start as usize..end as usize].to_vec()
            }
        }

        #[async_trait]
        impl BlobStorePort for RangeStore {
            async fn probe(&self) -> Result<bool, DomainError> {
                Ok(true)
            }

            async fn store(
                &self,
                _: &str,
                _: Option<&str>,
                _: BlobKind,
                _: &AssetMetadata,
                _: StoreOptions,
            ) -> Result<BlobRef, DomainError> {
                Err(DomainError::invalid("Not used in this test"))
            }

            async fn get(&self, _: &str) -> Result<Option<BlobRef>, DomainError> {
                Ok(None)
            }

            async fn download(&self, _: &BlobRef, _: &Path) -> Result<PathBuf, DomainError> {
                Err(DomainError::invalid("Not used in this test"))
            }

            async fn delete(&self, _: &str) -> Result<(), DomainError> {
                Ok(())
            }
        }

        #[async_trait]
        impl RemoteBlobStorePort for RangeStore {
            async fn store_many(&self, _: &[RemoteBlobUpload]) -> Result<Vec<BlobRef>, DomainError> {
                Err(DomainError::invalid("Not used in this test"))
            }

            async fn delete_ref(&self, _: &BlobRef) -> Result<(), DomainError> {
                Ok(())
            }

            async fn read_range(&self, _: &BlobRef, start: i64, length: i64) -> Result<Vec<u8>, DomainError> {
                self.calls.lock().push((start, length));
                if !self.delay.is_zero() {
                    tokio::time::sleep(self.delay).await;
                }
                {
                    let mut failures = self.failures.lock();
                    if *failures > 0 {
                        *failures -= 1;
                        return Err(DomainError::storage_unavailable("telegram"));
                    }
                }
                Ok(self.slice(start, length))
            }
        }

        fn service(store: &Arc<RangeStore>, chunks: Option<&Arc<MemoryChunks>>) -> AssetContentService {
            let remote: Arc<dyn RemoteBlobStorePort> = store.clone();
            let provider: RemoteStoreProvider = Arc::new(move || Some(remote.clone()));
            AssetContentService::new(
                Arc::new(NoAssets),
                Arc::new(NoBlobs),
                Arc::new(NullCache),
                Arc::new(NoLocalFiles),
                provider,
                AssetContentOptions {
                    stream_chunks: chunks.map(|chunks| chunks.clone() as Arc<dyn StreamChunkCachePort>),
                    ..AssetContentOptions::default()
                },
            )
        }

        fn source() -> ContentSource {
            let mut blob_ref = make_ref(
                "blob_video",
                Some("asset_video"),
                BlobKind::Original,
                StorageBackend::Telegram,
            );
            blob_ref.size_bytes = SIZE;
            ContentSource {
                asset: make_asset("asset_video", AssetKind::Video, ProcessingState::Created),
                blob_ref,
                size_bytes: SIZE,
                path: None,
            }
        }

        /// The library of [`source`].
        struct OnlySource;

        #[async_trait]
        impl ContentAssetsPort for OnlySource {
            async fn get(&self, _: &str) -> Result<Option<Asset>, DomainError> {
                Ok(Some(source().asset))
            }
        }

        #[async_trait]
        impl ContentBlobCatalogPort for OnlySource {
            async fn latest_for_asset(&self, _: &str, _: BlobKind) -> Result<Option<BlobRef>, DomainError> {
                Ok(Some(source().blob_ref))
            }
        }

        #[tokio::test]
        async fn a_copy_without_room_for_it_downloads_nothing() {
            let remote: Arc<dyn RemoteBlobStorePort> = RangeStore::new(Duration::ZERO);
            let provider: RemoteStoreProvider = Arc::new(move || Some(remote.clone()));
            let service = AssetContentService::new(
                Arc::new(OnlySource),
                Arc::new(OnlySource),
                Arc::new(NullCache),
                Arc::new(NoLocalFiles),
                provider,
                AssetContentOptions::default(),
            );
            let directory = tempfile::tempdir().unwrap();
            let temp_dir = directory.path().join("transfers");
            // The download and the copy are there together.
            let needed = 2 * SIZE + COPY_DISK_RESERVE_BYTES;
            for (free, code) in [
                (Some(needed - 1), DISK_FULL_CODE),
                (Some(needed), "invalid"),
                (None, "invalid"),
            ] {
                let refused = service.checked_original("asset_video", &temp_dir, free).await;
                let error = refused.err().expect("nothing can be downloaded here");
                assert_eq!(
                    error.code == DISK_FULL_CODE,
                    code == DISK_FULL_CODE,
                    "{free:?}: {}",
                    error.code
                );
                assert_eq!(temp_dir.exists(), code != DISK_FULL_CODE, "{free:?}");
            }
        }

        fn inflight(service: &AssetContentService) -> usize {
            service.chunks.as_ref().map(|chunks| chunks.inflight_len()).unwrap_or(0)
        }

        #[tokio::test]
        async fn repeated_ranges_are_served_from_the_chunk_cache() {
            let store = RangeStore::new(Duration::ZERO);
            let chunks = Arc::new(MemoryChunks::default());
            let service = service(&store, Some(&chunks));
            let source = source();

            let first = service.read_source_range(&source, 10, 100).await.unwrap();
            assert_eq!(first, store.slice(10, 100));
            assert_eq!(store.calls(), vec![(0, CHUNK)]);

            let again = service.read_source_range(&source, 10, 100).await.unwrap();
            assert_eq!(again, first);
            let inside = service.read_source_range(&source, 5000, 20).await.unwrap();
            assert_eq!(inside, store.slice(5000, 20));
            assert_eq!(store.calls().len(), 1);
            assert_eq!(chunks.puts.load(Ordering::SeqCst), 1);
            assert_eq!(service.tracker().snapshot().active, 0);
            assert_eq!(inflight(&service), 0);
        }

        #[tokio::test]
        async fn unaligned_ranges_span_whole_chunks_and_the_last_one_is_truncated() {
            let store = RangeStore::new(Duration::ZERO);
            let chunks = Arc::new(MemoryChunks::default());
            let service = service(&store, Some(&chunks));
            let source = source();

            let start = CHUNK - 10;
            let length = CHUNK + 20;
            let data = service.read_source_range(&source, start, length).await.unwrap();
            assert_eq!(data, store.slice(start, length));
            assert_eq!(store.calls(), vec![(0, CHUNK), (CHUNK, CHUNK), (2 * CHUNK, CHUNK)]);

            let tail = service.read_source_range(&source, 3 * CHUNK + 10, 5000).await.unwrap();
            assert_eq!(tail, store.slice(3 * CHUNK + 10, 990));
            assert_eq!(store.calls().last(), Some(&(3 * CHUNK, 1000)));

            let everything = service.read_source_range(&source, 0, SIZE).await.unwrap();
            assert_eq!(everything, store.data);
            assert_eq!(store.calls().len(), 4);
        }

        #[tokio::test]
        async fn concurrent_reads_of_one_chunk_fetch_it_once() {
            let store = RangeStore::new(Duration::from_millis(50));
            let chunks = Arc::new(MemoryChunks::default());
            let service = service(&store, Some(&chunks));
            let source = source();

            let (first, second, third) = tokio::join!(
                service.read_source_range(&source, 0, 10),
                service.read_source_range(&source, 100, 10),
                service.read_source_range(&source, CHUNK - 5, 5),
            );
            assert_eq!(first.unwrap(), store.slice(0, 10));
            assert_eq!(second.unwrap(), store.slice(100, 10));
            assert_eq!(third.unwrap(), store.slice(CHUNK - 5, 5));
            assert_eq!(store.calls(), vec![(0, CHUNK)]);
            assert_eq!(inflight(&service), 0);
        }

        #[tokio::test]
        async fn a_failed_fetch_is_retried_by_the_next_read() {
            let store = RangeStore::new(Duration::ZERO);
            *store.failures.lock() = 1;
            let chunks = Arc::new(MemoryChunks::default());
            let service = service(&store, Some(&chunks));
            let source = source();

            let error = service.read_source_range(&source, 0, 10).await.unwrap_err();
            assert_eq!(error.code, DomainError::storage_unavailable("telegram").code);
            assert!(chunks.chunks.lock().is_empty());
            assert_eq!(inflight(&service), 0);
            assert_eq!(service.tracker().snapshot().active, 0);

            assert_eq!(
                service.read_source_range(&source, 0, 10).await.unwrap(),
                store.slice(0, 10)
            );
            assert_eq!(
                service.read_source_range(&source, 0, 10).await.unwrap(),
                store.slice(0, 10)
            );
            assert_eq!(store.calls(), vec![(0, CHUNK), (0, CHUNK)]);
        }

        #[tokio::test]
        async fn a_cancelled_fetch_leaves_nothing_behind() {
            let store = RangeStore::new(Duration::from_millis(200));
            let chunks = Arc::new(MemoryChunks::default());
            let service = service(&store, Some(&chunks));
            let source = source();

            let cancelled =
                tokio::time::timeout(Duration::from_millis(10), service.read_source_range(&source, 0, 10)).await;
            assert!(cancelled.is_err());
            assert_eq!(inflight(&service), 0);
            assert_eq!(service.tracker().snapshot().active, 0);

            assert_eq!(
                service.read_source_range(&source, 0, 10).await.unwrap(),
                store.slice(0, 10)
            );
            assert_eq!(store.calls().len(), 2);
        }

        #[tokio::test]
        async fn truncated_cached_chunks_are_fetched_again() {
            let store = RangeStore::new(Duration::ZERO);
            let chunks = Arc::new(MemoryChunks::default());
            chunks
                .chunks
                .lock()
                .insert(("blob_video".to_string(), 0), vec![1, 2, 3]);
            let service = service(&store, Some(&chunks));

            let data = service.read_source_range(&source(), 0, 10).await.unwrap();
            assert_eq!(data, store.slice(0, 10));
            assert_eq!(store.calls(), vec![(0, CHUNK)]);
            assert_eq!(chunks.chunks.lock()[&("blob_video".to_string(), 0)].len() as i64, CHUNK);
        }

        struct OneVideo;

        #[async_trait]
        impl ContentAssetsPort for OneVideo {
            async fn get(&self, asset_id: &str) -> Result<Option<Asset>, DomainError> {
                Ok((asset_id == "asset_video")
                    .then(|| make_asset("asset_video", AssetKind::Video, ProcessingState::Created)))
            }
        }

        struct Catalog(Vec<BlobRef>);

        #[async_trait]
        impl ContentBlobCatalogPort for Catalog {
            async fn latest_for_asset(&self, asset_id: &str, kind: BlobKind) -> Result<Option<BlobRef>, DomainError> {
                Ok(self
                    .0
                    .iter()
                    .find(|blob_ref| blob_ref.asset_id.as_deref() == Some(asset_id) && blob_ref.kind == kind)
                    .cloned())
            }
        }

        fn remote_ref(id: &str, kind: BlobKind) -> BlobRef {
            let mut blob_ref = make_ref(id, Some("asset_video"), kind, StorageBackend::Telegram);
            blob_ref.size_bytes = SIZE;
            blob_ref
        }

        fn video_service(
            store: &Arc<RangeStore>,
            chunks: Option<&Arc<MemoryChunks>>,
            blobs: Vec<BlobRef>,
        ) -> AssetContentService {
            let remote: Arc<dyn RemoteBlobStorePort> = store.clone();
            let provider: RemoteStoreProvider = Arc::new(move || Some(remote.clone()));
            AssetContentService::new(
                Arc::new(OneVideo),
                Arc::new(Catalog(blobs)),
                Arc::new(NullCache),
                Arc::new(NoLocalFiles),
                provider,
                AssetContentOptions {
                    stream_chunks: chunks.map(|chunks| chunks.clone() as Arc<dyn StreamChunkCachePort>),
                    ..AssetContentOptions::default()
                },
            )
        }

        #[tokio::test]
        async fn playback_copies_always_stream_by_ranges_through_the_chunk_cache() {
            // SIZE is under FULL_FETCH_THRESHOLD_BYTES: an original of this size is fetched whole when it is opened.
            let store = RangeStore::new(Duration::ZERO);
            let chunks = Arc::new(MemoryChunks::default());
            let blobs = vec![
                remote_ref("blob_original", BlobKind::Original),
                remote_ref("blob_playback", BlobKind::Playback),
            ];
            let service = video_service(&store, Some(&chunks), blobs);

            let source = service.open_playback("asset_video").await.unwrap();
            assert_eq!(source.blob_ref.id, "blob_playback");
            assert_eq!(source.size_bytes, SIZE);
            assert_eq!(source.path, None);
            let data = service.read_source_range(&source, 10, 100).await.unwrap();
            assert_eq!(data, store.slice(10, 100));
            assert_eq!(service.read_source_range(&source, 10, 100).await.unwrap(), data);
            assert_eq!(store.calls(), vec![(0, CHUNK)]);
            assert!(chunks.chunks.lock().contains_key(&("blob_playback".to_string(), 0)));

            // The original keeps its whole-file fetch (this store cannot download, so opening it fails).
            assert!(service.open_original("asset_video").await.is_err());
            assert_eq!(store.calls().len(), 1);
            assert_eq!(service.tracker().snapshot().active, 0);
        }

        #[tokio::test]
        async fn assets_without_a_playback_copy_are_unavailable() {
            let store = RangeStore::new(Duration::ZERO);
            let service = video_service(&store, None, vec![remote_ref("blob_original", BlobKind::Original)]);

            let error = service.open_playback("asset_video").await.unwrap_err();
            assert_eq!(error.code, PLAYBACK_UNAVAILABLE);
            assert_eq!(error.details["asset_id"], "asset_video");
            let missing = service.open_playback("asset_missing").await.unwrap_err();
            assert_eq!(missing.code, DomainError::asset_not_found("asset_missing").code);
            assert!(store.calls().is_empty());
        }

        #[tokio::test]
        async fn without_a_chunk_cache_every_range_goes_to_the_store_as_requested() {
            let store = RangeStore::new(Duration::ZERO);
            let service = service(&store, None);
            let source = source();

            assert_eq!(
                service.read_source_range(&source, 5, 10).await.unwrap(),
                store.slice(5, 10)
            );
            assert_eq!(
                service.read_source_range(&source, 5, 10).await.unwrap(),
                store.slice(5, 10)
            );
            assert_eq!(
                service.read_source_range(&source, SIZE - 4, 100).await.unwrap(),
                store.slice(SIZE - 4, 4)
            );
            assert_eq!(store.calls(), vec![(5, 10), (5, 10), (SIZE - 4, 4)]);
            assert_eq!(service.tracker().snapshot().active, 0);
        }
    }
}
