//! Change capture for synced tables (architecture § Change capture). [`ChangeCapture`]
//! is a [`SessionHook`] of the [`Database`]: right before a
//! [`Session`] commits, it reads the rows the session wrote through its helpers (`insert`/`upsert`/`update_where`/
//! `delete_where`, each with the row's image before the write), compares each touched row's first image with its
//! current state, and adds outbox rows, field clocks, and the advanced HLC to the same transaction.
//!
//! Semantics: inserts are full upserts, updates carry the changed synced fields (plus identity
//! fields), deletes are purges (album items: `removed: true` upserts), local-only blob refs and thumbnails backed by
//! local blobs are never published, a blob ref that becomes remote is sent in full, and parts-only changes send
//! `{parts, asset_id, kind}`. Raw SQL on the connection is not captured , sessions with
//! `info["sync_apply"]` (remote ops) are skipped, and nothing is captured until the vault is ready on this device
//! (`sync_state["capture"]`). Changes are netted per transaction.
//!
//! Every op goes to the outbox of its row's space (architecture/shared-spaces.md § Sync engine): the row's own
//! `space_id`, or its parent's for album items (album), thumbnails and asset sources (asset); devices are personal.
//! Ops of spaces this device does not capture are dropped: a shared space is captured once it has its own attach
//! marker (`space_sync_state[space_id]["capture"]`).

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use once_cell::sync::Lazy;
use rusqlite::Connection;
use rusqlite::types::Value as SqlValue;
use serde_json::{Map, Value};

use bento_domain::errors::DomainError;
use bento_domain::spaces::PERSONAL_SPACE_ID;
use bento_domain::sync::{SyncEntity, SyncOpKind};
use bento_domain::sync_codec::is_truthy;

use crate::db::engine::{
    Database, DbError, RowChange, RowOp, Session, SessionFactoryHook, SessionHook, add_session_factory_hook,
    remove_session_factory_hook,
};
use crate::db::models::primary_key_of;

use super::mapping::{
    BLOB, BLOB_PARTS_TABLE, PARTS_FIELD, REMOVED_FIELD, Row, TELEGRAM_BACKEND, TrackedModel, by_table, col, col_text,
    entity_key, fetch_row, load_pack_asset_ids, load_parts, order, parts_to_wire, query_rows, row_fields, same_value,
    to_wire,
};
use super::records::{
    Now, NowMs, OpWriter, captured_shared_spaces, load_capture_config, system_now_fn, system_now_ms_fn,
};

/// `Session.info` flag of sessions applying remote ops; they are never captured.
pub const SYNC_APPLY: &str = "sync_apply";

static DEFAULT_CAPTURE: Lazy<Arc<dyn SessionHook>> = Lazy::new(|| Arc::new(ChangeCapture::default()));
static FACTORY_HOOK: Lazy<SessionFactoryHook> =
    Lazy::new(|| Arc::new(|database: &Database| install_change_capture(database)));

