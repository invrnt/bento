//! Full local state for snapshots (`SnapshotSourcePort`) and for the initial publish (`FullStatePublisherPort`).
//!
//! Both work for one space (`space_id`): rows with a `space_id` column by it, thumbnails and asset sources by their
//! asset's space, album items by their album's space (a row whose asset or album is unknown here counts as personal,
//! like `records::asset_space`), devices only in the personal space, and that space's field clocks and tombstones.
//!
//! A shared space's snapshot also carries its `space` row and member registry (`space_apply`), and `attribution()`
//! lists the attribution columns; the initial publish never sends `space` or `member` (each op is published by its
//! writer, and they are not tracked tables).

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::sync::Arc;

use async_trait::async_trait;
use futures::StreamExt;
use rusqlite::Connection;
use rusqlite::types::Value as SqlValue;
use serde_json::{Map, Value};

use bento_domain::errors::DomainError;
use bento_domain::spaces::PERSONAL_SPACE_ID;
use bento_domain::sync::{SyncEntity, SyncOpKind};
use bento_ports::sync::{AttributionRow, EntityState, EntityStateStream, PurgedEntry, SnapshotSourcePort};

use crate::db::engine::Database;

use super::index_data::AssetIndexData;
use super::mapping::{
    ALBUM_ITEM, ASSET, ASSET_SOURCE, BLOB, BlobPartRow, DEVICE, FOLDER, PERSON, REMOVED_FIELD, Row, TELEGRAM_BACKEND,
    THUMBNAIL, THUMBNAIL_PACK, TRACKED_MODELS, TrackedModel, col, col_text, entity_key, load_pack_asset_ids,
    load_parts_for, query_rows, row_fields, split_album_item_key,
};
use super::placements;
use super::records::{
    Now, NowMs, OpWriter, load_capture_config, run_blocking, session_scope, sql_error, system_now_fn, system_now_ms_fn,
};
use super::space_apply;

const CHUNK: usize = 500;
/// `BlobKind::Original` (`bento_domain::storage`).
const ORIGINAL_KIND: &str = "original";

type RemoteSets = Arc<(HashSet<String>, HashSet<String>)>;

/// Snapshot states honour the hold rule: asset-scoped entities only for assets with a remote original.
#[derive(Clone)]
pub struct SQLiteSnapshotSource {
    db: Database,
    index: Arc<AssetIndexData>,
    space_id: String,
}

impl SQLiteSnapshotSource {
    /// Default: `space_id = PERSONAL_SPACE_ID`.
    pub fn new(db: Database, index: Arc<AssetIndexData>, space_id: &str) -> Self {
        Self {
            db,
            index,
            space_id: space_id.to_owned(),
        }
    }

    pub fn space_id(&self) -> &str {
        &self.space_id
    }

    pub fn iter_states(&self) -> EntityStateStream<'static> {
        let state = StreamState {
            db: self.db.clone(),
            index: self.index.clone(),
            space: self.space_id.clone(),
            phase: Phase::Init,
            pending: VecDeque::new(),
            remote: Arc::new((HashSet::new(), HashSet::new())),
        };
        futures::stream::unfold(state, |mut state| async move {
            loop {
                if let Some(next) = state.pending.pop_front() {
                    return Some((Ok(next), state));
                }
                if matches!(state.phase, Phase::Done) {
                    return None;
                }
                if let Err(err) = state.advance().await {
                    state.phase = Phase::Done;
                    state.pending.clear();
                    return Some((Err(err), state));
                }
            }
        })
        .boxed()
    }

    pub async fn purged(&self) -> Result<Vec<PurgedEntry>, DomainError> {
        let space = self.space_id.clone();
        run_blocking(&self.db, move |db| {
            session_scope(db, |conn| {
                let mut statement = conn
                    .prepare(
                        "SELECT entity, entity_id, hlc FROM sync_purged WHERE space_id = ? ORDER BY entity, entity_id",
                    )
                    .map_err(sql_error)?;
                let rows = statement
                    .query_map([&space], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
                    .map_err(sql_error)?;
                rows.collect::<Result<Vec<PurgedEntry>, _>>().map_err(sql_error)
            })
        })
        .await
    }

    /// Shared spaces: attribution of every folder, asset and album that has any (empty for the personal space).
    pub async fn attribution(&self) -> Result<Vec<AttributionRow>, DomainError> {
        if self.space_id == PERSONAL_SPACE_ID {
            return Ok(Vec::new());
        }
        let space = self.space_id.clone();
        run_blocking(&self.db, move |db| {
            session_scope(db, |conn| space_apply::attribution_rows(conn, &space))
        })
        .await
    }
}

