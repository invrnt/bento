//! Local plaintext copies of remote blobs (`cache_entries`) with LRU eviction of uploaded originals and video
//! playback copies.
//!
//! Entries point either at the file ingestion stored under `uploads/` (kept after upload) or at a download
//! under `cache/blobs/`. Files are content-addressed and never modified in place; a file is only deleted
//! when no local blob ref and no other cache entry still points at it.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use bento_domain::errors::DomainError;
use bento_domain::jobs::{JobStatus, JobType};
use bento_domain::storage::{BlobKind, BlobRef, StorageBackend};
use bento_ports::repositories::ClockPort;
use bento_ports::storage_maintenance::{CacheReclaimResult, CacheUsage};
use chrono::Duration;
use futures::future::BoxFuture;
use parking_lot::Mutex;
use rusqlite::types::Value;
use rusqlite::{Connection, OptionalExtension};

use super::{is_relative_to, resolve_path, to_thread};
use crate::backup::sql::{DbExt, db_err, placeholders, req_time, sql_err, text_values, to_db_time};
use crate::db::Database;

pub const EVICTABLE_KINDS: [BlobKind; 2] = [BlobKind::Original, BlobKind::Playback];
/// Jobs that keep an asset's cached blobs from eviction. Not `video_playback`: it waits for charging and would pin
/// originals for hours; a copy is only made from what is still local.
pub const PROCESSING_JOB_TYPES: [JobType; 7] = [
    JobType::Thumbnail,
    JobType::PdfThumbnail,
    JobType::VideoThumbnail,
    JobType::Metadata,
    JobType::Ocr,
    JobType::Embedding,
    JobType::TextExtract,
];
const ACTIVE_JOB_STATUSES: [JobStatus; 3] = [JobStatus::Queued, JobStatus::Running, JobStatus::Retrying];

pub struct SQLiteBlobCache {
    db: Database,
    clock: Arc<dyn ClockPort>,
    uploads_dir: PathBuf,
    cache_dir: PathBuf,
    grace: Duration,
    leases: Arc<Mutex<HashMap<String, i64>>>,
}

/// Held while a blob is read in this process; protects it from eviction until dropped (`SQLiteBlobCache.lease`).
pub struct BlobLease {
    blob_id: String,
    leases: Arc<Mutex<HashMap<String, i64>>>,
}

impl Drop for BlobLease {
    fn drop(&mut self) {
        let mut leases = self.leases.lock();
        if let Some(count) = leases.get_mut(&self.blob_id) {
            *count -= 1;
            if *count <= 0 {
                leases.remove(&self.blob_id);
            }
        }
    }
}

impl SQLiteBlobCache {
    pub const DEFAULT_RECENT_GRACE_SECONDS: i64 = 600;

