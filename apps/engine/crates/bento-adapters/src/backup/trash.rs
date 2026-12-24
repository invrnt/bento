//! SQLite trash catalog: trashed assets/folders, restore, and catalog purge
//! through the `Session` helpers (so sync sees it).

use std::collections::{BTreeSet, HashSet};
use std::sync::Arc;

use async_trait::async_trait;
use chrono::{DateTime, Duration, Utc};
use rusqlite::types::Value;
use rusqlite::{Connection, OptionalExtension, Row, params_from_iter};

use bento_domain::backup::BackupFileState;
use bento_domain::errors::DomainError;
use bento_domain::jobs::JobStatus;
use bento_domain::spaces::{PERSONAL_SPACE_ID, SpacePerson, SpaceScope};
use bento_domain::storage::BlobKind;
use bento_domain::trash::{DEFAULT_TRASH_RETENTION_DAYS, SharedTrashRow, TrashItem, TrashItemType, purge_at};
use bento_ports::repositories::ClockPort;
use bento_ports::trash::{PurgeBlob, PurgeScope, TrashRepositoryPort};

use crate::backup::repositories::IN_CHUNK;
use crate::backup::sql::{
    DbExt, IN_LIST, db_err, id_list, opt_time, parse_enum, placeholders, query_blob_refs, req_time, sql_err, sum_sql,
    text_values, to_db_time,
};
use crate::db::{Database, Session};
use crate::repositories::pagination::decode_offset_cursor;
use crate::repositories::space_filter::by_space;
use crate::spaces::attribution::{MemberNames, member_names};
use crate::spaces::trash_seen;

/// The trashed assets and folders of `scope` (`None`: of every space) as one relation, a [`ListingRow`] per row.
/// `shared`: whether any can be of a shared space, whose items count from when this device saw them there.
fn listing(scope: Option<&SpaceScope>, shared: bool) -> String {
    let part = |table: &str, entity: &str, columns: &str| {
        let (hint, space) = match scope {
            Some(scope) => {
                let (hint, condition) = by_space(table, scope);
                (hint, format!(" AND {condition}"))
            }
            None => Default::default(),
        };
        let counted_from = if shared {
            trash_seen::start_sql(entity, table)
        } else {
            "deleted_at".to_owned()
        };
        format!(
            "SELECT {columns}, deleted_at, {counted_from} AS counted_from, space_id, added_by_user_id, \
             deleted_by_user_id FROM {table}{hint} WHERE deleted_at IS NOT NULL{space}"
        )
    };
    format!(
        "{} UNION ALL {}",
        part("assets", "asset", "'asset' AS type, id, filename AS name, size_bytes"),
        part("folders", "folder", "'folder' AS type, id, name, 0 AS size_bytes")
    )
}

/// One page of the trash, latest first. Parameters: the limit and the offset.
fn page_sql(scope: &SpaceScope) -> String {
    format!(
        "SELECT * FROM ({}) ORDER BY deleted_at DESC, id DESC LIMIT ? OFFSET ?",
        listing(Some(scope), !scope.is_personal())
    )
}

struct ListingRow {
    type_: TrashItemType,
    id: String,
    name: String,
    size_bytes: i64,
    deleted_at: DateTime<Utc>,
    /// When its days in the trash began.
    counted_from: DateTime<Utc>,
    space_id: String,
    added_by: Option<i64>,
    deleted_by: Option<i64>,
}

fn listing_row(row: &Row<'_>) -> rusqlite::Result<ListingRow> {
    let type_: String = row.get("type")?;
    let size_bytes: Option<i64> = row.get("size_bytes")?;
    Ok(ListingRow {
        type_: parse_enum(&type_)?,
        id: row.get("id")?,
        name: row.get("name")?,
        size_bytes: size_bytes.unwrap_or(0),
        deleted_at: req_time(row, "deleted_at")?,
        counted_from: req_time(row, "counted_from")?,
        space_id: row.get("space_id")?,
        added_by: row.get("added_by_user_id")?,
        deleted_by: row.get("deleted_by_user_id")?,
    })
}

pub struct SQLiteTrashRepository {
    db: Database,
    clock: Arc<dyn ClockPort>,
    retention_days: i64,
}

impl SQLiteTrashRepository {
    /// `retention_days` defaults to `DEFAULT_TRASH_RETENTION_DAYS`.
    pub fn new(db: Database, clock: Arc<dyn ClockPort>, retention_days: Option<i64>) -> Self {
        Self {
            db,
            clock,
            retention_days: retention_days.unwrap_or(DEFAULT_TRASH_RETENTION_DAYS),
        }
    }

    /// Defaults: `cursor = None`, `limit = 50`.
    pub async fn list(
        &self,
        cursor: Option<&str>,
        limit: i64,
        scope: &SpaceScope,
    ) -> Result<(Vec<TrashItem>, Option<String>), DomainError> {
        let offset = decode_offset_cursor(cursor);
        let limit = limit.clamp(1, 200);
        self.db.read(|conn| {
            let rows = query_listing(
                conn,
                &page_sql(scope),
                &[Value::Integer(limit + 1), Value::Integer(offset)],
            )?;
            let has_more = rows.len() as i64 > limit;
            let names = names_of(conn, &rows)?;
            let items = rows
                .into_iter()
                .take(limit as usize)
                .map(|row| self.item(conn, row, &names))
                .collect::<Result<Vec<_>, _>>()?;
            Ok((items, has_more.then(|| (offset + limit).to_string())))
        })
    }