#[async_trait]
impl SnapshotSourcePort for SQLiteSnapshotSource {
    fn iter_states(&self) -> EntityStateStream<'_> {
        SQLiteSnapshotSource::iter_states(self)
    }

    async fn purged(&self) -> Result<Vec<PurgedEntry>, DomainError> {
        SQLiteSnapshotSource::purged(self).await
    }

    async fn attribution(&self) -> Result<Vec<AttributionRow>, DomainError> {
        SQLiteSnapshotSource::attribution(self).await
    }
}

enum Phase {
    Init,
    /// Shared spaces: the `space` row and the member registry.
    Members,
    Rows {
        model: usize,
        cursor: ModelCursor,
    },
    Tombstones,
    Index,
    Done,
}

struct StreamState {
    db: Database,
    index: Arc<AssetIndexData>,
    space: String,
    phase: Phase,
    pending: VecDeque<EntityState>,
    /// (assets with a remote original, remote blob ids) of the space.
    remote: RemoteSets,
}

impl StreamState {
    async fn advance(&mut self) -> Result<(), DomainError> {
        let models = tracked_models(&self.space);
        match std::mem::replace(&mut self.phase, Phase::Done) {
            Phase::Init => {
                let space = self.space.clone();
                let sets = run_blocking(&self.db, move |db| {
                    session_scope(db, |conn| {
                        Ok((remote_assets(conn, &space)?, remote_blobs(conn, &space)?))
                    })
                })
                .await?;
                self.remote = Arc::new(sets);
                self.phase = Phase::Members;
            }
            Phase::Members => {
                if self.space != PERSONAL_SPACE_ID {
                    let space = self.space.clone();
                    let states = run_blocking(&self.db, move |db| {
                        session_scope(db, |conn| {
                            let mut states: Vec<EntityState> =
                                space_apply::space_state(conn, &space)?.into_iter().collect();
                            states.extend(space_apply::member_states(conn, &space)?);
                            Ok(states)
                        })
                    })
                    .await?;
                    self.pending.extend(states);
                }
                self.phase = Phase::Rows {
                    model: 0,
                    cursor: ModelCursor::default(),
                };
            }
            Phase::Rows { model, cursor } => {
                let Some(tracked) = models.get(model).copied() else {
                    self.phase = Phase::Tombstones;
                    return Ok(());
                };
                let (space, remote) = (self.space.clone(), self.remote.clone());
                let (cursor, states) = run_blocking(&self.db, move |db| {
                    session_scope(db, |conn| {
                        let mut cursor = cursor;
                        let Some(chunk) = cursor.next_chunk(conn, tracked, &space)? else {
                            return Ok((cursor, None));
                        };
                        let keyed: Vec<(String, &Row)> = chunk
                            .rows
                            .iter()
                            .filter(|row| publishable(tracked, row, &remote.0, &remote.1))
                            .map(|row| (entity_key(tracked, row), row))
                            .collect();
                        let keys: Vec<String> = keyed.iter().map(|(key, _)| key.clone()).collect();
                        let mut clocks = clocks_of(conn, &space, &tracked.entity, &keys)?;
                        let folder_field = placements::parent_field(&tracked.entity)
                            .filter(|_| space != PERSONAL_SPACE_ID)
                            .map(|(_, field)| field);
                        let mut waiting = match folder_field {
                            Some(_) => placements::waiting(conn, &space)?,
                            None => HashMap::new(),
                        };
                        let mut states: Vec<EntityState> = keyed
                            .into_iter()
                            .map(|(key, row)| EntityState {
                                entity: tracked.entity.clone(),
                                fields: chunk.fields(tracked, row),
                                clocks: clocks.remove(&key).unwrap_or_default(),
                                entity_id: key,
                            })
                            .collect();
                        for state in &mut states {
                            let folder = waiting.remove(&(state.entity, state.entity_id.clone()));
                            if let Some((field, folder_id)) = folder_field.zip(folder) {
                                state.fields.insert(field.to_owned(), Value::String(folder_id));
                            }
                        }
                        Ok((cursor, Some(states)))
                    })
                })
                .await?;
                match states {
                    Some(states) => {
                        self.pending.extend(states);
                        self.phase = Phase::Rows { model, cursor };
                    }
                    None => {
                        self.phase = Phase::Rows {
                            model: model + 1,
                            cursor: ModelCursor::default(),
                        }
                    }
                }
            }
            Phase::Tombstones => {
                let (space, remote) = (self.space.clone(), self.remote.clone());
                let states = run_blocking(&self.db, move |db| {
                    session_scope(db, |conn| album_item_tombstones(conn, &space, &remote.0))
                })
                .await?;
                self.pending.extend(states);
                self.phase = Phase::Index;
            }
            Phase::Index => {
                let (space, remote, index) = (self.space.clone(), self.remote.clone(), self.index.clone());
                let states = run_blocking(&self.db, move |db| {
                    session_scope(db, |conn| index_states(conn, &index, &space, &remote.0))
                })
                .await?;
                self.pending.extend(states);
                self.phase = Phase::Done;
            }
            Phase::Done => {}
        }
        Ok(())
    }
}

