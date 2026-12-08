//! Port of `bento/adapters/sync/capture.py`.
//!
//! Change capture for synced tables (architecture § Change capture). Python hooked SQLAlchemy's `before_flush`;
//! the Rust adapters write SQL directly, so capture works at the connection level instead:
//!
//! * [`ChangeCapture::install`] creates per-connection `TEMP` triggers on every tracked table (and `blob_parts`).
//!   They record which rows a transaction touched (`sync_capture_touched`), the first pre-transaction image of every
//!   updated or deleted row (`sync_capture_old_<table>`), and the blob refs whose parts changed.
//! * [`ChangeCapture::before_commit`] (called by the database layer right before it commits a transaction) diffs
//!   each touched row's pre-transaction image against its current state and adds outbox rows, field clocks, and the
//!   advanced HLC to the same transaction, then clears the log.
//!
//! Semantics follow Python: inserts are full upserts, updates carry the changed synced fields (plus identity
//! fields), deletes are purges (album items: `removed: true` upserts), local-only blob refs and thumbnails backed by
//! local blobs are never published, a blob ref that becomes remote is sent in full, and parts-only changes send
//! `{parts, asset_id, kind}`. Connections that apply remote ops suppress the triggers ([`without_capture`], the
//! `sync_apply` flag), and nothing is captured until the vault is ready on this device (`sync_state["capture"]`).
//!
//! Differences with the ORM version: changes are netted per transaction (Python could emit one op per flush), and
//! rows changed by foreign-key actions (`ON DELETE CASCADE / SET NULL`) are captured too.
//!
//! Every op goes to the outbox of its row's space (architecture/shared-spaces.md § Sync engine): the row's own
//! `space_id`, or its parent's for album items (album), thumbnails and asset sources (asset); devices are personal.
//! Ops of spaces this device does not capture are dropped.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};

use once_cell::sync::Lazy;
use rusqlite::types::Value as SqlValue;
use rusqlite::{Connection, OptionalExtension};
use serde_json::{Map, Value};

use bento_domain::errors::DomainError;
use bento_domain::spaces::PERSONAL_SPACE_ID;
use bento_domain::sync::{SyncEntity, SyncOpKind};

use super::mapping::{
    ASSET_SOURCE, BLOB_PARTS_TABLE, PARTS_FIELD, REMOVED_FIELD, Row, TELEGRAM_BACKEND, TRACKED_MODELS, TrackedModel,
    by_table, col, col_text, fetch_row, load_pack_asset_ids, load_parts, model_fields, order, parts_to_wire,
    query_rows, row_fields, same_value, table_exists, to_wire,
};
use super::records::{CaptureConfig, Now, NowMs, OpWriter, load_capture_config, sql_error, system_now_fn, system_now_ms_fn};

const LOGGER: &str = "bento.sync.capture";

/// Flag of connections applying remote ops; they are never captured (see [`without_capture`]).
pub const SYNC_APPLY: &str = "sync_apply";

const TOUCHED_TABLE: &str = "sync_capture_touched";
const PARTS_LOG_TABLE: &str = "sync_capture_parts";
const OFF_TABLE: &str = "sync_capture_off";
const SHADOW_PREFIX: &str = "sync_capture_old_";
const SHADOW_KEY: &str = "_capture_key";

static CAPTURE_ENABLED: AtomicBool = AtomicBool::new(false);
static DEFAULT_CAPTURE: Lazy<ChangeCapture> = Lazy::new(ChangeCapture::default);

/// Child entities without a `space_id` column → (parent table, synced field holding the parent id).
fn parent_of(tracked: &TrackedModel) -> Option<(&'static str, &'static str)> {
    match tracked.entity {
        SyncEntity::AlbumItem => Some(("albums", "album_id")),
        SyncEntity::Thumbnail | SyncEntity::AssetSource => Some(("assets", "asset_id")),
        _ => None,
    }
}

fn shadow_table(table: &str) -> String {
    format!("{SHADOW_PREFIX}{table}")
}

/// SQL expression of a row's entity key (`entity_key`) from `NEW`/`OLD`.
fn key_expression(tracked: &TrackedModel, alias: &str) -> String {
    if tracked.key_fields.is_empty() {
        return format!("CAST({alias}.id AS TEXT)");
    }
    tracked
        .key_columns()
        .iter()
        .map(|column| format!("coalesce(CAST({alias}.{column} AS TEXT), 'None')"))
        .collect::<Vec<_>>()
        .join(" || ':' || ")
}

#[derive(Debug, Clone)]
struct Planned {
    tracked: &'static TrackedModel,
    key: String,
    kind: SyncOpKind,
    fields: Map<String, Value>,
    /// The row's own space; None for child rows, whose space is their parent's (`parent_id`), else personal.
    space_id: Option<String>,
    parent_id: Option<String>,
}

#[derive(Debug)]
struct Touched {
    table: String,
    key: String,
    existed: bool,
    deleted: bool,
}

/// Change capture with an injectable clock.
#[derive(Clone)]
pub struct ChangeCapture {
    now_ms: NowMs,
    now: Now,
}

impl Default for ChangeCapture {
    fn default() -> Self {
        Self { now_ms: system_now_ms_fn(), now: system_now_fn() }
    }
}

impl ChangeCapture {
    pub fn new(now_ms: NowMs, now: Now) -> Self {
        Self { now_ms, now }
    }

