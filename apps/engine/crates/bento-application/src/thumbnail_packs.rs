//! Encrypted thumbnail pack reader (coalesced download + slice serving) and builder.

use std::collections::HashMap;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use async_trait::async_trait;
use chrono::{DateTime, Duration, Utc};
use sha2::{Digest, Sha256};

use bento_domain::errors::DomainError;
use bento_domain::storage::{BlobKind, BlobRef, StorageBackend};
use bento_domain::thumbnail_pack::{
    MAX_PACK_ENTRY_BYTES, PackEntryInput, PackFormat, ParsedPackIndex, decode_pack_index, encode_pack, extract_entry,
    sniff_pack_format,
};
use bento_ports::blob_store::StoreOptions;
use bento_ports::repositories::ClockPort;
use bento_ports::thumbnail_packs::{SavePack, ThumbnailPackCatalogPort};

use crate::content::{AssetContentService, ContentCachePort};
use crate::spaces::access::SpaceAccess;
use crate::storage_pipeline::{RemoteStoreProvider, plain_asset_metadata};
use crate::work_budget::spawn_blocking_with_deadline;

pub const FIRST_PACK_THRESHOLD: usize = 50;
pub const REGULAR_PACK_THRESHOLD: usize = 20;
pub const IDLE_PACK_THRESHOLD: usize = 10;
pub const IDLE_PACK_WAIT_SECONDS: i64 = 60;
pub const TARGET_PACK_ENTRIES: usize = 200;
pub const TARGET_PACK_PAYLOAD_BYTES: usize = 1_500_000;
pub const PREFETCH_MAX_PACKS: i64 = 2;
pub const PREFETCH_MAX_BYTES: i64 = 2 * 1024 * 1024;

pub fn idle_pack_wait() -> Duration {
    Duration::seconds(IDLE_PACK_WAIT_SECONDS)
}

/// Re-encodes a thumbnail file as a compact pack entry: `(bytes, width, height, format)`, or None.
pub type ThumbnailTranscoder = Arc<dyn Fn(&Path) -> Option<(Vec<u8>, i64, i64, PackFormat)> + Send + Sync>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackedThumbnail {
    pub data: Vec<u8>,
    pub mime_type: String,
    pub etag: String,
}

/// What the pack reader and builder use of `AssetContentService` (a seam for tests).
#[async_trait]
pub trait PackContentPort: Send + Sync {
    /// Local plaintext path without network access, or None.
    async fn local_path(&self, blob_ref: &BlobRef) -> Result<Option<PathBuf>, DomainError>;

    /// Local plaintext path of any blob, downloading a remote-only blob into the cache.
    async fn blob_path(&self, blob_ref: &BlobRef) -> Result<PathBuf, DomainError>;
}

#[async_trait]
impl PackContentPort for AssetContentService {
    async fn local_path(&self, blob_ref: &BlobRef) -> Result<Option<PathBuf>, DomainError> {
        AssetContentService::local_path(self, blob_ref).await
    }

    async fn blob_path(&self, blob_ref: &BlobRef) -> Result<PathBuf, DomainError> {
        AssetContentService::blob_path(self, blob_ref).await
    }
}

fn io_error(error: impl std::fmt::Display) -> DomainError {
    let mut domain_error = DomainError::storage_unavailable(StorageBackend::Local.as_str());
    domain_error
        .details
        .insert("reason".into(), serde_json::json!(error.to_string()));
    domain_error
}

/// Per-pack async locks: concurrent grid requests for one pack share one download + index pass.
#[derive(Default)]
struct PackLocks {
    locks: parking_lot::Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
}

impl PackLocks {
    fn get(&self, pack_id: &str) -> Arc<tokio::sync::Mutex<()>> {
        self.locks.lock().entry(pack_id.to_string()).or_default().clone()
    }

    /// The lock is dropped once only the map and the caller reference it.
    fn release(&self, pack_id: &str, lock: Arc<tokio::sync::Mutex<()>>) {
        let mut locks = self.locks.lock();
        if Arc::strong_count(&lock) <= 2 && lock.try_lock().is_ok() {
            locks.remove(pack_id);
        }
    }
}