/// Removed album items keep only their clocks; snapshots carry them so stale re-adds stay removed.
fn album_item_tombstones(
    conn: &Connection,
    space_id: &str,
    remote: &HashSet<String>,
) -> Result<Vec<EntityState>, DomainError> {
    let keys: Vec<String> = {
        let mut statement = conn
            .prepare("SELECT DISTINCT entity_id FROM sync_field_clocks WHERE space_id = ? AND entity = ? AND field = ?")
            .map_err(sql_error)?;
        let rows = statement
            .query_map([space_id, SyncEntity::AlbumItem.as_str(), REMOVED_FIELD], |row| {
                row.get::<_, String>(0)
            })
            .map_err(sql_error)?;
        rows.collect::<Result<BTreeSet<String>, _>>()
            .map_err(sql_error)?
            .into_iter()
            .collect()
    };
    let mut states = Vec::new();
    for chunk in keys.chunks(CHUNK) {
        let mut clocks = clocks_of(conn, space_id, &SyncEntity::AlbumItem, chunk)?;
        for key in chunk {
            let Ok((album_id, asset_id)) = split_album_item_key(key) else {
                continue;
            };
            if !remote.contains(&asset_id) {
                continue;
            }
            let present = query_rows(
                conn,
                "SELECT 1 AS present FROM album_assets WHERE album_id = ? AND asset_id = ?",
                &[SqlValue::Text(album_id.clone()), SqlValue::Text(asset_id.clone())],
            )?;
            if !present.is_empty() {
                continue;
            }
            let album = query_rows(
                conn,
                "SELECT space_id FROM albums WHERE id = ?",
                &[SqlValue::Text(album_id.clone())],
            )?;
            if let Some(album) = album.first() {
                if col_text(album, "space_id").as_deref() != Some(space_id) {
                    continue;
                }
            }
            let mut fields = Map::new();
            fields.insert(REMOVED_FIELD.to_owned(), Value::Bool(true));
            fields.insert("album_id".to_owned(), Value::String(album_id));
            fields.insert("asset_id".to_owned(), Value::String(asset_id));
            states.push(EntityState {
                entity: SyncEntity::AlbumItem,
                entity_id: key.clone(),
                fields,
                clocks: clocks.remove(key).unwrap_or_default(),
            });
        }
    }
    Ok(states)
}

fn index_states(
    conn: &Connection,
    index: &AssetIndexData,
    space_id: &str,
    remote: &HashSet<String>,
) -> Result<Vec<EntityState>, DomainError> {
    let asset_ids: Vec<String> = index
        .indexed_asset_ids(conn)?
        .into_iter()
        .filter(|asset_id| remote.contains(asset_id))
        .collect();
    let data = index.read(conn, &asset_ids)?;
    let keys: Vec<String> = data.keys().cloned().collect();
    let mut clocks = clocks_of(conn, space_id, &SyncEntity::AssetIndex, &keys)?;
    Ok(data
        .into_iter()
        .map(|(asset_id, fields)| EntityState {
            entity: SyncEntity::AssetIndex,
            clocks: clocks.remove(&asset_id).unwrap_or_default(),
            entity_id: asset_id,
            fields,
        })
        .collect())
}

/// Initial publish: upserts with every synced field of every local entity, in chunked transactions.
#[derive(Clone)]
pub struct SQLiteFullStatePublisher {
    db: Database,
    index: Arc<AssetIndexData>,
    space_id: String,
    now_ms: NowMs,
    now: Now,
}