    /// Install the capture triggers on one connection (idempotent). Tables missing from the schema are skipped,
    /// so call it after the schema is created or upgraded.
    pub fn install(&self, conn: &Connection) -> Result<(), DomainError> {
        conn.execute_batch(&format!(
            "CREATE TEMP TABLE IF NOT EXISTS {TOUCHED_TABLE} (\
                tbl TEXT NOT NULL, key TEXT NOT NULL, existed INTEGER NOT NULL, deleted INTEGER NOT NULL DEFAULT 0, \
                PRIMARY KEY (tbl, key));\
             CREATE TEMP TABLE IF NOT EXISTS {PARTS_LOG_TABLE} (blob_id TEXT PRIMARY KEY);\
             CREATE TEMP TABLE IF NOT EXISTS {OFF_TABLE} (flag INTEGER);"
        ))
        .map_err(sql_error)?;
        let guard = format!("WHEN NOT EXISTS (SELECT 1 FROM {OFF_TABLE})");
        for tracked in TRACKED_MODELS {
            let table = tracked.table;
            if !table_exists(conn, table)? {
                continue;
            }
            let columns = table_columns(conn, table)?;
            let shadow = shadow_table(table);
            let column_list = columns.join(", ");
            let old_values = columns.iter().map(|column| format!("OLD.{column}")).collect::<Vec<_>>().join(", ");
            let new_key = key_expression(tracked, "NEW");
            let old_key = key_expression(tracked, "OLD");
            let snapshot = format!(
                "INSERT OR IGNORE INTO {shadow} ({column_list}, {SHADOW_KEY}) VALUES ({old_values}, {old_key});"
            );
            conn.execute_batch(&format!(
                "CREATE TEMP TABLE IF NOT EXISTS {shadow} AS SELECT *, '' AS {SHADOW_KEY} FROM main.{table} WHERE 0;\
                 CREATE UNIQUE INDEX IF NOT EXISTS temp.{shadow}_key ON {shadow} ({SHADOW_KEY});\
                 CREATE TEMP TRIGGER IF NOT EXISTS sync_capture_{table}_insert AFTER INSERT ON main.{table} {guard} \
                 BEGIN \
                   INSERT OR IGNORE INTO {TOUCHED_TABLE} (tbl, key, existed, deleted) VALUES ('{table}', {new_key}, 0, 0); \
                 END;\
                 CREATE TEMP TRIGGER IF NOT EXISTS sync_capture_{table}_update AFTER UPDATE ON main.{table} {guard} \
                 BEGIN \
                   {snapshot} \
                   INSERT OR IGNORE INTO {TOUCHED_TABLE} (tbl, key, existed, deleted) VALUES ('{table}', {old_key}, 1, 0); \
                   INSERT OR IGNORE INTO {TOUCHED_TABLE} (tbl, key, existed, deleted) VALUES ('{table}', {new_key}, 0, 0); \
                 END;\
                 CREATE TEMP TRIGGER IF NOT EXISTS sync_capture_{table}_delete AFTER DELETE ON main.{table} {guard} \
                 BEGIN \
                   {snapshot} \
                   INSERT OR IGNORE INTO {TOUCHED_TABLE} (tbl, key, existed, deleted) VALUES ('{table}', {old_key}, 1, 1); \
                   UPDATE {TOUCHED_TABLE} SET deleted = 1 WHERE tbl = '{table}' AND key = {old_key}; \
                 END;"
            ))
            .map_err(sql_error)?;
        }
        if table_exists(conn, BLOB_PARTS_TABLE)? {
            conn.execute_batch(&format!(
                "CREATE TEMP TRIGGER IF NOT EXISTS sync_capture_blob_parts_insert AFTER INSERT ON main.{BLOB_PARTS_TABLE} {guard} \
                 BEGIN INSERT OR IGNORE INTO {PARTS_LOG_TABLE} (blob_id) VALUES (NEW.blob_ref_id); END;\
                 CREATE TEMP TRIGGER IF NOT EXISTS sync_capture_blob_parts_update AFTER UPDATE ON main.{BLOB_PARTS_TABLE} {guard} \
                 BEGIN \
                   INSERT OR IGNORE INTO {PARTS_LOG_TABLE} (blob_id) VALUES (OLD.blob_ref_id); \
                   INSERT OR IGNORE INTO {PARTS_LOG_TABLE} (blob_id) VALUES (NEW.blob_ref_id); \
                 END;\
                 CREATE TEMP TRIGGER IF NOT EXISTS sync_capture_blob_parts_delete AFTER DELETE ON main.{BLOB_PARTS_TABLE} {guard} \
                 BEGIN INSERT OR IGNORE INTO {PARTS_LOG_TABLE} (blob_id) VALUES (OLD.blob_ref_id); END;"
            ))
            .map_err(sql_error)?;
        }
        Ok(())
    }

    /// Turn the changes logged in the current transaction into outbox ops (same transaction), then clear the log.
    /// A no-op on connections without capture installed.
    pub fn before_commit(&self, conn: &Connection) -> Result<(), DomainError> {
        if !is_capture_installed(conn)? {
            return Ok(());
        }
        let touched = load_touched(conn)?;
        let parts_touched = load_parts_touched(conn)?;
        if touched.is_empty() && parts_touched.is_empty() {
            return Ok(());
        }
        let config = load_capture_config(conn)?;
        let Some(config) = config else {
            self.reset(conn)?;
            return Ok(());
        };
        let planned = plan(conn, &touched, &parts_touched)?;
        let routed = resolve_spaces(conn, planned)?;
        self.reset(conn)?;
        let captured = captured_spaces(Some(&config));
        let mut routed: Vec<(String, Planned)> =
            routed.into_iter().filter(|(space_id, _)| captured.contains(space_id.as_str())).collect();
        if routed.is_empty() {
            return Ok(());
        }
        routed.sort_by_key(|(_, item)| order(&item.tracked.entity));
        let mut writer = OpWriter::new(conn, config, self.now_ms.clone(), self.now.clone());
        for (space_id, item) in routed {
            writer.emit(item.tracked.entity.clone(), &item.key, item.kind, item.fields, &space_id)?;
        }
        Ok(())
    }

