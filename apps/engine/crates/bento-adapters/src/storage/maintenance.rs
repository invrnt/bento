//! Blob inventory and the reproducible caches "Liberar espacio"
//! may delete.

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use async_trait::async_trait;
use bento_domain::errors::DomainError;
use bento_domain::storage::StorageBackend;
use bento_ports::storage_maintenance::{
    CacheReclaimResult, CacheUsage, EphemeralCachePort, StorageInventory, StorageInventoryPort,
};

use super::to_thread;
use crate::backup::sql::{DbExt, sql_err};
use crate::db::Database;

pub struct SQLiteStorageInventory {
    db: Database,
}

impl SQLiteStorageInventory {
    pub fn new(db: Database) -> Self {
        Self { db }
    }

    pub async fn summarize(&self) -> Result<StorageInventory, DomainError> {
        let counts: Vec<(String, i64)> = self.db.read(|conn| {
            let mut statement = conn
                .prepare("SELECT backend, COUNT(*) FROM blob_refs GROUP BY backend")
                .map_err(sql_err)?;
            let rows = statement
                .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
                .map_err(sql_err)?
                .collect::<rusqlite::Result<Vec<_>>>()
                .map_err(sql_err)?;
            Ok(rows)
        })?;
        let count_of = |backend: StorageBackend| {
            counts
                .iter()
                .filter(|(name, _)| name == backend.as_str())
                .map(|(_, count)| *count)
                .sum::<i64>()
        };
        Ok(StorageInventory {
            total_blobs: counts.iter().map(|(_, count)| *count).sum(),
            telegram_blobs: count_of(StorageBackend::Telegram),
            local_blobs: count_of(StorageBackend::Local),
        })
    }
}

#[async_trait]
impl StorageInventoryPort for SQLiteStorageInventory {
    async fn summarize(&self) -> Result<StorageInventory, DomainError> {
        SQLiteStorageInventory::summarize(self).await
    }
}

/// Owns only reproducible or request-scoped files, never SQLite/config/models.
#[derive(Debug, Clone)]
pub struct LocalEphemeralCache {
    roots: Vec<PathBuf>,
    recent_grace_seconds: u64,
}

impl LocalEphemeralCache {
    pub const DEFAULT_RECENT_GRACE_SECONDS: u64 = 300;

    pub fn new(data_dir: impl AsRef<Path>, recent_grace_seconds: u64) -> Self {
        let root = data_dir.as_ref().join("cache");
        Self {
            roots: vec![
                root.join("crypto"),
                root.join("downloads"),
                root.join("media"),
                root.join("ocr").join("pdf-pages"),
                // Not `stream/`: streamed chunks back previews and playback; that cache bounds itself (LRU).
                root.join("telegram"),
                root.join("uploads"),
                root.join("worker-sources"),
            ],
            recent_grace_seconds,
        }
    }

    pub async fn usage(&self) -> Result<CacheUsage, DomainError> {
        let this = self.clone();
        to_thread(move || this.usage_sync()).await
    }

    pub async fn reclaim(&self) -> Result<CacheReclaimResult, DomainError> {
        let this = self.clone();
        to_thread(move || this.reclaim_sync()).await
    }

    /// What `reclaim` would delete right now: files past the recent-use grace period.
    fn usage_sync(&self) -> CacheUsage {
        let cutoff = self.cutoff();
        let mut usage = CacheUsage { bytes: 0, files: 0 };
        for path in self.files() {
            let Ok(info) = std::fs::symlink_metadata(&path) else {
                continue;
            };
            if is_recent(&info, cutoff) {
                continue;
            }
            usage.bytes += i64::try_from(info.len()).unwrap_or(i64::MAX);
            usage.files += 1;
        }
        usage
    }

    /// Everything still under the roots, recent files included.
    fn total_usage_sync(&self) -> CacheUsage {
        let files = self.files();
        CacheUsage {
            bytes: files.iter().map(|path| safe_size(path)).sum(),
            files: files.len() as i64,
        }
    }

    fn cutoff(&self) -> Option<SystemTime> {
        SystemTime::now().checked_sub(Duration::from_secs(self.recent_grace_seconds))
    }

    fn reclaim_sync(&self) -> CacheReclaimResult {
        let cutoff = self.cutoff();
        let mut freed_bytes: i64 = 0;
        let mut deleted_files: i64 = 0;
        let mut skipped_recent_files: i64 = 0;
        for path in self.files() {
            let Ok(info) = std::fs::symlink_metadata(&path) else {
                continue;
            };
            if is_recent(&info, cutoff) {
                skipped_recent_files += 1;
                continue;
            }
            if std::fs::remove_file(&path).is_err() {
                continue;
            }
            freed_bytes += i64::try_from(info.len()).unwrap_or(i64::MAX);
            deleted_files += 1;
        }
        self.remove_empty_directories();
        CacheReclaimResult {
            freed_bytes,
            deleted_files,
            retained: self.total_usage_sync(),
            skipped_recent_files,
        }
    }

    fn files(&self) -> Vec<PathBuf> {
        let mut files = Vec::new();
        for root in &self.roots {
            if !is_real_dir(root) {
                continue;
            }
            for entry in walkdir::WalkDir::new(root)
                .min_depth(1)
                .follow_links(false)
                .into_iter()
                .flatten()
            {
                if entry.file_type().is_file() {
                    files.push(entry.into_path());
                }
            }
        }
        files
    }

