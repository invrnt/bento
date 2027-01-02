//! Deletes what a shared space that ended left on this device (`SpaceCleanupPort`, contract
//! `api/shared-spaces-contract.md`).
//!
//! Everything here is raw SQL in this adapter's own transactions: change capture never sees it, so nothing reaches
//! any outbox. Files go before the rows that name them, assets go in batches, and the space's sync state goes last,
//! so a purge cut short at any point finds its remaining work again.
//!
//! In `asset_embeddings`, `asset_embedding_chunks` and `asset_embedding_vec_rows`, `space_id` is an *embedding*
//! space: those rows are found by asset.

use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use async_trait::async_trait;
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde_json::Value;

use bento_domain::backup::{BackupFileState, SPACE_ENDED};
use bento_domain::errors::DomainError;
use bento_domain::ids::is_path_component;
use bento_domain::jobs::JobStatus;
use bento_domain::spaces::{SpaceState, is_shared_space_id};
use bento_domain::storage::{StorageBackend, UPLOADABLE_KINDS};
use bento_domain::sync_state::PENDING_INDEX_PREFIX;
use bento_ports::spaces::SpaceCleanupPort;

use crate::db::clock::SystemClock;
use crate::db::engine::Database;
use crate::search::sqlite_vec::{ROWS_TABLE, load_sqlite_vec, vec_table_name};
use crate::storage::cache::SQLiteBlobCache;
use crate::storage::{resolve_path, to_thread};
use crate::sync::records::{internal_error, run_blocking, session_scope, sql_error};

const LOGGER: &str = "bento.spaces.cleanup";
/// Assets (or blobs without an asset) per transaction.
const ASSET_BATCH: i64 = 200;
/// Rows of one table per transaction.
const ROW_BATCH: i64 = 5_000;

/// `?1` is a JSON array of ids.
const IN_IDS: &str = "IN (SELECT value FROM json_each(?1))";

/// Rows owned by an asset (column `asset_id`), besides its search vectors.
const ASSET_TABLES: &[&str] = &[
    "asset_fts",
    "asset_embedding_chunks",
    "asset_embeddings",
    "ocr_blocks",
    "pdf_pages",
    "asset_text",
    "asset_ocr_checks",
    "asset_sources",
    "playback_copies",
    "asset_dhashes",
    "asset_faces",
    "asset_pets",
    "face_labels",
    "face_groups",
    "thumbnails",
    "album_assets",
    "thumbnail_pack_entries",
    "upload_sessions",
];

/// Rows of other owners that only point at an asset: the pointer goes, the row stays.
const ASSET_POINTERS: &[(&str, &str)] = &[
    ("jobs", "asset_id"),
    ("inbox_items", "asset_id"),
    ("content_import_items", "asset_id"),
    ("takeout_import_items", "asset_id"),
    ("albums", "cover_asset_id"),
    ("assets", "replaced_by"),
];

/// What is left once assets, blobs and upload sessions are gone, children first (`?1` is the space).
/// `space_sync_state` is not here: it goes last. Neither are the backup sources of the space: they stay, paused, until
/// the person chooses where their files go now.
const SPACE_TABLES: &[(&str, &str)] = &[
    (
        "content_import_items",
        "import_id IN (SELECT id FROM content_imports WHERE space_id = ?1)",
    ),
    ("content_imports", "space_id = ?1"),
    (
        "album_assets",
        "album_id IN (SELECT id FROM albums WHERE space_id = ?1)",
    ),
    ("albums", "space_id = ?1"),
    (
        "manifest_events",
        "entity_type = 'folder' AND entity_id IN (SELECT id FROM folders WHERE space_id = ?1)",
    ),
    ("folders", "space_id = ?1"),
    (
        "thumbnail_pack_entries",
        "pack_id IN (SELECT id FROM thumbnail_packs WHERE space_id = ?1)",
    ),
    ("thumbnail_packs", "space_id = ?1"),
    ("sync_outbox", "space_id = ?1"),
    ("sync_field_clocks", "space_id = ?1"),
    ("sync_purged", "space_id = ?1"),
    ("sync_applied_batches", "space_id = ?1"),
    ("trash_seen", "space_id = ?1"),
    ("space_likes", "space_id = ?1"),
    ("space_comments", "space_id = ?1"),
    ("space_social_outbox", "space_id = ?1"),
    ("space_events", "space_id = ?1"),
    (
        "space_invite_requests",
        "invite_id IN (SELECT id FROM space_invites WHERE space_id = ?1)",
    ),
    ("space_invites", "space_id = ?1"),
    ("space_members", "space_id = ?1"),
];