/// Child entities without a `space_id` column → (parent table, synced field holding the parent id).
fn parent_of(tracked: &TrackedModel) -> Option<(&'static str, &'static str)> {
    match tracked.entity {
        SyncEntity::AlbumItem => Some(("albums", "album_id")),
        SyncEntity::Thumbnail | SyncEntity::AssetSource => Some(("assets", "asset_id")),
        _ => None,
    }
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

/// One row the transaction wrote: its image before the first write (None when it did not exist).
#[derive(Debug, Clone)]
struct Touched {
    table: String,
    key: String,
    old: Option<Row>,
    deleted: bool,
}

/// What the transaction touched: rows in first-write order, blob refs whose parts changed.
#[derive(Debug, Default)]
struct Touches {
    rows: Vec<Touched>,
    index: HashMap<(String, String), usize>,
    parts: Vec<String>,
}

impl Touches {
    fn from_changes(changes: &[RowChange]) -> Self {
        let mut touches = Touches::default();
        let mut parts: HashSet<String> = HashSet::new();
        for change in changes {
            let before = change
                .before
                .as_ref()
                .map(|values| values.iter().cloned().collect::<Row>());
            if change.table == BLOB_PARTS_TABLE {
                let mut ids: Vec<String> = Vec::new();
                if let Some(SqlValue::Text(blob_id)) = change.key.first() {
                    ids.push(blob_id.clone());
                }
                if let Some(blob_id) = before.as_ref().and_then(|row| col_text(row, "blob_ref_id")) {
                    ids.push(blob_id);
                }
                parts.extend(ids);
                continue;
            }
            let Some(tracked) = by_table(&change.table) else {
                continue;
            };
            let key = match &before {
                Some(row) => entity_key(tracked, row),
                None => entity_key(tracked, &key_row(&change.table, &change.key)),
            };
            let slot = (change.table.clone(), key.clone());
            match touches.index.get(&slot) {
                Some(position) => {
                    if change.op == RowOp::Delete {
                        touches.rows[*position].deleted = true;
                    }
                }
                None => {
                    touches.index.insert(slot, touches.rows.len());
                    touches.rows.push(Touched {
                        table: change.table.clone(),
                        key,
                        old: if change.op == RowOp::Insert { None } else { before },
                        deleted: change.op == RowOp::Delete,
                    });
                }
            }
        }
        let mut parts: Vec<String> = parts.into_iter().collect();
        parts.sort();
        touches.parts = parts;
        touches
    }

    fn old(&self, table: &str, key: &str) -> Option<&Row> {
        self.index
            .get(&(table.to_owned(), key.to_owned()))
            .and_then(|position| self.rows[*position].old.as_ref())
    }
}

/// A row holding only the primary key values of a change.
fn key_row(table: &str, key: &[SqlValue]) -> Row {
    primary_key_of(table)
        .unwrap_or(&[])
        .iter()
        .zip(key.iter())
        .map(|(column, value)| ((*column).to_owned(), value.clone()))
        .collect()
}

/// Change capture with an injectable clock; install it on a [`Database`] as a [`SessionHook`].
#[derive(Clone)]
pub struct ChangeCapture {
    now_ms: NowMs,
    now: Now,
}

impl Default for ChangeCapture {
    fn default() -> Self {
        Self {
            now_ms: system_now_ms_fn(),
            now: system_now_fn(),
        }
    }
}

impl SessionHook for ChangeCapture {
    fn before_commit(&self, session: &mut Session<'_>) -> Result<(), DbError> {
        if session.info().get(SYNC_APPLY).is_some_and(is_truthy) {
            session.take_changes();
            return Ok(());
        }
        let changes = session.take_changes();
        if changes.is_empty() {
            return Ok(());
        }
        self.emit_changes(session.conn(), &changes).map_err(DbError::from)
    }
}

impl ChangeCapture {
    pub fn new(now_ms: NowMs, now: Now) -> Self {
        Self { now_ms, now }
    }

    /// Turn the rows a transaction wrote into outbox ops, on that transaction's connection.
    pub fn emit_changes(&self, conn: &Connection, changes: &[RowChange]) -> Result<(), DomainError> {
        let touches = Touches::from_changes(changes);
        if touches.rows.is_empty() && touches.parts.is_empty() {
            return Ok(());
        }
        let Some(config) = load_capture_config(conn)? else {
            return Ok(());
        };
        let planned = plan(conn, &touches)?;
        let routed = resolve_spaces(conn, &touches, planned)?;
        let captured = captured_spaces(conn)?;
        let mut routed: Vec<(String, Planned)> = routed
            .into_iter()
            .filter(|(space_id, _)| captured.contains(space_id.as_str()))
            .collect();
        if routed.is_empty() {
            return Ok(());
        }
        routed.sort_by_key(|(_, item)| order(&item.tracked.entity));
        let mut writer = OpWriter::new(conn, config, self.now_ms.clone(), self.now.clone());
        for (space_id, item) in routed {
            writer.emit(item.tracked.entity, &item.key, item.kind, item.fields, &space_id)?;
        }
        Ok(())
    }
}

/// Install capture on one database (idempotent per database).
pub fn install_change_capture(database: &Database) {
    database.add_hook(DEFAULT_CAPTURE.clone());
}

/// Install capture with its own clock (tests); every call adds a new hook.
pub fn install_change_capture_with(database: &Database, now_ms: NowMs, now: Now) -> Arc<dyn SessionHook> {
    let hook: Arc<dyn SessionHook> = Arc::new(ChangeCapture::new(now_ms, now));
    database.add_hook(hook.clone());
    hook
}

/// Process-wide switch used by the API and worker composition: every database opened afterwards gets change
/// capture when the storage backend can sync (`telegram`/`fake`).
pub fn configure_change_capture(enabled: bool) {
    if enabled {
        add_session_factory_hook(FACTORY_HOOK.clone());
    } else {
        remove_session_factory_hook(&FACTORY_HOOK);
    }
}

/// Spaces whose changes this device captures once the vault is ready here (`sync_state["capture"]`, checked by the
/// caller): the personal one, and each shared space with its own attach marker (`space_sync_state[space]["capture"]`,
/// written when that space is mounted on this device). Ops of other spaces are dropped.
fn captured_spaces(conn: &Connection) -> Result<HashSet<String>, DomainError> {
    let mut spaces = captured_shared_spaces(conn)?;
    spaces.insert(PERSONAL_SPACE_ID.to_owned());
    Ok(spaces)
}

// Planning

fn backend_is_remote(row: &Row) -> bool {
    col_text(row, "backend").as_deref() == Some(TELEGRAM_BACKEND)
}

/// The blob ref is stored in Telegram (now, or before this transaction deleted it); `local_*` refs never are.
fn is_remote_thumbnail_blob(
    conn: &Connection,
    touches: &Touches,
    blob_ref_id: Option<&str>,
) -> Result<bool, DomainError> {
    let Some(blob_id) = blob_ref_id.filter(|value| !value.is_empty() && !value.starts_with("local_")) else {
        return Ok(false);
    };
    if let Some(row) = fetch_row(conn, &BLOB, blob_id)? {
        return Ok(backend_is_remote(&row));
    }
    Ok(touches.old(BLOB.table, blob_id).is_some_and(backend_is_remote))
}

fn full_fields(
    conn: &Connection,
    tracked: &TrackedModel,
    key: &str,
    row: &Row,
) -> Result<Map<String, Value>, DomainError> {
    let parts = if tracked.entity == SyncEntity::Blob {
        load_parts(conn, key)?
    } else {
        Vec::new()
    };
    let entries = if tracked.entity == SyncEntity::ThumbnailPack {
        load_pack_asset_ids(conn, &[key.to_owned()])?
            .remove(key)
            .unwrap_or_default()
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

fn planned(
    tracked: &'static TrackedModel,
    key: &str,
    kind: SyncOpKind,
    fields: Map<String, Value>,
    row: &Row,
) -> Planned {
    let (space_id, parent_id) = row_space(tracked, row);
    Planned {
        tracked,
        key: key.to_owned(),
        kind,
        fields,
        space_id,
        parent_id,
    }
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
    touches: &Touches,
    tracked: &TrackedModel,
    key: &str,
    old: &Row,
    new: &Row,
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
        if !is_remote_thumbnail_blob(conn, touches, col_text(new, "blob_ref_id").as_deref())? {
            return Ok(None);
        }
        if !is_remote_thumbnail_blob(conn, touches, col_text(old, "blob_ref_id").as_deref())? {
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
    if tracked.entity == SyncEntity::Blob && touches.parts.iter().any(|blob_id| blob_id == key) {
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

fn plan_insert(
    conn: &Connection,
    touches: &Touches,
    tracked: &'static TrackedModel,
    key: &str,
    row: &Row,
) -> Result<Option<Planned>, DomainError> {
    if tracked.entity == SyncEntity::Blob && !backend_is_remote(row) {
        return Ok(None);
    }
    if matches!(tracked.entity, SyncEntity::Thumbnail | SyncEntity::ThumbnailPack)
        && !is_remote_thumbnail_blob(conn, touches, col_text(row, "blob_ref_id").as_deref())?
    {
        return Ok(None);
    }
    let fields = full_fields(conn, tracked, key, row)?;
    Ok(Some(planned(tracked, key, SyncOpKind::Upsert, fields, row)))
}

fn plan(conn: &Connection, touches: &Touches) -> Result<Vec<Planned>, DomainError> {
    let mut handled_blobs: HashSet<&str> = HashSet::new();
    let mut result = Vec::new();
    for item in &touches.rows {
        let Some(tracked) = by_table(&item.table) else {
            continue;
        };
        let key = item.key.as_str();
        if tracked.entity == SyncEntity::Blob {
            handled_blobs.insert(key);
        }
        let current = fetch_row(conn, tracked, key)?;
        match (&item.old, current) {
            (None, Some(row)) => result.extend(plan_insert(conn, touches, tracked, key, &row)?),
            (Some(_), Some(row)) if item.deleted => {
                // Deleted and re-added in one transaction: album items are unchanged, other rows go out in full.
                if tracked.entity != SyncEntity::AlbumItem {
                    result.extend(plan_insert(conn, touches, tracked, key, &row)?);
                }
            }
            (Some(old), Some(row)) => {
                if let Some(fields) = update_fields(conn, touches, tracked, key, old, &row)? {
                    result.push(planned(tracked, key, SyncOpKind::Upsert, fields, &row));
                }
            }
            (Some(old), None) => {
                if tracked.entity == SyncEntity::Blob && !backend_is_remote(old) {
                    continue;
                }
                if matches!(tracked.entity, SyncEntity::Thumbnail | SyncEntity::ThumbnailPack)
                    && !is_remote_thumbnail_blob(conn, touches, col_text(old, "blob_ref_id").as_deref())?
                {
                    continue;
                }
                result.push(deletion(tracked, key, old));
            }
            (None, None) => {}
        }
    }
    // Blob refs whose parts changed on their own.
    for blob_id in &touches.parts {
        if handled_blobs.contains(blob_id.as_str()) {
            continue;
        }
        let Some(blob) = fetch_row(conn, &BLOB, blob_id)? else {
            continue;
        };
        if !backend_is_remote(&blob) {
            continue;
        }
        let mut fields = Map::new();
        fields.insert(PARTS_FIELD.to_owned(), parts_to_wire(&load_parts(conn, blob_id)?));
        fields.insert(
            "asset_id".to_owned(),
            to_wire(&BLOB, "asset_id", col(&blob, "asset_id")),
        );
        fields.insert("kind".to_owned(), to_wire(&BLOB, "kind", col(&blob, "kind")));
        result.push(planned(&BLOB, blob_id, SyncOpKind::Upsert, fields, &blob));
    }
    Ok(result)
}

// Spaces

/// Each op with its space; child rows take their parent's (one query per parent table).
fn resolve_spaces(
    conn: &Connection,
    touches: &Touches,
    planned: Vec<Planned>,
) -> Result<Vec<(String, Planned)>, DomainError> {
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
        found.insert(table, parent_spaces(conn, touches, table, &ids)?);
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

/// Space of each parent row: the database first, then the image of parents this transaction deleted.
fn parent_spaces(
    conn: &Connection,
    touches: &Touches,
    table: &str,
    ids: &HashSet<String>,
) -> Result<HashMap<String, String>, DomainError> {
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
        if let Some(space) = touches.old(table, &id).and_then(|row| col_text(row, "space_id")) {
            if !space.is_empty() {
                spaces.insert(id, space);
            }
        }
    }
    Ok(spaces)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sync::test_support::*;
    use serde_json::json;

    const DEVICE: &str = "dev_capture";

    fn setup() -> TestDb {
        let test = TestDb::new();
        install_change_capture_with(&test.db, ticking_ms(), fixed_now());
        set_capture(&test.db, DEVICE);
        test
    }

    fn fields(value: Value) -> Map<String, Value> {
        value.as_object().unwrap().clone()
    }

    fn folder_fields(name: &str) -> Map<String, Value> {
        fields(json!({"name": name, "parent_id": null, "created_at": "2026-01-01T12:00:00+00:00", "deleted_at": null}))
    }

    fn op(entity: &str, id: &str, kind: &str, data: Map<String, Value>) -> OutboxRow {
        (entity.to_owned(), id.to_owned(), kind.to_owned(), data)
    }

    fn text(value: &str) -> SqlValue {
        SqlValue::Text(value.to_owned())
    }

    #[test]
    fn insert_update_delete_produce_upsert_diff_and_purge() {
        let test = setup();
        test.write(|session| add_folder(session, "folder_1", "Docs"));
        let rename = |session: &mut Session<'_>| {
            session
                .update_where("folders", &[("name", text("Papeles"))], "id = ?", &[text("folder_1")])
                .map(|_| ())
        };
        test.write(rename);
        test.write(rename); // unchanged values: no op
        test.write(|session| {
            session
                .delete_where("folders", "id = ?", &[text("folder_1")])
                .map(|_| ())
        });
        assert_eq!(
            test.outbox(),
            vec![
                op("folder", "folder_1", "upsert", folder_fields("Docs")),
                op("folder", "folder_1", "upsert", fields(json!({"name": "Papeles"}))),
                op("folder", "folder_1", "purge", Map::new()),
            ]
        );
        assert_eq!(
            test.count("SELECT count(*) FROM sync_purged WHERE space_id = 'personal' AND entity_id = 'folder_1'"),
            1
        );
        assert_eq!(
            test.count("SELECT count(*) FROM sync_field_clocks WHERE entity_id = 'folder_1'"),
            0
        );
    }

    #[test]
    fn untracked_columns_and_timezone_round_trips_are_not_changes() {
        let test = setup();
        test.write(|session| add_asset(session, "asset_1"));
        test.clear_outbox();
        test.write(|session| {
            session
                .update_where(
                    "assets",
                    &[
                        ("processing_state", text("failed_partial")),
                        ("updated_at", text("2026-01-01 13:00:00.000000")),
                        ("created_at", text("2026-01-01T12:00:00+00:00")),
                    ],
                    "id = ?",
                    &[text("asset_1")],
                )
                .map(|_| ())
        });
        test.write(|session| {
            session
                .update_where(
                    "assets",
                    &[("favorite", SqlValue::Integer(1))],
                    "id = ?",
                    &[text("asset_1")],
                )
                .map(|_| ())
        });
        assert_eq!(
            test.outbox(),
            vec![op("asset", "asset_1", "upsert", fields(json!({"favorite": true})))]
        );
    }

    #[test]
    fn field_clocks_follow_local_ops_and_hlc_increases() {
        let test = setup();
        test.write(|session| add_folder(session, "folder_1", "A"));
        test.write(|session| {
            session
                .update_where("folders", &[("name", text("B"))], "id = ?", &[text("folder_1")])
                .map(|_| ())
        });
        let hlcs = test.strings("SELECT hlc FROM sync_outbox ORDER BY seq");
        assert_eq!(hlcs.len(), 2);
        assert!(hlcs[0] < hlcs[1]);
        assert!(hlcs.iter().all(|hlc| hlc.ends_with(DEVICE)));
        assert_eq!(
            test.strings("SELECT hlc FROM sync_field_clocks WHERE field = 'name'"),
            vec![hlcs[1].clone()]
        );
        assert_eq!(
            test.strings("SELECT hlc FROM sync_field_clocks WHERE field = 'parent_id'"),
            vec![hlcs[0].clone()]
        );
        assert_eq!(
            test.strings("SELECT value FROM sync_state WHERE key = 'last_hlc'"),
            vec![hlcs[1].clone()]
        );
    }

    #[test]
    fn local_blob_refs_are_ignored_until_they_become_remote_with_parts_folded() {
        let test = setup();
        test.write(|session| add_asset(session, "asset_1"));
        test.clear_outbox();
        test.write(|session| add_blob(session, "blob_1", "asset_1", "local", "original", 0));
        assert!(test.outbox().is_empty());
        test.write(|session| {
            session.update_where(
                "blob_refs",
                &[("backend", text("telegram"))],
                "id = ?",
                &[text("blob_1")],
            )?;
            set_parts(session, "blob_1", 2)
        });
        test.write(|session| set_parts(session, "blob_1", 3));
        let recorded = test.outbox();
        assert_eq!(recorded.len(), 2);
        let mut names: Vec<&str> = recorded[0].3.keys().map(String::as_str).collect();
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
            recorded[0].3["parts"],
            json!([
                {"index": 0, "channel_id": -1001, "message_id": 10, "size_bytes": 100},
                {"index": 1, "channel_id": -1001, "message_id": 11, "size_bytes": 100},
            ])
        );
        let mut names: Vec<&str> = recorded[1].3.keys().map(String::as_str).collect();
        names.sort();
        assert_eq!(names, vec!["asset_id", "kind", "parts"]);
        assert_eq!(recorded[1].3["parts"].as_array().unwrap().len(), 3);
    }

    #[test]
    fn playback_blobs_are_captured_like_previews_once_remote() {
        let test = setup();
        test.write(|session| add_asset(session, "asset_1"));
        test.clear_outbox();
        test.write(|session| add_blob(session, "local_playback_p", "asset_1", "local", "playback", 0));
        assert!(test.outbox().is_empty());
        test.write(|session| add_blob(session, "blob_p", "asset_1", "telegram", "playback", 1));
        let recorded = test.outbox();
        assert_eq!(recorded.len(), 1);
        assert_eq!((recorded[0].0.as_str(), recorded[0].1.as_str()), ("blob", "blob_p"));
        assert_eq!(recorded[0].3["kind"], json!("playback"));
        assert_eq!(recorded[0].3["parts"].as_array().unwrap().len(), 1);
    }

    #[test]
    fn raw_sql_below_the_session_helpers_is_never_captured() {
        let test = setup();
        test.write(|session| {
            add_asset(session, "asset_1")?;
            add_blob(session, "blob_1", "asset_1", "telegram", "original", 1)
        });
        test.clear_outbox();
        test.write(|session| {
            session.conn().execute(
                "UPDATE blob_refs SET cipher_header_sha256 = ? WHERE id = 'blob_1'",
                [&"h".repeat(43)],
            )?;
            Ok(())
        });
        assert!(test.outbox().is_empty());
    }

    #[test]
    fn deleting_blob_refs_purges_only_remote_ones() {
        let test = setup();
        test.write(|session| {
            add_asset(session, "asset_1")?;
            add_blob(session, "blob_remote", "asset_1", "telegram", "original", 1)?;
            add_blob(session, "blob_local", "asset_1", "local", "thumbnail", 0)
        });
        test.clear_outbox();
        test.write(|session| {
            session
                .delete_where("blob_refs", "id IN ('blob_remote', 'blob_local')", &[])
                .map(|_| ())
        });
        assert_eq!(test.outbox(), vec![op("blob", "blob_remote", "purge", Map::new())]);
    }

    #[test]
    fn album_saves_net_bulk_replaced_items_into_adds_and_removals() {
        let test = setup();
        test.write(|session| {
            for asset_id in ["asset_a", "asset_b", "asset_c"] {
                add_asset(session, asset_id)?;
            }
            add_album(session, "album_1", "Viaje")?;
            for asset_id in ["asset_a", "asset_b"] {
                add_album_item(session, "album_1", asset_id, &now_text())?;
            }
            Ok(())
        });
        test.clear_outbox();
        let later = "2026-01-01 14:00:00.000000";
        test.write(|session| {
            session.update_where(
                "albums",
                &[("title", text("Viaje 2")), ("updated_at", text(later))],
                "id = ?",
                &[text("album_1")],
            )?;
            session.delete_where("album_assets", "album_id = ?", &[text("album_1")])?;
            for asset_id in ["asset_b", "asset_c"] {
                add_album_item(session, "album_1", asset_id, later)?;
            }
            Ok(())
        });
        let mut recorded = test.outbox();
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
    fn adding_assets_to_an_album_captures_only_the_new_pairs() {
        use crate::repositories::albums::SQLiteAlbumRepository;
        let test = setup();
        let first = now_text();
        test.write(|session| {
            for asset_id in ["asset_a", "asset_b", "asset_c"] {
                add_asset(session, asset_id)?;
            }
            add_album(session, "album_1", "Viaje")?;
            add_album_item(session, "album_1", "asset_a", &first)
        });
        test.clear_outbox();
        let at = chrono::DateTime::parse_from_rfc3339("2026-01-01T14:00:00Z")
            .unwrap()
            .with_timezone(&chrono::Utc);
        let albums = SQLiteAlbumRepository::new(test.db.clone());
        let ids = ["asset_a", "asset_c", "asset_c"].map(str::to_string);
        assert_eq!(albums.add_assets_sync("album_1", &ids, at).unwrap(), Some(1));
        assert_eq!(
            test.outbox(),
            vec![op(
                "album_item",
                "album_1:asset_c",
                "upsert",
                fields(json!({
                    "album_id": "album_1", "asset_id": "asset_c",
                    "created_at": "2026-01-01T14:00:00+00:00", "removed": false
                }))
            )]
        );
        // The member that was there keeps its date; the album row is not written.
        assert_eq!(
            test.strings("SELECT created_at FROM album_assets WHERE asset_id = 'asset_a'"),
            vec![first]
        );
        assert_eq!(albums.add_assets_sync("album_gone", &ids, at).unwrap(), None);
    }

    #[test]
    fn thumbnails_capture_only_once_backed_by_a_remote_blob() {
        let test = setup();
        test.write(|session| add_asset(session, "asset_1"));
        test.clear_outbox();
        test.write(|session| {
            add_blob(session, "local_thumbnail_t", "asset_1", "local", "thumbnail", 0)?;
            session.insert(
                "thumbnails",
                &[
                    ("id", text("thumb_1")),
                    ("asset_id", text("asset_1")),
                    ("blob_ref_id", text("local_thumbnail_t")),
                    ("width", SqlValue::Integer(64)),
                    ("height", SqlValue::Integer(48)),
                    ("created_at", text(&now_text())),
                ],
            )
        });
        assert!(test.outbox().is_empty());
        test.write(|session| {
            add_blob(session, "blob_t_remote", "asset_1", "telegram", "thumbnail", 1)?;
            session.update_where(
                "thumbnails",
                &[("blob_ref_id", text("blob_t_remote"))],
                "id = ?",
                &[text("thumb_1")],
            )?;
            session
                .delete_where("blob_refs", "id = ?", &[text("local_thumbnail_t")])
                .map(|_| ())
        });
        let thumbs: Vec<_> = test.outbox().into_iter().filter(|item| item.0 == "thumbnail").collect();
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
    fn sync_apply_sessions_and_detached_vaults_are_never_captured() {
        let test = setup();
        let mut info = Map::new();
        info.insert(SYNC_APPLY.to_owned(), Value::Bool(true));
        test.db
            .transaction_with_info(info, |session| add_folder(session, "folder_remote", "Remota"))
            .unwrap();
        assert!(test.outbox().is_empty());
        test.exec("DELETE FROM sync_state WHERE key = 'capture'");
        test.write(|session| add_folder(session, "folder_offline", "Sin vault"));
        assert!(test.outbox().is_empty());
    }

    #[test]
    fn databases_without_capture_installed_pay_nothing() {
        let test = TestDb::new();
        set_capture(&test.db, DEVICE);
        test.write(|session| add_folder(session, "folder_1", "A"));
        assert!(test.outbox().is_empty());
    }

    #[test]
    fn asset_origin_stays_on_this_device() {
        let test = setup();
        test.write(|session| {
            add_asset(session, "asset_imported")?;
            session
                .update_where(
                    "assets",
                    &[("origin", text("telegram_import"))],
                    "id = ?",
                    &[text("asset_imported")],
                )
                .map(|_| ())
        });
        let captured = test.outbox();
        assert_eq!(captured.len(), 1);
        assert!(!captured[0].3.contains_key("origin"));
    }

    #[test]
    fn changes_in_one_transaction_are_one_upsert_with_the_final_values() {
        let test = setup();
        test.write(|session| {
            add_folder(session, "folder_1", "A")?;
            session
                .update_where("folders", &[("name", text("B"))], "id = ?", &[text("folder_1")])
                .map(|_| ())
        });
        assert_eq!(
            test.outbox(),
            vec![op("folder", "folder_1", "upsert", folder_fields("B"))]
        );
    }

    #[test]
    fn a_rollback_drops_its_ops_and_its_pending_changes() {
        let test = setup();
        test.write(|session| add_folder(session, "folder_1", "A"));
        test.clear_outbox();
        let failed: Result<(), DbError> = test.db.transaction(|session| {
            session.delete_where("folders", "id = ?", &[text("folder_1")])?;
            add_folder(session, "folder_2", "B")?;
            Err(DbError::invalid("rolled back"))
        });
        assert!(failed.is_err());
        test.write(|session| add_folder(session, "folder_3", "C"));
        assert_eq!(
            test.outbox(),
            vec![op("folder", "folder_3", "upsert", folder_fields("C"))]
        );
        assert_eq!(test.count("SELECT count(*) FROM sync_purged"), 0);
        assert_eq!(test.count("SELECT count(*) FROM folders WHERE id = 'folder_1'"), 1);
    }

    #[test]
    fn bulk_album_item_deletes_are_published_as_removals() {
        let test = setup();
        test.write(|session| {
            add_asset(session, "asset_a")?;
            add_album(session, "album_1", "Viaje")?;
            add_album_item(session, "album_1", "asset_a", &now_text())
        });
        test.clear_outbox();
        test.write(|session| {
            session
                .delete_where("album_assets", "album_id = ?", &[text("album_1")])
                .map(|_| ())
        });
        assert_eq!(
            test.outbox(),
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
        let test = setup();
        test.write(|session| {
            add_folder(session, "folder_shared", "Familia")?;
            session.update_where(
                "folders",
                &[("space_id", text("spc_family"))],
                "id = ?",
                &[text("folder_shared")],
            )?;
            add_asset(session, "asset_shared")?;
            session.update_where(
                "assets",
                &[("space_id", text("spc_family"))],
                "id = ?",
                &[text("asset_shared")],
            )?;
            session.insert(
                "asset_sources",
                &[
                    ("asset_id", text("asset_shared")),
                    ("device_id", text("dev_x")),
                    ("kind", text("upload")),
                    ("label", text("")),
                    ("added_at", text(&now_text())),
                ],
            )
        });
        assert!(test.outbox().is_empty());
    }

    #[test]
    fn rows_of_a_shared_space_with_its_attach_marker_go_to_its_outbox() {
        let test = setup();
        test.exec(
            "INSERT INTO space_sync_state (space_id, key, value, updated_at) VALUES \
             ('spc_family', 'capture', '{\"vault_id\": \"spc_family\", \"device_id\": \"dev_capture\"}', \
             '2026-01-01 12:00:00.000000')",
        );
        test.write(|session| {
            add_folder(session, "folder_shared", "Familia")?;
            session.update_where(
                "folders",
                &[("space_id", text("spc_family"))],
                "id = ?",
                &[text("folder_shared")],
            )?;
            add_folder(session, "folder_other", "Otra")?;
            session
                .update_where(
                    "folders",
                    &[("space_id", text("spc_other"))],
                    "id = ?",
                    &[text("folder_other")],
                )
                .map(|_| ())
        });
        let spaces = test.strings("SELECT space_id || ':' || entity_id FROM sync_outbox ORDER BY seq");
        assert_eq!(spaces, vec!["spc_family:folder_shared".to_owned()]);
        assert_eq!(
            test.count(
                "SELECT count(*) FROM sync_field_clocks WHERE space_id = 'spc_family' AND entity_id = 'folder_shared'"
            ),
            4
        );
    }

    #[tokio::test]
    async fn folder_pins_stay_on_this_device_until_they_join_the_synced_fields() {
        use crate::repositories::folders::SQLiteFolderRepository;
        use bento_domain::drive::Folder;
        use bento_ports::repositories::FolderRepositoryPort;

        let test = setup();
        let folders = SQLiteFolderRepository::new(test.db.clone());
        let folder = Folder::new("folder_1", "Docs", None, *NOW, *NOW).unwrap();
        folders.add(&folder).await.unwrap();
        test.clear_outbox();
        folders.save(&folder.pin(1.5).unwrap()).await.unwrap();
        folders.save(&folder.pin(1.5).unwrap().unpin()).await.unwrap();
        let pinned = Folder::new("folder_2", "Fijada", None, *NOW, *NOW)
            .unwrap()
            .pin(3.0)
            .unwrap();
        folders.add(&pinned).await.unwrap();
        assert_eq!(
            test.outbox(),
            vec![op("folder", "folder_2", "upsert", folder_fields("Fijada"))]
        );
    }
}
