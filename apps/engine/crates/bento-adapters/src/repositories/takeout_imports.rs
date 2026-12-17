//! SQLite `TakeoutImportRepositoryPort`: Google Takeout imports and their items (migration 0018), device-local and
//! never synced, so plain SQL outside the change-capturing session helpers.

use std::collections::BTreeMap;
use std::str::FromStr;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use rusqlite::types::Value;
use rusqlite::{Connection, OptionalExtension, Row, params, params_from_iter};

use bento_domain::errors::DomainError;
use bento_domain::takeout::{TakeoutAlbumRef, TakeoutMediaKind};
use bento_domain::takeout_import::{
    TakeoutCounters, TakeoutImport, TakeoutImportItem, TakeoutImportSource, TakeoutImportStatus, TakeoutItemError,
    TakeoutItemStatus,
};
use bento_ports::takeout::TakeoutImportRepositoryPort;

use crate::db::engine::{Database, DbError};
use crate::db::models::{format_datetime, parse_datetime};
use crate::repositories::batching::placeholders;

const IMPORT_COLUMNS: &str = "id, status, sources, albums, total, imported, duplicates, failed, skipped, current, \
                              created_at, updated_at, finished_at, reason";
const ITEM_COLUMNS: &str = "idx, source_index, path, rel_path, file_name, size_bytes, kind, taken_ms, lat, lon, \
                            favorited, albums, status, asset_id, error, attempts";

#[derive(Clone)]
pub struct SQLiteTakeoutImportRepository {
    db: Database,
}

impl SQLiteTakeoutImportRepository {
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

fn json<T: serde::de::DeserializeOwned>(row: &Row<'_>, column: &str) -> rusqlite::Result<T> {
    let text: String = row.get(column)?;
    serde_json::from_str(&text).map_err(|_| invalid(column, text))
}

fn count(row: &Row<'_>, column: &str) -> rusqlite::Result<u64> {
    Ok(row.get::<_, i64>(column)?.max(0) as u64)
}

fn import_from_row(row: &Row<'_>) -> rusqlite::Result<TakeoutImport> {
    let status: String = row.get("status")?;
    Ok(TakeoutImport {
        id: row.get("id")?,
        status: TakeoutImportStatus::from_str(&status).map_err(|_| invalid("status", &status))?,
        sources: json::<Vec<TakeoutImportSource>>(row, "sources")?,
        total: count(row, "total")?,
        counters: TakeoutCounters {
            imported: count(row, "imported")?,
            duplicates: count(row, "duplicates")?,
            failed: count(row, "failed")?,
            skipped: count(row, "skipped")?,
        },
        albums: json::<BTreeMap<String, String>>(row, "albums")?,
        current: row.get("current")?,
        created_at: datetime(row, "created_at")?.ok_or_else(|| invalid("created_at", "NULL"))?,
        updated_at: datetime(row, "updated_at")?.ok_or_else(|| invalid("updated_at", "NULL"))?,
        finished_at: datetime(row, "finished_at")?,
        reason: row.get("reason")?,
    })
}

fn item_from_row(row: &Row<'_>) -> rusqlite::Result<TakeoutImportItem> {
    let kind: String = row.get("kind")?;
    let status: String = row.get("status")?;
    let lat: Option<f64> = row.get("lat")?;
    let lon: Option<f64> = row.get("lon")?;
    Ok(TakeoutImportItem {
        idx: count(row, "idx")?,
        source_index: count(row, "source_index")? as usize,
        path: row.get("path")?,
        rel_path: row.get("rel_path")?,
        file_name: row.get("file_name")?,
        size_bytes: count(row, "size_bytes")?,
        kind: match kind.as_str() {
            "photo" => TakeoutMediaKind::Photo,
            "video" => TakeoutMediaKind::Video,
            _ => return Err(invalid("kind", kind)),
        },
        taken_ms: row.get("taken_ms")?,
        location: lat.zip(lon),
        favorited: row.get("favorited")?,
        albums: json::<Vec<TakeoutAlbumRef>>(row, "albums")?,
        status: TakeoutItemStatus::from_str(&status).map_err(|_| invalid("item status", &status))?,
        asset_id: row.get("asset_id")?,
        error: row.get("error")?,
        attempts: count(row, "attempts")? as u32,
    })
}

fn kind_text(kind: TakeoutMediaKind) -> &'static str {
    match kind {
        TakeoutMediaKind::Photo => "photo",
        TakeoutMediaKind::Video => "video",
    }
}