/// Serves micro-thumbnails from `.tpack` files, coalescing concurrent grid requests per pack.
pub struct ThumbnailPackReader {
    catalog: Arc<dyn ThumbnailPackCatalogPort>,
    content: Arc<dyn PackContentPort>,
    cache: Arc<dyn ContentCachePort>,
    pack_locks: PackLocks,
    spaces: SpaceAccess,
}

impl ThumbnailPackReader {
    pub fn new(
        catalog: Arc<dyn ThumbnailPackCatalogPort>,
        content: Arc<dyn PackContentPort>,
        cache: Arc<dyn ContentCachePort>,
    ) -> Self {
        Self {
            catalog,
            content,
            cache,
            pack_locks: PackLocks::default(),
            spaces: SpaceAccess::default(),
        }
    }

    pub fn with_spaces(mut self, spaces: SpaceAccess) -> Self {
        self.spaces = spaces;
        self
    }

    pub async fn read_thumbnail(&self, asset_id: &str) -> Result<Option<PackedThumbnail>, DomainError> {
        let Some(lookup) = self.catalog.lookup_for_asset(asset_id).await? else {
            return Ok(None);
        };
        // A pack holds thumbnails of one space.
        self.spaces.require_mounted(&lookup.blob_ref.space_id).await?;
        let etag = format!("{}:{asset_id}", lookup.pack_id);

        // Fast path: pack is cached on disk and this entry's byte range is already indexed.
        if let (Some(payload_offset), Some(byte_offset), Some(byte_length)) =
            (lookup.payload_offset, lookup.byte_offset, lookup.byte_length)
            && byte_length > 0
            && let Some(local_path) = self.content.local_path(&lookup.blob_ref).await?
        {
            let data = self
                .read_slice(
                    &lookup.blob_ref.id,
                    local_path,
                    payload_offset + byte_offset,
                    byte_length,
                )
                .await?;
            if data.len() as i64 == byte_length {
                let fmt = lookup.fmt.unwrap_or_else(|| sniff_pack_format(&data));
                return Ok(Some(PackedThumbnail {
                    data,
                    mime_type: fmt.mime_type().to_string(),
                    etag,
                }));
            }
        }

        // Slow path: coalesce all concurrent requests for this pack into one download + index pass.
        let lock = self.pack_locks.get(&lookup.pack_id);
        let loaded = {
            let _guard = lock.lock().await;
            self.load_and_index(&lookup.pack_id, &lookup.blob_ref).await
        };
        self.pack_locks.release(&lookup.pack_id, lock);
        let (raw, parsed) = loaded?;

        let Some(entry) = parsed.entries.iter().find(|entry| entry.asset_id == asset_id) else {
            return Ok(None);
        };
        let data = extract_entry(&raw, entry, parsed.payload_offset)?;
        Ok(Some(PackedThumbnail {
            data,
            mime_type: entry.fmt.mime_type().to_string(),
            etag,
        }))
    }

    /// Download (when needed) and parse a pack, then record its entry offsets.
    async fn load_and_index(
        &self,
        pack_id: &str,
        blob_ref: &BlobRef,
    ) -> Result<(Vec<u8>, ParsedPackIndex), DomainError> {
        let pack_path = self.content.blob_path(blob_ref).await?;
        let raw = tokio::fs::read(&pack_path).await.map_err(io_error)?;
        let parsed = decode_pack_index(&raw)?;
        self.catalog
            .populate_offsets(pack_id, &parsed.entries, parsed.payload_offset)
            .await?;
        Ok((raw, parsed))
    }