    /// Drop the logged changes (after a commit or a rollback).
    pub fn reset(&self, conn: &Connection) -> Result<(), DomainError> {
        if !is_capture_installed(conn)? {
            return Ok(());
        }
        conn.execute(&format!("DELETE FROM {TOUCHED_TABLE}"), []).map_err(sql_error)?;
        conn.execute(&format!("DELETE FROM {PARTS_LOG_TABLE}"), []).map_err(sql_error)?;
        for shadow in shadow_tables(conn)? {
            conn.execute(&format!("DELETE FROM temp.{shadow}"), []).map_err(sql_error)?;
        }
        Ok(())
    }
}

/// Install capture on one connection with the system clock (idempotent per connection).
pub fn install_change_capture(conn: &Connection) -> Result<(), DomainError> {
    DEFAULT_CAPTURE.install(conn)
}

/// [`ChangeCapture::before_commit`] with the system clock; the database layer calls it before every commit.
pub fn capture_before_commit(conn: &Connection) -> Result<(), DomainError> {
    DEFAULT_CAPTURE.before_commit(conn)
}

/// Process-wide switch used by the API and worker composition: every database connection opened afterwards gets
/// change capture when the storage backend can sync (`telegram`/`fake`).
pub fn configure_change_capture(enabled: bool) {
    CAPTURE_ENABLED.store(enabled, Ordering::SeqCst);
}

pub fn change_capture_enabled() -> bool {
    CAPTURE_ENABLED.load(Ordering::SeqCst)
}

/// Connection-open hook for the database layer: installs capture when [`configure_change_capture`] enabled it.
pub fn on_connection_open(conn: &Connection) -> Result<(), DomainError> {
    if change_capture_enabled() { install_change_capture(conn) } else { Ok(()) }
}

pub fn is_capture_installed(conn: &Connection) -> Result<bool, DomainError> {
    conn.query_row("SELECT 1 FROM sqlite_temp_master WHERE type = 'table' AND name = ?", [TOUCHED_TABLE], |_| Ok(()))
        .optional()
        .map(|found| found.is_some())
        .map_err(sql_error)
}

/// Switch the capture triggers of this connection off (`true`) or back on.
pub fn set_capture_suppressed(conn: &Connection, suppressed: bool) -> Result<(), DomainError> {
    conn.execute_batch(&format!("CREATE TEMP TABLE IF NOT EXISTS {OFF_TABLE} (flag INTEGER);")).map_err(sql_error)?;
    conn.execute(&format!("DELETE FROM {OFF_TABLE}"), []).map_err(sql_error)?;
    if suppressed {
        conn.execute(&format!("INSERT INTO {OFF_TABLE} (flag) VALUES (1)"), []).map_err(sql_error)?;
    }
    Ok(())
}

/// Run `f` with capture suppressed on this connection: remote ops being applied (`sync_apply`) and local-only
/// writes that must never become ops (e.g. pinning a blob's missing cipher header digest).
pub fn without_capture<T>(
    conn: &Connection,
    f: impl FnOnce(&Connection) -> Result<T, DomainError>,
) -> Result<T, DomainError> {
    set_capture_suppressed(conn, true)?;
    let result = f(conn);
    let restored = set_capture_suppressed(conn, false);
    let value = result?;
    restored?;
    Ok(value)
}

/// Spaces whose changes this device captures: the personal one once the vault is ready here.
///
/// Shared spaces cannot be mounted yet, so their ops are dropped.
fn captured_spaces(config: Option<&CaptureConfig>) -> HashSet<&'static str> {
    if config.is_some() { HashSet::from([PERSONAL_SPACE_ID]) } else { HashSet::new() }
}

// Log access

fn table_columns(conn: &Connection, table: &str) -> Result<Vec<String>, DomainError> {
    let mut statement = conn.prepare(&format!("PRAGMA main.table_info({table})")).map_err(sql_error)?;
    let names = statement.query_map([], |row| row.get::<_, String>(1)).map_err(sql_error)?;
    names.collect::<Result<Vec<_>, _>>().map_err(sql_error)
}

fn shadow_tables(conn: &Connection) -> Result<Vec<String>, DomainError> {
    let mut statement = conn
        .prepare("SELECT name FROM sqlite_temp_master WHERE type = 'table' AND name LIKE 'sync_capture_old_%'")
        .map_err(sql_error)?;
    let names = statement.query_map([], |row| row.get::<_, String>(0)).map_err(sql_error)?;
    names.collect::<Result<Vec<_>, _>>().map_err(sql_error)
}

fn load_touched(conn: &Connection) -> Result<Vec<Touched>, DomainError> {
    let mut statement = conn
        .prepare(&format!("SELECT tbl, key, existed, deleted FROM {TOUCHED_TABLE} ORDER BY rowid"))
        .map_err(sql_error)?;
    let rows = statement
        .query_map([], |row| {
            Ok(Touched {
                table: row.get(0)?,
                key: row.get(1)?,
                existed: row.get::<_, i64>(2)? != 0,
                deleted: row.get::<_, i64>(3)? != 0,
            })
        })
        .map_err(sql_error)?;
    rows.collect::<Result<Vec<_>, _>>().map_err(sql_error)
}

fn load_parts_touched(conn: &Connection) -> Result<Vec<String>, DomainError> {
    let mut statement = conn
        .prepare(&format!("SELECT blob_id FROM {PARTS_LOG_TABLE} WHERE blob_id IS NOT NULL ORDER BY blob_id"))
        .map_err(sql_error)?;
    let rows = statement.query_map([], |row| row.get::<_, String>(0)).map_err(sql_error)?;
    rows.collect::<Result<Vec<_>, _>>().map_err(sql_error)
}

