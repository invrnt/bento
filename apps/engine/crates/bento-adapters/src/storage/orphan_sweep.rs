//! Deletes the plaintext copies 0.1.x left in the local blob store after uploading them to Telegram
//! (`docs/architecture/video-playback-copies.md` §7).
//!
//! Walks `<blobs_root>/<kind>/<sha[0:2]>/<sha[2:4]>/<sha>` (the `LocalBlobStoreAdapter` layout, `blobs_root` being
//! `<uploads>/blobs`) and deletes a file only when nothing on this device can reach it any more and its content is
//! safe in Telegram:
//! - no local `blob_refs` row has its object key, its `local_<kind>_<sha>` id, or its kind and SHA-256;
//! - no active `remote_upload` job names a blob with that SHA-256;
//! - no `cache_entries` row points at a file with that SHA-256 (the cache evicts those itself);
//! - a Telegram `blob_refs` row of the same kind and SHA-256 exists and is not remotely deleted;
//! - the file is a regular file (never a symlink) last modified at least [`MIN_FILE_AGE`] ago, checked again
//!   right before deleting it.
//!
//! Anything else (other names, depths, temporary files, symlinks) is left alone, so also the files of shared spaces
//! (`<kind>/<space>/…`), which go with their space. Paths are never logged.
//!
//! It also empties the Telegram store's scratch directory (`cache/remote-blobs`, [`with_temp_dir`]) of temporary
//! files a killed process left behind: `blob-*` and `bento-crypto-*` files and `batch-*` directories untouched for
//! [`STALE_TEMP_AGE`]. A resumed upload re-encrypts from its source, so nothing reuses them.
//!
//! [`with_temp_dir`]: LocalOrphanBlobSweeper::with_temp_dir

use std::collections::{BTreeSet, HashSet};
use std::fs::DirEntry;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use async_trait::async_trait;
use bento_domain::errors::DomainError;
use bento_domain::jobs::JobType;
use bento_domain::storage::{BlobKind, StorageBackend};
use bento_ports::playback::{OrphanBlobSweeperPort, OrphanSweepResult};
use rusqlite::Connection;
use rusqlite::types::Value;

use super::to_thread;
use crate::backup::pipeline::{ACTIVE_JOB_STATUSES, job_payload_value, status_values};
use crate::backup::sql::{placeholders, text_values};
use crate::db::{Database, DbError};

/// Files younger than this may belong to an ingestion or upload in flight.
pub const MIN_FILE_AGE: Duration = Duration::from_secs(60 * 60);
/// Scratch files untouched this long belong to no transfer in flight (a long upload rewrites none of them, but a
/// part is read for at most a few minutes; six hours leaves a wide margin).
pub const STALE_TEMP_AGE: Duration = Duration::from_secs(6 * 60 * 60);
const TEMP_PREFIXES: [&str; 3] = ["blob-", "batch-", "bento-crypto-"];
const BATCH_SIZE: usize = 256;
const SWEPT_KINDS: [BlobKind; 5] = [
    BlobKind::Original,
    BlobKind::Preview,
    BlobKind::Thumbnail,
    BlobKind::ThumbnailPack,
    BlobKind::Playback,
];
const SHA256_HEX_LEN: usize = 64;

pub struct LocalOrphanBlobSweeper {
    db: Database,
    blobs_root: PathBuf,
    min_age: Duration,
    temp_dirs: Vec<PathBuf>,
    temp_min_age: Duration,
}

impl LocalOrphanBlobSweeper {
    /// `blobs_root` is the directory holding `<kind>/…`: the local blob store root joined with `blobs`.
    pub fn new(database: Database, blobs_root: PathBuf) -> Self {
        Self {
            db: database,
            blobs_root,
            min_age: MIN_FILE_AGE,
            temp_dirs: Vec::new(),
            temp_min_age: STALE_TEMP_AGE,
        }
    }

    pub fn with_min_age(mut self, min_age: Duration) -> Self {
        self.min_age = min_age;
        self
    }

    /// Also clear stale scratch files from `dir` (the Telegram store's `temp_dir`).
    pub fn with_temp_dir(mut self, dir: PathBuf) -> Self {
        self.temp_dirs.push(dir);
        self
    }

    pub fn with_temp_min_age(mut self, min_age: Duration) -> Self {
        self.temp_min_age = min_age;
        self
    }