fn to_json<T: serde::Serialize>(value: &T) -> Result<String, DbError> {
    Ok(serde_json::to_string(value)?)
}

fn status_values(statuses: &[TakeoutImportStatus]) -> Vec<Value> {
    statuses
        .iter()
        .map(|status| Value::Text(status.as_str().to_string()))
        .collect()
}

fn query_imports(conn: &Connection, where_sql: &str, params: Vec<Value>) -> Result<Vec<TakeoutImport>, DbError> {
    let sql = format!("SELECT {IMPORT_COLUMNS} FROM takeout_imports {where_sql}");
    let mut statement = conn.prepare(&sql)?;
    let rows = statement.query_map(params_from_iter(params), import_from_row)?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

fn insert_items(conn: &Connection, import_id: &str, items: &[TakeoutImportItem]) -> Result<(), DbError> {
    let mut insert = conn.prepare(&format!(
        "INSERT INTO takeout_import_items (import_id, {ITEM_COLUMNS}) \
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)"
    ))?;
    for item in items {
        insert.execute(params![
            import_id,
            item.idx as i64,
            item.source_index as i64,
            item.path,
            item.rel_path,
            item.file_name,
            item.size_bytes as i64,
            kind_text(item.kind),
            item.taken_ms,
            item.location.map(|(lat, _)| lat),
            item.location.map(|(_, lon)| lon),
            item.favorited,
            to_json(&item.albums)?,
            item.status.as_str(),
            item.asset_id,
            item.error,
            item.attempts as i64,
        ])?;
    }
    Ok(())
}

/// The counter column a settled item status bumps.
fn counter_column(status: TakeoutItemStatus) -> Option<&'static str> {
    match status {
        TakeoutItemStatus::Done => Some("imported"),
        TakeoutItemStatus::Duplicate => Some("duplicates"),
        TakeoutItemStatus::Failed => Some("failed"),
        TakeoutItemStatus::Skipped => Some("skipped"),
        TakeoutItemStatus::Pending | TakeoutItemStatus::Importing => None,
    }
}

#[async_trait]
impl TakeoutImportRepositoryPort for SQLiteTakeoutImportRepository {
    async fn create(&self, import: &TakeoutImport, items: &[TakeoutImportItem]) -> Result<(), DomainError> {
        let import = import.clone();
        let items = items.to_vec();
        self.db
            .transaction_async(move |session| {
                let conn = session.conn();
                conn.execute(
                    &format!(
                        "INSERT INTO takeout_imports ({IMPORT_COLUMNS}) \
                         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)"
                    ),
                    params![
                        import.id,
                        import.status.as_str(),
                        to_json(&import.sources)?,
                        to_json(&import.albums)?,
                        import.total as i64,
                        import.counters.imported as i64,
                        import.counters.duplicates as i64,
                        import.counters.failed as i64,
                        import.counters.skipped as i64,
                        import.current,
                        format_datetime(&import.created_at),
                        format_datetime(&import.updated_at),
                        import.finished_at.as_ref().map(format_datetime),
                        import.reason,
                    ],
                )?;
                insert_items(conn, &import.id, &items)
            })
            .await?;
        Ok(())
    }

    async fn store_plan(&self, import: &TakeoutImport, items: &[TakeoutImportItem]) -> Result<bool, DomainError> {
        let import = import.clone();
        let items = items.to_vec();
        Ok(self
            .db
            .transaction_async(move |session| {
                let conn = session.conn();
                let changed = conn.execute(
                    "UPDATE takeout_imports SET status = ?, sources = ?, total = ?, imported = ?, duplicates = ?, \
                     failed = ?, skipped = ?, reason = ?, updated_at = ?, finished_at = ? \
                     WHERE id = ? AND status = 'planning'",
                    params![
                        import.status.as_str(),
                        to_json(&import.sources)?,
                        import.total as i64,
                        import.counters.imported as i64,
                        import.counters.duplicates as i64,
                        import.counters.failed as i64,
                        import.counters.skipped as i64,
                        import.reason,
                        format_datetime(&import.updated_at),
                        import.finished_at.as_ref().map(format_datetime),
                        import.id,
                    ],
                )?;
                if changed == 0 {
                    return Ok(false);
                }
                insert_items(conn, &import.id, &items)?;
                Ok(true)
            })
            .await?)
    }