/// The pre-transaction image of a row this transaction updated or deleted.
fn old_row(conn: &Connection, table: &str, key: &str) -> Result<Option<Row>, DomainError> {
    let shadow = shadow_table(table);
    let exists = conn
        .query_row("SELECT 1 FROM sqlite_temp_master WHERE type = 'table' AND name = ?", [&shadow], |_| Ok(()))
        .optional()
        .map_err(sql_error)?
        .is_some();
    if !exists {
        return Ok(None);
    }
    let sql = format!("SELECT * FROM temp.{shadow} WHERE {SHADOW_KEY} = ?");
    Ok(query_rows(conn, &sql, &[SqlValue::Text(key.to_owned())])?.into_iter().next())
}

fn backend_is_remote(row: &Row) -> bool {
    col_text(row, "backend").as_deref() == Some(TELEGRAM_BACKEND)
}

/// The blob ref is stored in Telegram (now, or before this transaction deleted it); `local_*` refs never are.
fn is_remote_thumbnail_blob(conn: &Connection, blob_ref_id: Option<&str>) -> Result<bool, DomainError> {
    let Some(blob_id) = blob_ref_id.filter(|value| !value.is_empty() && !value.starts_with("local_")) else {
        return Ok(false);
    };
    if let Some(row) = fetch_row(conn, &super::mapping::BLOB, blob_id)? {
        return Ok(backend_is_remote(&row));
    }
    Ok(old_row(conn, "blob_refs", blob_id)?.map(|row| backend_is_remote(&row)).unwrap_or(false))
}

// Planning

fn full_fields(conn: &Connection, tracked: &TrackedModel, key: &str, row: &Row) -> Result<Map<String, Value>, DomainError> {
    let parts = if tracked.entity == SyncEntity::Blob { load_parts(conn, key)? } else { Vec::new() };
    let entries = if tracked.entity == SyncEntity::ThumbnailPack {
        load_pack_asset_ids(conn, &[key.to_owned()])?.remove(key).unwrap_or_default()
    } else {
        Vec::new()
    };
    Ok(row_fields(tracked, row, &parts, &entries))
}

fn row_space(tracked: &TrackedModel, row: &Row) -> (Option<String>, Option<String>) {
    if let Some((_, field)) = parent_of(tracked) {
        let column = tracked.column(field).unwrap_or(field);
        return (None, col_text(row, column).filter(|value| !value.is_empty()));
    }
    if tracked.own_space {
        let space = col_text(row, "space_id").filter(|value| !value.is_empty());
        return (Some(space.unwrap_or_else(|| PERSONAL_SPACE_ID.to_owned())), None);
    }
    (Some(PERSONAL_SPACE_ID.to_owned()), None)
}

fn planned(tracked: &'static TrackedModel, key: &str, kind: SyncOpKind, fields: Map<String, Value>, row: &Row) -> Planned {
    let (space_id, parent_id) = row_space(tracked, row);
    Planned { tracked, key: key.to_owned(), kind, fields, space_id, parent_id }
}

fn deletion(tracked: &'static TrackedModel, key: &str, row: &Row) -> Planned {
    if tracked.entity == SyncEntity::AlbumItem {
        let (album_id, asset_id) = key.split_once(':').unwrap_or((key, ""));
        let mut fields = Map::new();
        fields.insert(REMOVED_FIELD.to_owned(), Value::Bool(true));
        fields.insert("album_id".to_owned(), Value::String(album_id.to_owned()));
        fields.insert("asset_id".to_owned(), Value::String(asset_id.to_owned()));
        return planned(tracked, key, SyncOpKind::Upsert, fields, row);
    }
    planned(tracked, key, SyncOpKind::Purge, Map::new(), row)
}

fn update_fields(
    conn: &Connection,
    tracked: &TrackedModel,
    key: &str,
    old: &Row,
    new: &Row,
    parts_touched: &HashSet<String>,
) -> Result<Option<Map<String, Value>>, DomainError> {
    if tracked.entity == SyncEntity::Blob {
        if !backend_is_remote(new) {
            return Ok(None);
        }
        if !backend_is_remote(old) {
            return full_fields(conn, tracked, key, new).map(Some); // became remote: peers have never seen it
        }
    }
    if matches!(tracked.entity, SyncEntity::Thumbnail | SyncEntity::ThumbnailPack) {
        if !is_remote_thumbnail_blob(conn, col_text(new, "blob_ref_id").as_deref())? {
            return Ok(None);
        }
        if !is_remote_thumbnail_blob(conn, col_text(old, "blob_ref_id").as_deref())? {
            // Swapped from a local_* to a remote blob: peers never saw it.
            return full_fields(conn, tracked, key, new).map(Some);
        }
    }
    let mut changed = Map::new();
    for (field, column) in tracked.columns {
        let (before, after) = (col(old, column), col(new, column));
        if !same_value(tracked, field, before, after) {
            changed.insert((*field).to_owned(), to_wire(tracked, field, after));
        }
    }
    if tracked.entity == SyncEntity::Blob && parts_touched.contains(key) {
        changed.insert(PARTS_FIELD.to_owned(), parts_to_wire(&load_parts(conn, key)?));
    }
    if changed.is_empty() {
        return Ok(None);
    }
    for name in tracked.identity_fields {
        if !changed.contains_key(*name) {
            let column = tracked.column(name).unwrap_or(name);
            changed.insert((*name).to_owned(), to_wire(tracked, name, col(new, column)));
        }
    }
    Ok(Some(changed))
}