impl SQLiteFullStatePublisher {
    /// Defaults: `space_id = PERSONAL_SPACE_ID`, system clocks.
    pub fn new(db: Database, index: Arc<AssetIndexData>, space_id: &str) -> Self {
        Self::with_clock(db, index, space_id, system_now_ms_fn(), system_now_fn())
    }

    pub fn with_clock(db: Database, index: Arc<AssetIndexData>, space_id: &str, now_ms: NowMs, now: Now) -> Self {
        Self {
            db,
            index,
            space_id: space_id.to_owned(),
            now_ms,
            now,
        }
    }

    pub fn space_id(&self) -> &str {
        &self.space_id
    }

    pub async fn publish_full_state(&self) -> Result<i64, DomainError> {
        let space = self.space_id.clone();
        let (config, remote_blobs) = run_blocking(&self.db, move |db| {
            session_scope(db, |conn| Ok((load_capture_config(conn)?, remote_blobs(conn, &space)?)))
        })
        .await?;
        let Some(config) = config else {
            return Ok(0);
        };
        let remote_blobs = Arc::new(remote_blobs);
        let mut count = 0;
        for tracked in tracked_models(&self.space_id) {
            let mut cursor = ModelCursor::default();
            loop {
                let (space, config, blobs) = (self.space_id.clone(), config.clone(), remote_blobs.clone());
                let (now_ms, now) = (self.now_ms.clone(), self.now.clone());
                let (next, written) = run_blocking(&self.db, move |db| {
                    session_scope(db, |conn| {
                        let mut cursor = cursor;
                        let Some(chunk) = cursor.next_chunk(conn, tracked, &space)? else {
                            return Ok((None, 0));
                        };
                        let mut writer = OpWriter::new(conn, config, now_ms, now);
                        for row in &chunk.rows {
                            if tracked.is(&BLOB) && col_text(row, "backend").as_deref() != Some(TELEGRAM_BACKEND) {
                                continue;
                            }
                            if (tracked.is(&THUMBNAIL) || tracked.is(&THUMBNAIL_PACK))
                                && !col_text(row, "blob_ref_id").is_some_and(|blob_id| blobs.contains(&blob_id))
                            {
                                continue;
                            }
                            writer.emit(
                                tracked.entity.clone(),
                                &entity_key(tracked, row),
                                SyncOpKind::Upsert,
                                chunk.fields(tracked, row),
                                &space,
                            )?;
                        }
                        Ok((Some(cursor), writer.count))
                    })
                })
                .await?;
                count += written;
                match next {
                    Some(next) => cursor = next,
                    None => break,
                }
            }
        }
        let (space, index) = (self.space_id.clone(), self.index.clone());
        let asset_ids = run_blocking(&self.db, move |db| {
            session_scope(db, |conn| {
                let existing: HashSet<String> = strings(
                    conn,
                    "SELECT id FROM assets WHERE space_id = ?",
                    &[SqlValue::Text(space.clone())],
                )?
                .into_iter()
                .collect();
                Ok(index
                    .indexed_asset_ids(conn)?
                    .into_iter()
                    .filter(|asset_id| existing.contains(asset_id))
                    .collect::<Vec<String>>())
            })
        })
        .await?;
        for chunk in asset_ids.chunks(CHUNK) {
            let (space, config, index, chunk) = (
                self.space_id.clone(),
                config.clone(),
                self.index.clone(),
                chunk.to_vec(),
            );
            let (now_ms, now) = (self.now_ms.clone(), self.now.clone());
            count += run_blocking(&self.db, move |db| {
                session_scope(db, |conn| {
                    let data = index.read(conn, &chunk)?;
                    let mut writer = OpWriter::new(conn, config, now_ms, now);
                    for (asset_id, fields) in data {
                        writer.emit(SyncEntity::AssetIndex, &asset_id, SyncOpKind::Upsert, fields, &space)?;
                    }
                    Ok(writer.count)
                })
            })
            .await?;
        }
        Ok(count)
    }
}

/// The device registry and people belong to the personal space.
fn tracked_models(space_id: &str) -> Vec<&'static TrackedModel> {
    TRACKED_MODELS
        .iter()
        .copied()
        .filter(|tracked| space_id == PERSONAL_SPACE_ID || !(tracked.is(&DEVICE) || tracked.is(&PERSON)))
        .collect()
}

