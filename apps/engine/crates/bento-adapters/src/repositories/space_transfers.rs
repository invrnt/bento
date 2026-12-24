//! SQLite `SpaceTransferRepositoryPort`: copies and moves between spaces (migration 0019), device-local and never
//! synced, so plain SQL outside the change-capturing session helpers.

use std::collections::{HashMap, HashSet};
use std::str::FromStr;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use rusqlite::types::Value;
use rusqlite::{Connection, OptionalExtension, Row, ToSql, params, params_from_iter};

use bento_domain::errors::DomainError;
use bento_domain::jobs::JobType;
use bento_domain::space_transfer::{
    SPACE_TRANSFER_UPLOAD_FAILED, SpaceTransfer, StoredCopy, TransferCounts, TransferFolder, TransferItem,
    TransferItemStatus, TransferMode, TreeFolder,
};
use bento_domain::spaces::SpaceScope;
use bento_domain::storage::{BlobKind, StorageBackend};
use bento_ports::space_transfers::SpaceTransferRepositoryPort;

use crate::db::engine::{Database, DbError};
use crate::db::models::{format_datetime, parse_datetime};
use crate::repositories::batching::{chunks, in_condition};
use crate::repositories::space_filter::{added_by_me, in_live_folder, in_scope};

const TRANSFER_COLUMNS: &str = "id, mode, source_space_id, target_space_id, target_album_id, created_at, updated_at, \
                                cancelled_at, finished_at, undone_at";
const ITEM_COLUMNS: &str = "item.transfer_id, item.idx, item.source_asset_id, item.target_folder_id, \
                            item.copy_asset_id, item.created, item.status, item.error";
/// Written like the condition of `ix_space_transfer_items_open`: SQLite only uses a partial index for a query that has
/// its condition word by word.
const OPEN: &str = "status IN ('pending', 'copying', 'stored')";
/// Items an undo has to put back: the ones that have a copy.
const TO_PUT_BACK: &str = "status IN ('stored', 'done', 'failed') AND (created OR status != 'failed')";
/// Statuses of a job that will still run, or runs.
const ACTIVE_JOB: &str = "status IN ('queued', 'running', 'retrying')";

#[derive(Clone)]
pub struct SQLiteSpaceTransferRepository {
    db: Database,
}

impl SQLiteSpaceTransferRepository {
    pub fn new(db: Database) -> Self {
        Self { db }
    }
}

fn invalid(what: &str, value: impl std::fmt::Display) -> rusqlite::Error {
    rusqlite::Error::FromSqlConversionFailure(
        0,
        rusqlite::types::Type::Text,
        Box::new(DbError::invalid(format!("invalid {what}: {value}"))),
    )
}

fn datetime(row: &Row<'_>, column: &str) -> rusqlite::Result<Option<DateTime<Utc>>> {
    let text: Option<String> = row.get(column)?;
    match text {
        None => Ok(None),
        Some(text) => parse_datetime(&text).map(Some).ok_or_else(|| invalid(column, text)),
    }
}

fn transfer_from_row(row: &Row<'_>) -> rusqlite::Result<SpaceTransfer> {
    let mode: String = row.get("mode")?;
    Ok(SpaceTransfer {
        id: row.get("id")?,
        mode: TransferMode::from_str(&mode).map_err(|_| invalid("mode", &mode))?,
        source_space_id: row.get("source_space_id")?,
        target_space_id: row.get("target_space_id")?,
        target_album_id: row.get("target_album_id")?,
        created_at: datetime(row, "created_at")?.ok_or_else(|| invalid("created_at", "NULL"))?,
        updated_at: datetime(row, "updated_at")?.ok_or_else(|| invalid("updated_at", "NULL"))?,
        cancelled_at: datetime(row, "cancelled_at")?,
        finished_at: datetime(row, "finished_at")?,
        undone_at: datetime(row, "undone_at")?,
    })
}

fn item_status(text: &str) -> rusqlite::Result<TransferItemStatus> {
    TransferItemStatus::from_str(text).map_err(|_| invalid("item status", text))
}