    async fn delete(&self, import_id: &str) -> Result<(), DomainError> {
        let import_id = import_id.to_string();
        self.db
            .transaction_async(move |session| {
                let conn = session.conn();
                conn.execute("DELETE FROM takeout_import_items WHERE import_id = ?", [&import_id])?;
                conn.execute("DELETE FROM takeout_imports WHERE id = ?", [&import_id])?;
                Ok(())
            })
            .await?;
        Ok(())
    }

    async fn get(&self, import_id: &str) -> Result<Option<TakeoutImport>, DomainError> {
        let import_id = import_id.to_string();
        Ok(self
            .db
            .with_conn_async(move |conn| {
                Ok(conn
                    .query_row(
                        &format!("SELECT {IMPORT_COLUMNS} FROM takeout_imports WHERE id = ?"),
                        [&import_id],
                        import_from_row,
                    )
                    .optional()?)
            })
            .await?)
    }

    async fn list(&self, limit: usize) -> Result<Vec<TakeoutImport>, DomainError> {
        Ok(self
            .db
            .with_conn_async(move |conn| {
                query_imports(
                    conn,
                    "ORDER BY created_at DESC, id DESC LIMIT ?",
                    vec![Value::Integer(limit as i64)],
                )
            })
            .await?)
    }

    async fn with_status(&self, statuses: &[TakeoutImportStatus]) -> Result<Vec<TakeoutImport>, DomainError> {
        if statuses.is_empty() {
            return Ok(Vec::new());
        }
        let params = status_values(statuses);
        Ok(self
            .db
            .with_conn_async(move |conn| {
                let where_sql = format!(
                    "WHERE status IN ({}) ORDER BY created_at DESC, id DESC",
                    placeholders(params.len())
                );
                query_imports(conn, &where_sql, params)
            })
            .await?)
    }

    async fn set_status(
        &self,
        import_id: &str,
        from: &[TakeoutImportStatus],
        to: TakeoutImportStatus,
        reason: Option<&str>,
        finished_at: Option<DateTime<Utc>>,
        at: DateTime<Utc>,
    ) -> Result<bool, DomainError> {
        if from.is_empty() {
            return Ok(false);
        }
        let mut params = vec![
            Value::Text(to.as_str().to_string()),
            reason.map_or(Value::Null, |reason| Value::Text(reason.to_string())),
            finished_at
                .as_ref()
                .map_or(Value::Null, |at| Value::Text(format_datetime(at))),
            Value::Text(format_datetime(&at)),
            Value::Text(import_id.to_string()),
        ];
        let marks = placeholders(from.len());
        params.extend(status_values(from));
        let clear_current = if to == TakeoutImportStatus::Importing {
            ""
        } else {
            ", current = NULL"
        };
        Ok(self
            .db
            .transaction_async(move |session| {
                let changed = session.conn().execute(
                    &format!(
                        "UPDATE takeout_imports SET status = ?, reason = ?, finished_at = ?, updated_at = ?{clear_current} \
                         WHERE id = ? AND status IN ({marks})"
                    ),
                    params_from_iter(params),
                )?;
                Ok(changed > 0)
            })
            .await?)
    }

    async fn retry_failed(&self, import_id: &str, at: DateTime<Utc>) -> Result<u64, DomainError> {
        let import_id = import_id.to_string();
        Ok(self
            .db
            .transaction_async(move |session| {
                let conn = session.conn();
                let reset = conn.execute(
                    "UPDATE takeout_import_items SET status = 'pending', error = NULL, attempts = 0 \
                     WHERE import_id = ? AND status = 'failed'",
                    [&import_id],
                )?;
                conn.execute(
                    "UPDATE takeout_imports SET failed = MAX(failed - ?, 0), updated_at = ? WHERE id = ?",
                    params![reset as i64, format_datetime(&at), import_id],
                )?;
                Ok(reset as u64)
            })
            .await?)
    }