    fn remove_empty_directories(&self) {
        for root in &self.roots {
            if !is_real_dir(root) {
                continue;
            }
            let mut directories: Vec<PathBuf> = walkdir::WalkDir::new(root)
                .min_depth(1)
                .follow_links(false)
                .into_iter()
                .flatten()
                .filter(|entry| entry.file_type().is_dir())
                .map(|entry| entry.into_path())
                .collect();
            directories.sort_by_key(|path| std::cmp::Reverse(path.components().count()));
            for directory in directories {
                let _ = std::fs::remove_dir(&directory);
            }
        }
    }
}

#[async_trait]
impl EphemeralCachePort for LocalEphemeralCache {
    async fn usage(&self) -> Result<CacheUsage, DomainError> {
        LocalEphemeralCache::usage(self).await
    }

    async fn reclaim(&self) -> Result<CacheReclaimResult, DomainError> {
        LocalEphemeralCache::reclaim(self).await
    }
}

fn is_recent(info: &std::fs::Metadata, cutoff: Option<SystemTime>) -> bool {
    match (info.modified(), cutoff) {
        (Ok(modified), Some(cutoff)) => modified > cutoff,
        _ => false,
    }
}

/// A directory that is not itself a symlink (`root.is_dir() and not root.is_symlink()`).
fn is_real_dir(path: &Path) -> bool {
    std::fs::symlink_metadata(path)
        .map(|info| info.is_dir())
        .unwrap_or(false)
}

fn safe_size(path: &Path) -> i64 {
    std::fs::symlink_metadata(path)
        .map(|info| i64::try_from(info.len()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn age(path: &Path, seconds: u64) {
        let old = SystemTime::now() - Duration::from_secs(seconds);
        let file = std::fs::File::options().write(true).open(path).unwrap();
        file.set_modified(old).unwrap();
    }

    #[tokio::test]
    async fn reclaim_removes_old_ephemeral_files_but_keeps_recent_and_service_data() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let old_media = root.join("cache/media/asset-1/thumb.jpg");
        let recent_download = root.join("cache/downloads/active");
        let bot_api_data = root.join("cache/telegram-bot-api/state.binlog");
        let database = root.join("db/bento.sqlite3");
        for (path, content) in [
            (&old_media, &b"old-cache"[..]),
            (&recent_download, &b"active"[..]),
            (&bot_api_data, &b"bot-state"[..]),
            (&database, &b"database"[..]),
        ] {
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, content).unwrap();
        }
        age(&old_media, 3600);

        let cache = LocalEphemeralCache::new(root, 300);
        let result = cache.reclaim().await.unwrap();

        assert_eq!(result.freed_bytes, b"old-cache".len() as i64);
        assert_eq!(result.deleted_files, 1);
        assert_eq!(result.skipped_recent_files, 1);
        assert!(!old_media.exists());
        assert!(!root.join("cache/media/asset-1").exists());
        assert!(recent_download.is_file());
        assert!(bot_api_data.is_file());
        assert!(database.is_file());
        assert_eq!(
            result.retained,
            CacheUsage {
                bytes: b"active".len() as i64,
                files: 1
            }
        );
    }

    #[tokio::test]
    async fn usage_counts_only_what_reclaim_deletes() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let old_download = root.join("cache/downloads/old");
        let recent_download = root.join("cache/downloads/active");
        let stream_chunk = root.join("cache/stream/blob/0.chunk");
        for (path, content) in [
            (&old_download, &b"old-download"[..]),
            (&recent_download, &b"active"[..]),
            (&stream_chunk, &b"preview-chunk"[..]),
        ] {
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, content).unwrap();
        }
        age(&old_download, 3600);
        age(&stream_chunk, 3600);

        let cache = LocalEphemeralCache::new(root, 300);
        let usage = cache.usage().await.unwrap();
        let result = cache.reclaim().await.unwrap();

        assert_eq!(
            usage,
            CacheUsage {
                bytes: b"old-download".len() as i64,
                files: 1
            }
        );
        assert_eq!((result.freed_bytes, result.deleted_files), (usage.bytes, usage.files));
        assert!(stream_chunk.is_file());
        assert!(recent_download.is_file());
        assert_eq!(cache.usage().await.unwrap().bytes, 0);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn symlinked_roots_and_files_are_never_followed() {
        let tmp = tempfile::tempdir().unwrap();
        let outside = tmp.path().join("outside");
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(outside.join("keep.txt"), b"keep").unwrap();
        age(&outside.join("keep.txt"), 3600);
        let cache_dir = tmp.path().join("data/cache");
        std::fs::create_dir_all(cache_dir.join("media")).unwrap();
        std::os::unix::fs::symlink(&outside, cache_dir.join("downloads")).unwrap();
        std::os::unix::fs::symlink(outside.join("keep.txt"), cache_dir.join("media/link")).unwrap();

        let cache = LocalEphemeralCache::new(tmp.path().join("data"), 300);
        let result = cache.reclaim().await.unwrap();

        assert_eq!(result.deleted_files, 0);
        assert!(outside.join("keep.txt").is_file());
    }
}
