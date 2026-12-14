//! Plaintext chunks of remote originals streamed by range, under `cache/stream/<blob_id>/<index>.chunk`.
//!
//! Like the blob cache under `cache/blobs/`, chunks are plaintext on local disk. The total size is bounded (default
//! [`STREAM_CHUNK_CACHE_MAX_BYTES`]); when a write exceeds the budget the least recently used chunks go first. Reads
//! bump the file's modification time, so the order survives restarts (the in-memory index is rebuilt lazily from a
//! directory scan). "Liberar espacio" leaves this cache alone: it backs previews and playback, not full files.
//! Writes are atomic (temporary file + rename).
//! Files removed behind the cache's back are tolerated: they read as misses.

use std::collections::HashMap;
use std::fs::OpenOptions;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::SystemTime;

use bento_domain::errors::DomainError;
use parking_lot::Mutex;

use super::{make_temp_file, resolve_path, to_thread};

/// Default bound of the chunk cache (512 MiB).
pub const STREAM_CHUNK_CACHE_MAX_BYTES: u64 = 512 * 1024 * 1024;

const CHUNK_SUFFIX: &str = ".chunk";
const TEMP_PREFIX: &str = ".tmp-";
const MAX_BLOB_ID_LEN: usize = 200;

type ChunkKey = (String, u64);

#[derive(Debug, Clone, Copy)]
struct ChunkEntry {
    size: u64,
    /// Larger is more recent.
    last_used: u64,
}

#[derive(Debug, Default)]
struct ChunkIndex {
    entries: HashMap<ChunkKey, ChunkEntry>,
    total_bytes: u64,
    clock: u64,
}

impl ChunkIndex {
    fn tick(&mut self) -> u64 {
        self.clock += 1;
        self.clock
    }

    fn insert(&mut self, key: ChunkKey, size: u64) {
        let last_used = self.tick();
        if let Some(previous) = self.entries.insert(key, ChunkEntry { size, last_used }) {
            self.total_bytes = self.total_bytes.saturating_sub(previous.size);
        }
        self.total_bytes += size;
    }

    fn remove(&mut self, key: &ChunkKey) {
        if let Some(previous) = self.entries.remove(key) {
            self.total_bytes = self.total_bytes.saturating_sub(previous.size);
        }
    }

    fn touch(&mut self, key: &ChunkKey) {
        let last_used = self.tick();
        if let Some(entry) = self.entries.get_mut(key) {
            entry.last_used = last_used;
        }
    }

    /// Least recently used chunks to delete so the total fits `max_bytes`, never `keep`.
    fn evict(&mut self, max_bytes: u64, keep: &ChunkKey) -> Vec<ChunkKey> {
        if self.total_bytes <= max_bytes {
            return Vec::new();
        }
        let mut candidates: Vec<(u64, ChunkKey)> = self
            .entries
            .iter()
            .filter(|(key, _)| *key != keep)
            .map(|(key, entry)| (entry.last_used, key.clone()))
            .collect();
        candidates.sort_unstable_by_key(|(last_used, _)| *last_used);
        let mut victims = Vec::new();
        for (_, key) in candidates {
            if self.total_bytes <= max_bytes {
                break;
            }
            self.remove(&key);
            victims.push(key);
        }
        victims
    }
}

/// Filesystem implementation of the application's stream chunk cache port (see the module docs).
#[derive(Clone)]
pub struct FsStreamChunkCache {
    root: PathBuf,
    max_bytes: u64,
    /// `None` until the first operation scans the directory.
    index: Arc<Mutex<Option<ChunkIndex>>>,
}

impl FsStreamChunkCache {
    pub fn new(data_dir: impl AsRef<Path>) -> Self {
        Self::with_budget(data_dir, STREAM_CHUNK_CACHE_MAX_BYTES)
    }

    pub fn with_budget(data_dir: impl AsRef<Path>, max_bytes: u64) -> Self {
        Self {
            root: resolve_path(&data_dir.as_ref().join("cache").join("stream")),
            max_bytes,
            index: Arc::new(Mutex::new(None)),
        }
    }

    pub fn directory(&self) -> &Path {
        &self.root
    }

    pub async fn get(&self, blob_id: &str, index: u64) -> Result<Option<Vec<u8>>, DomainError> {
        let directory = self.blob_dir(blob_id)?;
        let key = (blob_id.to_string(), index);
        let this = self.clone();
        to_thread(move || this.get_sync(&directory, key)).await?
    }