    /// Download and index the newest 1–2 uncached packs so top-of-timeline tiles load with 0 ms network latency.
    /// Defaults: `max_packs = PREFETCH_MAX_PACKS`, `max_bytes = PREFETCH_MAX_BYTES`.
    pub async fn prefetch_newest(&self, max_packs: i64, max_bytes: i64) -> Result<i64, DomainError> {
        let candidates = self.catalog.newest_packs(max_packs).await?;
        let mut fetched = 0;
        let mut spent = 0;
        for item in candidates {
            if spent + item.size_bytes > max_bytes {
                break;
            }
            if self.content.local_path(&item.blob_ref).await?.is_some() {
                continue;
            }
            let lock = self.pack_locks.get(&item.pack_id);
            let outcome = {
                let _guard = lock.lock().await;
                match self.content.local_path(&item.blob_ref).await {
                    Ok(Some(_)) => Ok(false),
                    Ok(None) => self.load_and_index(&item.pack_id, &item.blob_ref).await.map(|_| true),
                    Err(error) => Err(error),
                }
            };
            self.pack_locks.release(&item.pack_id, lock);
            match outcome {
                Ok(true) => {
                    fetched += 1;
                    spent += item.size_bytes;
                }
                Ok(false) => {}
                Err(error) => tracing::debug!("Skipping thumbnail pack prefetch {}: {}", item.pack_id, error.code),
            }
        }
        Ok(fetched)
    }

    async fn read_slice(&self, blob_id: &str, path: PathBuf, offset: i64, length: i64) -> Result<Vec<u8>, DomainError> {
        let cache = self.cache.clone();
        let blob_id = blob_id.to_string();
        spawn_blocking_with_deadline(move || {
            let _lease = cache.lease(&blob_id);
            read_file_slice(&path, offset, length)
        })
        .await
        .map_err(io_error)?
        .map_err(io_error)
    }
}

struct ReadyThumbnail {
    asset_id: String,
    taken_local: Option<String>,
    path: PathBuf,
    width: i64,
    height: i64,
    created_at: DateTime<Utc>,
}

/// Bundles locally available micro-thumbnails into newest-first encrypted `.tpack` blobs.
pub struct ThumbnailPackBuilder {
    catalog: Arc<dyn ThumbnailPackCatalogPort>,
    content: Arc<dyn PackContentPort>,
    cache: Arc<dyn ContentCachePort>,
    remote: RemoteStoreProvider,
    clock: Arc<dyn ClockPort>,
    transcoder: Option<ThumbnailTranscoder>,
}

impl ThumbnailPackBuilder {
    pub fn new(
        catalog: Arc<dyn ThumbnailPackCatalogPort>,
        content: Arc<dyn PackContentPort>,
        cache: Arc<dyn ContentCachePort>,
        remote: RemoteStoreProvider,
        clock: Arc<dyn ClockPort>,
        transcoder: Option<ThumbnailTranscoder>,
    ) -> Self {
        Self {
            catalog,
            content,
            cache,
            remote,
            clock,
            transcoder,
        }
    }

