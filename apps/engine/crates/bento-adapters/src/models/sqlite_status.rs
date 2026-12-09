//! Port of `bento/adapters/models/sqlite_status.py`.
//!
//! SQLite persistence for the smart search status row and per-file model installs.
//!
//! Tables come from migration `0009_smart_search` (`smart_search_status`, single row `id = 1`; `model_installs`,
//! primary key `(model_id, revision, file)`). The API process and the worker both write the status row, so state
//! changes are compare-and-set on the fields a transition changes, and progress writes only touch the counters.
//!
//! Python declares `SmartSearchStatusRepositoryPort` in `application/smart_search/activation.py`; adapters cannot
//! depend on the application crate, so the methods are inherent here until that trait moves to `bento_ports`.

use std::str::FromStr;
use std::sync::Arc;

use bento_domain::errors::DomainError;
use bento_domain::smart_search::{SmartSearchErrorCode, SmartSearchState, SmartSearchStatus};
use bento_ports::models::{InstallState, ModelInstallRecord};
use bento_ports::repositories::ClockPort;
use rusqlite::{OptionalExtension, Row, params};

use crate::db::engine::{Database, DbError};
use crate::db::models::format_datetime;

pub const STATUS_ROW_ID: i64 = 1;

const STATUS_COLUMNS: &str = "state, space_id, bytes_done, bytes_total, waiting_network, indexed_done, \
     indexed_total, error_code, failed_step, was_ready";

pub struct SQLiteSmartSearchStatusRepository {
    database: Database,
    clock: Arc<dyn ClockPort>,
}

impl SQLiteSmartSearchStatusRepository {
    pub fn new(database: Database, clock: Arc<dyn ClockPort>) -> Self {
        Self { database, clock }
    }

    fn now_text(&self) -> String {
        format_datetime(&self.clock.now())
    }

    pub async fn load(&self) -> Result<SmartSearchStatus, DomainError> {
        let database = self.database.clone();
        run_blocking(move || {
            database.with_conn(|conn| {
                let sql = format!("SELECT {STATUS_COLUMNS} FROM smart_search_status WHERE id = ?1");
                let row = conn
                    .query_row(&sql, params![STATUS_ROW_ID], |row| Ok(status_from_row(row)))
                    .optional()?;
                Ok(row.unwrap_or_default())
            })
        })
        .await
    }

    /// Write `new` only if the row still has `expected`'s state, space, error and network flag.
    pub async fn replace(&self, expected: &SmartSearchStatus, new: &SmartSearchStatus) -> Result<bool, DomainError> {
        let database = self.database.clone();
        let now = self.now_text();
        let expected = expected.clone();
        let new = new.clone();
        run_blocking(move || {
            database.transaction(|tx| {
                ensure_row(tx, &now)?;
                let values = StatusValues::of(&new);
                let changed = tx.execute(
                    "UPDATE smart_search_status SET state = ?1, space_id = ?2, bytes_done = ?3, bytes_total = ?4, \
                         waiting_network = ?5, indexed_done = ?6, indexed_total = ?7, error_code = ?8, \
                         failed_step = ?9, was_ready = ?10, updated_at = ?11 \
                         WHERE id = ?12 AND state = ?13 AND space_id IS ?14 AND error_code IS ?15 \
                         AND waiting_network = ?16",
                    params![
                        values.state,
                        values.space_id,
                        values.bytes_done,
                        values.bytes_total,
                        values.waiting_network,
                        values.indexed_done,
                        values.indexed_total,
                        values.error_code,
                        values.failed_step,
                        values.was_ready,
                        now,
                        STATUS_ROW_ID,
                        expected.state.as_str(),
                        expected.space_id,
                        code(expected.error_code.as_ref()),
                        expected.waiting_network,
                    ],
                )?;
                Ok(changed == 1)
            })
        })
        .await
    }

    pub async fn set_download_progress(&self, space_id: &str, bytes_done: i64) -> Result<bool, DomainError> {
        let database = self.database.clone();
        let now = self.now_text();
        let space_id = space_id.to_string();
        run_blocking(move || {
            database.transaction(|tx| {
                let changed = tx.execute(
                    "UPDATE smart_search_status SET bytes_done = ?1, updated_at = ?2 \
                         WHERE id = ?3 AND space_id = ?4 AND state IN (?5, ?6)",
                    params![
                        bytes_done.max(0),
                        now,
                        STATUS_ROW_ID,
                        space_id,
                        SmartSearchState::Downloading.as_str(),
                        SmartSearchState::Paused.as_str(),
                    ],
                )?;
                Ok(changed == 1)
            })
        })
        .await
    }