    async fn set_albums(
        &self,
        import_id: &str,
        albums: &BTreeMap<String, String>,
        at: DateTime<Utc>,
    ) -> Result<(), DomainError> {
        let import_id = import_id.to_string();
        let albums = to_json(albums)?;
        self.db
            .transaction_async(move |session| {
                session.conn().execute(
                    "UPDATE takeout_imports SET albums = ?, updated_at = ? WHERE id = ?",
                    params![albums, format_datetime(&at), import_id],
                )?;
                Ok(())
            })
            .await?;
        Ok(())
    }

    async fn open_items(&self, import_id: &str, limit: usize) -> Result<Vec<TakeoutImportItem>, DomainError> {
        let import_id = import_id.to_string();
        Ok(self
            .db
            .with_conn_async(move |conn| {
                // The partial index holds only open items, so settled rows are never walked.
                let mut statement = conn.prepare(&format!(
                    "SELECT {ITEM_COLUMNS} FROM takeout_import_items INDEXED BY ix_takeout_import_items_open \
                     WHERE import_id = ? AND status IN ('pending', 'importing') ORDER BY idx LIMIT ?"
                ))?;
                let rows = statement.query_map(params![import_id, limit as i64], item_from_row)?;
                Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
            })
            .await?)
    }

    async fn record_item(
        &self,
        import_id: &str,
        item: &TakeoutImportItem,
        current: Option<&str>,
        at: DateTime<Utc>,
    ) -> Result<(), DomainError> {
        let import_id = import_id.to_string();
        let item = item.clone();
        let current = current.map(str::to_string);
        self.db
            .transaction_async(move |session| {
                let conn = session.conn();
                let previous: Option<String> = conn
                    .query_row(
                        "SELECT status FROM takeout_import_items WHERE import_id = ? AND idx = ?",
                        params![import_id, item.idx as i64],
                        |row| row.get(0),
                    )
                    .optional()?;
                let Some(previous) = previous else {
                    return Err(DbError::invalid(format!("unknown takeout item {}", item.idx)));
                };
                conn.execute(
                    "UPDATE takeout_import_items SET status = ?, asset_id = ?, error = ?, attempts = ? \
                     WHERE import_id = ? AND idx = ?",
                    params![
                        item.status.as_str(),
                        item.asset_id,
                        item.error,
                        item.attempts as i64,
                        import_id,
                        item.idx as i64
                    ],
                )?;
                // An item settles once; a settled item written again does not count twice.
                let was_open = TakeoutItemStatus::from_str(&previous).is_ok_and(TakeoutItemStatus::is_open);
                let bump = counter_column(item.status)
                    .filter(|_| was_open)
                    .map(|column| format!(", {column} = {column} + 1"))
                    .unwrap_or_default();
                conn.execute(
                    &format!(
                        "UPDATE takeout_imports SET current = CASE WHEN status = 'importing' THEN ? ELSE current END, \
                         updated_at = ?{bump} WHERE id = ?"
                    ),
                    params![current, format_datetime(&at), import_id],
                )?;
                Ok(())
            })
            .await?;
        Ok(())
    }