    /// Build and upload `.tpack` bundles for the unpacked local/cached micro-thumbnails of one space (packs live
    /// in that space). Returns packs created. Defaults: `force = False`, `space_id = PERSONAL_SPACE_ID`.
    pub async fn pack_pending(&self, force: bool, space_id: &str) -> Result<i64, DomainError> {
        let Some(store) = (self.remote)() else {
            return Ok(0);
        };
        let candidates = self.catalog.unpacked_candidates(500, space_id).await?;
        if candidates.is_empty() {
            return Ok(0);
        }

        let mut ready: Vec<ReadyThumbnail> = Vec::new();
        for item in candidates {
            let Some(path) = self.content.local_path(&item.thumb_blob_ref).await? else {
                continue;
            };
            if !tokio::fs::metadata(&path)
                .await
                .is_ok_and(|metadata| metadata.is_file())
            {
                continue;
            }
            ready.push(ReadyThumbnail {
                asset_id: item.asset_id,
                taken_local: item.taken_local,
                path,
                width: item.width.unwrap_or(0),
                height: item.height.unwrap_or(0),
                created_at: item.created_at,
            });
        }
        if ready.is_empty() {
            return Ok(0);
        }

        let has_packs = self.catalog.has_any_pack().await?;
        if !force {
            let threshold = if has_packs {
                REGULAR_PACK_THRESHOLD
            } else {
                FIRST_PACK_THRESHOLD
            };
            if ready.len() < threshold {
                let newest_created = ready
                    .iter()
                    .map(|item| item.created_at)
                    .max()
                    .unwrap_or_else(|| self.clock.now());
                let idle_ready =
                    ready.len() >= IDLE_PACK_THRESHOLD && (self.clock.now() - newest_created) >= idle_pack_wait();
                if !idle_ready {
                    return Ok(0);
                }
            }
        }

        let mut created = 0;
        let mut batch_limit = if !has_packs && !force {
            FIRST_PACK_THRESHOLD
        } else {
            TARGET_PACK_ENTRIES
        };
        let mut cursor = 0;
        while cursor < ready.len() {
            if !force && created > 0 && (ready.len() - cursor) < REGULAR_PACK_THRESHOLD {
                break;
            }
            let mut entries: Vec<PackEntryInput> = Vec::new();
            let mut taken_dates: Vec<String> = Vec::new();
            let mut payload_bytes = 0;
            while cursor < ready.len() && entries.len() < batch_limit {
                let item = &ready[cursor];
                let entry = self.prepare_entry(item).await?;
                cursor += 1;
                let Some(entry) = entry else {
                    continue;
                };
                if !entries.is_empty() && payload_bytes + entry.data.len() > TARGET_PACK_PAYLOAD_BYTES {
                    cursor -= 1;
                    break;
                }
                payload_bytes += entry.data.len();
                entries.push(entry);
                if let Some(taken_local) = &item.taken_local
                    && !taken_local.is_empty()
                {
                    taken_dates.push(taken_local.clone());
                }
            }
            if entries.is_empty() {
                continue;
            }

            let pack_bytes = encode_pack(&entries)?;
            let parsed = decode_pack_index(&pack_bytes)?;
            let pack_id = format!("tpack_{}", uuid::Uuid::new_v4().simple());
            let digest = hex::encode(Sha256::digest(&pack_bytes));
            let temp_path = self.cache.path_for(&format!(".staging-{pack_id}.tpack"));
            let uploaded = self
                .upload_pack(store.as_ref(), &pack_id, &pack_bytes, &digest, &temp_path, space_id)
                .await;
            let remote_ref = match uploaded {
                Ok(remote_ref) => remote_ref,
                Err(error) => {
                    let _ = tokio::fs::remove_file(&temp_path).await;
                    return Err(error);
                }
            };

            let final_path = self.cache.path_for(&remote_ref.id);
            self.cache
                .register(&remote_ref.id, &final_path, pack_bytes.len() as i64)
                .await?;
            self.catalog
                .save_pack(&SavePack {
                    pack_id,
                    blob_ref: remote_ref,
                    min_taken_local: taken_dates.iter().min().cloned(),
                    max_taken_local: taken_dates.iter().max().cloned(),
                    entries: parsed.entries,
                    payload_offset: parsed.payload_offset,
                    created_at: self.clock.now(),
                })
                .await?;
            created += 1;
            batch_limit = TARGET_PACK_ENTRIES;
        }
        Ok(created)
    }

    /// Stage the pack, upload it, and move the staged file to the cache path of the remote ref.
    async fn upload_pack(
        &self,
        store: &dyn bento_ports::blob_store::RemoteBlobStorePort,
        pack_id: &str,
        pack_bytes: &[u8],
        digest: &str,
        temp_path: &Path,
        space_id: &str,
    ) -> Result<BlobRef, DomainError> {
        if let Some(parent) = temp_path.parent() {
            tokio::fs::create_dir_all(parent).await.map_err(io_error)?;
        }
        tokio::fs::write(temp_path, pack_bytes).await.map_err(io_error)?;
        let metadata = plain_asset_metadata(
            &format!("{pack_id}.tpack"),
            "application/octet-stream",
            pack_bytes.len() as i64,
            digest,
        );
        let remote_ref = store
            .store(
                &temp_path.to_string_lossy(),
                None,
                BlobKind::ThumbnailPack,
                &metadata,
                StoreOptions {
                    encryption: None,
                    space_id: space_id.to_string(),
                },
            )
            .await?;
        if remote_ref.backend != StorageBackend::Telegram || remote_ref.parts.is_empty() {
            return Err(DomainError::integrity("thumbnail_pack"));
        }
        let final_path = self.cache.path_for(&remote_ref.id);
        if let Some(parent) = final_path.parent() {
            tokio::fs::create_dir_all(parent).await.map_err(io_error)?;
        }
        tokio::fs::rename(temp_path, &final_path).await.map_err(io_error)?;
        Ok(remote_ref)
    }