    /// Default: `limit = 500`.
    pub async fn trashed_ids(&self, limit: i64, scope: &SpaceScope) -> Result<Vec<String>, DomainError> {
        self.db.read(|conn| {
            let sql = format!(
                "SELECT * FROM ({}) ORDER BY deleted_at DESC, id DESC LIMIT ?",
                listing(Some(scope), !scope.is_personal())
            );
            let rows = query_listing(conn, &sql, &[Value::Integer(limit.max(1))])?;
            Ok(rows.into_iter().map(|row| row.id).collect())
        })
    }

    /// The spaces of the trashed items among `ids`.
    pub async fn spaces_of(&self, ids: &[String]) -> Result<BTreeSet<String>, DomainError> {
        if ids.is_empty() {
            return Ok(BTreeSet::new());
        }
        self.db.read(|conn| {
            let mut spaces = BTreeSet::new();
            for table in ["assets", "folders"] {
                for chunk in ids.chunks(IN_CHUNK) {
                    let sql = format!(
                        "SELECT DISTINCT space_id FROM {table} WHERE id IN ({}) AND deleted_at IS NOT NULL",
                        placeholders(chunk.len())
                    );
                    spaces.extend(query_strings(conn, &sql, &text_values(chunk))?);
                }
            }
            Ok(spaces)
        })
    }

    /// Of every space. Default: `limit = 100`.
    pub async fn expired(&self, now: DateTime<Utc>, limit: i64) -> Result<Vec<TrashItem>, DomainError> {
        let cutoff = now - Duration::days(self.retention_days);
        let limit = limit.max(1);
        self.db.read(|conn| {
            let sql = format!(
                "SELECT * FROM ({}) WHERE counted_from <= ? ORDER BY counted_from ASC, id ASC LIMIT ? OFFSET ?",
                listing(None, true)
            );
            let mut found = Vec::new();
            let mut offset = 0;
            loop {
                let rows = query_listing(
                    conn,
                    &sql,
                    &[
                        Value::Text(to_db_time(&cutoff)),
                        Value::Integer(limit),
                        Value::Integer(offset),
                    ],
                )?;
                let read = rows.len() as i64;
                let names = names_of(conn, &rows)?;
                for row in rows {
                    let item = self.item(conn, row, &names)?;
                    // A shared folder also waits for what was put in it later.
                    if item.purge_at <= now {
                        found.push(item);
                    }
                    if found.len() as i64 == limit {
                        return Ok(found);
                    }
                }
                if read < limit {
                    return Ok(found);
                }
                offset += read;
            }
        })
    }

    /// Restore trashed items; an item whose parent folder is still trashed moves to the root.
    pub async fn restore(&self, ids: &[String]) -> Result<i64, DomainError> {
        if ids.is_empty() {
            return Ok(0);
        }
        let now = Value::Text(to_db_time(&self.clock.now()));
        self.db.write(|session| {
            let folders = trashed_with_parent(session, "folders", "parent_id", ids)?;
            let assets = trashed_with_parent(session, "assets", "folder_id", ids)?;
            for (table, rows) in [("folders", &folders), ("assets", &assets)] {
                for (id, _) in rows {
                    session
                        .update_where(
                            table,
                            &[("deleted_at", Value::Null), ("updated_at", now.clone())],
                            "id = ?",
                            &[Value::Text(id.clone())],
                        )
                        .map_err(db_err)?;
                }
            }
            for (table, column, rows) in [("folders", "parent_id", &folders), ("assets", "folder_id", &assets)] {
                for (id, parent) in rows {
                    let Some(parent) = parent else { continue };
                    if !folder_visible(session, parent)? {
                        session
                            .update_where(table, &[(column, Value::Null)], "id = ?", &[Value::Text(id.clone())])
                            .map_err(db_err)?;
                    }
                }
            }
            Ok((folders.len() + assets.len()) as i64)
        })
    }

    pub async fn expand(&self, ids: &[String]) -> Result<PurgeScope, DomainError> {
        self.db.read(|conn| expand(conn, ids))
    }

    pub async fn purge_blobs(&self, asset_ids: &[String]) -> Result<Vec<PurgeBlob>, DomainError> {
        if asset_ids.is_empty() {
            return Ok(Vec::new());
        }
        self.db.read(|conn| {
            let params = [id_list(asset_ids)];
            let refs = query_blob_refs(
                conn,
                &format!("FROM blob_refs WHERE blob_refs.asset_id {IN_LIST}"),
                &params,
            )
            .map_err(sql_err)?;
            let deleted: HashSet<String> = query_strings(
                conn,
                &format!("SELECT id FROM blob_refs WHERE asset_id {IN_LIST} AND remote_deleted_at IS NOT NULL"),
                &params,
            )?
            .into_iter()
            .collect();
            Ok(refs
                .into_iter()
                .map(|blob_ref| PurgeBlob {
                    remote_deleted: deleted.contains(&blob_ref.id),
                    blob_ref,
                })
                .collect())
        })
    }