/// Tables whose rows of a space make `needs_cleanup` true (every table with a library `space_id` but
/// `space_joins`, `backup_sources` and `backup_files`).
const MARKER_TABLES: &[&str] = &[
    "space_sync_state",
    "assets",
    "blob_refs",
    "folders",
    "albums",
    "thumbnail_packs",
    "upload_sessions",
    "content_imports",
    "sync_outbox",
    "sync_field_clocks",
    "sync_purged",
    "sync_applied_batches",
    "trash_seen",
    "space_likes",
    "space_comments",
    "space_social_outbox",
    "space_events",
    "space_invites",
    "space_members",
];

/// `SpaceCleanupPort` over the catalog and the data directory.
#[derive(Clone)]
pub struct SQLiteSpaceCleanup {
    db: Database,
    blobs: Arc<SQLiteBlobCache>,
    uploads_dir: PathBuf,
    stream_dir: PathBuf,
    /// Working directories with one folder per asset.
    asset_dirs: [PathBuf; 2],
}

impl std::fmt::Debug for SQLiteSpaceCleanup {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("SQLiteSpaceCleanup()")
    }
}

impl SQLiteSpaceCleanup {
    pub fn new(db: Database, data_dir: PathBuf) -> Self {
        let cache = data_dir.join("cache");
        Self {
            blobs: Arc::new(SQLiteBlobCache::new(db.clone(), Arc::new(SystemClock), &data_dir, 0)),
            uploads_dir: resolve_path(&data_dir.join("uploads")),
            stream_dir: resolve_path(&cache.join("stream")),
            asset_dirs: [
                resolve_path(&cache.join("media")),
                resolve_path(&cache.join("ocr").join("pdf-pages")),
            ],
            db,
        }
    }

    /// One batch of assets with everything they own; false when none is left.
    async fn purge_assets(&self, space_id: &str) -> Result<bool, DomainError> {
        let (space, this) = (space_id.to_owned(), self.clone());
        let batch = run_blocking(&self.db, move |db| {
            purge_session(db, &space, |conn| {
                let assets = strings(
                    conn,
                    "SELECT id FROM assets WHERE space_id = ?1 ORDER BY id LIMIT ?2",
                    params![space, ASSET_BATCH],
                )?;
                let ids = json_ids(&assets);
                let blobs = strings(
                    conn,
                    &format!("SELECT id FROM blob_refs WHERE asset_id {IN_IDS}"),
                    params![ids],
                )?;
                let mut batch = this.plan(conn, &space, assets, blobs)?;
                batch.paths.extend(existing(strings(
                    conn,
                    &format!("SELECT source_path FROM upload_sessions WHERE asset_id {IN_IDS}"),
                    params![ids],
                )?));
                Ok(batch)
            })
        })
        .await?;
        self.finish(space_id, batch).await
    }

    /// One batch of the blobs that belong to no asset (packs, leftovers); false when none is left.
    async fn purge_blobs(&self, space_id: &str) -> Result<bool, DomainError> {
        let (space, this) = (space_id.to_owned(), self.clone());
        let batch = run_blocking(&self.db, move |db| {
            purge_session(db, &space, |conn| {
                let blobs = strings(
                    conn,
                    "SELECT id FROM blob_refs WHERE space_id = ?1 ORDER BY id LIMIT ?2",
                    params![space, ASSET_BATCH],
                )?;
                let found = !blobs.is_empty();
                let mut batch = this.plan(conn, &space, Vec::new(), blobs)?;
                batch.more = found;
                Ok(batch)
            })
        })
        .await?;
        self.finish(space_id, batch).await
    }