    pub fn new(db: Database, clock: Arc<dyn ClockPort>, data_dir: impl AsRef<Path>, recent_grace_seconds: i64) -> Self {
        let data_dir = data_dir.as_ref();
        Self {
            db,
            clock,
            uploads_dir: resolve_path(&data_dir.join("uploads")),
            cache_dir: resolve_path(&data_dir.join("cache").join("blobs")),
            grace: Duration::seconds(recent_grace_seconds),
            leases: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    pub fn directory(&self) -> &Path {
        &self.cache_dir
    }

    pub fn path_for(&self, blob_id: &str) -> PathBuf {
        let mapped: String = blob_id
            .chars()
            .map(|ch| {
                if ch.is_alphanumeric() || matches!(ch, '-' | '_' | '.') {
                    ch
                } else {
                    '_'
                }
            })
            .collect();
        let safe = mapped.trim_start_matches('.');
        self.cache_dir.join(if safe.is_empty() { "blob" } else { safe })
    }

    pub async fn register(&self, blob_id: &str, path: &Path, size_bytes: i64) -> Result<(), DomainError> {
        let resolved = resolve_path(path);
        if !self.is_managed(&resolved) {
            return Err(DomainError::validation_failed(
                "Cache entries must live inside the data directory",
                None,
            ));
        }
        let now = to_db_time(&self.clock.now());
        let path_text = path_string(&resolved);
        let blob_id = blob_id.to_owned();
        self.db.write(move |session| {
            // `merge` without `pinned`: an update keeps the pin, an insert gets the default.
            session
                .upsert(
                    "cache_entries",
                    &[
                        ("blob_ref_id", Value::Text(blob_id)),
                        ("path", Value::Text(path_text)),
                        ("size_bytes", Value::Integer(size_bytes)),
                        ("last_accessed_at", Value::Text(now)),
                    ],
                )
                .map_err(db_err)
        })
    }

    /// Cached path of a blob (records the access), dropping entries whose file disappeared.
    pub async fn lookup(&self, blob_id: &str) -> Result<Option<PathBuf>, DomainError> {
        self.lookup_sync(blob_id, true)
    }

    pub fn lookup_sync(&self, blob_id: &str, touch: bool) -> Result<Option<PathBuf>, DomainError> {
        let now = to_db_time(&self.clock.now());
        self.db.write(|conn| {
            let stored: Option<String> = conn
                .query_row(
                    "SELECT path FROM cache_entries WHERE blob_ref_id = ?",
                    [blob_id],
                    |row| row.get(0),
                )
                .optional()
                .map_err(sql_err)?;
            let Some(stored) = stored else {
                return Ok(None);
            };
            let path = PathBuf::from(stored);
            if !self.is_managed(&path) || !path.is_file() {
                conn.delete_where("cache_entries", "blob_ref_id = ?", &[Value::Text(blob_id.to_owned())])
                    .map_err(db_err)?;
                return Ok(None);
            }
            if touch {
                touch_entry(conn, blob_id, &now)?;
            }
            Ok(Some(path))
        })
    }

    pub async fn touch(&self, blob_id: &str) -> Result<(), DomainError> {
        let now = to_db_time(&self.clock.now());
        self.db.write(|conn| touch_entry(conn, blob_id, &now))
    }

    /// Protect a blob being read in this process from eviction (until the returned guard is dropped).
    pub fn lease(&self, blob_id: &str) -> BlobLease {
        *self.leases.lock().entry(blob_id.to_owned()).or_insert(0) += 1;
        BlobLease {
            blob_id: blob_id.to_owned(),
            leases: Arc::clone(&self.leases),
        }
    }

    pub async fn release_local_copy(&self, path: &Path, exclude_blob_ids: &[String]) -> Result<bool, DomainError> {
        let resolved = resolve_path(path);
        let in_use = self
            .db
            .write(|conn| Ok(!self.is_managed(&resolved) || self.path_in_use(conn, &resolved, exclude_blob_ids)?))?;
        if in_use {
            return Ok(false);
        }
        to_thread(move || unlink(&resolved)).await
    }

    /// Forget cache entries (purge) and delete their files when nothing else uses them.
    pub async fn remove(&self, blob_ids: &[String]) -> Result<i64, DomainError> {
        if blob_ids.is_empty() {
            return Ok(0);
        }
        let deletable = self.db.write(|conn| {
            let sql = format!(
                "SELECT path FROM cache_entries WHERE blob_ref_id IN ({})",
                placeholders(blob_ids.len())
            );
            let paths = query_strings(conn, &sql, &text_values(blob_ids))?;
            conn.delete_where(
                "cache_entries",
                &format!("blob_ref_id IN ({})", placeholders(blob_ids.len())),
                &text_values(blob_ids),
            )
            .map_err(db_err)?;
            let mut deletable = Vec::new();
            for path in paths.into_iter().map(PathBuf::from) {
                if self.is_managed(&path) && !self.path_in_use(conn, &path, blob_ids)? {
                    deletable.push(path);
                }
            }
            Ok(deletable)
        })?;
        let mut freed = 0;
        for path in deletable {
            freed += i64::from(to_thread(move || unlink(&path)).await?);
        }
        Ok(freed)
    }

    pub async fn evictable_usage(&self) -> Result<CacheUsage, DomainError> {
        self.db.read(|conn| evictable_usage(conn))
    }

    /// Pin (or unpin) a cached blob; false when it is not in the cache (yet).
    pub async fn set_pinned(&self, blob_id: &str, pinned: bool) -> Result<bool, DomainError> {
        self.db.write(|conn| {
            let changed = conn
                .update_where(
                    "cache_entries",
                    &[("pinned", Value::Integer(i64::from(pinned)))],
                    "blob_ref_id = ?",
                    &[Value::Text(blob_id.to_owned())],
                )
                .map_err(db_err)?;
            Ok(changed > 0)
        })
    }

    pub async fn is_pinned(&self, blob_id: &str) -> Result<bool, DomainError> {
        self.db.read(|conn| {
            let pinned: Option<bool> = conn
                .query_row(
                    "SELECT pinned FROM cache_entries WHERE blob_ref_id = ?",
                    [blob_id],
                    |row| row.get(0),
                )
                .optional()
                .map_err(sql_err)?;
            Ok(pinned.unwrap_or(false))
        })
    }

    pub async fn pinned_usage(&self) -> Result<CacheUsage, DomainError> {
        self.db.read(|conn| {
            conn.query_row(
                "SELECT COALESCE(SUM(size_bytes), 0), COUNT(*) FROM cache_entries WHERE pinned = 1",
                [],
                |row| {
                    Ok(CacheUsage {
                        bytes: row.get(0)?,
                        files: row.get(1)?,
                    })
                },
            )
            .map_err(sql_err)
        })
    }

    pub async fn over_budget(&self, max_bytes: i64) -> Result<bool, DomainError> {
        Ok(self.evictable_usage().await?.bytes > max_bytes)
    }

    /// LRU-evict uploaded originals and playback copies until their total is at most `max_bytes` (None evicts all eligible).
    ///
    /// Never touches thumbnails/previews, blobs not uploaded yet, recently read or leased files, or originals
    /// whose asset still has local processing pending. Orphaned entries are always cleaned up.
    pub async fn evict(&self, max_bytes: Option<i64>) -> Result<CacheReclaimResult, DomainError> {
        let now = self.clock.now();
        let cutoff = now - self.grace;
        let (freed, deleted, skipped_recent, to_delete) = self.db.write(|conn| {
            let mut freed: i64 = 0;
            let mut deleted: i64 = 0;
            let mut to_delete: Vec<PathBuf> = Vec::new();

            let orphans: Vec<(String, String)> = {
                let mut statement = conn
                    .prepare(
                        "SELECT blob_ref_id, path FROM cache_entries \
                         WHERE blob_ref_id NOT IN (SELECT id FROM blob_refs)",
                    )
                    .map_err(sql_err)?;
                statement
                    .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
                    .map_err(sql_err)?
                    .collect::<rusqlite::Result<_>>()
                    .map_err(sql_err)?
            };
            for (blob_id, _) in &orphans {
                conn.delete_where("cache_entries", "blob_ref_id = ?", &[Value::Text(blob_id.clone())])
                    .map_err(db_err)?;
            }
            for (blob_id, path) in &orphans {
                let path = PathBuf::from(path);
                if self.is_managed(&path) && !self.path_in_use(conn, &path, std::slice::from_ref(blob_id))? {
                    to_delete.push(path);
                }
            }

            let selection = self.select_evictions(conn, cutoff, max_bytes)?;
            let skipped_recent = selection.skipped_recent;
            for entry in selection.entries {
                conn.delete_where(
                    "cache_entries",
                    "blob_ref_id = ?",
                    &[Value::Text(entry.blob_ref_id.clone())],
                )
                .map_err(db_err)?;
                freed += entry.size_bytes;
                deleted += 1;
                to_delete.push(PathBuf::from(entry.path));
            }
            Ok((freed, deleted, skipped_recent, to_delete))
        })?;
        for path in to_delete {
            to_thread(move || unlink(&path)).await?;
        }
        Ok(CacheReclaimResult {
            freed_bytes: freed,
            deleted_files: deleted,
            retained: self.evictable_usage().await?,
            skipped_recent_files: skipped_recent,
        })
    }

    /// What `evict(None)` would free right now: same rules, nothing deleted ("Liberar espacio" shows this).
    pub async fn reclaimable_usage(&self) -> Result<CacheUsage, DomainError> {
        let cutoff = self.clock.now() - self.grace;
        self.db.read(|conn| {
            let selection = self.select_evictions(conn, cutoff, None)?;
            Ok(CacheUsage {
                bytes: selection.entries.iter().map(|entry| entry.size_bytes).sum(),
                files: selection.entries.len() as i64,
            })
        })
    }

    /// Entries `evict` deletes, oldest access first. Read-only, so `reclaimable_usage` and `evict` cannot drift.
    fn select_evictions(
        &self,
        conn: &Connection,
        cutoff: chrono::DateTime<chrono::Utc>,
        max_bytes: Option<i64>,
    ) -> Result<EvictionSelection, DomainError> {
        let kinds = EVICTABLE_KINDS.iter().map(|kind| kind.as_str()).collect::<Vec<_>>();
        let sql = format!(
            "SELECT cache_entries.blob_ref_id, cache_entries.path, cache_entries.size_bytes, \
             cache_entries.last_accessed_at, cache_entries.pinned, blob_refs.asset_id \
             FROM cache_entries JOIN blob_refs ON blob_refs.id = cache_entries.blob_ref_id \
             WHERE blob_refs.kind IN ({}) AND blob_refs.backend = ? \
             ORDER BY cache_entries.last_accessed_at ASC, cache_entries.blob_ref_id ASC",
            placeholders(kinds.len())
        );
        let mut params = text_values(&kinds);
        params.push(Value::Text(StorageBackend::Telegram.as_str().to_owned()));
        let rows: Vec<EvictionRow> = {
            let mut statement = conn.prepare(&sql).map_err(sql_err)?;
            statement
                .query_map(rusqlite::params_from_iter(params.iter()), |row| {
                    Ok(EvictionRow {
                        blob_ref_id: row.get(0)?,
                        path: row.get(1)?,
                        size_bytes: row.get(2)?,
                        last_accessed_at: req_time(row, "last_accessed_at")?,
                        pinned: row.get::<_, Option<bool>>(4)?.unwrap_or(false),
                        asset_id: row.get(5)?,
                    })
                })
                .map_err(sql_err)?
                .collect::<rusqlite::Result<_>>()
                .map_err(sql_err)?
        };
        let mut total: i64 = rows.iter().map(|row| row.size_bytes).sum();
        let busy_assets = assets_with_pending_processing(conn)?;
        let mut selection = EvictionSelection {
            entries: Vec::new(),
            skipped_recent: 0,
        };
        for entry in rows {
            if let Some(limit) = max_bytes {
                if total <= limit {
                    break;
                }
            }
            if entry.pinned {
                // "Disponible sin conexión": never evicted
                continue;
            }
            if entry.last_accessed_at > cutoff {
                selection.skipped_recent += 1;
                continue;
            }
            if self.is_leased(&entry.blob_ref_id)
                || entry
                    .asset_id
                    .as_ref()
                    .is_some_and(|asset_id| busy_assets.contains(asset_id))
            {
                continue;
            }
            let path = PathBuf::from(&entry.path);
            if !self.is_managed(&path) {
                continue;
            }
            if self.path_in_use(conn, &path, std::slice::from_ref(&entry.blob_ref_id))? {
                continue;
            }
            total -= entry.size_bytes;
            selection.entries.push(entry);
        }
        Ok(selection)
    }

    fn is_managed(&self, path: &Path) -> bool {
        let resolved = resolve_path(path);
        is_relative_to(&resolved, &self.uploads_dir) || is_relative_to(&resolved, &self.cache_dir)
    }

    fn path_in_use(&self, conn: &Connection, path: &Path, exclude_blob_ids: &[String]) -> Result<bool, DomainError> {
        let resolved = resolve_path(path);
        let mut sql = "SELECT COUNT(*) FROM cache_entries WHERE path = ?".to_owned();
        let mut params = vec![Value::Text(path_string(&resolved))];
        if !exclude_blob_ids.is_empty() {
            sql.push_str(&format!(
                " AND blob_ref_id NOT IN ({})",
                placeholders(exclude_blob_ids.len())
            ));
            params.extend(text_values(exclude_blob_ids));
        }
        let count: i64 = conn
            .query_row(&sql, rusqlite::params_from_iter(params.iter()), |row| row.get(0))
            .map_err(sql_err)?;
        if count > 0 {
            return Ok(true);
        }
        let Ok(relative) = resolved.strip_prefix(&self.uploads_dir) else {
            return Ok(false);
        };
        let object_key = relative
            .components()
            .map(|part| part.as_os_str().to_string_lossy().into_owned())
            .collect::<Vec<_>>()
            .join("/");
        let object_key = if object_key.is_empty() {
            ".".to_owned()
        } else {
            object_key
        };
        let mut sql = "SELECT COUNT(*) FROM blob_refs WHERE backend = ? AND object_key = ?".to_owned();
        let mut params = vec![
            Value::Text(StorageBackend::Local.as_str().to_owned()),
            Value::Text(object_key),
        ];
        if !exclude_blob_ids.is_empty() {
            sql.push_str(&format!(" AND id NOT IN ({})", placeholders(exclude_blob_ids.len())));
            params.extend(text_values(exclude_blob_ids));
        }
        let count: i64 = conn
            .query_row(&sql, rusqlite::params_from_iter(params.iter()), |row| row.get(0))
            .map_err(sql_err)?;
        Ok(count > 0)
    }

    fn is_leased(&self, blob_id: &str) -> bool {
        self.leases.lock().get(blob_id).copied().unwrap_or(0) > 0
    }
}

struct EvictionSelection {
    entries: Vec<EvictionRow>,
    skipped_recent: i64,
}

struct EvictionRow {
    blob_ref_id: String,
    path: String,
    size_bytes: i64,
    last_accessed_at: chrono::DateTime<chrono::Utc>,
    pinned: bool,
    asset_id: Option<String>,
}

fn evictable_usage(conn: &Connection) -> Result<CacheUsage, DomainError> {
    let kinds = EVICTABLE_KINDS.iter().map(|kind| kind.as_str()).collect::<Vec<_>>();
    let sql = format!(
        "SELECT COALESCE(SUM(cache_entries.size_bytes), 0), COUNT(*) FROM cache_entries \
         JOIN blob_refs ON blob_refs.id = cache_entries.blob_ref_id \
         WHERE blob_refs.kind IN ({}) AND blob_refs.backend = ?",
        placeholders(kinds.len())
    );
    let mut params = text_values(&kinds);
    params.push(Value::Text(StorageBackend::Telegram.as_str().to_owned()));
    conn.query_row(&sql, rusqlite::params_from_iter(params.iter()), |row| {
        Ok(CacheUsage {
            bytes: row.get(0)?,
            files: row.get(1)?,
        })
    })
    .map_err(sql_err)
}

fn assets_with_pending_processing(conn: &Connection) -> Result<HashSet<String>, DomainError> {
    let types = PROCESSING_JOB_TYPES
        .iter()
        .map(|job_type| job_type.as_str())
        .collect::<Vec<_>>();
    let statuses = ACTIVE_JOB_STATUSES
        .iter()
        .map(|status| status.as_str())
        .collect::<Vec<_>>();
    let sql = format!(
        "SELECT asset_id FROM jobs WHERE type IN ({}) AND status IN ({}) AND asset_id IS NOT NULL",
        placeholders(types.len()),
        placeholders(statuses.len())
    );
    let mut params = text_values(&types);
    params.extend(text_values(&statuses));
    Ok(query_strings(conn, &sql, &params)?.into_iter().collect())
}

fn touch_entry(session: &mut crate::db::Session<'_>, blob_id: &str, now: &str) -> Result<(), DomainError> {
    session
        .update_where(
            "cache_entries",
            &[("last_accessed_at", Value::Text(now.to_owned()))],
            "blob_ref_id = ?",
            &[Value::Text(blob_id.to_owned())],
        )
        .map_err(db_err)?;
    Ok(())
}

fn query_strings(conn: &Connection, sql: &str, params: &[Value]) -> Result<Vec<String>, DomainError> {
    let mut statement = conn.prepare(sql).map_err(sql_err)?;
    let values = statement
        .query_map(rusqlite::params_from_iter(params.iter()), |row| {
            row.get::<_, Option<String>>(0)
        })
        .map_err(sql_err)?
        .collect::<rusqlite::Result<Vec<_>>>()
        .map_err(sql_err)?;
    Ok(values.into_iter().flatten().collect())
}

fn path_string(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

/// Resolves local blob refs to files (`LocalPathResolverPort`).
pub trait LocalPathResolverPort: Send + Sync {
    fn resolve(&self, blob_ref: &BlobRef) -> Result<PathBuf, DomainError>;
}

/// Finds the user's unchanged original of a backed-up asset (`SyncSourceLocatorPort`).
pub trait SyncSourceLocatorPort: Send + Sync {
    fn find_sync(&self, asset_id: &str, size_bytes: i64) -> Result<Option<PathBuf>, DomainError>;
}

/// `BlobPathResolverPort` that also resolves uploaded blobs through the cache or the backup source file.
pub struct CachedBlobPathResolver {
    local: Arc<dyn LocalPathResolverPort>,
    cache: Arc<SQLiteBlobCache>,
    sources: Option<Arc<dyn SyncSourceLocatorPort>>,
}

impl CachedBlobPathResolver {
    pub fn new(
        local: Arc<dyn LocalPathResolverPort>,
        cache: Arc<SQLiteBlobCache>,
        sources: Option<Arc<dyn SyncSourceLocatorPort>>,
    ) -> Self {
        Self { local, cache, sources }
    }

    pub fn resolve(&self, blob_ref: &BlobRef) -> Result<PathBuf, DomainError> {
        if blob_ref.backend == StorageBackend::Local {
            return self.local.resolve(blob_ref);
        }
        if let Some(cached) = self.cache.lookup_sync(&blob_ref.id, true)? {
            return Ok(cached);
        }
        if blob_ref.kind == BlobKind::Original {
            if let (Some(asset_id), Some(sources)) = (blob_ref.asset_id.as_deref(), self.sources.as_ref()) {
                if let Some(source) = sources.find_sync(asset_id, blob_ref.size_bytes)? {
                    return Ok(source);
                }
            }
        }
        Err(DomainError::storage_unavailable(blob_ref.backend.as_str()))
    }
}

impl LocalPathResolverPort for CachedBlobPathResolver {
    fn resolve(&self, blob_ref: &BlobRef) -> Result<PathBuf, DomainError> {
        CachedBlobPathResolver::resolve(self, blob_ref)
    }
}

/// Downloads a remote-only blob into the cache and returns its local path.
pub type FetchBlob = Arc<dyn Fn(BlobRef) -> BoxFuture<'static, Result<PathBuf, DomainError>> + Send + Sync>;

/// A materialized blob: the path stays protected from eviction while this value lives.
pub struct MaterializedBlob {
    pub path: PathBuf,
    _lease: BlobLease,
}

impl MaterializedBlob {
    pub fn path(&self) -> &Path {
        &self.path
    }
}

/// `BlobSourceMaterializerPort` that serves local copies and downloads remote-only blobs into the cache.
pub struct CachedBlobSourceMaterializer {
    resolver: Arc<CachedBlobPathResolver>,
    cache: Arc<SQLiteBlobCache>,
    fetch: FetchBlob,
}

impl CachedBlobSourceMaterializer {
    pub fn new(resolver: Arc<CachedBlobPathResolver>, cache: Arc<SQLiteBlobCache>, fetch: FetchBlob) -> Self {
        Self { resolver, cache, fetch }
    }

    /// `async with materialize(ref) as path`: the lease is held until the returned value is dropped.
    pub async fn materialize(&self, blob_ref: &BlobRef) -> Result<MaterializedBlob, DomainError> {
        let lease = self.cache.lease(&blob_ref.id);
        let path = match self.resolver.resolve(blob_ref) {
            Ok(path) => path,
            Err(err) if err.code == "storage_unavailable" => {
                if blob_ref.backend == StorageBackend::Local {
                    return Err(err);
                }
                (self.fetch)(blob_ref.clone()).await?
            }
            Err(err) => return Err(err),
        };
        Ok(MaterializedBlob { path, _lease: lease })
    }
}

fn unlink(path: &Path) -> bool {
    std::fs::remove_file(path).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{DateTime, TimeZone, Utc};

    struct FixedClock(Mutex<DateTime<Utc>>);

    impl ClockPort for FixedClock {
        fn now(&self) -> DateTime<Utc> {
            *self.0.lock()
        }
    }

    fn now() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 1, 1, 12, 0, 0).unwrap()
    }

    const MB: i64 = 1024 * 1024;

    struct Library {
        _tmp: tempfile::TempDir,
        data_dir: PathBuf,
        db: Database,
        clock: Arc<FixedClock>,
        cache: SQLiteBlobCache,
        count: i64,
    }

    impl Library {
        fn new() -> Self {
            let tmp = tempfile::tempdir().unwrap();
            let data_dir = tmp.path().join("data");
            std::fs::create_dir_all(&data_dir).unwrap();
            // Assumes A05's `Database::open` creates the schema (Alembic head).
            let db = Database::open(&tmp.path().join("bento.sqlite3")).unwrap();
            let clock = Arc::new(FixedClock(Mutex::new(now())));
            let cache = SQLiteBlobCache::new(db.clone(), clock.clone(), &data_dir, 600);
            Self {
                _tmp: tmp,
                data_dir,
                db,
                clock,
                cache,
                count: 0,
            }
        }

        fn add_asset(&self, asset_id: &str, sha256: &str) {
            let at = to_db_time(&now());
            self.db
                .write(|conn| {
                    conn.execute(
                        "INSERT INTO assets (id, kind, mode, filename, original_filename, mime_type, size_bytes, \
                         sha256, processing_state, favorite, created_at, updated_at, placement, rotation, space_id) \
                         VALUES (?1, 'image', 'photo', 'a.jpg', 'a.jpg', 'image/jpeg', 1, ?2, 'ready', 0, ?3, ?3, \
                         'auto', 0, 'personal')",
                        rusqlite::params![asset_id, sha256, at],
                    )
                    .map_err(sql_err)?;
                    Ok(())
                })
                .unwrap();
        }

        fn add_ref(&self, id: &str, asset_id: &str, backend: StorageBackend, kind: BlobKind, key: &str, size: i64) {
            let at = to_db_time(&now());
            self.db
                .write(|conn| {
                    conn.execute(
                        "INSERT INTO blob_refs (id, asset_id, backend, kind, object_key, size_bytes, encryption_mode, \
                         format_version, created_at, space_id) VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'none', 1, ?7, 'personal')",
                        rusqlite::params![id, asset_id, backend.as_str(), kind.as_str(), key, size, at],
                    )
                    .map_err(sql_err)?;
                    Ok(())
                })
                .unwrap();
        }

        async fn cached(
            &mut self,
            kind: BlobKind,
            backend: StorageBackend,
            accessed_minutes_ago: i64,
            path: Option<PathBuf>,
        ) -> (String, PathBuf) {
            self.count += 1;
            let asset_id = format!("asset_{}", self.count);
            self.add_asset(&asset_id, &format!("{:064x}", self.count));
            let blob_id = format!("tg_{}", self.count);
            self.add_ref(&blob_id, &asset_id, backend, kind, &format!("vault/{blob_id}"), MB);
            let file_path = path.unwrap_or_else(|| self.cache.path_for(&blob_id));
            std::fs::create_dir_all(file_path.parent().unwrap()).unwrap();
            if !file_path.exists() {
                std::fs::write(&file_path, vec![b'x'; MB as usize]).unwrap();
            }
            *self.clock.0.lock() = now() - Duration::minutes(accessed_minutes_ago);
            self.cache.register(&blob_id, &file_path, MB).await.unwrap();
            *self.clock.0.lock() = now();
            (blob_id, file_path)
        }
    }

    #[tokio::test]
    async fn lru_eviction_frees_oldest_uploaded_originals_down_to_the_budget() {
        let mut library = Library::new();
        let oldest = library
            .cached(BlobKind::Original, StorageBackend::Telegram, 300, None)
            .await;
        let middle = library
            .cached(BlobKind::Original, StorageBackend::Telegram, 200, None)
            .await;
        let newest = library
            .cached(BlobKind::Original, StorageBackend::Telegram, 100, None)
            .await;

        assert_eq!(library.cache.evictable_usage().await.unwrap().bytes, 3 * MB);
        assert!(library.cache.over_budget(2 * MB).await.unwrap());

        let result = library.cache.evict(Some(2 * MB)).await.unwrap();

        assert_eq!((result.freed_bytes, result.deleted_files), (MB, 1));
        assert!(!oldest.1.exists() && middle.1.exists() && newest.1.exists());
        assert_eq!(result.retained.bytes, 2 * MB);
        assert_eq!(library.cache.lookup(&oldest.0).await.unwrap(), None);
        assert_eq!(
            library.cache.lookup(&middle.0).await.unwrap(),
            Some(resolve_path(&middle.1))
        );
    }

    #[tokio::test]
    async fn eviction_never_touches_thumbnails_recent_leased_busy_or_shared_files() {
        let mut library = Library::new();
        let thumbnail = library
            .cached(BlobKind::Thumbnail, StorageBackend::Telegram, 999, None)
            .await;
        let preview = library
            .cached(BlobKind::Preview, StorageBackend::Telegram, 999, None)
            .await;
        let recent = library
            .cached(BlobKind::Original, StorageBackend::Telegram, 1, None)
            .await;
        let leased = library
            .cached(BlobKind::Original, StorageBackend::Telegram, 999, None)
            .await;
        let busy = library
            .cached(BlobKind::Original, StorageBackend::Telegram, 999, None)
            .await;
        let at = to_db_time(&now());
        library
            .db
            .write(|conn| {
                conn.execute(
                    "INSERT INTO jobs (id, type, status, priority, payload, attempts, max_attempts, abandoned, \
                     asset_id, created_at, updated_at) VALUES ('job_1', 'ocr', 'queued', 3, '{}', 0, 3, 0, \
                     'asset_5', ?1, ?1)",
                    [&at],
                )
                .map_err(sql_err)?;
                Ok(())
            })
            .unwrap();
        let uploads = library.data_dir.join("uploads");
        let sha = "ab".repeat(32);
        let shared_path = uploads.join("blobs/original/ab/cd").join(&sha);
        let shared = library
            .cached(BlobKind::Original, StorageBackend::Telegram, 999, Some(shared_path))
            .await;
        library.add_ref(
            &format!("local_original_{sha}"),
            "asset_1",
            StorageBackend::Local,
            BlobKind::Original,
            &format!("blobs/original/ab/cd/{sha}"),
            MB,
        );
        let evictable = library
            .cached(BlobKind::Original, StorageBackend::Telegram, 999, None)
            .await;

        let result = {
            let _lease = library.cache.lease(&leased.0);
            library.cache.evict(Some(0)).await.unwrap()
        };

        assert_eq!(result.deleted_files, 1);
        assert_eq!(result.skipped_recent_files, 1);
        assert!(!evictable.1.exists());
        for kept in [&thumbnail, &preview, &recent, &leased, &busy, &shared] {
            assert!(kept.1.exists(), "{kept:?}");
        }
        let remaining: HashSet<String> = library
            .db
            .read(|conn| query_strings(conn, "SELECT blob_ref_id FROM cache_entries", &[]))
            .unwrap()
            .into_iter()
            .collect();
        let expected: HashSet<String> = [thumbnail.0, preview.0, recent.0, leased.0, busy.0, shared.0]
            .into_iter()
            .collect();
        assert_eq!(remaining, expected);
    }

    #[tokio::test]
    async fn playback_copies_are_evicted_like_originals_and_transcodes_do_not_pin_them() {
        let mut library = Library::new();
        let playback = library
            .cached(BlobKind::Playback, StorageBackend::Telegram, 999, None)
            .await;
        let original = library
            .cached(BlobKind::Original, StorageBackend::Telegram, 999, None)
            .await;
        let at = to_db_time(&now());
        library
            .db
            .write(|conn| {
                conn.execute(
                    "INSERT INTO jobs (id, type, status, priority, payload, attempts, max_attempts, abandoned, \
                     asset_id, created_at, updated_at) VALUES ('job_1', 'video_playback', 'queued', 4, '{}', 0, 3, \
                     0, 'asset_2', ?1, ?1)",
                    [&at],
                )
                .map_err(sql_err)?;
                Ok(())
            })
            .unwrap();
        assert_eq!(library.cache.evictable_usage().await.unwrap().bytes, 2 * MB);

        let result = library.cache.evict(Some(0)).await.unwrap();

        assert_eq!((result.freed_bytes, result.deleted_files), (2 * MB, 2));
        assert!(!playback.1.exists() && !original.1.exists());
        assert!(!PROCESSING_JOB_TYPES.contains(&JobType::VideoPlayback));
    }

    #[tokio::test]
    async fn local_only_blobs_and_orphans() {
        let mut library = Library::new();
        let local_only = library
            .cached(BlobKind::Original, StorageBackend::Local, 999, None)
            .await;
        let orphan_path = library.cache.path_for("tg_gone");
        std::fs::create_dir_all(orphan_path.parent().unwrap()).unwrap();
        std::fs::write(&orphan_path, b"gone").unwrap();
        library.cache.register("tg_gone", &orphan_path, 4).await.unwrap();

        let result = library.cache.evict(Some(0)).await.unwrap();

        assert!(local_only.1.exists());
        assert!(!orphan_path.exists());
        assert_eq!(result.deleted_files, 0);
        assert_eq!(library.cache.evictable_usage().await.unwrap().bytes, 0);
    }

    #[tokio::test]
    async fn paths_outside_the_data_directory_are_never_registered_or_deleted() {
        let library = Library::new();
        let outside = library._tmp.path().join("user-file.txt");
        std::fs::write(&outside, b"keep me").unwrap();
        assert!(library.cache.register("tg_x", &outside, 7).await.is_err());
        assert!(!library.cache.release_local_copy(&outside, &[]).await.unwrap());
        assert!(outside.exists());
    }

    #[tokio::test]
    async fn reclaimable_usage_matches_what_a_full_eviction_frees() {
        let mut library = Library::new();
        let old = library
            .cached(BlobKind::Original, StorageBackend::Telegram, 300, None)
            .await;
        let pinned = library
            .cached(BlobKind::Original, StorageBackend::Telegram, 300, None)
            .await;
        library.cache.set_pinned(&pinned.0, true).await.unwrap();
        let recent = library
            .cached(BlobKind::Original, StorageBackend::Telegram, 1, None)
            .await;
        let leased = library
            .cached(BlobKind::Original, StorageBackend::Telegram, 300, None)
            .await;
        let _lease = library.cache.lease(&leased.0);
        library
            .cached(BlobKind::Thumbnail, StorageBackend::Telegram, 300, None)
            .await;
        library
            .cached(BlobKind::Preview, StorageBackend::Telegram, 300, None)
            .await;

        assert_eq!(library.cache.evictable_usage().await.unwrap().bytes, 4 * MB);
        let reclaimable = library.cache.reclaimable_usage().await.unwrap();
        assert_eq!(reclaimable, CacheUsage { bytes: MB, files: 1 });

        let result = library.cache.evict(None).await.unwrap();

        assert_eq!(
            (result.freed_bytes, result.deleted_files),
            (reclaimable.bytes, reclaimable.files)
        );
        assert!(!old.1.exists() && pinned.1.exists() && recent.1.exists() && leased.1.exists());
        assert_eq!(library.cache.reclaimable_usage().await.unwrap().bytes, 0);
    }

    #[test]
    fn path_for_sanitizes_blob_ids() {
        let library = Library::new();
        assert_eq!(
            library.cache.path_for("tg_abc-1.x"),
            library.cache.directory().join("tg_abc-1.x")
        );
        assert_eq!(
            library.cache.path_for("../etc/passwd"),
            library.cache.directory().join("_etc_passwd")
        );
        assert_eq!(library.cache.path_for("..."), library.cache.directory().join("blob"));
    }

    #[test]
    fn leases_are_counted_and_released_on_drop() {
        let library = Library::new();
        let first = library.cache.lease("b");
        let second = library.cache.lease("b");
        assert!(library.cache.is_leased("b"));
        drop(first);
        assert!(library.cache.is_leased("b"));
        drop(second);
        assert!(!library.cache.is_leased("b"));
    }
}

impl bento_ports::media::BlobPathResolverPort for CachedBlobPathResolver {
    fn resolve(&self, blob_ref: &BlobRef) -> Result<PathBuf, DomainError> {
        CachedBlobPathResolver::resolve(self, blob_ref)
    }
}