    pub async fn mark_remote_deleted(&self, blob_ids: &[String]) -> Result<(), DomainError> {
        if blob_ids.is_empty() {
            return Ok(());
        }
        let now = Value::Text(to_db_time(&self.clock.now()));
        self.db.write(|session| {
            session
                .update_where(
                    "blob_refs",
                    &[("remote_deleted_at", now)],
                    &format!("id {IN_LIST}"),
                    &[id_list(blob_ids)],
                )
                .map_err(db_err)?;
            Ok(())
        })
    }

    pub async fn thumbnail_asset_ids(&self, asset_ids: &[String]) -> Result<HashSet<String>, DomainError> {
        if asset_ids.is_empty() {
            return Ok(HashSet::new());
        }
        self.db.read(|conn| {
            let params = [id_list(asset_ids), Value::Text(BlobKind::Thumbnail.as_str().to_owned())];
            let sql = format!(
                "SELECT asset_id FROM blob_refs WHERE asset_id {IN_LIST} AND kind = ? AND asset_id IS NOT NULL"
            );
            Ok(query_strings(conn, &sql, &params)?.into_iter().collect())
        })
    }

    /// The rows of `scope` in a shared space. A row of this device names its author once its creation was sent: until
    /// then the op that creates it is still in the outbox.
    pub async fn shared_rows(&self, scope: &PurgeScope) -> Result<Vec<SharedTrashRow>, DomainError> {
        self.db.read(|conn| {
            let mut rows = Vec::new();
            for (table, entity, ids) in [
                ("assets", "asset", &scope.asset_ids),
                ("folders", "folder", &scope.folder_ids),
            ] {
                // A folder that came back after a purge is only for the organizer to purge again (`sync/apply.rs`).
                let purged_before = format!(
                    "EXISTS (SELECT 1 FROM sync_purged p WHERE p.space_id = t.space_id AND p.entity = 'folder' \
                     AND p.entity = '{entity}' AND p.entity_id = t.id)"
                );
                for chunk in ids.chunks(IN_CHUNK) {
                    let sql = format!(
                        "SELECT coalesce(s.state IN ('active', 'bootstrapping'), 0), coalesce(s.role = 'owner', 0), \
                         CASE WHEN {purged_before} THEN NULL ELSE t.added_by_user_id END, \
                         NOT {purged_before} AND EXISTS (SELECT 1 FROM sync_outbox o WHERE o.space_id = t.space_id AND o.entity = '{entity}' \
                         AND o.entity_id = t.id AND json_extract(o.fields, '$.created_at') IS NOT NULL) \
                         FROM {table} t LEFT JOIN spaces s ON s.id = t.space_id \
                         WHERE t.id IN ({}) AND t.space_id != ?",
                        placeholders(chunk.len())
                    );
                    let mut params = text_values(chunk);
                    params.push(Value::Text(PERSONAL_SPACE_ID.to_owned()));
                    let mut statement = conn.prepare(&sql).map_err(sql_err)?;
                    let found = statement
                        .query_map(params_from_iter(params), |row| {
                            Ok(SharedTrashRow {
                                mounted: row.get(0)?,
                                owned: row.get(1)?,
                                added_by: row.get(2)?,
                                unsent: row.get(3)?,
                            })
                        })
                        .map_err(sql_err)?
                        .collect::<rusqlite::Result<Vec<_>>>()
                        .map_err(sql_err)?;
                    rows.extend(found);
                }
            }
            Ok(rows)
        })
    }

    /// Removes catalog rows after their blobs were deleted remotely and locally.
    pub async fn purge(&self, ids: &[String]) -> Result<i64, DomainError> {
        self.db.write(|session| {
            let scope = expand(session, ids)?;
            if scope.top_level_ids.is_empty() {
                return Ok(0);
            }
            let asset_ids = &scope.asset_ids;
            if !asset_ids.is_empty() {
                let params = vec![id_list(asset_ids)];
                let in_assets = format!("asset_id {IN_LIST}");
                session
                    .delete_where("thumbnails", &in_assets, &params)
                    .map_err(db_err)?;
                session
                    .delete_where("album_assets", &in_assets, &params)
                    .map_err(db_err)?;
                // `BlobRefModel.parts` cascades ("all, delete-orphan"): parts go first.
                session
                    .delete_where(
                        "blob_parts",
                        &format!("blob_ref_id IN (SELECT id FROM blob_refs WHERE asset_id {IN_LIST})"),
                        &params,
                    )
                    .map_err(db_err)?;
                session.delete_where("blob_refs", &in_assets, &params).map_err(db_err)?;
                // Before the assets (the asset delete runs last, after these
                // bulk statements): `jobs.asset_id` is `ON DELETE SET NULL`, so queued jobs would no longer match.
                session
                    .update_where(
                        "backup_files",
                        &[
                            ("state", Value::Text(BackupFileState::Skipped.as_str().to_owned())),
                            ("asset_id", Value::Null),
                        ],
                        &in_assets,
                        &params,
                    )
                    .map_err(db_err)?;
                let mut job_params = params.clone();
                job_params.push(Value::Text(JobStatus::Queued.as_str().to_owned()));
                job_params.push(Value::Text(JobStatus::Retrying.as_str().to_owned()));
                session
                    .delete_where("jobs", &format!("{in_assets} AND status IN (?, ?)"), &job_params)
                    .map_err(db_err)?;
                session
                    .delete_where("assets", &format!("id {IN_LIST}"), &params)
                    .map_err(db_err)?;
            }
            // Children first so no row is left pointing at a deleted parent.
            for folder_id in scope.folder_ids.iter().rev() {
                session
                    .delete_where("folders", "id = ?", &[Value::Text(folder_id.clone())])
                    .map_err(db_err)?;
            }
            for (entity, ids) in [("asset", &scope.asset_ids), ("folder", &scope.folder_ids)] {
                session
                    .execute(
                        &format!("DELETE FROM trash_seen WHERE entity = ? AND entity_id {IN_LIST}"),
                        params_from_iter([Value::Text(entity.to_owned()), id_list(ids)]),
                    )
                    .map_err(sql_err)?;
            }
            Ok(scope.top_level_ids.len() as i64)
        })
    }