/// `column` (an asset or album id) names a row of `space_id`; unknown parents count as personal.
fn in_space(column: &str, parent: &str, space_id: &str) -> (String, Vec<SqlValue>) {
    if space_id == PERSONAL_SPACE_ID {
        (
            format!("{column} NOT IN (SELECT id FROM {parent} WHERE space_id != ?)"),
            vec![SqlValue::Text(PERSONAL_SPACE_ID.to_owned())],
        )
    } else {
        (
            format!("{column} IN (SELECT id FROM {parent} WHERE space_id = ?)"),
            vec![SqlValue::Text(space_id.to_owned())],
        )
    }
}

fn space_filter(tracked: &TrackedModel, space_id: &str) -> Option<(String, Vec<SqlValue>)> {
    if tracked.is(&THUMBNAIL) || tracked.is(&ASSET_SOURCE) {
        return Some(in_space("asset_id", "assets", space_id));
    }
    if tracked.is(&ALBUM_ITEM) {
        return Some(in_space("album_id", "albums", space_id));
    }
    if tracked.is(&DEVICE) || tracked.is(&PERSON) {
        return None;
    }
    Some(("space_id = ?".to_owned(), vec![SqlValue::Text(space_id.to_owned())]))
}

fn strings(conn: &Connection, sql: &str, params: &[SqlValue]) -> Result<Vec<String>, DomainError> {
    let mut statement = conn.prepare(sql).map_err(sql_error)?;
    let rows = statement
        .query_map(rusqlite::params_from_iter(params.iter()), |row| {
            row.get::<_, Option<String>>(0)
        })
        .map_err(sql_error)?;
    let mut values = Vec::new();
    for row in rows {
        if let Some(value) = row.map_err(sql_error)? {
            values.push(value);
        }
    }
    Ok(values)
}

fn remote_assets(conn: &Connection, space_id: &str) -> Result<HashSet<String>, DomainError> {
    let (scope, scope_params) = in_space("asset_id", "assets", space_id);
    let mut params = vec![
        SqlValue::Text(ORIGINAL_KIND.to_owned()),
        SqlValue::Text(TELEGRAM_BACKEND.to_owned()),
        SqlValue::Text(space_id.to_owned()),
    ];
    params.extend(scope_params);
    let sql = format!(
        "SELECT asset_id FROM blob_refs WHERE kind = ? AND backend = ? AND asset_id IS NOT NULL AND space_id = ? \
         AND {scope}"
    );
    Ok(strings(conn, &sql, &params)?
        .into_iter()
        .filter(|asset_id| !asset_id.is_empty())
        .collect())
}

fn remote_blobs(conn: &Connection, space_id: &str) -> Result<HashSet<String>, DomainError> {
    let params = [
        SqlValue::Text(TELEGRAM_BACKEND.to_owned()),
        SqlValue::Text(space_id.to_owned()),
    ];
    Ok(strings(
        conn,
        "SELECT id FROM blob_refs WHERE backend = ? AND space_id = ?",
        &params,
    )?
    .into_iter()
    .collect())
}

fn publishable(tracked: &TrackedModel, row: &Row, remote: &HashSet<String>, remote_blobs: &HashSet<String>) -> bool {
    let has = |set: &HashSet<String>, column: &str| col_text(row, column).is_some_and(|value| set.contains(&value));
    if tracked.is(&ASSET) {
        return has(remote, "id");
    }
    if tracked.is(&THUMBNAIL) {
        return has(remote, "asset_id") && has(remote_blobs, "blob_ref_id");
    }
    if tracked.is(&THUMBNAIL_PACK) {
        return has(remote_blobs, "blob_ref_id");
    }
    if tracked.is(&ALBUM_ITEM) || tracked.is(&ASSET_SOURCE) {
        return has(remote, "asset_id");
    }
    if tracked.is(&BLOB) {
        return col_text(row, "backend").as_deref() == Some(TELEGRAM_BACKEND);
    }
    true
}

/// One chunk of rows with the blob parts and pack entries `row_fields` needs.
struct LoadedChunk {
    rows: Vec<Row>,
    parts: HashMap<String, Vec<BlobPartRow>>,
    packs: HashMap<String, Vec<String>>,
}