    /// Hand the local blobs other spaces use to them, and list the files of the others.
    fn plan(
        &self,
        conn: &Connection,
        space_id: &str,
        assets: Vec<String>,
        mut blobs: Vec<String>,
    ) -> Result<Batch, DomainError> {
        let kept = rehome_shared_blobs(conn, space_id, &blobs)?;
        blobs.retain(|id| !kept.contains_key(id));
        let ids = json_ids(&blobs);
        let mut paths: Vec<PathBuf> = strings(
            conn,
            &format!("SELECT object_key FROM blob_refs WHERE backend = ?2 AND id {IN_IDS}"),
            params![ids, StorageBackend::Local.as_str()],
        )?
        .iter()
        .map(|key| self.uploads_dir.join(key))
        .collect();
        paths.extend(
            strings(
                conn,
                &format!("SELECT path FROM cache_entries WHERE blob_ref_id {IN_IDS}"),
                params![ids],
            )?
            .into_iter()
            .map(PathBuf::from),
        );
        // A download may have died before it was registered.
        paths.extend(blobs.iter().map(|id| self.blobs.path_for(id)));
        paths.retain(|path| path.is_file());
        Ok(Batch {
            more: !assets.is_empty(),
            assets,
            blobs,
            paths,
        })
    }

    /// Delete the files of a batch, then its rows.
    async fn finish(&self, space_id: &str, batch: Batch) -> Result<bool, DomainError> {
        if !batch.more {
            return Ok(false);
        }
        for path in &batch.paths {
            // Leaves alone what is outside the managed directories or still used by a row of another space.
            self.blobs.release_local_copy(path, &batch.blobs).await?;
        }
        let mut directories = Vec::new();
        directories.extend(batch.blobs.iter().filter_map(|id| child(&self.stream_dir, id)));
        for root in &self.asset_dirs {
            directories.extend(batch.assets.iter().filter_map(|id| child(root, id)));
        }
        to_thread(move || directories.iter().try_for_each(|path| remove_directory(path))).await??;
        let space = space_id.to_owned();
        run_blocking(&self.db, move |db| {
            purge_session(db, &space, |conn| {
                delete_blob_rows(conn, &batch.blobs)?;
                delete_asset_rows(conn, &space, &batch.assets)
            })
        })
        .await?;
        Ok(true)
    }

    /// The space's own directories of local blobs, with whatever a crash left there without a row.
    async fn purge_blob_directories(&self, space_id: &str) -> Result<(), DomainError> {
        let blobs = self.uploads_dir.join("blobs");
        let directories: Vec<PathBuf> = UPLOADABLE_KINDS
            .iter()
            .filter_map(|kind| child(&blobs.join(kind.as_str()), space_id))
            .collect();
        to_thread(move || directories.iter().try_for_each(|directory| remove_directory(directory))).await?
    }

    /// Upload sessions without an asset, and the managed copies they read from.
    async fn purge_upload_sessions(&self, space_id: &str) -> Result<(), DomainError> {
        let space = space_id.to_owned();
        let paths = run_blocking(&self.db, move |db| {
            session_scope(db, |conn| {
                ensure_ended(conn, &space)?;
                strings(
                    conn,
                    "SELECT DISTINCT source_path FROM upload_sessions WHERE space_id = ?1",
                    params![space],
                )
                .map(existing)
            })
        })
        .await?;
        for path in &paths {
            self.blobs.release_local_copy(path, &[]).await?;
        }
        self.delete_rows(space_id, "upload_sessions", "space_id = ?1").await
    }

    /// `DELETE FROM table WHERE condition` in bounded transactions (`?1` is the space).
    async fn delete_rows(
        &self,
        space_id: &str,
        table: &'static str,
        condition: &'static str,
    ) -> Result<(), DomainError> {
        let space = space_id.to_owned();
        run_blocking(&self.db, move |db| {
            let sql =
                format!("DELETE FROM {table} WHERE rowid IN (SELECT rowid FROM {table} WHERE {condition} LIMIT ?2)");
            loop {
                let deleted = session_scope(db, |conn| {
                    ensure_ended(conn, &space)?;
                    conn.execute(&sql, params![space, ROW_BATCH]).map_err(sql_error)
                })?;
                if deleted == 0 {
                    return Ok(());
                }
            }
        })
        .await
    }