    fn item(&self, conn: &Connection, row: ListingRow, names: &MemberNames) -> Result<TrashItem, DomainError> {
        let mut size = row.size_bytes;
        let mut counted_from = row.counted_from;
        if row.type_ == TrashItemType::Folder {
            let mut folder_ids = vec![row.id.clone()];
            folder_ids.extend(descendants(conn, std::slice::from_ref(&row.id))?);
            let sql = format!("SELECT {} FROM assets WHERE folder_id {IN_LIST}", sum_sql("size_bytes"));
            size = conn
                .query_row(&sql, [id_list(&folder_ids)], |row| row.get(0))
                .map_err(sql_err)?;
            if row.space_id != PERSONAL_SPACE_ID {
                counted_from = counted_from.max(latest_start(conn, &folder_ids)?.unwrap_or(counted_from));
            }
        }
        let person = |user_id: Option<i64>| {
            user_id.map(|user_id| SpacePerson {
                user_id,
                name: names.get(&(row.space_id.clone(), user_id)).cloned(),
            })
        };
        Ok(TrashItem {
            added_by: person(row.added_by),
            deleted_by: person(row.deleted_by),
            id: row.id,
            type_: row.type_,
            name: row.name,
            size_bytes: size,
            // Never later than when it was seen here, whatever the date a peer sent.
            deleted_at: row.deleted_at.min(row.counted_from),
            purge_at: purge_at(counted_from, self.retention_days),
            space_id: row.space_id,
        })
    }
}

#[async_trait]
impl TrashRepositoryPort for SQLiteTrashRepository {
    async fn list(
        &self,
        cursor: Option<&str>,
        limit: i64,
        scope: &SpaceScope,
    ) -> Result<(Vec<TrashItem>, Option<String>), DomainError> {
        SQLiteTrashRepository::list(self, cursor, limit, scope).await
    }

    async fn restore(&self, ids: &[String]) -> Result<i64, DomainError> {
        SQLiteTrashRepository::restore(self, ids).await
    }

    async fn expired(&self, now: DateTime<Utc>, limit: i64) -> Result<Vec<TrashItem>, DomainError> {
        SQLiteTrashRepository::expired(self, now, limit).await
    }

    async fn purge(&self, ids: &[String]) -> Result<i64, DomainError> {
        SQLiteTrashRepository::purge(self, ids).await
    }
}

/// The latest moment something in these folders of a shared space went to the trash with them.
fn latest_start(conn: &Connection, folder_ids: &[String]) -> Result<Option<DateTime<Utc>>, DomainError> {
    let sql = format!(
        "SELECT max(at) AS at FROM (SELECT {} AS at FROM folders WHERE id {IN_LIST} \
         UNION ALL SELECT {} FROM assets WHERE folder_id {IN_LIST})",
        trash_seen::start_sql("folder", "folders"),
        trash_seen::start_sql("asset", "assets")
    );
    let ids = id_list(folder_ids);
    conn.query_row(&sql, [&ids, &ids], |row| opt_time(row, "at"))
        .map_err(sql_err)
}

fn query_listing(conn: &Connection, sql: &str, params: &[Value]) -> Result<Vec<ListingRow>, DomainError> {
    let mut statement = conn.prepare(sql).map_err(sql_err)?;
    statement
        .query_map(params_from_iter(params.iter()), listing_row)
        .map_err(sql_err)?
        .collect::<rusqlite::Result<Vec<_>>>()
        .map_err(sql_err)
}

/// Names of the members of the shared spaces in `rows`.
fn names_of(conn: &Connection, rows: &[ListingRow]) -> Result<MemberNames, DomainError> {
    let spaces: BTreeSet<&str> = rows
        .iter()
        .filter(|row| row.added_by.is_some() || row.deleted_by.is_some())
        .map(|row| row.space_id.as_str())
        .collect();
    member_names(conn, &spaces).map_err(sql_err)
}

fn query_strings(conn: &Connection, sql: &str, params: &[Value]) -> Result<Vec<String>, DomainError> {
    let mut statement = conn.prepare(sql).map_err(sql_err)?;
    statement
        .query_map(params_from_iter(params.iter()), |row| row.get(0))
        .map_err(sql_err)?
        .collect::<rusqlite::Result<Vec<_>>>()
        .map_err(sql_err)
}