    pub async fn put(&self, blob_id: &str, index: u64, bytes: &[u8]) -> Result<(), DomainError> {
        let directory = self.blob_dir(blob_id)?;
        let key = (blob_id.to_string(), index);
        let bytes = bytes.to_vec();
        let this = self.clone();
        to_thread(move || this.put_sync(&directory, key, &bytes)).await?
    }

    pub async fn remove_blob(&self, blob_id: &str) -> Result<(), DomainError> {
        let directory = self.blob_dir(blob_id)?;
        let blob_id = blob_id.to_string();
        let this = self.clone();
        to_thread(move || this.remove_blob_sync(&directory, &blob_id)).await?
    }

    /// Bytes currently accounted for (scans the directory on first use).
    pub async fn usage_bytes(&self) -> Result<u64, DomainError> {
        let this = self.clone();
        to_thread(move || this.with_index(|index| index.total_bytes)).await
    }

    fn blob_dir(&self, blob_id: &str) -> Result<PathBuf, DomainError> {
        if !is_safe_blob_id(blob_id) {
            return Err(DomainError::invalid("Invalid blob id for the stream chunk cache"));
        }
        Ok(self.root.join(blob_id))
    }

    fn get_sync(&self, directory: &Path, key: ChunkKey) -> Result<Option<Vec<u8>>, DomainError> {
        let path = chunk_path(directory, key.1);
        let mut file = match OpenOptions::new().read(true).write(true).open(&path) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                self.with_index(|index| index.remove(&key));
                return Ok(None);
            }
            Err(error) => return Err(io_error("read", &error)),
        };
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes).map_err(|error| io_error("read", &error))?;
        // Best effort: the modification time orders chunks across restarts.
        let _ = file.set_modified(SystemTime::now());
        let size = bytes.len() as u64;
        self.with_index(|index| {
            if index.entries.contains_key(&key) {
                index.touch(&key);
            } else {
                index.insert(key, size);
            }
        });
        Ok(Some(bytes))
    }

    fn put_sync(&self, directory: &Path, key: ChunkKey, bytes: &[u8]) -> Result<(), DomainError> {
        std::fs::create_dir_all(directory).map_err(|error| io_error("write", &error))?;
        let (mut file, temp_path) =
            make_temp_file(directory, TEMP_PREFIX, ".partial").map_err(|error| io_error("write", &error))?;
        let written = file.write_all(bytes).and_then(|()| file.flush());
        drop(file);
        let renamed = written.and_then(|()| std::fs::rename(&temp_path, chunk_path(directory, key.1)));
        if let Err(error) = renamed {
            let _ = std::fs::remove_file(&temp_path);
            return Err(io_error("write", &error));
        }
        let victims = self.with_index(|index| {
            index.insert(key.clone(), bytes.len() as u64);
            index.evict(self.max_bytes, &key)
        });
        for (blob_id, chunk) in victims {
            let blob_dir = self.root.join(&blob_id);
            let _ = std::fs::remove_file(chunk_path(&blob_dir, chunk));
            // Only succeeds once the directory is empty.
            let _ = std::fs::remove_dir(&blob_dir);
        }
        Ok(())
    }

    fn remove_blob_sync(&self, directory: &Path, blob_id: &str) -> Result<(), DomainError> {
        self.with_index(|index| {
            let keys: Vec<ChunkKey> = index.entries.keys().filter(|(id, _)| id == blob_id).cloned().collect();
            for key in keys {
                index.remove(&key);
            }
        });
        match std::fs::remove_dir_all(directory) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(io_error("remove", &error)),
        }
    }

    fn with_index<T>(&self, f: impl FnOnce(&mut ChunkIndex) -> T) -> T {
        let mut guard = self.index.lock();
        let index = guard.get_or_insert_with(|| scan(&self.root));
        f(index)
    }
}

/// Chunk file of `index` inside a blob's directory.
fn chunk_path(directory: &Path, index: u64) -> PathBuf {
    directory.join(format!("{index}{CHUNK_SUFFIX}"))
}

/// A single path component made of ASCII letters, digits, `-`, `_` and `.`, not starting with `.`.
fn is_safe_blob_id(blob_id: &str) -> bool {
    !blob_id.is_empty()
        && blob_id.len() <= MAX_BLOB_ID_LEN
        && !blob_id.starts_with('.')
        && blob_id
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '.'))
}