    /// Index journals of the space: what they name leaves the search index with them.
    async fn purge_journals(&self, space_id: &str) -> Result<(), DomainError> {
        let space = space_id.to_owned();
        run_blocking(&self.db, move |db| {
            loop {
                let found = purge_session(db, &space, |conn| {
                    let prefix = journal_prefix(&space);
                    let journal: Option<(String, String)> = conn
                        .query_row(
                            "SELECT key, value FROM sync_state WHERE substr(key, 1, length(?1)) = ?1 LIMIT 1",
                            params![prefix],
                            |row| Ok((row.get(0)?, row.get(1)?)),
                        )
                        .optional()
                        .map_err(sql_error)?;
                    let Some((key, value)) = journal else {
                        return Ok(false);
                    };
                    // Ids another space owns are not this journal's to remove.
                    let gone = strings(
                        conn,
                        "SELECT value FROM json_each(?1) WHERE value NOT IN (SELECT id FROM assets)",
                        params![json_ids(&journal_assets(&value))],
                    )?;
                    delete_vectors(conn, &gone)?;
                    conn.execute(
                        &format!("DELETE FROM asset_fts WHERE asset_id {IN_IDS}"),
                        params![json_ids(&gone)],
                    )
                    .map_err(sql_error)?;
                    conn.execute("DELETE FROM sync_state WHERE key = ?1", params![key])
                        .map_err(sql_error)?;
                    Ok(true)
                })?;
                if !found {
                    return Ok(());
                }
            }
        })
        .await
    }
}

/// The rows and files one pass deletes.
struct Batch {
    more: bool,
    assets: Vec<String>,
    blobs: Vec<String>,
    paths: Vec<PathBuf>,
}

fn refused(space_id: &str) -> DomainError {
    DomainError::validation_failed(
        "Only a shared space that ended can be deleted from this device",
        bento_domain::details! {"space_id" => space_id},
    )
}

/// A shared space that is not mounted (its row may be gone). Checked in every transaction: the space may be joined
/// again while its leftovers go.
fn ensure_ended(conn: &Connection, space_id: &str) -> Result<(), DomainError> {
    if !is_shared_space_id(space_id) {
        return Err(refused(space_id));
    }
    let state: Option<String> = conn
        .query_row("SELECT state FROM spaces WHERE id = ?1", params![space_id], |row| {
            row.get(0)
        })
        .optional()
        .map_err(sql_error)?;
    let ended = match state {
        None => true,
        Some(text) => matches!(
            text.parse::<SpaceState>(),
            Ok(SpaceState::Left | SpaceState::Removed | SpaceState::Closed)
        ),
    };
    if ended { Ok(()) } else { Err(refused(space_id)) }
}

/// One IMMEDIATE transaction with foreign keys off: `thumbnails.blob_ref_id` has no index, so `ON DELETE SET NULL`
/// would scan the thumbnails once per deleted blob. The statements below clear every reference themselves.
fn purge_session<T>(
    db: &Database,
    space_id: &str,
    f: impl FnOnce(&Connection) -> Result<T, DomainError>,
) -> Result<T, DomainError> {
    let mut connection = db.acquire().map_err(DomainError::from)?;
    connection.execute_batch("PRAGMA foreign_keys=OFF").map_err(sql_error)?;
    let result = (|| {
        let transaction = connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sql_error)?;
        ensure_ended(&transaction, space_id)?;
        let value = f(&transaction)?;
        transaction.commit().map_err(sql_error)?;
        Ok(value)
    })();
    if let Err(err) = connection.execute_batch("PRAGMA foreign_keys=ON") {
        tracing::warn!(target: LOGGER, "Could not turn foreign keys back on after a space purge: {err}");
    }
    result
}

fn strings(conn: &Connection, sql: &str, values: impl rusqlite::Params) -> Result<Vec<String>, DomainError> {
    let mut statement = conn.prepare(sql).map_err(sql_error)?;
    let rows = statement
        .query_map(values, |row| row.get::<_, String>(0))
        .map_err(sql_error)?;
    rows.collect::<Result<Vec<_>, _>>().map_err(sql_error)
}