    pub async fn sweep(&self) -> Result<OrphanSweepResult, DomainError> {
        let root = self.blobs_root.clone();
        let min_age = self.min_age;
        let found = to_thread(move || scan(&root, min_age)).await?;

        let mut result = OrphanSweepResult::default();
        let mut touched_dirs = BTreeSet::new();
        let mut stopped = found.error;
        for batch in found.candidates.chunks(BATCH_SIZE) {
            let checked = batch.to_vec();
            let flags = self
                .db
                .with_conn_async(move |conn| deletable(conn, &checked))
                .await
                .map_err(DomainError::from)?;
            let doomed: Vec<Candidate> = batch
                .iter()
                .zip(flags)
                .filter_map(|(candidate, ok)| ok.then(|| candidate.clone()))
                .collect();
            if doomed.is_empty() {
                continue;
            }
            let root = self.blobs_root.clone();
            let outcome = to_thread(move || delete_batch(&root, &doomed, min_age)).await?;
            result.files_deleted += outcome.files;
            result.bytes_freed += outcome.bytes;
            touched_dirs.extend(outcome.dirs);
            if outcome.error.is_some() {
                stopped = outcome.error;
                break;
            }
        }

        if !touched_dirs.is_empty() {
            let root = self.blobs_root.clone();
            to_thread(move || remove_empty_dirs(&root, &touched_dirs)).await?;
        }
        if let Some(kind) = stopped {
            tracing::warn!(error_kind = ?kind, "Orphan blob sweep stopped early");
        }
        for dir in &self.temp_dirs {
            let (dir, min_age) = (dir.clone(), self.temp_min_age);
            let freed = to_thread(move || sweep_temp_dir(&dir, min_age)).await?;
            if freed.files > 0 {
                tracing::info!(
                    files_deleted = freed.files,
                    bytes_freed = freed.bytes,
                    "Removed temporary transfer files left behind"
                );
            }
            result.files_deleted += freed.files;
            result.bytes_freed += freed.bytes;
        }
        if result.files_deleted > 0 {
            tracing::info!(
                files_deleted = result.files_deleted,
                bytes_freed = result.bytes_freed,
                "Removed local copies already stored in Telegram"
            );
        }
        Ok(result)
    }
}

#[async_trait]
impl OrphanBlobSweeperPort for LocalOrphanBlobSweeper {
    async fn sweep(&self) -> Result<OrphanSweepResult, DomainError> {
        LocalOrphanBlobSweeper::sweep(self).await
    }
}

#[derive(Debug, Clone)]
struct Candidate {
    kind: BlobKind,
    sha256: String,
}

impl Candidate {
    fn shard(&self) -> PathBuf {
        PathBuf::from(self.kind.as_str())
            .join(&self.sha256[..2])
            .join(&self.sha256[2..4])
    }

    fn relative_path(&self) -> PathBuf {
        self.shard().join(&self.sha256)
    }

    /// The object key `LocalBlobStoreAdapter` stores (relative to the uploads directory).
    fn object_key(&self) -> String {
        format!(
            "blobs/{}/{}/{}/{}",
            self.kind.as_str(),
            &self.sha256[..2],
            &self.sha256[2..4],
            self.sha256
        )
    }

    fn local_id(&self) -> String {
        format!("local_{}_{}", self.kind.as_str(), self.sha256)
    }

    fn kind_sha(&self) -> (String, String) {
        (self.kind.as_str().to_owned(), self.sha256.clone())
    }
}

#[derive(Default)]
struct Scan {
    candidates: Vec<Candidate>,
    error: Option<io::ErrorKind>,
}

/// Files under the swept kinds that match the layout exactly and are old enough. Stops at the first IO error
/// other than NotFound, keeping what it found so far.
fn scan(root: &Path, min_age: Duration) -> Scan {
    let mut scan = Scan::default();
    let Some(cutoff) = SystemTime::now().checked_sub(min_age) else {
        return scan;
    };
    for kind in SWEPT_KINDS {
        if let Err(err) = scan_kind(&root.join(kind.as_str()), kind, cutoff, &mut scan.candidates) {
            scan.error = Some(err.kind());
            break;
        }
    }
    scan
}

fn scan_kind(kind_dir: &Path, kind: BlobKind, cutoff: SystemTime, out: &mut Vec<Candidate>) -> io::Result<()> {
    match std::fs::symlink_metadata(kind_dir) {
        Ok(meta) if meta.file_type().is_dir() => {}
        Ok(_) => return Ok(()),
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(err) => return Err(err),
    }
    for first in entries(kind_dir)? {
        let Some(first_name) = hex_name(&first, 2) else {
            continue;
        };
        if !is_real_dir(&first)? {
            continue;
        }
        for second in entries(&first.path())? {
            let Some(second_name) = hex_name(&second, 2) else {
                continue;
            };
            if !is_real_dir(&second)? {
                continue;
            }
            for file in entries(&second.path())? {
                let Some(sha256) = hex_name(&file, SHA256_HEX_LEN) else {
                    continue;
                };
                if sha256[..2] != first_name || sha256[2..4] != second_name {
                    continue;
                }
                let meta = match std::fs::symlink_metadata(file.path()) {
                    Ok(meta) => meta,
                    Err(err) if err.kind() == io::ErrorKind::NotFound => continue,
                    Err(err) => return Err(err),
                };
                if meta.file_type().is_file() && is_old(&meta, cutoff) {
                    out.push(Candidate { kind, sha256 });
                }
            }
        }
    }
    Ok(())
}