    async fn prepare_entry(&self, item: &ReadyThumbnail) -> Result<Option<PackEntryInput>, DomainError> {
        let transcoder = self.transcoder.clone();
        let (asset_id, path, width, height) = (item.asset_id.clone(), item.path.clone(), item.width, item.height);
        spawn_blocking_with_deadline(move || prepare_entry(transcoder.as_ref(), &asset_id, &path, width, height))
            .await
            .map_err(io_error)
    }
}

/// One pack entry from a thumbnail file; None when unreadable, empty or too big.
fn prepare_entry(
    transcoder: Option<&ThumbnailTranscoder>,
    asset_id: &str,
    path: &Path,
    width: i64,
    height: i64,
) -> Option<PackEntryInput> {
    let raw = std::fs::read(path).ok()?;
    if raw.is_empty() {
        return None;
    }
    let max_entry = MAX_PACK_ENTRY_BYTES as usize;
    let fmt = sniff_pack_format(&raw);
    // Transcode oversized or legacy JPEG thumbnails down to compact 256px WebP when transcoder is available.
    if let Some(transcoder) = transcoder
        && (fmt != PackFormat::Webp || raw.len() > 10_000)
        && let Some((data, c_width, c_height, c_fmt)) = transcoder(path)
        && !data.is_empty()
        && data.len() <= max_entry
        && (data.len() < raw.len() || raw.len() > max_entry)
    {
        return Some(PackEntryInput {
            asset_id: asset_id.to_string(),
            width: c_width,
            height: c_height,
            fmt: c_fmt,
            data,
        });
    }
    if raw.len() > max_entry {
        return None;
    }
    Some(PackEntryInput {
        asset_id: asset_id.to_string(),
        width,
        height,
        fmt,
        data: raw,
    })
}