fn json_ids(ids: &[String]) -> String {
    Value::from(ids.to_vec()).to_string()
}

fn existing(paths: Vec<String>) -> Vec<PathBuf> {
    paths
        .into_iter()
        .map(PathBuf::from)
        .filter(|path| path.is_file())
        .collect()
}

fn journal_prefix(space_id: &str) -> String {
    format!("{PENDING_INDEX_PREFIX}{space_id}/")
}

/// Asset ids named by an index journal (`{"index": {id: ...}, "purged": [id]}`); none when it does not parse.
fn journal_assets(value: &str) -> Vec<String> {
    let Ok(journal) = serde_json::from_str::<Value>(value) else {
        return Vec::new();
    };
    let mut ids: Vec<String> = Vec::new();
    if let Some(index) = journal.get("index").and_then(Value::as_object) {
        ids.extend(index.keys().cloned());
    }
    if let Some(purged) = journal.get("purged").and_then(Value::as_array) {
        ids.extend(purged.iter().filter_map(Value::as_str).map(str::to_owned));
    }
    ids
}

/// A local blob belongs to the space its id names. Ids without one (`local_<kind>_<sha256>`) are the personal space's,
/// but rows from before shared spaces had ids of their own may serve assets of several: those another space still needs
/// become its own. Returns them by id.
fn rehome_shared_blobs(
    conn: &Connection,
    space_id: &str,
    blobs: &[String],
) -> Result<BTreeMap<String, (String, String)>, DomainError> {
    let mut local = strings(
        conn,
        &format!("SELECT id FROM blob_refs WHERE backend = ?2 AND id {IN_IDS}"),
        params![json_ids(blobs), StorageBackend::Local.as_str()],
    )?;
    local.retain(|id| !id.contains(space_id));
    let mut owners = BTreeMap::new();
    if local.is_empty() {
        return Ok(owners);
    }
    let sql = format!(
        "SELECT b.id, a.id, a.space_id FROM blob_refs b JOIN assets a ON a.id = b.asset_id \
         WHERE b.id {IN_IDS} AND a.space_id <> ?2 \
         UNION ALL \
         SELECT t.blob_ref_id, a.id, a.space_id FROM thumbnails t JOIN assets a ON a.id = t.asset_id \
         WHERE t.blob_ref_id {IN_IDS} AND a.space_id <> ?2 \
         UNION ALL \
         SELECT b.id, a.id, a.space_id FROM blob_refs b JOIN assets a ON a.sha256 = b.sha256 \
         WHERE b.id {IN_IDS} AND b.kind = 'original' AND a.space_id <> ?2 AND NOT EXISTS \
         (SELECT 1 FROM blob_refs o WHERE o.asset_id = a.id AND o.kind = 'original' AND o.id <> b.id)"
    );
    let mut statement = conn.prepare(&sql).map_err(sql_error)?;
    let rows = statement
        .query_map(params![json_ids(&local), space_id], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
            ))
        })
        .map_err(sql_error)?;
    for row in rows {
        let (blob, asset, space) = row.map_err(sql_error)?;
        owners.entry(blob).or_insert((asset, space));
    }
    for (blob, (asset, space)) in &owners {
        conn.execute(
            "UPDATE blob_refs SET asset_id = ?1, space_id = ?2 WHERE id = ?3",
            params![asset, space, blob],
        )
        .map_err(sql_error)?;
    }
    Ok(owners)
}

fn delete_blob_rows(conn: &Connection, blobs: &[String]) -> Result<(), DomainError> {
    if blobs.is_empty() {
        return Ok(());
    }
    let ids = json_ids(blobs);
    for sql in [
        format!("DELETE FROM cache_entries WHERE blob_ref_id {IN_IDS}"),
        format!("DELETE FROM blob_parts WHERE blob_ref_id {IN_IDS}"),
        format!("UPDATE thumbnails SET blob_ref_id = NULL WHERE blob_ref_id {IN_IDS}"),
        format!("UPDATE thumbnail_packs SET blob_ref_id = NULL WHERE blob_ref_id {IN_IDS}"),
        format!("DELETE FROM manifest_events WHERE entity_type = 'blob' AND entity_id {IN_IDS}"),
        format!("DELETE FROM blob_refs WHERE id {IN_IDS}"),
    ] {
        conn.execute(&sql, params![ids]).map_err(sql_error)?;
    }
    Ok(())
}

