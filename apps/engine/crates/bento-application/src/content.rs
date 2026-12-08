//! Port of `bento/application/content.py`. Owner: see docs/architecture/rust-migration.md.
//!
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
use bento_domain::errors::DomainError;
use bento_domain::file_io::IO_CHUNK_BYTES;
use bento_domain::storage::{BlobKind, BlobRef, StorageBackend};
use bento_ports::blob_store::{BlobStorePort, RemoteBlobStorePort};
use bento_ports::content::AssetContentPort;

use crate::storage_pipeline::{LocalBlobFilesPort, RemoteStoreProvider, SourceFilesPort};

/// Remote originals up to this size are downloaded whole on first open; larger ones stream by range.
pub const FULL_FETCH_THRESHOLD_BYTES: i64 = 32 * 1024 * 1024;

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

    /// Python `lease(blob_id)` context manager: the lease lasts until the returned guard is dropped.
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

/// Keyword arguments of `AssetContentService` that have defaults in Python.
#[derive(Clone)]
pub struct AssetContentOptions {
    pub sources: Option<Arc<dyn SourceFilesPort>>,
    pub tracker: Option<Arc<TransferTracker>>,
    pub on_cache_growth: Option<CacheGrowthCallback>,
    /// Python default: [`FULL_FETCH_THRESHOLD_BYTES`].
    pub full_fetch_threshold: i64,
}

impl Default for AssetContentOptions {
    fn default() -> Self {
        Self {
            sources: None,
            tracker: None,
            on_cache_growth: None,
            full_fetch_threshold: FULL_FETCH_THRESHOLD_BYTES,
        }
    }
}

/// Removes a partial download unless it was moved into place (also on cancellation, like Python's
/// `except BaseException`).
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
struct TrackedTransfer<'a> {
    tracker: &'a TransferTracker,
    token: Option<i64>,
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
        }
    }

    pub fn tracker(&self) -> Arc<TransferTracker> {
        self.tracker.clone()
    }

    pub async fn materialize_original(&self, asset_id: &str) -> Result<PathBuf, DomainError> {
        let (_, blob_ref) = self.original(asset_id).await?;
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
        Ok(destination)
    }

    async fn original(&self, asset_id: &str) -> Result<(Asset, BlobRef), DomainError> {
        let Some(asset) = self.assets.get(asset_id).await? else {
            return Err(DomainError::asset_not_found(asset_id));
        };
        let Some(blob_ref) = self.blob_refs.latest_for_asset(&asset.id, BlobKind::Original).await? else {
            return Err(DomainError::asset_not_found(asset_id));
        };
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
}

/// An OS error while reading or caching content (Python lets `OSError` surface; here it is a domain error).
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
}