    pub async fn set_index_progress(&self, space_id: &str, done: i64, total: i64) -> Result<bool, DomainError> {
        let database = self.database.clone();
        let now = self.now_text();
        let space_id = space_id.to_string();
        let total = total.max(0);
        let done = done.min(total).max(0);
        run_blocking(move || {
            database.transaction(|tx| {
                let changed = tx.execute(
                    "UPDATE smart_search_status SET indexed_done = ?1, indexed_total = ?2, updated_at = ?3 \
                         WHERE id = ?4 AND space_id = ?5 AND state = ?6",
                    params![
                        done,
                        total,
                        now,
                        STATUS_ROW_ID,
                        space_id,
                        SmartSearchState::Indexing.as_str()
                    ],
                )?;
                Ok(changed == 1)
            })
        })
        .await
    }

    pub async fn save_install(&self, record: &ModelInstallRecord) -> Result<(), DomainError> {
        let database = self.database.clone();
        let now = self.now_text();
        let record = record.clone();
        run_blocking(move || {
            database.transaction(|tx| {
                let changed = tx.execute(
                    "UPDATE model_installs SET bytes_total = ?1, bytes_done = ?2, sha256 = ?3, state = ?4, \
                         error_code = ?5, updated_at = ?6 WHERE model_id = ?7 AND revision = ?8 AND file = ?9",
                    params![
                        record.bytes_total,
                        record.bytes_done,
                        record.sha256,
                        record.state.as_str(),
                        record.error_code,
                        now,
                        record.model_id,
                        record.revision,
                        record.file,
                    ],
                )?;
                if changed == 0 {
                    tx.execute(
                        "INSERT INTO model_installs (model_id, revision, file, bytes_total, bytes_done, sha256, \
                         state, error_code, updated_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                        params![
                            record.model_id,
                            record.revision,
                            record.file,
                            record.bytes_total,
                            record.bytes_done,
                            record.sha256,
                            record.state.as_str(),
                            record.error_code,
                            now,
                        ],
                    )?;
                }
                Ok(())
            })
        })
        .await
    }

    pub async fn installs(&self) -> Result<Vec<ModelInstallRecord>, DomainError> {
        let database = self.database.clone();
        run_blocking(move || {
            database.with_conn(|conn| {
                let mut statement = conn.prepare(
                    "SELECT model_id, revision, file, bytes_total, bytes_done, sha256, state, error_code \
                         FROM model_installs ORDER BY model_id, revision, file",
                )?;
                let rows = statement.query_map([], install_from_row)?;
                rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
            })
        })
        .await
    }

    pub async fn delete_installs(&self, model_id: &str, revision: Option<&str>) -> Result<(), DomainError> {
        let database = self.database.clone();
        let model_id = model_id.to_string();
        let revision = revision.map(str::to_string);
        run_blocking(move || {
            database.transaction(|tx| {
                match &revision {
                    Some(revision) => tx.execute(
                        "DELETE FROM model_installs WHERE model_id = ?1 AND revision = ?2",
                        params![model_id, revision],
                    ),
                    None => tx.execute("DELETE FROM model_installs WHERE model_id = ?1", params![model_id]),
                }?;
                Ok(())
            })
        })
        .await
    }

    pub async fn delete_install_file(&self, model_id: &str, revision: &str, file: &str) -> Result<(), DomainError> {
        let database = self.database.clone();
        let model_id = model_id.to_string();
        let revision = revision.to_string();
        let file = file.to_string();
        run_blocking(move || {
            database.transaction(|tx| {
                tx.execute(
                    "DELETE FROM model_installs WHERE model_id = ?1 AND revision = ?2 AND file = ?3",
                    params![model_id, revision, file],
                )?;
                Ok(())
            })
        })
        .await
    }
}

// ---------------------------------------------------------------------------------------