fn entries(dir: &Path) -> io::Result<Vec<DirEntry>> {
    let reader = match std::fs::read_dir(dir) {
        Ok(reader) => reader,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(err) => return Err(err),
    };
    let mut found = Vec::new();
    for entry in reader {
        match entry {
            Ok(entry) => found.push(entry),
            Err(err) if err.kind() == io::ErrorKind::NotFound => {}
            Err(err) => return Err(err),
        }
    }
    Ok(found)
}

/// `DirEntry::file_type` does not follow symlinks.
fn is_real_dir(entry: &DirEntry) -> io::Result<bool> {
    match entry.file_type() {
        Ok(file_type) => Ok(file_type.is_dir()),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(err) => Err(err),
    }
}

/// The entry's name when it is exactly `len` lowercase hex digits.
fn hex_name(entry: &DirEntry, len: usize) -> Option<String> {
    let name = entry.file_name().into_string().ok()?;
    (name.len() == len && name.bytes().all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))).then_some(name)
}

fn is_old(meta: &std::fs::Metadata, cutoff: SystemTime) -> bool {
    meta.modified().is_ok_and(|modified| modified <= cutoff)
}

/// One flag per candidate: true when no local row, active upload or cache entry needs the file and Telegram
/// holds its content. Reads in this order so that an upload finishing meanwhile is always seen by one of them.
fn deletable(conn: &Connection, batch: &[Candidate]) -> Result<Vec<bool>, DbError> {
    let shas: Vec<String> = batch.iter().map(|candidate| candidate.sha256.clone()).collect();
    let object_keys: Vec<String> = batch.iter().map(Candidate::object_key).collect();
    let local_ids: Vec<String> = batch.iter().map(Candidate::local_id).collect();

    let mut local_keys: HashSet<String> = HashSet::new();
    let mut local_kind_shas: HashSet<(String, String)> = HashSet::new();
    {
        let sql = format!(
            "SELECT id, kind, lower(sha256), object_key FROM blob_refs WHERE backend = ? \
             AND (lower(sha256) IN ({}) OR object_key IN ({}) OR id IN ({}))",
            placeholders(shas.len()),
            placeholders(object_keys.len()),
            placeholders(local_ids.len())
        );
        let mut params = vec![Value::Text(StorageBackend::Local.as_str().to_owned())];
        params.extend(text_values(&shas));
        params.extend(text_values(&object_keys));
        params.extend(text_values(&local_ids));
        let mut statement = conn.prepare(&sql)?;
        let mut rows = statement.query(rusqlite::params_from_iter(params.iter()))?;
        while let Some(row) = rows.next()? {
            let id: String = row.get(0)?;
            let kind: String = row.get(1)?;
            let sha256: Option<String> = row.get(2)?;
            let object_key: String = row.get(3)?;
            local_keys.insert(id);
            local_keys.insert(object_key);
            if let Some(sha256) = sha256 {
                local_kind_shas.insert((kind, sha256));
            }
        }
    }

    let uploading: HashSet<String> = {
        let statuses = placeholders(ACTIVE_JOB_STATUSES.len());
        let blob_id = job_payload_value("blob_id");
        let sql = format!(
            "SELECT substr({blob_id}, -{SHA256_HEX_LEN}) FROM jobs WHERE jobs.type = ? AND jobs.status IN ({statuses}) \
             UNION SELECT lower(blob_refs.sha256) FROM jobs JOIN blob_refs ON blob_refs.id = {blob_id} \
             WHERE jobs.type = ? AND jobs.status IN ({statuses})"
        );
        let mut params = Vec::new();
        for _ in 0..2 {
            params.push(Value::Text(JobType::RemoteUpload.as_str().to_owned()));
            params.extend(status_values(&ACTIVE_JOB_STATUSES));
        }
        strings(conn, &sql, &params)?
            .into_iter()
            .map(|sha256| sha256.to_ascii_lowercase())
            .collect()
    };

    let cached: HashSet<String> = {
        let sql = format!(
            "SELECT DISTINCT lower(substr(path, -{SHA256_HEX_LEN})) FROM cache_entries \
             WHERE lower(substr(path, -{SHA256_HEX_LEN})) IN ({})",
            placeholders(shas.len())
        );
        strings(conn, &sql, &text_values(&shas))?.into_iter().collect()
    };

    let mut in_telegram: HashSet<(String, String)> = HashSet::new();
    {
        let sql = format!(
            "SELECT kind, lower(sha256) FROM blob_refs WHERE backend = ? AND remote_deleted_at IS NULL \
             AND lower(sha256) IN ({})",
            placeholders(shas.len())
        );
        let mut params = vec![Value::Text(StorageBackend::Telegram.as_str().to_owned())];
        params.extend(text_values(&shas));
        let mut statement = conn.prepare(&sql)?;
        let mut rows = statement.query(rusqlite::params_from_iter(params.iter()))?;
        while let Some(row) = rows.next()? {
            let kind: String = row.get(0)?;
            let sha256: Option<String> = row.get(1)?;
            if let Some(sha256) = sha256 {
                in_telegram.insert((kind, sha256));
            }
        }
    }

    Ok(batch
        .iter()
        .map(|candidate| {
            !local_keys.contains(&candidate.object_key())
                && !local_keys.contains(&candidate.local_id())
                && !local_kind_shas.contains(&candidate.kind_sha())
                && !uploading.contains(&candidate.sha256)
                && !cached.contains(&candidate.sha256)
                && in_telegram.contains(&candidate.kind_sha())
        })
        .collect())
}