/// Rebuilds the index from disk, oldest modification first; leftover temporary files are deleted.
fn scan(root: &Path) -> ChunkIndex {
    let mut found: Vec<(SystemTime, ChunkKey, u64)> = Vec::new();
    let Ok(blobs) = std::fs::read_dir(root) else {
        return ChunkIndex::default();
    };
    for blob in blobs.flatten() {
        let Ok(file_type) = blob.file_type() else {
            continue;
        };
        let blob_id = blob.file_name().to_string_lossy().into_owned();
        if !file_type.is_dir() || !is_safe_blob_id(&blob_id) {
            continue;
        }
        let Ok(chunks) = std::fs::read_dir(blob.path()) else {
            continue;
        };
        for chunk in chunks.flatten() {
            let name = chunk.file_name().to_string_lossy().into_owned();
            let Ok(info) = chunk.metadata() else {
                continue;
            };
            if !info.is_file() {
                continue;
            }
            if name.starts_with(TEMP_PREFIX) {
                let _ = std::fs::remove_file(chunk.path());
                continue;
            }
            let Some(index) = name
                .strip_suffix(CHUNK_SUFFIX)
                .and_then(|stem| stem.parse::<u64>().ok())
            else {
                continue;
            };
            let modified = info.modified().unwrap_or(SystemTime::UNIX_EPOCH);
            found.push((modified, (blob_id.clone(), index), info.len()));
        }
    }
    found.sort_by_key(|(modified, _, _)| *modified);
    let mut index = ChunkIndex::default();
    for (_, key, size) in found {
        index.insert(key, size);
    }
    index
}