/// `(id, parent)` of the trashed rows of `table` among `ids`.
fn trashed_with_parent(
    conn: &Connection,
    table: &str,
    parent_column: &str,
    ids: &[String],
) -> Result<Vec<(String, Option<String>)>, DomainError> {
    let mut found = Vec::new();
    for chunk in ids.chunks(IN_CHUNK) {
        let sql = format!(
            "SELECT id, {parent_column} FROM {table} WHERE id IN ({}) AND deleted_at IS NOT NULL",
            placeholders(chunk.len())
        );
        let mut statement = conn.prepare(&sql).map_err(sql_err)?;
        let rows = statement
            .query_map(params_from_iter(text_values(chunk)), |row| {
                Ok((row.get(0)?, row.get(1)?))
            })
            .map_err(sql_err)?;
        for row in rows {
            found.push(row.map_err(sql_err)?);
        }
    }
    Ok(found)
}

fn expand(conn: &Connection, ids: &[String]) -> Result<PurgeScope, DomainError> {
    if ids.is_empty() {
        return Ok(PurgeScope::default());
    }
    let params = [id_list(ids)];
    let top_assets = query_strings(
        conn,
        &format!("SELECT id FROM assets WHERE id {IN_LIST} AND deleted_at IS NOT NULL"),
        &params,
    )?;
    let top_folders = query_strings(
        conn,
        &format!("SELECT id FROM folders WHERE id {IN_LIST} AND deleted_at IS NOT NULL"),
        &params,
    )?;
    let mut folder_ids = top_folders.clone();
    folder_ids.extend(descendants(conn, &top_folders)?);
    let nested_assets = if folder_ids.is_empty() {
        Vec::new()
    } else {
        query_strings(
            conn,
            &format!("SELECT id FROM assets WHERE folder_id {IN_LIST}"),
            &[id_list(&folder_ids)],
        )?
    };
    let asset_ids = unique(top_assets.iter().chain(nested_assets.iter()));
    let top: HashSet<&String> = top_assets.iter().chain(top_folders.iter()).collect();
    let top_level_ids = unique(ids.iter().filter(|id| top.contains(id)));
    Ok(PurgeScope {
        top_level_ids,
        asset_ids,
        folder_ids,
    })
}

/// `tuple(dict.fromkeys(items))`: first occurrence order, duplicates dropped.
fn unique<'a>(items: impl Iterator<Item = &'a String>) -> Vec<String> {
    let mut seen = HashSet::new();
    items.filter(|item| seen.insert(item.as_str())).cloned().collect()
}

/// Every folder below `roots` (breadth first), cycle-safe.
fn descendants(conn: &Connection, roots: &[String]) -> Result<Vec<String>, DomainError> {
    let mut found = Vec::new();
    let mut seen: HashSet<String> = roots.iter().cloned().collect();
    let mut frontier: Vec<String> = roots.to_vec();
    while !frontier.is_empty() {
        let sql = format!("SELECT id FROM folders WHERE parent_id {IN_LIST}");
        let children: Vec<String> = query_strings(conn, &sql, &[id_list(&frontier)])?
            .into_iter()
            .filter(|child| seen.insert(child.clone()))
            .collect();
        found.extend(children.iter().cloned());
        frontier = children;
    }
    Ok(found)
}