impl LoadedChunk {
    fn load(conn: &Connection, tracked: &TrackedModel, rows: Vec<Row>) -> Result<Self, DomainError> {
        let ids: Vec<String> = rows.iter().filter_map(|row| col_text(row, "id")).collect();
        let parts = if tracked.is(&BLOB) {
            load_parts_for(conn, &ids)?
        } else {
            HashMap::new()
        };
        let packs = if tracked.is(&THUMBNAIL_PACK) {
            load_pack_asset_ids(conn, &ids)?
        } else {
            HashMap::new()
        };
        Ok(Self { rows, parts, packs })
    }

    fn fields(&self, tracked: &TrackedModel, row: &Row) -> Map<String, Value> {
        let id = col_text(row, "id").unwrap_or_default();
        let parts = self.parts.get(&id).map(Vec::as_slice).unwrap_or(&[]);
        let packs = self.packs.get(&id).map(Vec::as_slice).unwrap_or(&[]);
        row_fields(tracked, row, parts, packs)
    }
}

/// Keyset position in one tracked table of one space (folders: parents-first order, by offset).
#[derive(Default)]
struct ModelCursor {
    last: Option<Vec<SqlValue>>,
    folder_order: Option<Vec<String>>,
    offset: usize,
}

impl ModelCursor {
    /// The next chunk of rows of `tracked` in `space_id`, `None` once exhausted.
    fn next_chunk(
        &mut self,
        conn: &Connection,
        tracked: &TrackedModel,
        space_id: &str,
    ) -> Result<Option<LoadedChunk>, DomainError> {
        if tracked.is(&FOLDER) {
            return self.next_folders(conn, space_id);
        }
        let key_columns = tracked.key_columns();
        let mut conditions: Vec<String> = Vec::new();
        let mut params: Vec<SqlValue> = Vec::new();
        if let Some(last) = &self.last {
            if key_columns.len() == 1 {
                conditions.push(format!("{} > ?", key_columns[0]));
            } else {
                let marks = vec!["?"; key_columns.len()].join(", ");
                conditions.push(format!("({}) > ({marks})", key_columns.join(", ")));
            }
            params.extend(last.iter().cloned());
        }
        if let Some((scope, scope_params)) = space_filter(tracked, space_id) {
            conditions.push(scope);
            params.extend(scope_params);
        }
        let filter = if conditions.is_empty() {
            String::new()
        } else {
            format!(" WHERE {}", conditions.join(" AND "))
        };
        let sql = format!(
            "SELECT * FROM {}{filter} ORDER BY {} LIMIT {CHUNK}",
            tracked.table,
            key_columns.join(", ")
        );
        let rows = query_rows(conn, &sql, &params)?;
        let Some(tail) = rows.last() else {
            return Ok(None);
        };
        self.last = Some(key_columns.iter().map(|column| col(tail, column).clone()).collect());
        Ok(Some(LoadedChunk::load(conn, tracked, rows)?))
    }

    fn next_folders(&mut self, conn: &Connection, space_id: &str) -> Result<Option<LoadedChunk>, DomainError> {
        if self.folder_order.is_none() {
            self.folder_order = Some(folder_order(conn, space_id)?);
        }
        let order = self.folder_order.as_deref().unwrap_or(&[]);
        if self.offset >= order.len() {
            return Ok(None);
        }
        let end = (self.offset + CHUNK).min(order.len());
        let chunk: Vec<String> = order[self.offset..end].to_vec();
        self.offset = end;
        let marks = vec!["?"; chunk.len()].join(", ");
        let params: Vec<SqlValue> = chunk.iter().map(|id| SqlValue::Text(id.clone())).collect();
        let mut found: HashMap<String, Row> =
            query_rows(conn, &format!("SELECT * FROM folders WHERE id IN ({marks})"), &params)?
                .into_iter()
                .filter_map(|row| col_text(&row, "id").map(|id| (id, row)))
                .collect();
        let rows: Vec<Row> = chunk.iter().filter_map(|id| found.remove(id)).collect();
        Ok(Some(LoadedChunk::load(conn, &FOLDER, rows)?))
    }
}