fn plan(conn: &Connection, touched: &[Touched], parts_touched: &[String]) -> Result<Vec<Planned>, DomainError> {
    let parts_set: HashSet<String> = parts_touched.iter().cloned().collect();
    let mut handled_blobs: HashSet<String> = HashSet::new();
    let mut result = Vec::new();
    for item in touched {
        let Some(tracked) = by_table(&item.table) else {
            continue;
        };
        let key = item.key.as_str();
        if tracked.entity == SyncEntity::Blob {
            handled_blobs.insert(key.to_owned());
        }
        let current = fetch_row(conn, tracked, key)?;
        let old = if item.existed { old_row(conn, &item.table, key)? } else { None };
        match (item.existed, current) {
            (false, Some(row)) => {
                if let Some(entry) = plan_insert(conn, tracked, key, &row)? {
                    result.push(entry);
                }
            }
            (true, Some(row)) if item.deleted => {
                // Deleted and re-added in one transaction: album items are unchanged, other rows go out in full.
                if tracked.entity == SyncEntity::AlbumItem {
                    continue;
                }
                if let Some(entry) = plan_insert(conn, tracked, key, &row)? {
                    result.push(entry);
                }
            }
            (true, Some(row)) => {
                let Some(old) = old else {
                    continue;
                };
                if let Some(fields) = update_fields(conn, tracked, key, &old, &row, &parts_set)? {
                    result.push(planned(tracked, key, SyncOpKind::Upsert, fields, &row));
                }
            }
            (true, None) => {
                let Some(old) = old else {
                    continue;
                };
                if tracked.entity == SyncEntity::Blob && !backend_is_remote(&old) {
                    continue;
                }
                if matches!(tracked.entity, SyncEntity::Thumbnail | SyncEntity::ThumbnailPack)
                    && !is_remote_thumbnail_blob(conn, col_text(&old, "blob_ref_id").as_deref())?
                {
                    continue;
                }
                result.push(deletion(tracked, key, &old));
            }
            (false, None) => {}
        }
    }
    // Blob refs whose parts changed on their own.
    for blob_id in parts_touched {
        if handled_blobs.contains(blob_id) {
            continue;
        }
        let Some(blob) = fetch_row(conn, &super::mapping::BLOB, blob_id)? else {
            continue;
        };
        if !backend_is_remote(&blob) {
            continue;
        }
        let tracked = &super::mapping::BLOB;
        let mut fields = Map::new();
        fields.insert(PARTS_FIELD.to_owned(), parts_to_wire(&load_parts(conn, blob_id)?));
        fields.insert("asset_id".to_owned(), to_wire(tracked, "asset_id", col(&blob, "asset_id")));
        fields.insert("kind".to_owned(), to_wire(tracked, "kind", col(&blob, "kind")));
        result.push(planned(tracked, blob_id, SyncOpKind::Upsert, fields, &blob));
    }
    Ok(result)
}

fn plan_insert(
    conn: &Connection,
    tracked: &'static TrackedModel,
    key: &str,
    row: &Row,
) -> Result<Option<Planned>, DomainError> {
    if tracked.entity == SyncEntity::Blob && !backend_is_remote(row) {
        return Ok(None);
    }
    if matches!(tracked.entity, SyncEntity::Thumbnail | SyncEntity::ThumbnailPack)
        && !is_remote_thumbnail_blob(conn, col_text(row, "blob_ref_id").as_deref())?
    {
        return Ok(None);
    }
    let fields = full_fields(conn, tracked, key, row)?;
    Ok(Some(planned(tracked, key, SyncOpKind::Upsert, fields, row)))
}

// Spaces

/// Each op with its space; child rows take their parent's (one query per parent table).
fn resolve_spaces(conn: &Connection, planned: Vec<Planned>) -> Result<Vec<(String, Planned)>, DomainError> {
    let mut wanted: HashMap<&'static str, HashSet<String>> = HashMap::new();
    for item in &planned {
        if item.space_id.is_none() {
            if let (Some(parent_id), Some((table, _))) = (&item.parent_id, parent_of(item.tracked)) {
                wanted.entry(table).or_default().insert(parent_id.clone());
            }
        }
    }
    let mut found: HashMap<&'static str, HashMap<String, String>> = HashMap::new();
    for (table, ids) in wanted {
        found.insert(table, parent_spaces(conn, table, &ids)?);
    }
    Ok(planned
        .into_iter()
        .map(|item| {
            let mut space_id = item.space_id.clone();
            if space_id.is_none() {
                if let (Some(parent_id), Some((table, _))) = (&item.parent_id, parent_of(item.tracked)) {
                    space_id = found.get(table).and_then(|spaces| spaces.get(parent_id)).cloned();
                }
            }
            (space_id.unwrap_or_else(|| PERSONAL_SPACE_ID.to_owned()), item)
        })
        .collect())
}

/// Space of each parent row: the database first, then the pre-transaction image of parents deleted meanwhile.
fn parent_spaces(conn: &Connection, table: &str, ids: &HashSet<String>) -> Result<HashMap<String, String>, DomainError> {
    let mut missing: Vec<String> = ids.iter().cloned().collect();
    missing.sort();
    let mut spaces = HashMap::new();
    for chunk in missing.chunks(500) {
        let placeholders = vec!["?"; chunk.len()].join(", ");
        let params: Vec<SqlValue> = chunk.iter().map(|id| SqlValue::Text(id.clone())).collect();
        let sql = format!("SELECT id, space_id FROM {table} WHERE id IN ({placeholders})");
        for row in query_rows(conn, &sql, &params)? {
            if let (Some(id), Some(space)) = (col_text(&row, "id"), col_text(&row, "space_id")) {
                if !space.is_empty() {
                    spaces.insert(id, space);
                }
            }
        }
    }
    for id in missing {
        if spaces.contains_key(&id) {
            continue;
        }
        if let Some(row) = old_row(conn, table, &id)? {
            if let Some(space) = col_text(&row, "space_id").filter(|value| !value.is_empty()) {
                spaces.insert(id, space);
            }
        }
    }
    Ok(spaces)
}