struct StatusValues {
    state: &'static str,
    space_id: Option<String>,
    bytes_done: i64,
    bytes_total: i64,
    waiting_network: bool,
    indexed_done: i64,
    indexed_total: i64,
    error_code: Option<&'static str>,
    failed_step: Option<&'static str>,
    was_ready: bool,
}

impl StatusValues {
    fn of(status: &SmartSearchStatus) -> Self {
        Self {
            state: status.state.as_str(),
            space_id: status.space_id.clone(),
            bytes_done: status.bytes_done,
            bytes_total: status.bytes_total,
            waiting_network: status.waiting_network,
            indexed_done: status.indexed_done,
            indexed_total: status.indexed_total,
            error_code: code(status.error_code.as_ref()),
            failed_step: status.failed_step.as_ref().map(|step| step.as_str()),
            was_ready: status.was_ready,
        }
    }
}

fn ensure_row(tx: &rusqlite::Connection, now: &str) -> Result<(), DbError> {
    let exists: Option<i64> = tx
        .query_row(
            "SELECT id FROM smart_search_status WHERE id = ?1",
            params![STATUS_ROW_ID],
            |row| row.get(0),
        )
        .optional()?;
    if exists.is_none() {
        let values = StatusValues::of(&SmartSearchStatus::default());
        tx.execute(
            "INSERT INTO smart_search_status (id, state, space_id, bytes_done, bytes_total, waiting_network, \
             indexed_done, indexed_total, error_code, failed_step, was_ready, updated_at) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
            params![
                STATUS_ROW_ID,
                values.state,
                values.space_id,
                values.bytes_done,
                values.bytes_total,
                values.waiting_network,
                values.indexed_done,
                values.indexed_total,
                values.error_code,
                values.failed_step,
                values.was_ready,
                now,
            ],
        )?;
    }
    Ok(())
}

fn code(value: Option<&SmartSearchErrorCode>) -> Option<&'static str> {
    value.map(|code| code.as_str())
}

fn opt_text(row: &Row<'_>, index: usize) -> Option<String> {
    row.get::<_, Option<String>>(index)
        .ok()
        .flatten()
        .filter(|text| !text.is_empty())
}

fn opt_int(row: &Row<'_>, index: usize) -> i64 {
    row.get::<_, Option<i64>>(index).ok().flatten().unwrap_or(0)
}

fn opt_bool(row: &Row<'_>, index: usize) -> bool {
    row.get::<_, Option<bool>>(index).ok().flatten().unwrap_or(false)
}

/// A corrupt row reads as `off`, never as a crash.
fn status_from_row(row: &Row<'_>) -> SmartSearchStatus {
    let Some(state) = opt_text(row, 0).and_then(|text| SmartSearchState::from_str(&text).ok()) else {
        return SmartSearchStatus::default();
    };
    let error_code = match opt_text(row, 7) {
        Some(text) => match SmartSearchErrorCode::from_str(&text) {
            Ok(code) => Some(code),
            Err(_) => return SmartSearchStatus::default(),
        },
        None => None,
    };
    let failed_step = match opt_text(row, 8) {
        Some(text) => match SmartSearchState::from_str(&text) {
            Ok(step) => Some(step),
            Err(_) => return SmartSearchStatus::default(),
        },
        None => None,
    };
    let is_error = state == SmartSearchState::Error;
    let status = SmartSearchStatus {
        space_id: row.get::<_, Option<String>>(1).ok().flatten(),
        bytes_done: opt_int(row, 2),
        bytes_total: opt_int(row, 3),
        waiting_network: opt_bool(row, 4) && state == SmartSearchState::Downloading,
        indexed_done: opt_int(row, 5),
        indexed_total: opt_int(row, 6),
        error_code: if is_error { error_code } else { None },
        failed_step,
        was_ready: opt_bool(row, 9),
        state,
    };
    // `SmartSearchStatus.__post_init__` invariants: a row that breaks them reads as `off`.
    if (status.state == SmartSearchState::Error) != status.error_code.is_some()
        || status.bytes_done < 0
        || status.indexed_done < 0
    {
        return SmartSearchStatus::default();
    }
    status
}