fn delete_asset_rows(conn: &Connection, space_id: &str, assets: &[String]) -> Result<(), DomainError> {
    if assets.is_empty() {
        return Ok(());
    }
    let ids = json_ids(assets);
    delete_vectors(conn, assets)?;
    for table in ASSET_TABLES {
        conn.execute(&format!("DELETE FROM {table} WHERE asset_id {IN_IDS}"), params![ids])
            .map_err(sql_error)?;
    }
    conn.execute(
        &format!("DELETE FROM jobs WHERE status <> ?2 AND asset_id {IN_IDS}"),
        params![ids, JobStatus::Running.as_str()],
    )
    .map_err(sql_error)?;
    release_backup_files(conn, &ids)?;
    for (table, column) in ASSET_POINTERS {
        conn.execute(
            &format!("UPDATE {table} SET {column} = NULL WHERE {column} {IN_IDS}"),
            params![ids],
        )
        .map_err(sql_error)?;
    }
    conn.execute(
        &format!("DELETE FROM manifest_events WHERE entity_type = 'asset' AND entity_id {IN_IDS}"),
        params![ids],
    )
    .map_err(sql_error)?;
    // A blob stored since the batch was planned: `purge_blobs` finds it by space.
    conn.execute(
        &format!("UPDATE blob_refs SET asset_id = NULL, space_id = ?2 WHERE asset_id {IN_IDS}"),
        params![ids, space_id],
    )
    .map_err(sql_error)?;
    conn.execute(&format!("DELETE FROM assets WHERE id {IN_IDS}"), params![ids])
        .map_err(sql_error)?;
    Ok(())
}

/// The copies of these backed-up files are gone. Only a source that goes to the personal space sends them there by
/// itself: another shared space was not chosen for them, so they wait for an explicit choice (`space_ended`). What
/// somebody had deleted stays deleted, and a freed original stays freed.
fn release_backup_files(conn: &Connection, ids: &str) -> Result<(), DomainError> {
    let trashed = "EXISTS (SELECT 1 FROM assets a WHERE a.id = backup_files.asset_id AND a.deleted_at IS NOT NULL)";
    conn.execute(
        &format!(
            "UPDATE backup_files SET \
             state = CASE WHEN state <> ?2 THEN state WHEN {GOES_HOME} AND NOT {trashed} THEN ?3 ELSE ?4 END, \
             error_code = CASE WHEN state <> ?2 THEN error_code WHEN {GOES_HOME} OR {trashed} THEN NULL ELSE ?5 END, \
             pinned = CASE WHEN state = ?2 AND {GOES_HOME} THEN 1 ELSE pinned END, \
             space_id = CASE WHEN state = ?2 AND {GOES_HOME} THEN NULL ELSE space_id END, \
             asset_id = NULL WHERE asset_id {IN_IDS}"
        ),
        params![
            ids,
            BackupFileState::Done.as_str(),
            BackupFileState::Pending.as_str(),
            BackupFileState::Skipped.as_str(),
            SPACE_ENDED
        ],
    )
    .map_err(sql_error)?;
    Ok(())
}

/// Files that had no copy in the space yet: the ones waiting to go there follow the same rule, and what the source
/// skips on purpose stays skipped.
fn hand_over_waiting_files(conn: &Connection, space_id: &str) -> Result<(), DomainError> {
    let waiting = "(state <> ?4 OR coalesce(error_code, '') = ?5)";
    conn.execute(
        &format!(
            "UPDATE backup_files SET \
             state = CASE WHEN NOT {waiting} THEN state WHEN {GOES_HOME} THEN ?3 ELSE ?4 END, \
             error_code = CASE WHEN NOT {waiting} THEN error_code WHEN {GOES_HOME} THEN NULL ELSE ?5 END, \
             pinned = CASE WHEN {waiting} AND {GOES_HOME} THEN 1 ELSE pinned END, \
             space_id = CASE WHEN {GOES_HOME} THEN NULL ELSE space_id END \
             WHERE space_id = ?1 AND state NOT IN (?2, ?6)"
        ),
        params![
            space_id,
            BackupFileState::Done.as_str(),
            BackupFileState::Pending.as_str(),
            BackupFileState::Skipped.as_str(),
            SPACE_ENDED,
            BackupFileState::Freed.as_str()
        ],
    )
    .map_err(sql_error)?;
    Ok(())
}