pub const _ASSET_SOURCE_IS_TRACKED: &str = ASSET_SOURCE.table;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sync::test_support::*;
    use serde_json::json;

    const DEVICE: &str = "dev_capture";

    fn setup() -> (Connection, ChangeCapture) {
        let conn = memory_db();
        let capture = ChangeCapture::new(ticking_ms(), fixed_now());
        capture.install(&conn).unwrap();
        set_capture(&conn, DEVICE);
        (conn, capture)
    }

    fn fields(value: Value) -> Map<String, Value> {
        value.as_object().unwrap().clone()
    }

    fn folder_fields(name: &str) -> Map<String, Value> {
        fields(json!({"name": name, "parent_id": null, "created_at": "2026-01-01T12:00:00+00:00", "deleted_at": null}))
    }

    fn op(entity: &str, id: &str, kind: &str, data: Map<String, Value>) -> (String, String, String, Map<String, Value>) {
        (entity.to_owned(), id.to_owned(), kind.to_owned(), data)
    }

    #[test]
    fn insert_update_delete_produce_upsert_diff_and_purge() {
        let (conn, capture) = setup();
        commit(&conn, &capture, |tx| insert_folder(tx, "folder_1", "Docs"));
        commit(&conn, &capture, |tx| {
            tx.execute("UPDATE folders SET name = 'Papeles' WHERE id = 'folder_1'", []).unwrap();
        });
        commit(&conn, &capture, |tx| {
            tx.execute("UPDATE folders SET name = 'Papeles' WHERE id = 'folder_1'", []).unwrap(); // unchanged: no op
        });
        commit(&conn, &capture, |tx| {
            tx.execute("DELETE FROM folders WHERE id = 'folder_1'", []).unwrap();
        });
        assert_eq!(
            outbox(&conn),
            vec![
                op("folder", "folder_1", "upsert", folder_fields("Docs")),
                op("folder", "folder_1", "upsert", fields(json!({"name": "Papeles"}))),
                op("folder", "folder_1", "purge", Map::new()),
            ]
        );
        let purged: i64 = conn
            .query_row(
                "SELECT count(*) FROM sync_purged WHERE space_id = 'personal' AND entity = 'folder' AND entity_id = 'folder_1'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(purged, 1);
        let clocks: i64 = conn
            .query_row("SELECT count(*) FROM sync_field_clocks WHERE entity_id = 'folder_1'", [], |row| row.get(0))
            .unwrap();
        assert_eq!(clocks, 0);
    }

    #[test]
    fn untracked_columns_and_timezone_round_trips_are_not_changes() {
        let (conn, capture) = setup();
        commit(&conn, &capture, |tx| insert_asset(tx, "asset_1"));
        clear_outbox(&conn);
        commit(&conn, &capture, |tx| {
            tx.execute(
                "UPDATE assets SET processing_state = 'failed_partial', updated_at = '2026-01-01 13:00:00.000000', \
                 created_at = '2026-01-01T12:00:00+00:00' WHERE id = 'asset_1'",
                [],
            )
            .unwrap();
        });
        commit(&conn, &capture, |tx| {
            tx.execute("UPDATE assets SET favorite = 1 WHERE id = 'asset_1'", []).unwrap();
        });
        assert_eq!(outbox(&conn), vec![op("asset", "asset_1", "upsert", fields(json!({"favorite": true})))]);
    }

    #[test]
    fn field_clocks_follow_local_ops_and_hlc_increases() {
        let (conn, capture) = setup();
        commit(&conn, &capture, |tx| insert_folder(tx, "folder_1", "A"));
        commit(&conn, &capture, |tx| {
            tx.execute("UPDATE folders SET name = 'B' WHERE id = 'folder_1'", []).unwrap();
        });
        let hlcs: Vec<String> = conn
            .prepare("SELECT hlc FROM sync_outbox ORDER BY seq")
            .unwrap()
            .query_map([], |row| row.get(0))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        assert_eq!(hlcs.len(), 2);
        assert!(hlcs[0] < hlcs[1]);
        assert!(hlcs.iter().all(|hlc| hlc.ends_with(DEVICE)));
        let clock = |field: &str| -> String {
            conn.query_row("SELECT hlc FROM sync_field_clocks WHERE field = ?", [field], |row| row.get(0)).unwrap()
        };
        assert_eq!(clock("name"), hlcs[1]);
        assert_eq!(clock("parent_id"), hlcs[0]);
        let last: String =
            conn.query_row("SELECT value FROM sync_state WHERE key = 'last_hlc'", [], |row| row.get(0)).unwrap();
        assert_eq!(last, hlcs[1]);
    }

    #[test]
    fn local_blob_refs_are_ignored_until_they_become_remote_with_parts_folded() {
        let (conn, capture) = setup();
        commit(&conn, &capture, |tx| insert_asset(tx, "asset_1"));
        clear_outbox(&conn);
        commit(&conn, &capture, |tx| insert_blob(tx, "blob_1", "asset_1", "local", "original", 0));
        assert!(outbox(&conn).is_empty());
        commit(&conn, &capture, |tx| {
            tx.execute("UPDATE blob_refs SET backend = 'telegram' WHERE id = 'blob_1'", []).unwrap();
            replace_parts(tx, "blob_1", 2);
        });
        commit(&conn, &capture, |tx| replace_parts(tx, "blob_1", 3));
        let recorded = outbox(&conn);
        assert_eq!(recorded.len(), 2);
        let full = &recorded[0].3;
        let mut names: Vec<&str> = full.keys().map(String::as_str).collect();
        names.sort();
        assert_eq!(
            names,
            vec![
                "asset_id",
                "cipher_header_sha256",
                "encryption_mode",
                "format_version",
                "key_epoch",
                "kind",
                "parts",
                "sha256",
                "size_bytes"
            ]
        );
        assert_eq!(
            full["parts"],
            json!([
                {"index": 0, "channel_id": -1001, "message_id": 10, "size_bytes": 100},
                {"index": 1, "channel_id": -1001, "message_id": 11, "size_bytes": 100},
            ])
        );
        let update_only = &recorded[1].3;
        let mut names: Vec<&str> = update_only.keys().map(String::as_str).collect();
        names.sort();
        assert_eq!(names, vec!["asset_id", "kind", "parts"]);
        assert_eq!(update_only["parts"].as_array().unwrap().len(), 3);
    }

    #[test]
    fn local_only_writes_without_capture_never_become_ops() {
        let (conn, capture) = setup();
        commit(&conn, &capture, |tx| {
            insert_asset(tx, "asset_1");
            insert_blob(tx, "blob_1", "asset_1", "telegram", "original", 1);
        });
        clear_outbox(&conn);
        commit(&conn, &capture, |tx| {
            without_capture(tx, |inner| {
                inner
                    .execute("UPDATE blob_refs SET cipher_header_sha256 = ? WHERE id = 'blob_1'", [&"h".repeat(43)])
                    .map_err(sql_error)
            })
            .unwrap();
        });
        assert!(outbox(&conn).is_empty());
    }

    #[test]
    fn deleting_blob_refs_purges_only_remote_ones() {
        let (conn, capture) = setup();
        commit(&conn, &capture, |tx| {
            insert_asset(tx, "asset_1");
            insert_blob(tx, "blob_remote", "asset_1", "telegram", "original", 1);
            insert_blob(tx, "blob_local", "asset_1", "local", "thumbnail", 0);
        });
        clear_outbox(&conn);
        commit(&conn, &capture, |tx| {
            tx.execute("DELETE FROM blob_refs WHERE id IN ('blob_remote', 'blob_local')", []).unwrap();
        });
        assert_eq!(outbox(&conn), vec![op("blob", "blob_remote", "purge", Map::new())]);
    }

    #[test]
    fn album_saves_net_bulk_replaced_items_into_adds_and_removals() {
        let (conn, capture) = setup();
        commit(&conn, &capture, |tx| {
            for asset_id in ["asset_a", "asset_b", "asset_c"] {
                insert_asset(tx, asset_id);
            }
            tx.execute(
                "INSERT INTO albums (id, title, created_at, updated_at) VALUES ('album_1', 'Viaje', ?, ?)",
                [now_text(), now_text()],
            )
            .unwrap();
            for asset_id in ["asset_a", "asset_b"] {
                tx.execute(
                    "INSERT INTO album_assets (album_id, asset_id, created_at) VALUES ('album_1', ?, ?)",
                    [asset_id.to_owned(), now_text()],
                )
                .unwrap();
            }
        });
        clear_outbox(&conn);
        commit(&conn, &capture, |tx| {
            tx.execute("UPDATE albums SET title = 'Viaje 2', updated_at = '2026-01-01 14:00:00.000000'", []).unwrap();
            tx.execute("DELETE FROM album_assets WHERE album_id = 'album_1'", []).unwrap();
            for asset_id in ["asset_b", "asset_c"] {
                tx.execute(
                    "INSERT INTO album_assets (album_id, asset_id, created_at) VALUES ('album_1', ?, '2026-01-01 14:00:00.000000')",
                    [asset_id],
                )
                .unwrap();
            }
        });
        let mut recorded = outbox(&conn);
        recorded.sort_by(|a, b| a.1.cmp(&b.1));
        assert_eq!(
            recorded,
            vec![
                op("album", "album_1", "upsert", fields(json!({"title": "Viaje 2"}))),
                op(
                    "album_item",
                    "album_1:asset_a",
                    "upsert",
                    fields(json!({"removed": true, "album_id": "album_1", "asset_id": "asset_a"}))
                ),
                op(
                    "album_item",
                    "album_1:asset_c",
                    "upsert",
                    fields(json!({
                        "album_id": "album_1", "asset_id": "asset_c",
                        "created_at": "2026-01-01T14:00:00+00:00", "removed": false
                    }))
                ),
            ]
        );
    }

    #[test]
    fn thumbnails_capture_only_once_backed_by_a_remote_blob() {
        let (conn, capture) = setup();
        commit(&conn, &capture, |tx| insert_asset(tx, "asset_1"));
        clear_outbox(&conn);
        commit(&conn, &capture, |tx| {
            insert_blob(tx, "local_thumbnail_t", "asset_1", "local", "thumbnail", 0);
            tx.execute(
                "INSERT INTO thumbnails (id, asset_id, blob_ref_id, width, height, created_at) \
                 VALUES ('thumb_1', 'asset_1', 'local_thumbnail_t', 64, 48, ?)",
                [now_text()],
            )
            .unwrap();
        });
        assert!(outbox(&conn).is_empty());
        commit(&conn, &capture, |tx| {
            insert_blob(tx, "blob_t_remote", "asset_1", "telegram", "thumbnail", 1);
            tx.execute("UPDATE thumbnails SET blob_ref_id = 'blob_t_remote' WHERE id = 'thumb_1'", []).unwrap();
            tx.execute("DELETE FROM blob_refs WHERE id = 'local_thumbnail_t'", []).unwrap();
        });
        let thumbs: Vec<_> = outbox(&conn).into_iter().filter(|item| item.0 == "thumbnail").collect();
        assert_eq!(
            thumbs,
            vec![op(
                "thumbnail",
                "thumb_1",
                "upsert",
                fields(json!({"asset_id": "asset_1", "blob_id": "blob_t_remote", "width": 64, "height": 48}))
            )]
        );
    }

    #[test]
    fn bulk_updates_of_synced_columns_are_captured() {
        let (conn, capture) = setup();
        commit(&conn, &capture, |tx| insert_asset(tx, "asset_1"));
        clear_outbox(&conn);
        commit(&conn, &capture, |tx| {
            tx.execute("UPDATE assets SET favorite = 1, processing_state = 'failed'", []).unwrap();
        });
        commit(&conn, &capture, |tx| {
            tx.execute("UPDATE assets SET processing_state = 'indexed'", []).unwrap();
        });
        assert_eq!(outbox(&conn), vec![op("asset", "asset_1", "upsert", fields(json!({"favorite": true})))]);
    }

    #[test]
    fn sync_apply_connections_and_detached_vaults_are_never_captured() {
        let (conn, capture) = setup();
        commit(&conn, &capture, |tx| {
            without_capture(tx, |inner| {
                insert_folder(inner, "folder_remote", "Remota");
                Ok(())
            })
            .unwrap();
        });
        assert!(outbox(&conn).is_empty());
        conn.execute("DELETE FROM sync_state WHERE key = 'capture'", []).unwrap();
        commit(&conn, &capture, |tx| insert_folder(tx, "folder_offline", "Sin vault"));
        assert!(outbox(&conn).is_empty());
    }

    #[test]
    fn connections_without_capture_installed_pay_nothing() {
        let conn = memory_db();
        set_capture(&conn, DEVICE);
        let capture = ChangeCapture::new(ticking_ms(), fixed_now());
        commit(&conn, &capture, |tx| insert_folder(tx, "folder_1", "A"));
        assert!(outbox(&conn).is_empty());
    }

    #[test]
    fn asset_origin_stays_on_this_device() {
        let (conn, capture) = setup();
        commit(&conn, &capture, |tx| {
            insert_asset(tx, "asset_imported");
            tx.execute("UPDATE assets SET origin = 'telegram_import' WHERE id = 'asset_imported'", []).unwrap();
        });
        let captured = outbox(&conn);
        assert_eq!(captured.len(), 1);
        assert!(captured.iter().all(|item| !item.3.contains_key("origin")));
    }

    #[test]
    fn changes_in_one_transaction_are_one_upsert_with_the_final_values() {
        let (conn, capture) = setup();
        commit(&conn, &capture, |tx| {
            insert_folder(tx, "folder_1", "A");
            tx.execute("UPDATE folders SET name = 'B' WHERE id = 'folder_1'", []).unwrap();
        });
        assert_eq!(outbox(&conn), vec![op("folder", "folder_1", "upsert", folder_fields("B"))]);
    }

    #[test]
    fn a_rollback_drops_its_ops_and_its_pending_changes() {
        let (conn, capture) = setup();
        commit(&conn, &capture, |tx| insert_folder(tx, "folder_1", "A"));
        clear_outbox(&conn);
        {
            let tx = conn.unchecked_transaction().unwrap();
            tx.execute("DELETE FROM folders WHERE id = 'folder_1'", []).unwrap();
            insert_folder(&tx, "folder_2", "B");
            tx.rollback().unwrap();
        }
        commit(&conn, &capture, |tx| insert_folder(tx, "folder_3", "C"));
        assert_eq!(outbox(&conn), vec![op("folder", "folder_3", "upsert", folder_fields("C"))]);
        let purged: i64 = conn.query_row("SELECT count(*) FROM sync_purged", [], |row| row.get(0)).unwrap();
        assert_eq!(purged, 0);
    }

    #[test]
    fn bulk_album_item_deletes_are_published_as_removals() {
        let (conn, capture) = setup();
        commit(&conn, &capture, |tx| {
            insert_asset(tx, "asset_a");
            tx.execute(
                "INSERT INTO albums (id, title, created_at, updated_at) VALUES ('album_1', 'Viaje', ?, ?)",
                [now_text(), now_text()],
            )
            .unwrap();
            tx.execute(
                "INSERT INTO album_assets (album_id, asset_id, created_at) VALUES ('album_1', 'asset_a', ?)",
                [now_text()],
            )
            .unwrap();
        });
        clear_outbox(&conn);
        commit(&conn, &capture, |tx| {
            tx.execute("DELETE FROM album_assets WHERE album_id = 'album_1'", []).unwrap();
        });
        assert_eq!(
            outbox(&conn),
            vec![op(
                "album_item",
                "album_1:asset_a",
                "upsert",
                fields(json!({"removed": true, "album_id": "album_1", "asset_id": "asset_a"}))
            )]
        );
    }

    #[test]
    fn ops_of_rows_in_shared_spaces_are_dropped() {
        let (conn, capture) = setup();
        commit(&conn, &capture, |tx| {
            insert_folder(tx, "folder_shared", "Familia");
            tx.execute("UPDATE folders SET space_id = 'spc_family' WHERE id = 'folder_shared'", []).unwrap();
            insert_asset(tx, "asset_shared");
            tx.execute("UPDATE assets SET space_id = 'spc_family' WHERE id = 'asset_shared'", []).unwrap();
            tx.execute(
                "INSERT INTO asset_sources (asset_id, device_id, kind, label, added_at) \
                 VALUES ('asset_shared', 'dev_x', 'upload', '', ?)",
                [now_text()],
            )
            .unwrap();
        });
        assert!(outbox(&conn).is_empty());
    }
}