fn item_from_row(row: &Row<'_>) -> rusqlite::Result<TransferItem> {
    let status: String = row.get("status")?;
    Ok(TransferItem {
        transfer_id: row.get("transfer_id")?,
        idx: row.get("idx")?,
        source_asset_id: row.get("source_asset_id")?,
        target_folder_id: row.get("target_folder_id")?,
        copy_asset_id: row.get("copy_asset_id")?,
        created: row.get("created")?,
        status: item_status(&status)?,
        error: row.get("error")?,
    })
}

fn folder_from_row(row: &Row<'_>) -> rusqlite::Result<TransferFolder> {
    Ok(TransferFolder {
        transfer_id: row.get("transfer_id")?,
        idx: row.get("idx")?,
        source_folder_id: row.get("source_folder_id")?,
        target_folder_id: row.get("target_folder_id")?,
        created: row.get("created")?,
        trashed: row.get("trashed")?,
    })
}

fn query<T>(
    conn: &Connection,
    sql: &str,
    params: &[&dyn ToSql],
    map: fn(&Row<'_>) -> rusqlite::Result<T>,
) -> Result<Vec<T>, DbError> {
    let mut statement = conn.prepare(sql)?;
    let rows = statement.query_map(params, map)?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// `transfer_id:idx` of the jobs `condition` selects.
fn job_items(condition: &str) -> String {
    format!(
        "SELECT json_extract(payload, '$.transfer_id') || ':' || json_extract(payload, '$.idx') FROM jobs \
         WHERE type = '{}' AND {condition} AND json_extract(payload, '$.transfer_id') IS NOT NULL \
         AND json_extract(payload, '$.idx') IS NOT NULL",
        JobType::SpaceTransfer.as_str()
    )
}

/// `blob_id` of the uploads `condition` selects.
fn uploads(condition: &str) -> String {
    format!(
        "SELECT json_extract(payload, '$.blob_id') FROM jobs WHERE type = '{}' AND {condition} \
         AND json_extract(payload, '$.blob_id') IS NOT NULL",
        JobType::RemoteUpload.as_str()
    )
}

/// Items with what is known of their copy; `item` and `transfer` name the rows in `condition`.
fn copies_sql(condition: &str) -> String {
    let original = BlobKind::Original.as_str();
    let telegram = StorageBackend::Telegram.as_str();
    let local = StorageBackend::Local.as_str();
    format!(
        "SELECT {ITEM_COLUMNS}, \
         EXISTS (SELECT 1 FROM assets AS a WHERE a.id = item.copy_asset_id AND {mine}) AS own, \
         EXISTS (SELECT 1 FROM assets AS a WHERE a.id = item.copy_asset_id AND a.added_by_user_id IS NOT NULL \
             AND {mine} IS NOT TRUE) AS of_another_member, \
         EXISTS (SELECT 1 FROM assets AS a WHERE a.id = item.copy_asset_id AND a.deleted_at IS NULL \
             AND +a.space_id = transfer.target_space_id AND {live}) AS live, \
         EXISTS (SELECT 1 FROM blob_refs AS b WHERE b.asset_id = item.copy_asset_id AND b.kind = '{original}' \
             AND b.remote_deleted_at IS NULL) AS has_file, \
         EXISTS (SELECT 1 FROM blob_refs AS b JOIN assets AS a ON a.id = b.asset_id \
             WHERE b.asset_id = item.copy_asset_id AND b.kind = '{original}' AND b.backend = '{telegram}' \
             AND b.remote_deleted_at IS NULL AND (b.sha256 IS NULL OR b.sha256 = a.sha256)) AS in_cloud, \
         EXISTS (SELECT 1 FROM blob_refs AS b WHERE b.asset_id = item.copy_asset_id AND b.kind = '{original}' \
             AND b.backend = '{local}' AND b.id IN ({failed}) AND b.id NOT IN ({active})) AS upload_failed \
         FROM space_transfer_items AS item JOIN space_transfers AS transfer ON transfer.id = item.transfer_id \
         WHERE {condition}",
        live = in_live_folder("a"),
        mine = added_by_me("a"),
        failed = uploads("status = 'failed'"),
        active = uploads(ACTIVE_JOB),
    )
}

/// Items are copied in order, so the last ones are the ones still open. The `+` keeps SQLite on the primary key: the
/// partial index would go through what is open in every other transfer.
fn is_open_sql() -> String {
    format!("SELECT 1 FROM space_transfer_items WHERE transfer_id = ? AND +{OPEN} ORDER BY idx DESC LIMIT 1")
}

fn waiting_for_copies_sql() -> String {
    format!(
        "SELECT {TRANSFER_COLUMNS} FROM space_transfers WHERE undone_at IS NULL AND (id IN \
         (SELECT transfer_id FROM space_transfer_items WHERE status = 'stored' AND {OPEN}) OR EXISTS \
         (SELECT 1 FROM space_transfer_items WHERE transfer_id = space_transfers.id AND status = 'failed' \
         AND error = ?)) ORDER BY created_at, id"
    )
}

/// Items nobody is copying.
fn unattended_sql() -> String {
    format!(
        "SELECT {ITEM_COLUMNS} FROM space_transfer_items AS item WHERE item.{OPEN} \
         AND item.status IN ('pending', 'copying') AND item.transfer_id || ':' || item.idx NOT IN ({}) \
         ORDER BY item.transfer_id, item.idx LIMIT ?",
        job_items(ACTIVE_JOB)
    )
}

fn copy_from_row(row: &Row<'_>) -> rusqlite::Result<StoredCopy> {
    Ok(StoredCopy {
        item: item_from_row(row)?,
        own: row.get("own")?,
        of_another_member: row.get("of_another_member")?,
        live: row.get("live")?,
        has_file: row.get("has_file")?,
        in_cloud: row.get("in_cloud")?,
        upload_failed: row.get("upload_failed")?,
    })
}

fn touch(conn: &Connection, transfer_id: &str, at: &str) -> Result<(), DbError> {
    conn.execute(
        "UPDATE space_transfers SET updated_at = max(updated_at, ?1) WHERE id = ?2",
        [at, transfer_id],
    )?;
    Ok(())
}

fn cancel_waiting(conn: &Connection, transfer_id: &str) -> Result<i64, DbError> {
    let cancelled = conn.execute(
        "UPDATE space_transfer_items SET status = 'cancelled' WHERE transfer_id = ? AND status = 'pending'",
        [transfer_id],
    )?;
    conn.execute(
        &format!(
            "DELETE FROM jobs WHERE type = '{}' AND status IN ('queued', 'retrying') \
             AND json_extract(payload, '$.transfer_id') = ?1 AND json_extract(payload, '$.idx') IN \
             (SELECT idx FROM space_transfer_items WHERE transfer_id = ?1 AND status = 'cancelled')",
            JobType::SpaceTransfer.as_str()
        ),
        [transfer_id],
    )?;
    Ok(cancelled as i64)
}

#[async_trait]
impl SpaceTransferRepositoryPort for SQLiteSpaceTransferRepository {
    async fn create(
        &self,
        transfer: &SpaceTransfer,
        items: &[TransferItem],
        folders: &[TransferFolder],
    ) -> Result<(), DomainError> {
        let (transfer, items, folders) = (transfer.clone(), items.to_vec(), folders.to_vec());
        self.db
            .transaction_async(move |session| {
                let conn = session.conn();
                conn.execute(
                    &format!("INSERT INTO space_transfers ({TRANSFER_COLUMNS}) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)"),
                    params![
                        transfer.id,
                        transfer.mode.as_str(),
                        transfer.source_space_id,
                        transfer.target_space_id,
                        transfer.target_album_id,
                        format_datetime(&transfer.created_at),
                        format_datetime(&transfer.updated_at),
                        transfer.cancelled_at.as_ref().map(format_datetime),
                        transfer.finished_at.as_ref().map(format_datetime),
                        transfer.undone_at.as_ref().map(format_datetime),
                    ],
                )?;
                let mut insert = conn.prepare(
                    "INSERT INTO space_transfer_items (transfer_id, idx, source_asset_id, target_folder_id, \
                     copy_asset_id, created, status, error) VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
                )?;
                for item in &items {
                    insert.execute(params![
                        item.transfer_id,
                        item.idx,
                        item.source_asset_id,
                        item.target_folder_id,
                        item.copy_asset_id,
                        item.created,
                        item.status.as_str(),
                        item.error,
                    ])?;
                }
                let mut insert = conn.prepare(
                    "INSERT INTO space_transfer_folders (transfer_id, idx, source_folder_id, target_folder_id, \
                     created, trashed) VALUES (?, ?, ?, ?, ?, ?)",
                )?;
                for folder in &folders {
                    insert.execute(params![
                        folder.transfer_id,
                        folder.idx,
                        folder.source_folder_id,
                        folder.target_folder_id,
                        folder.created,
                        folder.trashed,
                    ])?;
                }
                Ok(())
            })
            .await?;
        Ok(())
    }

    async fn get(&self, transfer_id: &str) -> Result<Option<SpaceTransfer>, DomainError> {
        let transfer_id = transfer_id.to_string();
        Ok(self
            .db
            .with_conn_async(move |conn| {
                Ok(conn
                    .query_row(
                        &format!("SELECT {TRANSFER_COLUMNS} FROM space_transfers WHERE id = ?"),
                        [&transfer_id],
                        transfer_from_row,
                    )
                    .optional()?)
            })
            .await?)
    }

    async fn counts(&self, transfer_id: &str) -> Result<TransferCounts, DomainError> {
        let transfer_id = transfer_id.to_string();
        Ok(self
            .db
            .with_conn_async(move |conn| {
                let mut statement = conn.prepare(
                    "SELECT status, created, count(*) FROM space_transfer_items WHERE transfer_id = ? \
                     GROUP BY status, created",
                )?;
                let mut rows = statement.query([&transfer_id])?;
                let mut counts = TransferCounts::default();
                while let Some(row) = rows.next()? {
                    counts.add(item_status(&row.get::<_, String>(0)?)?, row.get(1)?, row.get(2)?);
                }
                Ok(counts)
            })
            .await?)
    }

    async fn item(&self, transfer_id: &str, idx: i64) -> Result<Option<TransferItem>, DomainError> {
        let transfer_id = transfer_id.to_string();
        Ok(self
            .db
            .with_conn_async(move |conn| {
                Ok(conn
                    .query_row(
                        &format!(
                            "SELECT {ITEM_COLUMNS} FROM space_transfer_items AS item \
                             WHERE item.transfer_id = ? AND item.idx = ?"
                        ),
                        params![transfer_id, idx],
                        item_from_row,
                    )
                    .optional()?)
            })
            .await?)
    }

    async fn items(&self, transfer_id: &str) -> Result<Vec<TransferItem>, DomainError> {
        let transfer_id = transfer_id.to_string();
        Ok(self
            .db
            .with_conn_async(move |conn| {
                query(
                    conn,
                    &format!(
                        "SELECT {ITEM_COLUMNS} FROM space_transfer_items AS item \
                         WHERE item.transfer_id = ? ORDER BY item.idx"
                    ),
                    &[&transfer_id],
                    item_from_row,
                )
            })
            .await?)
    }

    async fn to_put_back(&self, transfer_id: &str, limit: usize) -> Result<Vec<TransferItem>, DomainError> {
        let transfer_id = transfer_id.to_string();
        Ok(self
            .db
            .with_conn_async(move |conn| {
                query(
                    conn,
                    &format!(
                        "SELECT {ITEM_COLUMNS} FROM space_transfer_items AS item \
                         WHERE item.transfer_id = ? AND {TO_PUT_BACK} ORDER BY item.idx LIMIT ?"
                    ),
                    &[&transfer_id, &(limit as i64)],
                    item_from_row,
                )
            })
            .await?)
    }

    async fn is_open(&self, transfer_id: &str) -> Result<bool, DomainError> {
        let transfer_id = transfer_id.to_string();
        Ok(self
            .db
            .with_conn_async(move |conn| {
                let open: Option<i64> = conn
                    .query_row(&is_open_sql(), [&transfer_id], |row| row.get(0))
                    .optional()?;
                Ok(open.is_some())
            })
            .await?)
    }

    async fn folders(&self, transfer_id: &str) -> Result<Vec<TransferFolder>, DomainError> {
        let transfer_id = transfer_id.to_string();
        Ok(self
            .db
            .with_conn_async(move |conn| {
                query(
                    conn,
                    "SELECT transfer_id, idx, source_folder_id, target_folder_id, created, trashed \
                     FROM space_transfer_folders WHERE transfer_id = ? ORDER BY idx",
                    &[&transfer_id],
                    folder_from_row,
                )
            })
            .await?)
    }

    async fn failed(&self, transfer_id: &str, limit: usize) -> Result<Vec<TransferItem>, DomainError> {
        let transfer_id = transfer_id.to_string();
        Ok(self
            .db
            .with_conn_async(move |conn| {
                query(
                    conn,
                    &format!(
                        "SELECT {ITEM_COLUMNS} FROM space_transfer_items AS item \
                         WHERE item.transfer_id = ? AND item.status = 'failed' ORDER BY item.idx LIMIT ?"
                    ),
                    &[&transfer_id, &(limit as i64)],
                    item_from_row,
                )
            })
            .await?)
    }

    async fn advance(
        &self,
        item: &TransferItem,
        from: &[TransferItemStatus],
        at: DateTime<Utc>,
    ) -> Result<bool, DomainError> {
        let item = item.clone();
        let from: Vec<&'static str> = from.iter().map(|status| status.as_str()).collect();
        let at = format_datetime(&at);
        Ok(self
            .db
            .transaction_async(move |session| {
                let conn = session.conn();
                let (condition, statuses) = in_condition("status", &from);
                let mut values = vec![
                    Value::Text(item.copy_asset_id.clone()),
                    Value::Integer(i64::from(item.created)),
                    Value::Text(item.status.as_str().to_owned()),
                    item.error.clone().map_or(Value::Null, Value::Text),
                    Value::Text(item.transfer_id.clone()),
                    Value::Integer(item.idx),
                ];
                values.extend(statuses);
                let changed = conn.execute(
                    &format!(
                        "UPDATE space_transfer_items SET copy_asset_id = ?, created = ?, status = ?, error = ? \
                         WHERE transfer_id = ? AND idx = ? AND {condition}"
                    ),
                    params_from_iter(values),
                )?;
                if changed == 0 {
                    return Ok(false);
                }
                touch(conn, &item.transfer_id, &at)?;
                if item.status.is_open() {
                    // A retried item opens its transfer again.
                    conn.execute(
                        "UPDATE space_transfers SET finished_at = NULL WHERE id = ? AND finished_at IS NOT NULL",
                        [&item.transfer_id],
                    )?;
                }
                Ok(true)
            })
            .await?)
    }

    async fn cancel(&self, transfer_id: &str, at: DateTime<Utc>) -> Result<i64, DomainError> {
        let transfer_id = transfer_id.to_string();
        let at = format_datetime(&at);
        Ok(self
            .db
            .transaction_async(move |session| {
                let conn = session.conn();
                let cancelled = cancel_waiting(conn, &transfer_id)?;
                if cancelled > 0 {
                    conn.execute(
                        "UPDATE space_transfers SET cancelled_at = coalesce(cancelled_at, ?1) WHERE id = ?2",
                        [&at, &transfer_id],
                    )?;
                    touch(conn, &transfer_id, &at)?;
                }
                Ok(cancelled)
            })
            .await?)
    }

    async fn begin_undo(&self, transfer_id: &str, at: DateTime<Utc>) -> Result<(), DomainError> {
        let transfer_id = transfer_id.to_string();
        let at = format_datetime(&at);
        self.db
            .transaction_async(move |session| {
                let conn = session.conn();
                cancel_waiting(conn, &transfer_id)?;
                conn.execute(
                    &format!(
                        "UPDATE space_transfers SET undone_at = coalesce(undone_at, ?1), finished_at = CASE \
                         WHEN EXISTS (SELECT 1 FROM space_transfer_items WHERE transfer_id = ?2 AND {TO_PUT_BACK}) \
                         THEN NULL ELSE finished_at END WHERE id = ?2"
                    ),
                    [&at, &transfer_id],
                )?;
                touch(conn, &transfer_id, &at)
            })
            .await?;
        Ok(())
    }

    async fn set_folder_trashed(&self, transfer_id: &str, idx: i64, trashed: bool) -> Result<(), DomainError> {
        let transfer_id = transfer_id.to_string();
        self.db
            .transaction_async(move |session| {
                session.conn().execute(
                    "UPDATE space_transfer_folders SET trashed = ? WHERE transfer_id = ? AND idx = ?",
                    params![trashed, transfer_id, idx],
                )?;
                Ok(())
            })
            .await?;
        Ok(())
    }

    async fn finish(&self, transfer_id: &str, at: DateTime<Utc>) -> Result<bool, DomainError> {
        let transfer_id = transfer_id.to_string();
        let at = format_datetime(&at);
        Ok(self
            .db
            .transaction_async(move |session| {
                let changed = session.conn().execute(
                    &format!(
                        "UPDATE space_transfers SET finished_at = ?1, updated_at = max(updated_at, ?1) \
                         WHERE id = ?2 AND finished_at IS NULL AND NOT EXISTS \
                         (SELECT 1 FROM space_transfer_items WHERE transfer_id = ?2 AND {OPEN})"
                    ),
                    [&at, &transfer_id],
                )?;
                Ok(changed > 0)
            })
            .await?)
    }

    async fn recent(&self, limit: usize) -> Result<Vec<SpaceTransfer>, DomainError> {
        let sql = format!(
            "SELECT * FROM (SELECT {TRANSFER_COLUMNS} FROM space_transfers \
             ORDER BY finished_at IS NOT NULL, created_at DESC, id DESC LIMIT ?) ORDER BY created_at DESC, id DESC"
        );
        Ok(self
            .db
            .with_conn_async(move |conn| query(conn, &sql, &[&(limit as i64)], transfer_from_row))
            .await?)
    }

    async fn waiting_for_copies(&self) -> Result<Vec<SpaceTransfer>, DomainError> {
        Ok(self
            .db
            .with_conn_async(move |conn| {
                query(
                    conn,
                    &waiting_for_copies_sql(),
                    &[&SPACE_TRANSFER_UPLOAD_FAILED],
                    transfer_from_row,
                )
            })
            .await?)
    }

    async fn settleable(&self, transfer_id: &str, all: bool, limit: usize) -> Result<Vec<StoredCopy>, DomainError> {
        let transfer_id = transfer_id.to_string();
        let copies = copies_sql(
            "item.transfer_id = ?1 AND (item.status = 'stored' OR (item.status = 'failed' AND item.error = ?2))",
        );
        let sql = format!(
            "SELECT * FROM ({copies}) WHERE CASE status WHEN 'stored' THEN ?3 OR in_cloud OR upload_failed OR NOT live \
             ELSE in_cloud AND live END ORDER BY idx LIMIT ?4"
        );
        Ok(self
            .db
            .with_conn_async(move |conn| {
                query(
                    conn,
                    &sql,
                    &[&transfer_id, &SPACE_TRANSFER_UPLOAD_FAILED, &all, &(limit as i64)],
                    copy_from_row,
                )
            })
            .await?)
    }

    async fn is_live(&self, asset_id: &str) -> Result<Option<bool>, DomainError> {
        let asset_id = asset_id.to_string();
        let sql = format!(
            "SELECT a.deleted_at IS NULL AND {} FROM assets AS a WHERE a.id = ?",
            in_live_folder("a")
        );
        Ok(self
            .db
            .with_conn_async(move |conn| Ok(conn.query_row(&sql, [&asset_id], |row| row.get(0)).optional()?))
            .await?)
    }

    async fn postpone(&self, until: DateTime<Utc>) -> Result<(), DomainError> {
        let until = format_datetime(&until);
        self.db
            .transaction_async(move |session| {
                session.conn().execute(
                    "UPDATE jobs SET run_after = ?1 WHERE type = ?2 AND status IN ('queued', 'retrying') \
                     AND (run_after IS NULL OR run_after < ?1)",
                    [until.as_str(), JobType::SpaceTransfer.as_str()],
                )?;
                Ok(())
            })
            .await?;
        Ok(())
    }

    async fn stored_copy(&self, transfer_id: &str, idx: i64) -> Result<Option<StoredCopy>, DomainError> {
        let transfer_id = transfer_id.to_string();
        Ok(self
            .db
            .with_conn_async(move |conn| {
                Ok(conn
                    .query_row(
                        &copies_sql("item.transfer_id = ? AND item.idx = ?"),
                        params![transfer_id, idx],
                        copy_from_row,
                    )
                    .optional()?)
            })
            .await?)
    }

    async fn active_jobs(&self) -> Result<usize, DomainError> {
        let sql = format!(
            "SELECT count(*) FROM jobs WHERE type = '{}' AND {ACTIVE_JOB}",
            JobType::SpaceTransfer.as_str()
        );
        let active: i64 = self
            .db
            .with_conn_async(move |conn| Ok(conn.query_row(&sql, [], |row| row.get(0))?))
            .await?;
        Ok(active as usize)
    }

    async fn unattended(&self, limit: usize) -> Result<Vec<TransferItem>, DomainError> {
        Ok(self
            .db
            .with_conn_async(move |conn| query(conn, &unattended_sql(), &[&(limit as i64)], item_from_row))
            .await?)
    }

    async fn unfinished(&self) -> Result<Vec<String>, DomainError> {
        let sql = format!(
            "SELECT id FROM space_transfers WHERE finished_at IS NULL AND NOT EXISTS \
             (SELECT 1 FROM space_transfer_items WHERE transfer_id = space_transfers.id AND {OPEN}) ORDER BY created_at"
        );
        Ok(self
            .db
            .with_conn_async(move |conn| query(conn, &sql, &[], |row| row.get(0)))
            .await?)
    }

    async fn undoing(&self) -> Result<Vec<String>, DomainError> {
        Ok(self
            .db
            .with_conn_async(move |conn| {
                query(
                    conn,
                    &format!(
                        "SELECT id FROM space_transfers WHERE undone_at IS NOT NULL AND EXISTS \
                         (SELECT 1 FROM space_transfer_items WHERE transfer_id = space_transfers.id \
                         AND {TO_PUT_BACK}) ORDER BY created_at"
                    ),
                    &[],
                    |row| row.get(0),
                )
            })
            .await?)
    }

    async fn prune(&self, before: DateTime<Utc>) -> Result<i64, DomainError> {
        let before = format_datetime(&before);
        Ok(self
            .db
            .transaction_async(move |session| {
                let conn = session.conn();
                let old = "(SELECT id FROM space_transfers WHERE finished_at IS NOT NULL AND finished_at < ?)";
                for table in ["space_transfer_items", "space_transfer_folders"] {
                    conn.execute(&format!("DELETE FROM {table} WHERE transfer_id IN {old}"), [&before])?;
                }
                let pruned = conn.execute(&format!("DELETE FROM space_transfers WHERE id IN {old}"), [&before])?;
                Ok(pruned as i64)
            })
            .await?)
    }

    async fn live_files(&self, asset_ids: &[String]) -> Result<Vec<(String, String)>, DomainError> {
        let asset_ids = asset_ids.to_vec();
        Ok(self
            .db
            .with_conn_async(move |conn| {
                let mut found = Vec::new();
                for chunk in chunks(&asset_ids) {
                    let (condition, values) = in_condition("id", &chunk);
                    let mut statement = conn.prepare(&format!(
                        "SELECT id, space_id FROM assets WHERE {condition} AND deleted_at IS NULL"
                    ))?;
                    let mut spaces = statement
                        .query_map(params_from_iter(values), |row| {
                            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
                        })?
                        .collect::<rusqlite::Result<HashMap<String, String>>>()?;
                    for asset_id in chunk {
                        if let Some(space_id) = spaces.remove(&asset_id) {
                            found.push((asset_id, space_id));
                        }
                    }
                }
                Ok(found)
            })
            .await?)
    }

    async fn tree(&self, root_ids: &[String]) -> Result<Vec<TreeFolder>, DomainError> {
        let root_ids = root_ids.to_vec();
        Ok(self
            .db
            .with_conn_async(move |conn| {
                let mut seen = HashSet::new();
                let mut found = Vec::new();
                let mut level = root_ids;
                let mut column = "id";
                while !level.is_empty() {
                    let mut next = Vec::new();
                    for chunk in chunks(&level) {
                        let (condition, values) = in_condition(column, &chunk);
                        let mut statement = conn.prepare(&format!(
                            "SELECT id, parent_id, name FROM folders WHERE {condition} AND deleted_at IS NULL \
                             ORDER BY name, id"
                        ))?;
                        let rows = statement.query_map(params_from_iter(values), |row| {
                            Ok(TreeFolder {
                                id: row.get(0)?,
                                parent_id: row.get(1)?,
                                name: row.get(2)?,
                            })
                        })?;
                        for folder in rows {
                            let folder = folder?;
                            if seen.insert(folder.id.clone()) {
                                next.push(folder.id.clone());
                                found.push(folder);
                            }
                        }
                    }
                    level = next;
                    column = "parent_id";
                }
                Ok(found)
            })
            .await?)
    }

    async fn files_in(&self, folder_ids: &[String]) -> Result<Vec<(String, String)>, DomainError> {
        let folder_ids = folder_ids.to_vec();
        Ok(self
            .db
            .with_conn_async(move |conn| {
                let mut found = Vec::new();
                for chunk in chunks(&folder_ids) {
                    let (condition, values) = in_condition("folder_id", &chunk);
                    let mut statement = conn.prepare(&format!(
                        "SELECT id, folder_id FROM assets WHERE {condition} AND deleted_at IS NULL \
                         ORDER BY folder_id, filename, id"
                    ))?;
                    let rows = statement.query_map(params_from_iter(values), |row| Ok((row.get(0)?, row.get(1)?)))?;
                    for file in rows {
                        found.push(file?);
                    }
                }
                Ok(found)
            })
            .await?)
    }

    async fn has_content(&self, folder_id: &str) -> Result<bool, DomainError> {
        let folder_id = folder_id.to_string();
        Ok(self
            .db
            .with_conn_async(move |conn| {
                Ok(conn.query_row(
                    "SELECT EXISTS (SELECT 1 FROM assets WHERE folder_id = ?1 AND deleted_at IS NULL) \
                     OR EXISTS (SELECT 1 FROM folders WHERE parent_id = ?1 AND deleted_at IS NULL)",
                    [&folder_id],
                    |row| row.get(0),
                )?)
            })
            .await?)
    }

    async fn find_child(
        &self,
        space_id: &str,
        parent_id: Option<&str>,
        name: &str,
    ) -> Result<Option<String>, DomainError> {
        let sql = format!(
            "SELECT id FROM folders WHERE parent_id IS ? AND name = ? AND deleted_at IS NULL AND {} \
             ORDER BY created_at, id LIMIT 1",
            in_scope("folders", "folders", &SpaceScope::one(space_id))
        );
        let (parent_id, name) = (parent_id.map(str::to_owned), name.to_owned());
        Ok(self
            .db
            .with_conn_async(move |conn| {
                Ok(conn
                    .query_row(&sql, params![parent_id, name], |row| row.get(0))
                    .optional()?)
            })
            .await?)
    }
}

#[cfg(test)]
#[path = "space_transfers_tests.rs"]
mod tests;