/// Folder ids of a space, parents before children (then by id); cycles stop the depth walk.
fn folder_order(conn: &Connection, space_id: &str) -> Result<Vec<String>, DomainError> {
    let rows = query_rows(
        conn,
        "SELECT id, parent_id FROM folders WHERE space_id = ?",
        &[SqlValue::Text(space_id.into())],
    )?;
    let parents: HashMap<String, Option<String>> = rows
        .iter()
        .filter_map(|row| col_text(row, "id").map(|id| (id, col_text(row, "parent_id"))))
        .collect();
    let mut depth: HashMap<String, i64> = HashMap::new();
    let mut ids: Vec<String> = parents.keys().cloned().collect();
    ids.sort();
    for folder_id in &ids {
        let mut seen: Vec<String> = Vec::new();
        let mut current: Option<String> = Some(folder_id.clone());
        while let Some(id) = current.clone() {
            if !parents.contains_key(&id) || depth.contains_key(&id) || seen.contains(&id) {
                break;
            }
            seen.push(id.clone());
            current = parents[&id].clone();
        }
        let base = current.as_ref().and_then(|id| depth.get(id).copied()).unwrap_or(0);
        for (offset, item) in seen.iter().rev().enumerate() {
            depth.insert(item.clone(), base + offset as i64 + 1);
        }
    }
    ids.sort_by(|left, right| {
        let key = |id: &String| (depth.get(id).copied().unwrap_or(0), id.clone());
        key(left).cmp(&key(right))
    });
    Ok(ids)
}