/// The source of a backup file goes to the personal space.
const GOES_HOME: &str =
    "coalesce((SELECT s.space_id = 'personal' FROM backup_sources s WHERE s.id = backup_files.source_id), 0)";

/// Rows of the vector search tables, which exist only once smart search has run.
fn delete_vectors(conn: &Connection, assets: &[String]) -> Result<(), DomainError> {
    if assets.is_empty() || !table_exists(conn, ROWS_TABLE)? {
        return Ok(());
    }
    let ids = json_ids(assets);
    let embedding_spaces = strings(
        conn,
        &format!("SELECT DISTINCT space_id FROM {ROWS_TABLE} WHERE asset_id {IN_IDS}"),
        params![ids],
    )?;
    for embedding_space in embedding_spaces {
        let table = vec_table_name(&embedding_space);
        // Without the extension the table goes stale; it is rebuilt from the chunks on its next use.
        if !table_exists(conn, &table)? || !load_sqlite_vec(conn) {
            continue;
        }
        let rowids: Vec<i64> = {
            let mut statement = conn
                .prepare(&format!(
                    "SELECT rowid FROM {ROWS_TABLE} WHERE space_id = ?2 AND asset_id {IN_IDS}"
                ))
                .map_err(sql_error)?;
            let rows = statement
                .query_map(params![ids, embedding_space], |row| row.get(0))
                .map_err(sql_error)?;
            rows.collect::<Result<Vec<_>, _>>().map_err(sql_error)?
        };
        for rowid in rowids {
            conn.execute(&format!("DELETE FROM {table} WHERE rowid = ?1"), params![rowid])
                .map_err(sql_error)?;
        }
    }
    conn.execute(
        &format!("DELETE FROM {ROWS_TABLE} WHERE asset_id {IN_IDS}"),
        params![ids],
    )
    .map_err(sql_error)?;
    Ok(())
}

fn table_exists(conn: &Connection, name: &str) -> Result<bool, DomainError> {
    exists(
        conn,
        "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?1",
        name,
    )
}

fn exists(conn: &Connection, sql: &str, value: &str) -> Result<bool, DomainError> {
    conn.query_row(&format!("SELECT EXISTS ({sql})"), params![value], |row| row.get(0))
        .map_err(sql_error)
}

/// `root/<id>` when `id` is one plain path component (and not `cache/media/playback`, shared by every asset).
fn child(root: &Path, id: &str) -> Option<PathBuf> {
    is_path_component(id).then(|| root.join(id))
}

fn remove_directory(path: &Path) -> Result<(), DomainError> {
    match std::fs::remove_dir_all(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        // The path is not in the message: it names an item.
        Err(error) => Err(internal_error(format!(
            "A cached file of the space could not be deleted: {}",
            error.kind()
        ))),
    }
}

/// `payload.key` of a row with a JSON `payload`; NULL when it does not parse.
macro_rules! payload {
    ($key:literal) => {
        concat!(
            "CASE WHEN json_valid(payload) THEN json_extract(payload, '$.",
            $key,
            "') END"
        )
    };
}

/// Jobs of the space but the ones that run its cleanup or are running now (they end on their own).
const SPACE_JOBS: &str = concat!(
    "type <> 'space_unmount' AND status <> 'running' AND (asset_id IN (SELECT id FROM assets WHERE space_id = ?1) OR ",
    payload!("space_id"),
    " = ?1 OR (asset_id IS NULL AND (",
    payload!("blob_id"),
    " IN (SELECT id FROM blob_refs WHERE space_id = ?1))))"
);

/// Journal events that name one of the space's assets in their payload.
const SPACE_EVENTS: &str = concat!(payload!("asset_id"), " IN (SELECT id FROM assets WHERE space_id = ?1)");