    async fn errors(&self, import_id: &str, limit: usize) -> Result<Vec<TakeoutItemError>, DomainError> {
        let import_id = import_id.to_string();
        Ok(self
            .db
            .with_conn_async(move |conn| {
                let mut statement = conn.prepare(
                    "SELECT rel_path, error FROM takeout_import_items \
                     WHERE import_id = ? AND status = 'failed' ORDER BY idx LIMIT ?",
                )?;
                let rows = statement.query_map(params![import_id, limit as i64], |row| {
                    Ok(TakeoutItemError {
                        path: row.get(0)?,
                        error: row.get::<_, Option<String>>(1)?.unwrap_or_else(|| "failed".to_string()),
                    })
                })?;
                Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
            })
            .await?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::test_support::{migrated_database, now};
    use chrono::TimeDelta;

    use TakeoutImportStatus::*;

    fn import(id: &str, status: TakeoutImportStatus, at: DateTime<Utc>) -> TakeoutImport {
        TakeoutImport {
            id: id.into(),
            status,
            sources: vec![TakeoutImportSource {
                path: "/home/a/takeout-001.zip".into(),
                kind: "zip".into(),
            }],
            total: 3,
            counters: TakeoutCounters {
                skipped: 1,
                ..TakeoutCounters::default()
            },
            albums: BTreeMap::new(),
            current: None,
            created_at: at,
            updated_at: at,
            finished_at: None,
            reason: None,
        }
    }

    fn item(idx: u64) -> TakeoutImportItem {
        TakeoutImportItem {
            idx,
            source_index: 0,
            path: format!("Takeout/Google Fotos/Photos from 2019/IMG_{idx}.jpg"),
            rel_path: format!("Photos from 2019/IMG_{idx}.jpg"),
            file_name: format!("IMG_{idx}.jpg"),
            size_bytes: 10 + idx,
            kind: if idx == 1 {
                TakeoutMediaKind::Video
            } else {
                TakeoutMediaKind::Photo
            },
            taken_ms: Some(1_562_235_072_000),
            location: (idx == 0).then_some((10.4, -75.5)),
            favorited: idx == 0,
            albums: vec![TakeoutAlbumRef {
                key: "Cartagena 2019".into(),
                title: "Cartagena".into(),
            }],
            status: TakeoutItemStatus::Pending,
            asset_id: None,
            error: None,
            attempts: 0,
        }
    }

    #[tokio::test]
    async fn imports_round_trip_count_items_once_and_change_status_by_compare_and_set() {
        let (_dir, db) = migrated_database();
        let repo = SQLiteTakeoutImportRepository::new(db);
        repo.create(&import("tki_old", Done, now()), &[]).await.unwrap();
        let created = import("tki_1", Importing, now() + TimeDelta::seconds(1));
        repo.create(&created, &[item(0), item(1)]).await.unwrap();
        assert_eq!(repo.get("tki_1").await.unwrap().unwrap(), created);
        assert_eq!(
            repo.list(20)
                .await
                .unwrap()
                .iter()
                .map(|import| import.id.as_str())
                .collect::<Vec<_>>(),
            vec!["tki_1", "tki_old"]
        );
        assert_eq!(repo.with_status(&[Planning, Importing]).await.unwrap().len(), 1);
        assert_eq!(repo.open_items("tki_1", 10).await.unwrap(), vec![item(0), item(1)]);

        let mut done = item(0);
        done.status = TakeoutItemStatus::Done;
        done.asset_id = Some("asset_1".into());
        let later = now() + TimeDelta::seconds(5);
        repo.record_item("tki_1", &done, Some("Photos from 2019/IMG_0.jpg"), later)
            .await
            .unwrap();
        repo.record_item("tki_1", &done, None, later).await.unwrap();
        let mut failed = item(1);
        failed.status = TakeoutItemStatus::Failed;
        failed.error = Some("content_unreadable".into());
        repo.record_item("tki_1", &failed, None, later).await.unwrap();
        let loaded = repo.get("tki_1").await.unwrap().unwrap();
        assert_eq!(
            loaded.counters,
            TakeoutCounters {
                imported: 1,
                duplicates: 0,
                failed: 1,
                skipped: 1
            }
        );
        assert_eq!(loaded.updated_at, later);
        assert!(repo.open_items("tki_1", 10).await.unwrap().is_empty());
        assert_eq!(
            repo.errors("tki_1", 50).await.unwrap(),
            vec![TakeoutItemError {
                path: "Photos from 2019/IMG_1.jpg".into(),
                error: "content_unreadable".into()
            }]
        );

        let albums = BTreeMap::from([("Cartagena 2019".to_string(), "album_1".to_string())]);
        repo.set_albums("tki_1", &albums, later).await.unwrap();
        assert!(
            !repo
                .set_status("tki_1", &[Paused], Importing, None, None, later)
                .await
                .unwrap()
        );
        assert!(
            repo.set_status("tki_1", &[Importing], Done, None, Some(later), later)
                .await
                .unwrap()
        );
        let finished = repo.get("tki_1").await.unwrap().unwrap();
        assert_eq!((finished.status, finished.finished_at), (Done, Some(later)));
        assert_eq!(finished.albums, albums);

        repo.delete("tki_1").await.unwrap();
        assert!(repo.get("tki_1").await.unwrap().is_none());
        assert!(repo.open_items("tki_1", 10).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn plans_are_stored_once_failed_items_retry_and_a_stopped_import_keeps_no_current() {
        let (_dir, db) = migrated_database();
        let repo = SQLiteTakeoutImportRepository::new(db.clone());
        let mut planning = import("tki_1", Planning, now());
        planning.total = 0;
        planning.counters = TakeoutCounters::default();
        repo.create(&planning, &[]).await.unwrap();
        let mut planned = planning.clone();
        planned.status = Importing;
        planned.total = 3;
        planned.counters.skipped = 1;
        assert!(repo.store_plan(&planned, &[item(0), item(1)]).await.unwrap());
        // Planned once: a second plan (a job that ran twice) writes nothing.
        assert!(!repo.store_plan(&planned, &[item(0), item(1)]).await.unwrap());
        assert_eq!(repo.get("tki_1").await.unwrap().unwrap(), planned);
        assert_eq!(repo.open_items("tki_1", 10).await.unwrap().len(), 2);

        // A taken item records its attempts; once paused, `current` stays empty.
        let mut taken = item(0);
        taken.status = TakeoutItemStatus::Importing;
        taken.attempts = 2;
        repo.record_item("tki_1", &taken, Some("a"), now()).await.unwrap();
        assert_eq!(repo.get("tki_1").await.unwrap().unwrap().current.as_deref(), Some("a"));
        assert_eq!(repo.open_items("tki_1", 1).await.unwrap()[0].attempts, 2);
        assert!(
            repo.set_status("tki_1", &[Importing], Paused, Some("storage_full"), None, now())
                .await
                .unwrap()
        );
        let mut failed = taken.clone();
        failed.status = TakeoutItemStatus::Failed;
        failed.error = Some("too_many_attempts".into());
        repo.record_item("tki_1", &failed, Some("a"), now()).await.unwrap();
        let paused = repo.get("tki_1").await.unwrap().unwrap();
        assert_eq!((paused.current, paused.reason.as_deref()), (None, Some("storage_full")));
        assert_eq!(paused.counters.failed, 1);

        let later = now() + TimeDelta::seconds(9);
        assert_eq!(repo.retry_failed("tki_1", later).await.unwrap(), 1);
        let retried = repo.get("tki_1").await.unwrap().unwrap();
        assert_eq!((retried.counters.failed, retried.updated_at), (0, later));
        let open = repo.open_items("tki_1", 10).await.unwrap();
        assert_eq!(open[0].status, TakeoutItemStatus::Pending);
        assert_eq!((open[0].attempts, open[0].error.clone()), (0, None));
        assert_eq!(repo.retry_failed("tki_1", later).await.unwrap(), 0);

        // Cancelled while planning: the plan is dropped.
        repo.create(&import("tki_2", Cancelled, now()), &[]).await.unwrap();
        let mut late = planned.clone();
        late.id = "tki_2".into();
        assert!(!repo.store_plan(&late, &[item(0)]).await.unwrap());
        assert!(repo.open_items("tki_2", 10).await.unwrap().is_empty());

        // Open items are read through the partial index.
        let plan: String = db
            .with_conn(|conn| {
                Ok(conn.query_row(
                    "EXPLAIN QUERY PLAN SELECT idx FROM takeout_import_items INDEXED BY ix_takeout_import_items_open \
                     WHERE import_id = 'tki_1' AND status IN ('pending', 'importing') ORDER BY idx LIMIT 5",
                    [],
                    |row| row.get(3),
                )?)
            })
            .unwrap();
        assert!(plan.contains("ix_takeout_import_items_open"), "{plan}");
    }
}