fn read_file_slice(path: &Path, offset: i64, length: i64) -> std::io::Result<Vec<u8>> {
    let mut handle = std::fs::File::open(path)?;
    handle.seek(SeekFrom::Start(offset.max(0) as u64))?;
    let mut data = Vec::with_capacity(length.max(0) as usize);
    handle.take(length.max(0) as u64).read_to_end(&mut data)?;
    Ok(data)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::content::ContentLease;
    use crate::media::test_support::{FakeBlobStore, FakeClock, make_ref, now};
    use bento_domain::spaces::PERSONAL_SPACE_ID;
    use bento_domain::thumbnail_pack::PackIndexEntry;
    use bento_ports::blob_store::RemoteBlobStorePort;
    use bento_ports::thumbnail_packs::{PackLookup, PackPrefetchCandidate, UnpackedThumbnailCandidate};
    use parking_lot::Mutex;

    const WEBP: &[u8] = b"RIFF\x10\x00\x00\x00WEBPVP8 tiny";

    #[derive(Default)]
    struct Catalog {
        candidates: Mutex<Vec<UnpackedThumbnailCandidate>>,
        packs: Mutex<Vec<SavePack>>,
        populated: Mutex<Vec<String>>,
        lookup: Mutex<Option<PackLookup>>,
    }

    #[async_trait]
    impl ThumbnailPackCatalogPort for Catalog {
        async fn lookup_for_asset(&self, _asset_id: &str) -> Result<Option<PackLookup>, DomainError> {
            Ok(self.lookup.lock().clone())
        }

        async fn unpacked_candidates(
            &self,
            _limit: i64,
            _space_id: &str,
        ) -> Result<Vec<UnpackedThumbnailCandidate>, DomainError> {
            Ok(self.candidates.lock().clone())
        }

        async fn has_any_pack(&self) -> Result<bool, DomainError> {
            Ok(!self.packs.lock().is_empty())
        }

        async fn save_pack(&self, pack: &SavePack) -> Result<(), DomainError> {
            self.packs.lock().push(pack.clone());
            Ok(())
        }

        async fn populate_offsets(&self, pack_id: &str, _: &[PackIndexEntry], _: i64) -> Result<(), DomainError> {
            self.populated.lock().push(pack_id.to_string());
            Ok(())
        }

        async fn newest_packs(&self, _limit: i64) -> Result<Vec<PackPrefetchCandidate>, DomainError> {
            Ok(Vec::new())
        }
    }

    /// Thumbnails live at `root/<blob id>`; remote packs are "downloaded" from the cache dir.
    struct Content {
        root: PathBuf,
    }

    #[async_trait]
    impl PackContentPort for Content {
        async fn local_path(&self, blob_ref: &BlobRef) -> Result<Option<PathBuf>, DomainError> {
            let path = self.root.join(&blob_ref.id);
            Ok(path.exists().then_some(path))
        }

        async fn blob_path(&self, blob_ref: &BlobRef) -> Result<PathBuf, DomainError> {
            Ok(self.root.join(&blob_ref.id))
        }
    }

    struct Cache {
        root: PathBuf,
        registered: Mutex<Vec<String>>,
    }

    #[async_trait]
    impl ContentCachePort for Cache {
        async fn lookup(&self, _: &str) -> Result<Option<PathBuf>, DomainError> {
            Ok(None)
        }

        async fn touch(&self, _: &str) -> Result<(), DomainError> {
            Ok(())
        }

        async fn register(&self, blob_id: &str, _: &Path, _: i64) -> Result<(), DomainError> {
            self.registered.lock().push(blob_id.to_string());
            Ok(())
        }

        fn path_for(&self, blob_id: &str) -> PathBuf {
            self.root.join(blob_id)
        }

        fn lease(&self, _: &str) -> ContentLease {
            Box::new(())
        }
    }

    struct Kit {
        builder: ThumbnailPackBuilder,
        reader: ThumbnailPackReader,
        catalog: Arc<Catalog>,
        store: Arc<FakeBlobStore>,
        cache: Arc<Cache>,
        clock: Arc<FakeClock>,
        dir: tempfile::TempDir,
    }

    fn kit(thumbnails: usize) -> Kit {
        let dir = tempfile::tempdir().unwrap();
        let catalog = Arc::new(Catalog::default());
        for index in 0..thumbnails {
            let blob_id = format!("thumb_{index}");
            std::fs::write(dir.path().join(&blob_id), WEBP).unwrap();
            catalog.candidates.lock().push(UnpackedThumbnailCandidate {
                asset_id: format!("asset_{index}"),
                taken_local: Some(format!("2026-01-{:02}T10:00:00", index % 28 + 1)),
                thumb_blob_ref: make_ref(
                    &blob_id,
                    Some(&format!("asset_{index}")),
                    BlobKind::Thumbnail,
                    StorageBackend::Local,
                ),
                width: Some(256),
                height: Some(192),
                created_at: now(),
            });
        }
        let store = Arc::new(FakeBlobStore::default());
        let remote_store = store.clone();
        let remote: RemoteStoreProvider = Arc::new(move || Some(remote_store.clone() as Arc<dyn RemoteBlobStorePort>));
        let cache = Arc::new(Cache {
            root: dir.path().to_path_buf(),
            registered: Mutex::new(Vec::new()),
        });
        let content = Arc::new(Content {
            root: dir.path().to_path_buf(),
        });
        let clock = Arc::new(FakeClock::default());
        let builder = ThumbnailPackBuilder::new(
            catalog.clone(),
            content.clone(),
            cache.clone(),
            remote,
            clock.clone(),
            None,
        );
        let reader = ThumbnailPackReader::new(catalog.clone(), content, cache.clone());
        Kit {
            builder,
            reader,
            catalog,
            store,
            cache,
            clock,
            dir,
        }
    }

    #[tokio::test]
    async fn the_first_pack_waits_for_enough_thumbnails_unless_forced() {
        let kit = kit(12);
        assert_eq!(kit.builder.pack_pending(false, PERSONAL_SPACE_ID).await.unwrap(), 0);
        assert_eq!(kit.builder.pack_pending(true, PERSONAL_SPACE_ID).await.unwrap(), 1);
        let packs = kit.catalog.packs.lock();
        assert_eq!(packs[0].entries.len(), 12);
        assert_eq!(packs[0].min_taken_local.as_deref(), Some("2026-01-01T10:00:00"));
        assert_eq!(packs[0].max_taken_local.as_deref(), Some("2026-01-12T10:00:00"));
        assert_eq!(kit.store.stored.lock()[0].2, BlobKind::ThumbnailPack);
        assert_eq!(kit.cache.registered.lock().len(), 1);
        assert!(
            kit.dir.path().join(&packs[0].blob_ref.id).is_file(),
            "the pack is kept in the cache"
        );
    }

    #[tokio::test]
    async fn idle_thumbnails_are_packed_after_the_idle_wait() {
        let kit = kit(12);
        *kit.clock.at.lock() = Some(now() + idle_pack_wait());
        assert_eq!(kit.builder.pack_pending(false, PERSONAL_SPACE_ID).await.unwrap(), 1);
    }

    #[tokio::test]
    async fn a_store_without_remote_parts_fails_the_pack_and_leaves_no_staging_file() {
        let kit = kit(3);
        *kit.store.local_refs.lock() = true;
        let error = kit.builder.pack_pending(true, PERSONAL_SPACE_ID).await.unwrap_err();
        assert_eq!(error.code, "integrity_failed");
        let staged = std::fs::read_dir(kit.dir.path())
            .unwrap()
            .filter(|entry| {
                entry
                    .as_ref()
                    .unwrap()
                    .file_name()
                    .to_string_lossy()
                    .starts_with(".staging-")
            })
            .count();
        assert_eq!(staged, 0);
        assert!(kit.catalog.packs.lock().is_empty());
    }

    #[tokio::test]
    async fn the_reader_serves_entries_from_a_built_pack() {
        let kit = kit(3);
        kit.builder.pack_pending(true, PERSONAL_SPACE_ID).await.unwrap();
        let pack = kit.catalog.packs.lock()[0].clone();
        *kit.catalog.lookup.lock() = Some(PackLookup {
            pack_id: pack.pack_id.clone(),
            blob_ref: pack.blob_ref.clone(),
            asset_id: "asset_1".into(),
            width: Some(256),
            height: Some(192),
            fmt: None,
            payload_offset: None,
            byte_offset: None,
            byte_length: None,
        });

        let thumbnail = kit.reader.read_thumbnail("asset_1").await.unwrap().unwrap();

        assert_eq!(thumbnail.data, WEBP);
        assert_eq!(thumbnail.etag, format!("{}:asset_1", pack.pack_id));
        assert_eq!(*kit.catalog.populated.lock(), vec![pack.pack_id.clone()]);

        let entry = pack
            .entries
            .iter()
            .find(|entry| entry.asset_id == "asset_1")
            .unwrap()
            .clone();
        *kit.catalog.lookup.lock() = Some(PackLookup {
            pack_id: pack.pack_id.clone(),
            blob_ref: pack.blob_ref.clone(),
            asset_id: "asset_1".into(),
            width: Some(256),
            height: Some(192),
            fmt: Some(entry.fmt),
            payload_offset: Some(pack.payload_offset),
            byte_offset: Some(entry.offset as i64),
            byte_length: Some(entry.length as i64),
        });
        let fast = kit.reader.read_thumbnail("asset_1").await.unwrap().unwrap();
        assert_eq!(fast.data, WEBP);
        assert_eq!(
            kit.catalog.populated.lock().len(),
            1,
            "the fast path reads the slice without reindexing"
        );
    }
}