fn install_from_row(row: &Row<'_>) -> rusqlite::Result<ModelInstallRecord> {
    let state_text: String = row.get(6)?;
    let state = InstallState::from_str(&state_text).unwrap_or(InstallState::Error);
    Ok(ModelInstallRecord {
        model_id: row.get(0)?,
        revision: row.get(1)?,
        file: row.get(2)?,
        bytes_total: row.get::<_, Option<i64>>(3)?.unwrap_or(0),
        bytes_done: row.get::<_, Option<i64>>(4)?.unwrap_or(0),
        sha256: row.get(5)?,
        state,
        error_code: row.get(7)?,
    })
}

async fn run_blocking<T, F>(work: F) -> Result<T, DomainError>
where
    T: Send + 'static,
    F: FnOnce() -> Result<T, DbError> + Send + 'static,
{
    match tokio::task::spawn_blocking(work).await {
        Ok(result) => result.map_err(DomainError::from),
        Err(err) => Err(DomainError::from(DbError::Task(err.to_string()))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{DateTime, Utc};

    struct FixedClock;

    impl ClockPort for FixedClock {
        fn now(&self) -> DateTime<Utc> {
            DateTime::parse_from_rfc3339("2026-11-26T12:00:00Z")
                .expect("time")
                .with_timezone(&Utc)
        }
    }

    const SPACE: &str = "embeddinggemma-2-q8_0@6ea3e3a309d12a4779cfda98b8c19800d2d5da71/512";

    fn repository(dir: &std::path::Path) -> SQLiteSmartSearchStatusRepository {
        let database = Database::open(dir.join("bento.sqlite3")).expect("database");
        SQLiteSmartSearchStatusRepository::new(database, Arc::new(FixedClock))
    }

    fn downloading() -> SmartSearchStatus {
        SmartSearchStatus {
            state: SmartSearchState::Downloading,
            space_id: Some(SPACE.to_string()),
            bytes_total: 1000,
            ..SmartSearchStatus::default()
        }
    }

    #[tokio::test]
    async fn status_round_trips_and_writes_are_compare_and_set() {
        let dir = tempfile::tempdir().expect("tempdir");
        let repo = repository(dir.path());
        let off = repo.load().await.expect("load");
        assert_eq!(off, SmartSearchStatus::default());

        let downloading = downloading();
        assert!(repo.replace(&off, &downloading).await.expect("replace"));
        assert_eq!(repo.load().await.expect("load"), downloading);
        // A second writer still holding `off` loses.
        assert!(!repo.replace(&off, &downloading).await.expect("replace"));

        assert!(repo.set_download_progress(SPACE, 400).await.expect("progress"));
        assert!(
            !repo
                .set_download_progress("other@abc1234/512", 900)
                .await
                .expect("progress")
        );
        assert_eq!(repo.load().await.expect("load").bytes_done, 400);

        let paused = SmartSearchStatus {
            state: SmartSearchState::Paused,
            ..repo.load().await.expect("load")
        };
        let loaded = repo.load().await.expect("load");
        assert!(repo.replace(&loaded, &paused).await.expect("replace"));
        assert!(repo.set_download_progress(SPACE, 500).await.expect("progress"));
        let loaded = repo.load().await.expect("load");
        assert_eq!(loaded.state, SmartSearchState::Paused);
        assert_eq!(loaded.bytes_done, 500);

        let failed = SmartSearchStatus {
            state: SmartSearchState::Error,
            error_code: Some(SmartSearchErrorCode::Space),
            failed_step: Some(SmartSearchState::Downloading),
            ..loaded.clone()
        };
        assert!(repo.replace(&loaded, &failed).await.expect("replace"));
        let stored = repo.load().await.expect("load");
        assert_eq!(stored.state, SmartSearchState::Error);
        assert_eq!(stored.error_code, Some(SmartSearchErrorCode::Space));
        assert_eq!(stored.failed_step, Some(SmartSearchState::Downloading));
        assert!(!stored.waiting_network);
        assert!(!repo.set_download_progress(SPACE, 600).await.expect("progress"));
    }

    #[tokio::test]
    async fn index_progress_only_while_indexing() {
        let dir = tempfile::tempdir().expect("tempdir");
        let repo = repository(dir.path());
        let off = repo.load().await.expect("load");
        let indexing = SmartSearchStatus {
            state: SmartSearchState::Indexing,
            space_id: Some(SPACE.to_string()),
            ..SmartSearchStatus::default()
        };
        assert!(repo.replace(&off, &indexing).await.expect("replace"));
        assert!(repo.set_index_progress(SPACE, 30, 20).await.expect("progress"));
        let loaded = repo.load().await.expect("load");
        assert_eq!((loaded.indexed_done, loaded.indexed_total), (20, 20));
        assert!(
            !repo
                .set_index_progress("other@abc1234/512", 1, 2)
                .await
                .expect("progress")
        );
    }

    #[tokio::test]
    async fn model_installs_upsert_list_and_delete() {
        let dir = tempfile::tempdir().expect("tempdir");
        let repo = repository(dir.path());
        let record = ModelInstallRecord {
            model_id: "embeddinggemma-2-q8_0".to_string(),
            revision: "6ea3e3a309d12a4779cfda98b8c19800d2d5da71".to_string(),
            file: "embeddinggemma-2-Q8_0.gguf".to_string(),
            bytes_total: 309_855_456,
            bytes_done: 0,
            sha256: "2188ac1deca4b77dffefd603c2776a9d76d9d74ec01841392982ebb840b09135".to_string(),
            state: InstallState::Downloading,
            error_code: None,
        };
        repo.save_install(&record).await.expect("save");
        repo.save_install(&ModelInstallRecord {
            bytes_done: 1024,
            state: InstallState::UpdateDownloading,
            ..record.clone()
        })
        .await
        .expect("save");
        repo.save_install(&ModelInstallRecord {
            revision: "0123456789abcdef".to_string(),
            state: InstallState::Error,
            error_code: Some("checksum".to_string()),
            ..record.clone()
        })
        .await
        .expect("save");

        let installs = repo.installs().await.expect("installs");
        let summary: Vec<(String, InstallState, i64)> = installs
            .iter()
            .map(|item| (item.revision.clone(), item.state.clone(), item.bytes_done))
            .collect();
        assert_eq!(
            summary,
            vec![
                ("0123456789abcdef".to_string(), InstallState::Error, 0),
                (
                    "6ea3e3a309d12a4779cfda98b8c19800d2d5da71".to_string(),
                    InstallState::UpdateDownloading,
                    1024
                ),
            ]
        );
        assert_eq!(installs[0].error_code.as_deref(), Some("checksum"));

        repo.delete_installs("embeddinggemma-2-q8_0", Some("0123456789abcdef"))
            .await
            .expect("delete");
        assert_eq!(repo.installs().await.expect("installs").len(), 1);
        repo.delete_installs("embeddinggemma-2-q8_0", None)
            .await
            .expect("delete");
        assert!(repo.installs().await.expect("installs").is_empty());
    }
}

#[async_trait::async_trait]
impl bento_ports::models::SmartSearchStatusRepositoryPort for SQLiteSmartSearchStatusRepository {
    async fn load(&self) -> Result<SmartSearchStatus, DomainError> {
        SQLiteSmartSearchStatusRepository::load(self).await
    }

    async fn replace(&self, expected: &SmartSearchStatus, new: &SmartSearchStatus) -> Result<bool, DomainError> {
        SQLiteSmartSearchStatusRepository::replace(self, expected, new).await
    }

    async fn set_download_progress(&self, space_id: &str, bytes_done: i64) -> Result<bool, DomainError> {
        SQLiteSmartSearchStatusRepository::set_download_progress(self, space_id, bytes_done).await
    }

    async fn set_index_progress(&self, space_id: &str, done: i64, total: i64) -> Result<bool, DomainError> {
        SQLiteSmartSearchStatusRepository::set_index_progress(self, space_id, done, total).await
    }

    async fn save_install(&self, record: &ModelInstallRecord) -> Result<(), DomainError> {
        SQLiteSmartSearchStatusRepository::save_install(self, record).await
    }

    async fn installs(&self) -> Result<Vec<ModelInstallRecord>, DomainError> {
        SQLiteSmartSearchStatusRepository::installs(self).await
    }

    async fn delete_installs(&self, model_id: &str, revision: Option<&str>) -> Result<(), DomainError> {
        SQLiteSmartSearchStatusRepository::delete_installs(self, model_id, revision).await
    }

    async fn delete_install_file(&self, model_id: &str, revision: &str, file: &str) -> Result<(), DomainError> {
        SQLiteSmartSearchStatusRepository::delete_install_file(self, model_id, revision, file).await
    }
}