fn strings(conn: &Connection, sql: &str, params: &[Value]) -> Result<Vec<String>, DbError> {
    let mut statement = conn.prepare(sql)?;
    let values = statement
        .query_map(rusqlite::params_from_iter(params.iter()), |row| {
            row.get::<_, Option<String>>(0)
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(values.into_iter().flatten().collect())
}

#[derive(Default)]
struct Deleted {
    files: i64,
    bytes: i64,
    dirs: Vec<PathBuf>,
    error: Option<io::ErrorKind>,
}

/// Deletes the files, checking again that each is an old regular file (a fresh ingestion of the same content
/// replaces it with a new one). Stops at the first IO error other than NotFound.
fn delete_batch(root: &Path, batch: &[Candidate], min_age: Duration) -> Deleted {
    let mut deleted = Deleted::default();
    let Some(cutoff) = SystemTime::now().checked_sub(min_age) else {
        return deleted;
    };
    for candidate in batch {
        let path = root.join(candidate.relative_path());
        let meta = match std::fs::symlink_metadata(&path) {
            Ok(meta) => meta,
            Err(err) if err.kind() == io::ErrorKind::NotFound => continue,
            Err(err) => {
                deleted.error = Some(err.kind());
                break;
            }
        };
        if !meta.file_type().is_file() || !is_old(&meta, cutoff) {
            continue;
        }
        match std::fs::remove_file(&path) {
            Ok(()) => {
                deleted.files += 1;
                deleted.bytes += i64::try_from(meta.len()).unwrap_or(i64::MAX);
                deleted.dirs.push(candidate.shard());
            }
            Err(err) if err.kind() == io::ErrorKind::NotFound => {}
            Err(err) => {
                deleted.error = Some(err.kind());
                break;
            }
        }
    }
    deleted
}

/// Removes the `<aa>/<bb>` directories files were deleted from, and their `<aa>` parents, when empty.
fn remove_empty_dirs(root: &Path, shards: &BTreeSet<PathBuf>) {
    let mut parents = BTreeSet::new();
    for shard in shards {
        // Fails (and is ignored) when the directory is not empty.
        let _ = std::fs::remove_dir(root.join(shard));
        if let Some(parent) = shard.parent() {
            parents.insert(parent.to_path_buf());
        }
    }
    for parent in parents {
        let _ = std::fs::remove_dir(root.join(parent));
    }
}

#[derive(Debug, Default, PartialEq, Eq)]
struct Freed {
    files: i64,
    bytes: i64,
}

/// Delete stale scratch entries directly under `dir` (never following symlinks); a missing `dir` frees nothing.
fn sweep_temp_dir(dir: &Path, min_age: Duration) -> Freed {
    let mut freed = Freed::default();
    let Ok(entries) = std::fs::read_dir(dir) else {
        return freed;
    };
    let now = SystemTime::now();
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        if !TEMP_PREFIXES.iter().any(|prefix| name.starts_with(prefix)) {
            continue;
        }
        let Ok(kind) = entry.file_type() else { continue };
        let path = entry.path();
        if kind.is_file() {
            let Ok(meta) = std::fs::symlink_metadata(&path) else {
                continue;
            };
            if is_stale(meta.modified().ok(), now, min_age) && std::fs::remove_file(&path).is_ok() {
                freed.files += 1;
                freed.bytes += i64::try_from(meta.len()).unwrap_or(i64::MAX);
            }
        } else if kind.is_dir() {
            let (newest, files, bytes) = tree_stats(&path);
            if is_stale(newest, now, min_age) && std::fs::remove_dir_all(&path).is_ok() {
                freed.files += files;
                freed.bytes += bytes;
            }
        }
    }
    freed
}

fn is_stale(modified: Option<SystemTime>, now: SystemTime, min_age: Duration) -> bool {
    modified
        .and_then(|time| now.duration_since(time).ok())
        .is_some_and(|age| age >= min_age)
}

/// Newest modification time (the directory's own included), file count and bytes of a tree; symlinks are counted
/// as entries but never followed.
fn tree_stats(dir: &Path) -> (Option<SystemTime>, i64, i64) {
    let mut newest = std::fs::symlink_metadata(dir).and_then(|meta| meta.modified()).ok();
    let (mut files, mut bytes) = (0, 0);
    let mut stack = vec![dir.to_path_buf()];
    while let Some(current) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&current) else {
            continue;
        };
        for entry in entries.flatten() {
            let Ok(meta) = std::fs::symlink_metadata(entry.path()) else {
                continue;
            };
            if let Ok(time) = meta.modified() {
                newest = Some(newest.map_or(time, |seen| seen.max(time)));
            }
            if meta.is_dir() {
                stack.push(entry.path());
            } else {
                files += 1;
                bytes += i64::try_from(meta.len()).unwrap_or(i64::MAX);
            }
        }
    }
    (newest, files, bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backup::sql::to_db_time;
    use chrono::Utc;
    use sha2::{Digest, Sha256};

    const OLD: Duration = Duration::from_secs(2 * 60 * 60);

    struct Fixture {
        _tmp: tempfile::TempDir,
        db: Database,
        root: PathBuf,
        sweeper: LocalOrphanBlobSweeper,
    }

    fn fixture() -> Fixture {
        let tmp = tempfile::tempdir().unwrap();
        let db = Database::open(tmp.path().join("bento.sqlite3")).unwrap();
        let root = tmp.path().join("data").join("uploads").join("blobs");
        std::fs::create_dir_all(&root).unwrap();
        let sweeper = LocalOrphanBlobSweeper::new(db.clone(), root.clone());
        Fixture {
            _tmp: tmp,
            db,
            root,
            sweeper,
        }
    }

    fn sha(seed: &str) -> String {
        hex::encode(Sha256::digest(seed.as_bytes()))
    }

    fn object_key(kind: BlobKind, sha256: &str) -> String {
        format!("blobs/{}/{}/{}/{sha256}", kind.as_str(), &sha256[..2], &sha256[2..4])
    }

    fn set_age(path: &Path, age: Duration) {
        let mut options = std::fs::File::options();
        options.read(true);
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            // FILE_WRITE_ATTRIBUTES, and FILE_FLAG_BACKUP_SEMANTICS to open directories too.
            options.access_mode(0x0100).custom_flags(0x0200_0000);
        }
        let file = options.open(path).unwrap();
        file.set_modified(SystemTime::now() - age).unwrap();
    }

    impl Fixture {
        fn write_blob(&self, kind: BlobKind, sha256: &str, content: &[u8], age: Duration) -> PathBuf {
            let path = self.root.join(object_key(kind, sha256).trim_start_matches("blobs/"));
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, content).unwrap();
            set_age(&path, age);
            path
        }

        fn insert_ref(&self, id: &str, backend: StorageBackend, kind: BlobKind, sha256: &str, remote_deleted: bool) {
            let now = to_db_time(&Utc::now());
            let deleted_at = remote_deleted.then(|| now.clone());
            let key = match backend {
                StorageBackend::Local => object_key(kind, sha256),
                _ => format!("vault/{id}"),
            };
            self.db
                .with_conn(|conn| {
                    conn.execute(
                        "INSERT INTO blob_refs (id, asset_id, backend, kind, object_key, size_bytes, sha256, \
                         created_at, remote_deleted_at) VALUES (?1, NULL, ?2, ?3, ?4, 1, ?5, ?6, ?7)",
                        rusqlite::params![id, backend.as_str(), kind.as_str(), key, sha256, now, deleted_at],
                    )?;
                    Ok(())
                })
                .unwrap();
        }

        fn uploaded(&self, kind: BlobKind, sha256: &str) {
            let id = format!("tg_{}_{}", kind.as_str(), &sha256[..8]);
            self.insert_ref(&id, StorageBackend::Telegram, kind, sha256, false);
        }

        fn insert_upload_job(&self, blob_id: &str, status: &str) {
            let now = to_db_time(&Utc::now());
            let payload = format!(r#"{{"blob_id": "{blob_id}", "kind": "original", "size_bytes": 1}}"#);
            self.db
                .with_conn(|conn| {
                    conn.execute(
                        "INSERT INTO jobs (id, type, status, priority, payload, max_attempts, created_at, updated_at) \
                         VALUES (?1, 'remote_upload', ?2, 50, ?3, 5, ?4, ?4)",
                        rusqlite::params![format!("job_{blob_id}"), status, payload, now],
                    )?;
                    Ok(())
                })
                .unwrap();
        }

        fn insert_cache_entry(&self, blob_id: &str, path: &Path) {
            let now = to_db_time(&Utc::now());
            self.db
                .with_conn(|conn| {
                    conn.execute(
                        "INSERT INTO cache_entries (blob_ref_id, path, size_bytes, last_accessed_at) \
                         VALUES (?1, ?2, 1, ?3)",
                        rusqlite::params![blob_id, path.to_string_lossy().into_owned(), now],
                    )?;
                    Ok(())
                })
                .unwrap();
        }
    }

    #[tokio::test]
    async fn clears_stale_transfer_scratch_files_only() {
        let fx = fixture();
        let scratch = fx._tmp.path().join("data").join("cache").join("remote-blobs");
        std::fs::create_dir_all(&scratch).unwrap();
        let stale_cipher = scratch.join("blob-0123456789abcdef.bcipher");
        std::fs::write(&stale_cipher, [0u8; 7]).unwrap();
        set_age(&stale_cipher, Duration::from_secs(7 * 60 * 60));
        let fresh_part = scratch.join("blob-fedcba9876543210.bpart");
        std::fs::write(&fresh_part, [0u8; 3]).unwrap();
        let stale_batch = scratch.join("batch-0011223344556677");
        std::fs::create_dir(&stale_batch).unwrap();
        let batch_file = stale_batch.join("blob-aaaaaaaaaaaaaaaa.bcipher");
        std::fs::write(&batch_file, [0u8; 5]).unwrap();
        set_age(&batch_file, Duration::from_secs(7 * 60 * 60));
        let busy_batch = scratch.join("batch-8899aabbccddeeff");
        std::fs::create_dir(&busy_batch).unwrap();
        std::fs::write(busy_batch.join("blob-bbbbbbbbbbbbbbbb.bpart"), [0u8; 2]).unwrap();
        let other = scratch.join("keep-me.txt");
        std::fs::write(&other, [0u8; 1]).unwrap();
        set_age(&other, Duration::from_secs(7 * 60 * 60));
        // Directory mtimes are "now"; age the stale batch directory itself too.
        set_age(&stale_batch, Duration::from_secs(7 * 60 * 60));

        let sweeper = LocalOrphanBlobSweeper::new(fx.db.clone(), fx.root.clone()).with_temp_dir(scratch.clone());
        let result = sweeper.sweep().await.unwrap();

        assert_eq!((result.files_deleted, result.bytes_freed), (2, 12));
        assert!(!stale_cipher.exists());
        assert!(!stale_batch.exists());
        assert!(fresh_part.is_file());
        assert!(busy_batch.is_dir());
        assert!(other.is_file());
        let missing = LocalOrphanBlobSweeper::new(fx.db.clone(), fx.root.clone())
            .with_temp_dir(scratch.join("missing"))
            .sweep()
            .await
            .unwrap();
        assert_eq!(missing.files_deleted, 0);
    }

    #[tokio::test]
    async fn deletes_uploaded_orphans_counts_bytes_and_removes_empty_dirs() {
        let fx = fixture();
        let original = sha("original");
        let preview = sha("preview");
        let original_path = fx.write_blob(BlobKind::Original, &original, b"0123456789", OLD);
        let preview_path = fx.write_blob(BlobKind::Preview, &preview, b"abcde", OLD);
        fx.uploaded(BlobKind::Original, &original);
        fx.uploaded(BlobKind::Preview, &preview);

        let result = fx.sweeper.sweep().await.unwrap();

        assert_eq!((result.files_deleted, result.bytes_freed), (2, 15));
        assert!(!original_path.exists());
        assert!(!preview_path.exists());
        assert!(!original_path.parent().unwrap().exists());
        assert!(!original_path.parent().unwrap().parent().unwrap().exists());
        assert!(fx.root.join("original").is_dir());
        assert_eq!(fx.sweeper.sweep().await.unwrap(), OrphanSweepResult::default());
    }

    #[tokio::test]
    async fn keeps_non_empty_shard_dirs() {
        let fx = fixture();
        let gone = sha("gone");
        let path = fx.write_blob(BlobKind::Original, &gone, b"x", OLD);
        let neighbour = path.parent().unwrap().join("tmp0123456789abcdef");
        std::fs::write(&neighbour, b"partial").unwrap();
        set_age(&neighbour, OLD);
        fx.uploaded(BlobKind::Original, &gone);

        let result = fx.sweeper.sweep().await.unwrap();

        assert_eq!(result.files_deleted, 1);
        assert!(neighbour.is_file());
    }

    #[tokio::test]
    async fn keeps_files_a_local_row_points_to() {
        let fx = fixture();
        let by_key = sha("by key");
        let by_kind_sha = sha("by kind and sha");
        let by_id = sha("by id");
        let paths = [
            fx.write_blob(BlobKind::Original, &by_key, b"a", OLD),
            fx.write_blob(BlobKind::Thumbnail, &by_kind_sha, b"b", OLD),
            fx.write_blob(BlobKind::Playback, &by_id, b"c", OLD),
        ];
        fx.uploaded(BlobKind::Original, &by_key);
        fx.uploaded(BlobKind::Thumbnail, &by_kind_sha);
        fx.uploaded(BlobKind::Playback, &by_id);
        fx.db
            .with_conn(|conn| {
                conn.execute(
                    "INSERT INTO blob_refs (id, backend, kind, object_key, size_bytes, sha256, created_at) \
                     VALUES ('blb_custom', 'local', 'original', ?1, 1, NULL, ?2)",
                    rusqlite::params![object_key(BlobKind::Original, &by_key), to_db_time(&Utc::now())],
                )?;
                conn.execute(
                    "INSERT INTO blob_refs (id, backend, kind, object_key, size_bytes, sha256, created_at) \
                     VALUES ('blb_other_key', 'local', 'thumbnail', 'elsewhere/x', 1, ?1, ?2)",
                    rusqlite::params![by_kind_sha, to_db_time(&Utc::now())],
                )?;
                conn.execute(
                    "INSERT INTO blob_refs (id, backend, kind, object_key, size_bytes, sha256, created_at) \
                     VALUES (?1, 'local', 'playback', 'elsewhere/y', 1, NULL, ?2)",
                    rusqlite::params![format!("local_playback_{by_id}"), to_db_time(&Utc::now())],
                )?;
                Ok(())
            })
            .unwrap();

        assert_eq!(fx.sweeper.sweep().await.unwrap(), OrphanSweepResult::default());
        assert!(paths.iter().all(|path| path.is_file()));
    }

    #[tokio::test]
    async fn keeps_files_without_a_live_telegram_twin() {
        let fx = fixture();
        let unknown = sha("unknown");
        let remote_deleted = sha("remote deleted");
        let other_kind = sha("other kind");
        let paths = [
            fx.write_blob(BlobKind::Original, &unknown, b"a", OLD),
            fx.write_blob(BlobKind::Original, &remote_deleted, b"b", OLD),
            fx.write_blob(BlobKind::Original, &other_kind, b"c", OLD),
        ];
        fx.insert_ref(
            "tg_deleted",
            StorageBackend::Telegram,
            BlobKind::Original,
            &remote_deleted,
            true,
        );
        fx.uploaded(BlobKind::Preview, &other_kind);

        assert_eq!(fx.sweeper.sweep().await.unwrap(), OrphanSweepResult::default());
        assert!(paths.iter().all(|path| path.is_file()));
    }

    #[tokio::test]
    async fn keeps_young_files() {
        let fx = fixture();
        let young = sha("young");
        let path = fx.write_blob(BlobKind::Original, &young, b"a", Duration::from_secs(60));
        fx.uploaded(BlobKind::Original, &young);

        assert_eq!(fx.sweeper.sweep().await.unwrap(), OrphanSweepResult::default());
        assert!(path.is_file());

        let lenient = LocalOrphanBlobSweeper::new(fx.db.clone(), fx.root.clone()).with_min_age(Duration::ZERO);
        assert_eq!(lenient.sweep().await.unwrap().files_deleted, 1);
    }

    #[tokio::test]
    async fn keeps_files_with_an_active_upload_or_a_cache_entry() {
        let fx = fixture();
        let queued = sha("queued");
        let cached = sha("cached");
        let finished = sha("finished");
        let queued_path = fx.write_blob(BlobKind::Original, &queued, b"a", OLD);
        let cached_path = fx.write_blob(BlobKind::Original, &cached, b"b", OLD);
        let finished_path = fx.write_blob(BlobKind::Original, &finished, b"c", OLD);
        for sha256 in [&queued, &cached, &finished] {
            fx.uploaded(BlobKind::Original, sha256);
        }
        fx.insert_upload_job(&format!("local_original_{queued}"), "running");
        fx.insert_upload_job(&format!("local_original_{finished}"), "succeeded");
        fx.insert_cache_entry("tg_cached", &cached_path);

        let result = fx.sweeper.sweep().await.unwrap();

        assert_eq!((result.files_deleted, result.bytes_freed), (1, 1));
        assert!(queued_path.is_file());
        assert!(cached_path.is_file());
        assert!(!finished_path.exists());
    }

    #[tokio::test]
    async fn ignores_files_outside_the_layout() {
        let fx = fixture();
        let good = sha("good");
        fx.uploaded(BlobKind::Original, &good);
        fx.uploaded(BlobKind::Journal, &good);
        let shard = fx.root.join("original").join(&good[..2]).join(&good[2..4]);
        let other_shard = if &good[..2] == "00" { "11" } else { "00" };
        let upper = sha("upper");
        fx.uploaded(BlobKind::Original, &upper);
        let upper_shard = fx.root.join("original").join(&upper[..2]).join(&upper[2..4]);
        std::fs::create_dir_all(&shard).unwrap();
        let mut kept = vec![
            // Wrong shard for its name.
            fx.root.join("original").join(other_shard).join(other_shard).join(&good),
            // Uppercase, temporary and suffixed names. The uppercase one has its own digest: where names ignore case it
            // would be the same file as the symlink below.
            upper_shard.join(upper.to_ascii_uppercase()),
            shard.join(format!("{good}.part")),
            shard.join("tmp0123456789abcdef"),
            // Wrong depth.
            fx.root.join("original").join(&good[..2]).join(&good),
            fx.root.join("original").join(&good),
            // Kinds that are not swept, and unknown directories.
            fx.root.join("journal").join(&good[..2]).join(&good[2..4]).join(&good),
            fx.root.join("other").join(&good[..2]).join(&good[2..4]).join(&good),
        ];
        for path in &kept {
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, b"keep").unwrap();
            set_age(path, OLD);
        }
        // A directory where the blob should be.
        let dir_blob = fx.root.join("preview").join(&good[..2]).join(&good[2..4]).join(&good);
        std::fs::create_dir_all(&dir_blob).unwrap();
        fx.uploaded(BlobKind::Preview, &good);

        #[cfg(unix)]
        {
            let outside = fx._tmp.path().join("outside");
            std::fs::create_dir_all(&outside).unwrap();
            let target = outside.join("target");
            std::fs::write(&target, b"outside").unwrap();
            set_age(&target, OLD);
            // A symlinked blob, a symlinked shard and a symlinked kind directory.
            std::os::unix::fs::symlink(&target, shard.join(&good)).unwrap();
            let thumb = sha("thumb");
            fx.uploaded(BlobKind::Thumbnail, &thumb);
            let linked_shard = outside.join("shard");
            std::fs::create_dir_all(&linked_shard).unwrap();
            let behind_link = linked_shard.join(&thumb);
            std::fs::write(&behind_link, b"x").unwrap();
            set_age(&behind_link, OLD);
            let thumb_first = fx.root.join("thumbnail").join(&thumb[..2]);
            std::fs::create_dir_all(&thumb_first).unwrap();
            std::os::unix::fs::symlink(&linked_shard, thumb_first.join(&thumb[2..4])).unwrap();
            let pack = sha("pack");
            fx.uploaded(BlobKind::ThumbnailPack, &pack);
            let linked_kind = outside.join("kind");
            let pack_file = linked_kind.join(&pack[..2]).join(&pack[2..4]).join(&pack);
            std::fs::create_dir_all(pack_file.parent().unwrap()).unwrap();
            std::fs::write(&pack_file, b"x").unwrap();
            set_age(&pack_file, OLD);
            std::os::unix::fs::symlink(&linked_kind, fx.root.join("thumbnail_pack")).unwrap();
            kept.extend([target, behind_link, pack_file]);
        }

        assert_eq!(fx.sweeper.sweep().await.unwrap(), OrphanSweepResult::default());
        assert!(kept.iter().all(|path| path.is_file()));
        assert!(dir_blob.is_dir());
    }

    #[tokio::test]
    async fn missing_root_is_a_no_op() {
        let fx = fixture();
        let sweeper = LocalOrphanBlobSweeper::new(fx.db.clone(), fx.root.join("missing"));
        assert_eq!(sweeper.sweep().await.unwrap(), OrphanSweepResult::default());
    }

    #[tokio::test]
    async fn sweeps_more_than_one_batch() {
        let fx = fixture();
        let count = BATCH_SIZE + 3;
        for index in 0..count {
            let sha256 = sha(&format!("blob {index}"));
            fx.write_blob(BlobKind::Thumbnail, &sha256, b"12", OLD);
            fx.insert_ref(
                &format!("tg_{index}"),
                StorageBackend::Telegram,
                BlobKind::Thumbnail,
                &sha256,
                false,
            );
        }

        let result = fx.sweeper.sweep().await.unwrap();

        assert_eq!(result.files_deleted, count as i64);
        assert_eq!(result.bytes_freed, 2 * count as i64);
        assert_eq!(std::fs::read_dir(fx.root.join("thumbnail")).unwrap().count(), 0);
    }
}