const PENDING_UPLOADS: &str = "SELECT COUNT(*) FROM assets a WHERE a.space_id = ?1 AND a.deleted_at IS NULL \
     AND EXISTS (SELECT 1 FROM blob_refs b WHERE b.asset_id = a.id AND b.kind = 'original' AND b.backend = 'local') \
     AND NOT EXISTS (SELECT 1 FROM blob_refs b WHERE b.asset_id = a.id AND b.kind = 'original' \
     AND b.backend = 'telegram')";

const REMAINING_JOBS: &str = concat!(
    "SELECT 1 FROM jobs WHERE type <> 'space_unmount' AND status <> 'running' AND ",
    payload!("space_id"),
    " = ?1"
);

#[async_trait]
impl SpaceCleanupPort for SQLiteSpaceCleanup {
    async fn needs_cleanup(&self, space_id: &str) -> Result<bool, DomainError> {
        if !is_shared_space_id(space_id) {
            return Ok(false);
        }
        let space = space_id.to_owned();
        run_blocking(&self.db, move |db| {
            db.with_conn(|conn| Ok(has_leftovers(conn, &space)))
                .map_err(DomainError::from)?
        })
        .await
    }

    async fn pending_uploads(&self, space_id: &str) -> Result<i64, DomainError> {
        let space = space_id.to_owned();
        run_blocking(&self.db, move |db| {
            db.with_conn(|conn| {
                Ok(conn
                    .query_row(PENDING_UPLOADS, params![space], |row| row.get(0))
                    .map_err(sql_error))
            })
            .map_err(DomainError::from)?
        })
        .await
    }

    async fn purge(&self, space_id: &str) -> Result<(), DomainError> {
        let space = space_id.to_owned();
        run_blocking(&self.db, move |db| session_scope(db, |conn| ensure_ended(conn, &space))).await?;
        self.delete_rows(space_id, "jobs", SPACE_JOBS).await?;
        self.delete_rows(space_id, "manifest_events", SPACE_EVENTS).await?;
        while self.purge_assets(space_id).await? {}
        while self.purge_blobs(space_id).await? {}
        let ended = space_id.to_owned();
        run_blocking(&self.db, move |db| {
            purge_session(db, &ended, |conn| hand_over_waiting_files(conn, &ended))
        })
        .await?;
        self.purge_blob_directories(space_id).await?;
        self.purge_upload_sessions(space_id).await?;
        self.purge_journals(space_id).await?;
        for (table, condition) in SPACE_TABLES {
            self.delete_rows(space_id, table, condition).await?;
        }
        self.delete_rows(space_id, "space_sync_state", "space_id = ?1").await
    }
}

fn has_leftovers(conn: &Connection, space_id: &str) -> Result<bool, DomainError> {
    for table in MARKER_TABLES {
        if exists(conn, &format!("SELECT 1 FROM {table} WHERE space_id = ?1"), space_id)? {
            return Ok(true);
        }
    }
    let journals = "SELECT 1 FROM sync_state WHERE substr(key, 1, length(?1)) = ?1";
    Ok(exists(conn, journals, &journal_prefix(space_id))? || exists(conn, REMAINING_JOBS, space_id)?)
}

#[cfg(test)]
mod constants {
    use bento_domain::jobs::JobType;

    use super::*;

    #[test]
    fn literals_match_the_domain() {
        assert!(SPACE_JOBS.contains(&format!("'{}'", JobType::SpaceUnmount.as_str())));
        assert!(SPACE_JOBS.contains(&format!("'{}'", JobStatus::Running.as_str())));
        assert!(REMAINING_JOBS.contains(&format!("'{}'", JobType::SpaceUnmount.as_str())));
    }

    #[test]
    fn only_plain_ids_name_a_directory() {
        let root = Path::new("/data/cache/media");
        assert_eq!(child(root, "asset_1"), Some(root.join("asset_1")));
        for id in ["", ".", "..", "../x", "a/b", "a\\b", ".hidden", "playback"] {
            assert!(child(root, id).is_none(), "{id}");
        }
    }
}