/// An OS error while reading or writing a chunk (reported as a domain error; never the path or contents).
fn io_error(stage: &str, error: &io::Error) -> DomainError {
    DomainError::new(
        "content_io_error",
        "Content could not be read",
        bento_domain::details! {"stage" => stage, "error" => error.kind().to_string()},
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const KIB: u64 = 1024;

    fn chunk(byte: u8, size: u64) -> Vec<u8> {
        vec![byte; size as usize]
    }

    #[tokio::test]
    async fn put_and_get_roundtrip() {
        let tmp = tempfile::tempdir().unwrap();
        let cache = FsStreamChunkCache::new(tmp.path());
        assert_eq!(cache.get("tg_blob-1", 0).await.unwrap(), None);
        cache.put("tg_blob-1", 0, b"first").await.unwrap();
        cache.put("tg_blob-1", 7, b"seventh").await.unwrap();
        assert_eq!(cache.get("tg_blob-1", 0).await.unwrap().as_deref(), Some(&b"first"[..]));
        assert_eq!(
            cache.get("tg_blob-1", 7).await.unwrap().as_deref(),
            Some(&b"seventh"[..])
        );
        assert!(cache.directory().join("tg_blob-1").join("7.chunk").is_file());
        cache.put("tg_blob-1", 0, b"again").await.unwrap();
        assert_eq!(cache.get("tg_blob-1", 0).await.unwrap().as_deref(), Some(&b"again"[..]));
        assert_eq!(cache.usage_bytes().await.unwrap(), 12);
        // No temporary files are left behind.
        let names: Vec<String> = std::fs::read_dir(cache.directory().join("tg_blob-1"))
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert!(names.iter().all(|name| name.ends_with(".chunk")), "{names:?}");
    }

    #[tokio::test]
    async fn eviction_over_budget_keeps_the_most_recently_used_chunks() {
        let tmp = tempfile::tempdir().unwrap();
        let cache = FsStreamChunkCache::with_budget(tmp.path(), 3 * KIB);
        cache.put("a", 0, &chunk(1, KIB)).await.unwrap();
        cache.put("a", 1, &chunk(2, KIB)).await.unwrap();
        cache.put("b", 0, &chunk(3, KIB)).await.unwrap();
        // Reading `a/0` makes `a/1` the least recently used chunk.
        assert!(cache.get("a", 0).await.unwrap().is_some());
        cache.put("b", 1, &chunk(4, KIB)).await.unwrap();

        assert!(cache.get("a", 1).await.unwrap().is_none());
        assert!(cache.get("a", 0).await.unwrap().is_some());
        assert!(cache.get("b", 0).await.unwrap().is_some());
        assert_eq!(cache.get("b", 1).await.unwrap(), Some(chunk(4, KIB)));
        assert_eq!(cache.usage_bytes().await.unwrap(), 3 * KIB);

        // A chunk larger than the whole budget is kept on its own.
        cache.put("c", 0, &chunk(5, 4 * KIB)).await.unwrap();
        assert_eq!(cache.get("c", 0).await.unwrap(), Some(chunk(5, 4 * KIB)));
        assert!(cache.get("a", 0).await.unwrap().is_none());
        assert!(cache.get("b", 1).await.unwrap().is_none());
        assert!(!cache.directory().join("a").exists());
    }

    #[tokio::test]
    async fn the_index_is_rebuilt_from_disk_after_a_restart() {
        let tmp = tempfile::tempdir().unwrap();
        let cache = FsStreamChunkCache::with_budget(tmp.path(), 2 * KIB);
        cache.put("a", 0, &chunk(1, KIB)).await.unwrap();
        cache.put("a", 1, &chunk(2, KIB)).await.unwrap();
        let old = SystemTime::now() - std::time::Duration::from_secs(3600);
        OpenOptions::new()
            .write(true)
            .open(cache.directory().join("a").join("0.chunk"))
            .unwrap()
            .set_modified(old)
            .unwrap();
        std::fs::write(cache.directory().join("a").join(".tmp-leftover.partial"), b"x").unwrap();

        let restarted = FsStreamChunkCache::with_budget(tmp.path(), 2 * KIB);
        assert_eq!(restarted.usage_bytes().await.unwrap(), 2 * KIB);
        assert!(!restarted.directory().join("a").join(".tmp-leftover.partial").exists());
        restarted.put("b", 0, &chunk(3, KIB)).await.unwrap();
        assert!(restarted.get("a", 0).await.unwrap().is_none());
        assert!(restarted.get("a", 1).await.unwrap().is_some());
    }

    #[tokio::test]
    async fn unsafe_blob_ids_are_rejected() {
        let tmp = tempfile::tempdir().unwrap();
        let cache = FsStreamChunkCache::new(tmp.path().join("data"));
        for blob_id in ["", ".", "..", "../escape", "a/b", "a\\b", ".hidden", "a\0b", "blob id"] {
            assert!(cache.get(blob_id, 0).await.is_err(), "{blob_id:?}");
            assert!(cache.put(blob_id, 0, b"x").await.is_err(), "{blob_id:?}");
            assert!(cache.remove_blob(blob_id).await.is_err(), "{blob_id:?}");
        }
        assert!(cache.put(&"x".repeat(MAX_BLOB_ID_LEN + 1), 0, b"x").await.is_err());
        assert!(!tmp.path().join("escape").exists());
        assert!(!tmp.path().join("data").join("cache").join("escape").exists());
    }

    #[tokio::test]
    async fn remove_blob_drops_only_that_blob() {
        let tmp = tempfile::tempdir().unwrap();
        let cache = FsStreamChunkCache::new(tmp.path());
        cache.put("a", 0, b"aa").await.unwrap();
        cache.put("a", 1, b"aa").await.unwrap();
        cache.put("b", 0, b"bbb").await.unwrap();
        cache.remove_blob("a").await.unwrap();
        assert!(cache.get("a", 0).await.unwrap().is_none());
        assert!(!cache.directory().join("a").exists());
        assert_eq!(cache.get("b", 0).await.unwrap().as_deref(), Some(&b"bbb"[..]));
        assert_eq!(cache.usage_bytes().await.unwrap(), 3);
        // Removing a blob that has no chunks is fine.
        cache.remove_blob("missing").await.unwrap();
    }

    #[tokio::test]
    async fn chunks_deleted_behind_the_cache_read_as_misses() {
        let tmp = tempfile::tempdir().unwrap();
        let cache = FsStreamChunkCache::new(tmp.path());
        cache.put("a", 0, b"aa").await.unwrap();
        std::fs::remove_dir_all(cache.directory().join("a")).unwrap();
        assert!(cache.get("a", 0).await.unwrap().is_none());
        assert_eq!(cache.usage_bytes().await.unwrap(), 0);
        cache.put("a", 0, b"aa").await.unwrap();
        assert_eq!(cache.get("a", 0).await.unwrap().as_deref(), Some(&b"aa"[..]));
    }
}