/// Field clocks of many entities of one kind in one space (entity id → field → hlc).
fn clocks_of(
    conn: &Connection,
    space_id: &str,
    entity: &SyncEntity,
    keys: &[String],
) -> Result<HashMap<String, BTreeMap<String, String>>, DomainError> {
    let mut clocks: HashMap<String, BTreeMap<String, String>> = HashMap::new();
    for chunk in keys.chunks(CHUNK) {
        let marks = vec!["?"; chunk.len()].join(", ");
        let mut params = vec![
            SqlValue::Text(space_id.to_owned()),
            SqlValue::Text(entity.as_str().to_owned()),
        ];
        params.extend(chunk.iter().map(|key| SqlValue::Text(key.clone())));
        let mut statement = conn
            .prepare(&format!(
                "SELECT entity_id, field, hlc FROM sync_field_clocks WHERE space_id = ? AND entity = ? \
                 AND entity_id IN ({marks})"
            ))
            .map_err(sql_error)?;
        let rows = statement
            .query_map(rusqlite::params_from_iter(params.iter()), |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                ))
            })
            .map_err(sql_error)?;
        for row in rows {
            let (entity_id, field, hlc) = row.map_err(sql_error)?;
            clocks.entry(entity_id).or_default().insert(field, hlc);
        }
    }
    Ok(clocks)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sync::test_support::*;
    use futures::TryStreamExt;

    fn source(test: &TestDb, space: &str) -> SQLiteSnapshotSource {
        SQLiteSnapshotSource::new(test.db.clone(), Arc::new(index(test)), space)
    }

    fn index(test: &TestDb) -> AssetIndexData {
        AssetIndexData::new(test.db.clone(), Arc::new(TestClock), None, None, None)
    }

    struct TestClock;

    impl bento_ports::repositories::ClockPort for TestClock {
        fn now(&self) -> chrono::DateTime<chrono::Utc> {
            *NOW
        }
    }

    fn seed(test: &TestDb) {
        test.write(|session| {
            add_folder(session, "fld_child", "Child")?;
            add_folder(session, "fld_root", "Root")?;
            session.update_where(
                "folders",
                &[("parent_id", SqlValue::Text("fld_root".into()))],
                "id = ?",
                &[SqlValue::Text("fld_child".into())],
            )?;
            add_asset(session, "asset_remote")?;
            add_asset(session, "asset_local")?;
            add_blob(session, "blob_remote", "asset_remote", "telegram", "original", 1)?;
            add_blob(session, "blob_local", "asset_local", "local", "original", 0)?;
            add_album(session, "alb_1", "Trip")?;
            add_album_item(session, "alb_1", "asset_remote", &now_text())?;
            add_album_item(session, "alb_1", "asset_local", &now_text())
        });
    }

    #[tokio::test]
    async fn snapshots_honour_the_hold_rule_and_order_folders_parents_first() {
        let test = TestDb::new();
        seed(&test);
        let states: Vec<EntityState> = source(&test, PERSONAL_SPACE_ID)
            .iter_states()
            .try_collect()
            .await
            .unwrap();
        let ids: Vec<(String, String)> = states
            .iter()
            .map(|state| (state.entity.as_str().to_owned(), state.entity_id.clone()))
            .collect();
        let folders: Vec<&str> = ids
            .iter()
            .filter(|(entity, _)| entity == "folder")
            .map(|(_, id)| id.as_str())
            .collect();
        assert_eq!(folders, vec!["fld_root", "fld_child"]);
        assert!(ids.contains(&("asset".into(), "asset_remote".into())));
        assert!(!ids.contains(&("asset".into(), "asset_local".into())));
        assert!(ids.contains(&("blob".into(), "blob_remote".into())));
        assert!(!ids.contains(&("blob".into(), "blob_local".into())));
        assert!(ids.contains(&("album_item".into(), "alb_1:asset_remote".into())));
        assert!(!ids.contains(&("album_item".into(), "alb_1:asset_local".into())));
        let blob = states.iter().find(|state| state.entity_id == "blob_remote").unwrap();
        assert_eq!(blob.fields["parts"][0]["message_id"], 10);
        let family: Vec<EntityState> = source(&test, "spc_family").iter_states().try_collect().await.unwrap();
        assert!(family.is_empty());
    }

    #[tokio::test]
    async fn removed_album_items_travel_as_tombstones_and_purges_are_listed() {
        let test = TestDb::new();
        seed(&test);
        test.exec(
            "INSERT INTO sync_field_clocks (space_id, entity, entity_id, field, hlc) VALUES \
             ('personal', 'album_item', 'alb_2:asset_remote', 'removed', '0000000000000001-000000-dev_a'); \
             INSERT INTO sync_purged (space_id, entity, entity_id, hlc, purged_at) VALUES \
             ('personal', 'asset', 'gone', '0000000000000002-000000-dev_a', '2026-01-01 12:00:00.000000')",
        );
        let source = source(&test, PERSONAL_SPACE_ID);
        let states: Vec<EntityState> = source.iter_states().try_collect().await.unwrap();
        let tombstone = states
            .iter()
            .find(|state| state.entity_id == "alb_2:asset_remote")
            .unwrap();
        assert_eq!(tombstone.fields["removed"], Value::Bool(true));
        assert_eq!(tombstone.clocks["removed"], "0000000000000001-000000-dev_a");
        assert_eq!(
            source.purged().await.unwrap(),
            vec![(
                "asset".to_owned(),
                "gone".to_owned(),
                "0000000000000002-000000-dev_a".to_owned()
            )]
        );
    }

    #[tokio::test]
    async fn the_initial_publish_emits_upserts_for_every_publishable_row() {
        let test = TestDb::new();
        seed(&test);
        let publisher = SQLiteFullStatePublisher::with_clock(
            test.db.clone(),
            Arc::new(index(&test)),
            PERSONAL_SPACE_ID,
            ticking_ms(),
            fixed_now(),
        );
        assert_eq!(publisher.publish_full_state().await.unwrap(), 0);
        set_capture(&test.db, "dev_local");
        test.clear_outbox();
        let count = publisher.publish_full_state().await.unwrap();
        let outbox = test.outbox();
        assert_eq!(count, outbox.len() as i64);
        let ids: Vec<(&str, &str)> = outbox
            .iter()
            .map(|(entity, id, _, _)| (entity.as_str(), id.as_str()))
            .collect();
        assert!(ids.contains(&("asset", "asset_local")));
        assert!(ids.contains(&("blob", "blob_remote")));
        assert!(!ids.contains(&("blob", "blob_local")));
        assert_eq!(ids.iter().position(|id| *id == ("folder", "fld_root")), Some(0));
    }

    #[test]
    fn folder_order_survives_cycles() {
        let conn = memory_db();
        conn.execute_batch("PRAGMA foreign_keys=OFF;").unwrap();
        conn.execute_batch(
            "INSERT INTO folders (id, name, parent_id, created_at, updated_at, space_id) VALUES \
             ('a', 'A', 'b', '2026-01-01 00:00:00.000000', '2026-01-01 00:00:00.000000', 'personal'), \
             ('b', 'B', 'a', '2026-01-01 00:00:00.000000', '2026-01-01 00:00:00.000000', 'personal'), \
             ('c', 'C', NULL, '2026-01-01 00:00:00.000000', '2026-01-01 00:00:00.000000', 'personal');",
        )
        .unwrap();
        let order = folder_order(&conn, PERSONAL_SPACE_ID).unwrap();
        assert_eq!(order.len(), 3);
    }
}

#[async_trait]
impl bento_ports::sync::FullStatePublisherPort for SQLiteFullStatePublisher {
    async fn publish_full_state(&self) -> Result<i64, DomainError> {
        SQLiteFullStatePublisher::publish_full_state(self).await
    }
}