/// Whether the folder and every ancestor exist and are not trashed.
fn folder_visible(session: &Session<'_>, folder_id: &str) -> Result<bool, DomainError> {
    let mut seen = HashSet::new();
    let mut current = Some(folder_id.to_owned());
    while let Some(id) = current {
        if !seen.insert(id.clone()) {
            break;
        }
        let row: Option<(Option<String>, Option<String>)> = session
            .query_row("SELECT deleted_at, parent_id FROM folders WHERE id = ?", [&id], |row| {
                Ok((row.get(0)?, row.get(1)?))
            })
            .optional()
            .map_err(sql_err)?;
        match row {
            Some((None, parent)) => current = parent,
            _ => return Ok(false),
        }
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use chrono::TimeDelta;

    use super::*;
    use crate::db::test_support::{FixedClock, migrated_database, now, query_plan};

    fn exec(db: &Database, sql: &str, params: Vec<Value>) {
        db.with_conn(|conn| {
            conn.execute(sql, params_from_iter(params))?;
            Ok(())
        })
        .unwrap();
    }

    fn folder(db: &Database, id: &str, parent: Option<&str>, deleted: Option<DateTime<Utc>>) {
        exec(
            db,
            "INSERT INTO folders (id, name, parent_id, created_at, updated_at, deleted_at) VALUES (?, ?, ?, ?, ?, ?)",
            vec![
                Value::Text(id.into()),
                Value::Text(format!("{id}-name")),
                parent.map_or(Value::Null, |p| Value::Text(p.into())),
                Value::Text(to_db_time(&now())),
                Value::Text(to_db_time(&now())),
                deleted.map_or(Value::Null, |at| Value::Text(to_db_time(&at))),
            ],
        );
    }

    fn asset(db: &Database, id: &str, folder_id: Option<&str>, size: i64, deleted: Option<DateTime<Utc>>) {
        exec(
            db,
            "INSERT INTO assets (id, kind, mode, folder_id, filename, original_filename, mime_type, size_bytes, sha256, \
             processing_state, created_at, updated_at, deleted_at) \
             VALUES (?, 'image', 'managed', ?, ?, ?, 'image/jpeg', ?, 'abc', 'indexed', ?, ?, ?)",
            vec![
                Value::Text(id.into()),
                folder_id.map_or(Value::Null, |f| Value::Text(f.into())),
                Value::Text(format!("{id}.jpg")),
                Value::Text(format!("{id}.jpg")),
                Value::Integer(size),
                Value::Text(to_db_time(&now())),
                Value::Text(to_db_time(&now())),
                deleted.map_or(Value::Null, |at| Value::Text(to_db_time(&at))),
            ],
        );
    }

    fn count(db: &Database, sql: &str) -> i64 {
        db.with_conn(|conn| Ok(conn.query_row(sql, [], |row| row.get(0))?))
            .unwrap()
    }

    fn repo(db: &Database) -> SQLiteTrashRepository {
        SQLiteTrashRepository::new(db.clone(), FixedClock::new(now()), None)
    }

    #[test]
    fn the_personal_trash_is_planned_as_it_was_without_spaces() {
        let (_dir, db) = migrated_database();
        let page = [Value::Integer(51), Value::Integer(0)];
        let plan = |scope: &SpaceScope| query_plan(&db, &page_sql(scope), &page);
        // Without spaces: the same relation with no condition on them.
        let unscoped = format!(
            "SELECT * FROM ({}) ORDER BY deleted_at DESC, id DESC LIMIT ? OFFSET ?",
            listing(None, false)
        );
        // The scans and sorts of a plan; SQLite numbers its subqueries, so the numbers do not count.
        let costly = |plan: &str| -> Vec<String> {
            plan.lines()
                .filter(|step| step.starts_with("SCAN") || step.starts_with("USE TEMP"))
                .map(|step| step.chars().filter(|c| !c.is_ascii_digit()).collect())
                .collect()
        };
        let personal = plan(&SpaceScope::default());
        assert_eq!(
            costly(&personal),
            costly(&query_plan(&db, &unscoped, &page)),
            "{personal}"
        );
        assert!(
            personal.contains("SEARCH shared USING COVERING INDEX ix_assets_space_id"),
            "{personal}"
        );

        let family = plan(&SpaceScope::one("spc_a"));
        assert!(
            family.contains("SEARCH assets USING INDEX ix_assets_space_id"),
            "{family}"
        );
        assert!(
            family.contains("SEARCH folders USING INDEX ix_folders_space_id"),
            "{family}"
        );
    }

    #[tokio::test]
    async fn shared_rows_say_who_added_what_and_what_is_not_sent() {
        let (_dir, db) = migrated_database();
        let gone = Some(now());
        folder(&db, "f1", None, gone);
        for id in ["mine", "theirs", "fresh"] {
            asset(&db, id, Some("f1"), 1, None);
        }
        asset(&db, "personal", None, 1, gone);
        let text = |value: &str| Value::Text(value.into());
        let at = to_db_time(&now());
        exec(
            &db,
            "INSERT INTO spaces (id, kind, role, state, created_at, notify, updated_at) \
             VALUES ('spc_a', 'shared', 'member', 'active', ?1, 1, ?1)",
            vec![text(&at)],
        );
        exec(
            &db,
            "UPDATE folders SET space_id = 'spc_a', added_by_user_id = 2",
            vec![],
        );
        exec(
            &db,
            "UPDATE assets SET space_id = 'spc_a', added_by_user_id = CASE id WHEN 'mine' THEN 2 WHEN 'theirs' THEN 1 \
             END WHERE id != 'personal'",
            vec![],
        );
        exec(
            &db,
            "INSERT INTO sync_outbox (op_id, hlc, entity, entity_id, kind, fields, size_bytes, created_at, space_id) \
             VALUES ('op1', 'h', 'asset', 'fresh', 'upsert', ?, 1, ?, 'spc_a')",
            vec![text("{\"created_at\": \"2026-01-01\"}"), text(&at)],
        );
        let repo = repo(&db);
        let scope = repo.expand(&["f1".into(), "personal".into()]).await.unwrap();
        let mut rows = repo.shared_rows(&scope).await.unwrap();
        rows.sort_by_key(|row| (row.added_by, row.unsent));
        let row = |added_by, unsent| SharedTrashRow {
            mounted: true,
            owned: false,
            added_by,
            unsent,
        };
        assert_eq!(
            rows,
            [
                row(None, true),
                row(Some(1), false),
                row(Some(2), false),
                row(Some(2), false)
            ]
        );
        exec(
            &db,
            "INSERT INTO sync_purged (space_id, entity, entity_id, hlc, purged_at) VALUES ('spc_a', 'folder', 'f1', 'h', ?)",
            vec![text(&at)],
        );
        let folder_only = PurgeScope {
            asset_ids: Vec::new(),
            ..scope.clone()
        };
        let came_back = repo.shared_rows(&folder_only).await.unwrap();
        assert_eq!(
            came_back,
            [row(None, false)],
            "it came back after a purge: nobody but the organizer"
        );
        exec(&db, "UPDATE spaces SET role = 'owner' WHERE id = 'spc_a'", vec![]);
        assert!(repo.shared_rows(&scope).await.unwrap().iter().all(|row| row.owned));
        for (state, mounted) in [("bootstrapping", true), ("closed", false)] {
            exec(&db, "UPDATE spaces SET state = ? WHERE id = 'spc_a'", vec![text(state)]);
            let rows = repo.shared_rows(&scope).await.unwrap();
            assert!(rows.iter().all(|row| row.mounted == mounted), "{state}");
        }
        exec(&db, "DELETE FROM spaces WHERE id = 'spc_a'", vec![]);
        assert!(repo.shared_rows(&scope).await.unwrap().iter().all(|row| !row.mounted));
    }

    #[tokio::test]
    async fn lists_newest_first_with_folder_sizes_and_cursor() {
        let (_dir, db) = migrated_database();
        let t = now();
        folder(&db, "f1", None, Some(t - TimeDelta::days(1)));
        folder(&db, "f2", Some("f1"), None);
        asset(&db, "a1", Some("f1"), 10, None);
        asset(&db, "a2", Some("f2"), 5, None);
        asset(&db, "a3", None, 7, Some(t));
        let repo = repo(&db);
        let (items, cursor) = repo.list(None, 1, &SpaceScope::default()).await.unwrap();
        assert_eq!(items[0].id, "a3");
        assert_eq!(items[0].size_bytes, 7);
        assert_eq!(cursor.as_deref(), Some("1"));
        let (items, cursor) = repo.list(cursor.as_deref(), 1, &SpaceScope::default()).await.unwrap();
        assert_eq!(items[0].id, "f1");
        assert_eq!(items[0].type_, TrashItemType::Folder);
        assert_eq!(items[0].size_bytes, 15);
        assert_eq!(
            items[0].purge_at,
            t - TimeDelta::days(1) + TimeDelta::days(DEFAULT_TRASH_RETENTION_DAYS)
        );
        assert!(cursor.is_none());
        assert_eq!(
            repo.trashed_ids(500, &SpaceScope::default()).await.unwrap(),
            vec!["a3".to_owned(), "f1".to_owned()]
        );
    }

    #[tokio::test]
    async fn the_trash_of_a_space_holds_its_own_items_and_says_who() {
        let (_dir, db) = migrated_database();
        let gone = Some(now());
        for id in ["mine", "a", "b"] {
            asset(&db, id, None, 1, gone);
        }
        folder(&db, "folder_a", None, gone);
        exec(&db, "UPDATE folders SET space_id = 'spc_a'", vec![]);
        exec(
            &db,
            "UPDATE assets SET space_id = 'spc_' || id, added_by_user_id = 7, deleted_by_user_id = 8 WHERE id != 'mine'",
            vec![],
        );
        exec(
            &db,
            "INSERT INTO spaces (id, kind, role, state, created_at, notify, updated_at) \
             VALUES ('spc_a', 'shared', 'member', 'active', ?1, 1, ?1), \
                    ('spc_b', 'shared', 'member', 'active', ?1, 1, ?1)",
            vec![Value::Text(to_db_time(&now()))],
        );
        exec(
            &db,
            "INSERT INTO space_members (space_id, user_id, name, role, sign_pub, box_pub, key_version, added_at) \
             VALUES ('spc_a', 7, 'Ana', 'member', '', '', 1, ?1), ('spc_b', 8, 'Beto', 'member', '', '', 1, ?1)",
            vec![Value::Text(to_db_time(&now()))],
        );
        let repo = repo(&db);
        let all = SpaceScope::all(["spc_a".to_owned(), "spc_b".to_owned()]);
        for (scope, expected) in [
            (SpaceScope::default(), vec!["mine"]),
            (SpaceScope::one("spc_a"), vec!["folder_a", "a"]),
            (SpaceScope::one("spc_b"), vec!["b"]),
            (all, vec!["mine", "folder_a", "b", "a"]),
        ] {
            let (items, _) = repo.list(None, 50, &scope).await.unwrap();
            assert_eq!(items.iter().map(|item| item.id.as_str()).collect::<Vec<_>>(), expected);
            assert_eq!(repo.trashed_ids(50, &scope).await.unwrap(), expected);
        }
        let (items, _) = repo.list(None, 50, &SpaceScope::one("spc_a")).await.unwrap();
        let person = |user_id, name: Option<&str>| {
            Some(SpacePerson {
                user_id,
                name: name.map(str::to_owned),
            })
        };
        assert_eq!((&items[0].added_by, &items[0].deleted_by), (&None, &None));
        // The member of another space does not lend their name.
        assert_eq!(items[1].added_by, person(7, Some("Ana")));
        assert_eq!(items[1].deleted_by, person(8, None));
        assert_eq!(
            repo.spaces_of(&["mine".into(), "a".into(), "gone".into()])
                .await
                .unwrap(),
            BTreeSet::from(["personal".to_owned(), "spc_a".to_owned()])
        );
    }

    #[tokio::test]
    async fn expired_respects_retention() {
        let (_dir, db) = migrated_database();
        let t = now();
        asset(&db, "old", None, 1, Some(t - TimeDelta::days(40)));
        asset(&db, "new", None, 1, Some(t - TimeDelta::days(2)));
        let expired = repo(&db).expired(t, 100).await.unwrap();
        assert_eq!(
            expired.iter().map(|item| item.id.as_str()).collect::<Vec<_>>(),
            vec!["old"]
        );
    }

    #[tokio::test]
    async fn restore_moves_orphans_to_the_root() {
        let (_dir, db) = migrated_database();
        let t = now();
        folder(&db, "trashed", None, Some(t));
        asset(&db, "child", Some("trashed"), 1, Some(t));
        folder(&db, "parent", None, Some(t));
        asset(&db, "kept", Some("parent"), 1, Some(t));
        let repo = repo(&db);
        let restored = repo
            .restore(&["child".into(), "parent".into(), "kept".into(), "missing".into()])
            .await
            .unwrap();
        assert_eq!(restored, 3);
        assert_eq!(
            count(
                &db,
                "SELECT count(*) FROM assets WHERE id = 'child' AND folder_id IS NULL"
            ),
            1
        );
        assert_eq!(
            count(
                &db,
                "SELECT count(*) FROM assets WHERE id = 'kept' AND folder_id = 'parent'"
            ),
            1
        );
        assert_eq!(
            count(&db, "SELECT count(*) FROM assets WHERE deleted_at IS NOT NULL"),
            0
        );
        assert_eq!(repo.restore(&[]).await.unwrap(), 0);
    }

    /// Undoing a transfer of a whole library restores more ids than a statement takes parameters (32,766).
    #[tokio::test]
    async fn any_number_of_items_is_restored() {
        let (_dir, db) = migrated_database();
        let gone = now();
        folder(&db, "trip", None, Some(gone));
        asset(&db, "first", Some("trip"), 1, Some(gone));
        asset(&db, "last", None, 1, Some(gone));
        let mut ids = vec!["trip".to_owned(), "first".to_owned()];
        ids.extend((0..33_000).map(|n| format!("missing_{n}")));
        ids.push("last".to_owned());
        let repo = repo(&db);
        assert_eq!(
            repo.spaces_of(&ids).await.unwrap(),
            BTreeSet::from(["personal".to_owned()])
        );
        assert_eq!(repo.restore(&ids).await.unwrap(), 3);
        assert_eq!(count(&db, "SELECT count(*) FROM assets WHERE deleted_at IS NULL"), 2);
        assert_eq!(
            count(
                &db,
                "SELECT count(*) FROM assets WHERE id = 'first' AND folder_id = 'trip'"
            ),
            1
        );
    }

    #[tokio::test]
    async fn purge_removes_folder_trees_and_their_assets() {
        let (_dir, db) = migrated_database();
        let t = now();
        folder(&db, "top", None, Some(t));
        folder(&db, "sub", Some("top"), None);
        asset(&db, "deep", Some("sub"), 3, None);
        asset(&db, "alive", None, 3, None);
        let repo = repo(&db);
        let scope = repo
            .expand(&["top".into(), "alive".into(), "top".into()])
            .await
            .unwrap();
        assert_eq!(scope.top_level_ids, vec!["top".to_owned()]);
        assert_eq!(scope.asset_ids, vec!["deep".to_owned()]);
        assert_eq!(scope.folder_ids, vec!["top".to_owned(), "sub".to_owned()]);
        assert_eq!(repo.purge(&["top".into(), "alive".into()]).await.unwrap(), 1);
        assert_eq!(count(&db, "SELECT count(*) FROM folders"), 0);
        assert_eq!(count(&db, "SELECT count(*) FROM assets"), 1);
        assert_eq!(repo.purge(&["alive".into()]).await.unwrap(), 0);
        assert!(repo.purge_blobs(&[]).await.unwrap().is_empty());
        assert!(repo.thumbnail_asset_ids(&["alive".into()]).await.unwrap().is_empty());
    }

    /// Statement order: `DELETE FROM assets` runs last,
    /// after the bulk `UPDATE backup_files` / `DELETE FROM jobs`, so queued jobs still match the purged asset ids
    /// instead of being nulled first by `jobs.asset_id ON DELETE SET NULL`.
    #[tokio::test]
    async fn purge_drops_pending_jobs_before_the_asset_row() {
        let (_dir, db) = migrated_database();
        asset(&db, "gone", None, 3, Some(now()));
        for (id, status) in [
            ("j_queued", "queued"),
            ("j_retrying", "retrying"),
            ("j_done", "succeeded"),
        ] {
            exec(
                &db,
                "INSERT INTO jobs (id, type, status, priority, payload, attempts, max_attempts, abandoned, asset_id, \
                 created_at, updated_at) VALUES (?, 'ocr', ?, 1, '{}', 0, 3, 0, 'gone', ?, ?)",
                vec![
                    Value::Text(id.into()),
                    Value::Text(status.into()),
                    Value::Text(to_db_time(&now())),
                    Value::Text(to_db_time(&now())),
                ],
            );
        }
        assert_eq!(repo(&db).purge(&["gone".into()]).await.unwrap(), 1);
        assert_eq!(count(&db, "SELECT count(*) FROM assets"), 0);
        assert_eq!(
            count(&db, "SELECT count(*) FROM jobs WHERE id IN ('j_queued', 'j_retrying')"),
            0
        );
        assert_eq!(
            count(
                &db,
                "SELECT count(*) FROM jobs WHERE id = 'j_done' AND asset_id IS NULL"
            ),
            1
        );
    }
}
