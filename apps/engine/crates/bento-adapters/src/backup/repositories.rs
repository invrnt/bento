//! SQLite repositories for backup sources, per-file state, policy,
//! and backup-related job queries.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use async_trait::async_trait;
use bento_domain::backup::{
    BackupFile, BackupFileState, BackupPolicy, BackupSource, BackupSourceKind, BackupSourceState, SPACE_ENDED,
};
use bento_domain::errors::DomainError;
use bento_domain::jobs::{JobStatus, JobType};
use bento_domain::media_buckets::BucketKind;
use bento_domain::spaces::{PERSONAL_SPACE_ID, SpaceScope};
use bento_ports::backup::{
    BackupFileRepositoryPort, BackupPolicyRepositoryPort, BackupSeenBucketsPort, BackupSourceRepositoryPort, GonePaths,
    MediaReconcileState, MediaStoreCursorPort, SourceChanges,
};
use bento_ports::repositories::ClockPort;
use chrono::{DateTime, Utc};
use rusqlite::types::Value;
use rusqlite::{Connection, OptionalExtension, Row};
use serde_json::Value as JsonValue;

use super::pipeline::{ACTIVE_JOB_STATUSES, job_payload_value, status_values};
use super::sql::{
    DbExt, db_err, get_sync_state, opt_db_time, opt_int, opt_text, opt_time, parse_db_time, parse_enum, placeholders,
    req_time, sql_err, text_values, to_db_time, upsert_sync_state,
};
use crate::db::{Database, DbError, Session};
use crate::repositories::space_filter::{in_scope, quoted};
use crate::settings::sqlite_settings::SQLiteSettingsRepository;

pub const POLICY_PAUSED_KEY: &str = "backup.paused";
pub const POLICY_ON_BATTERY_KEY: &str = "backup.on_battery";
pub const POLICY_CAMERA_AUTO_KEY: &str = "backup.camera_auto";
pub const POLICY_INCLUDE_VIDEOS_KEY: &str = "backup.include_videos";
pub const MEDIA_RECONCILED_AT_KEY: &str = "backup.media.reconciled_at";
pub const MEDIA_ACCESS_KEY: &str = "backup.media.access";
const DEVICE_POLICY_KEYS: [&str; 4] = [
    POLICY_PAUSED_KEY,
    POLICY_ON_BATTERY_KEY,
    POLICY_CAMERA_AUTO_KEY,
    POLICY_INCLUDE_VIDEOS_KEY,
];
pub const PAUSE_ON_BATTERY_SETTING: &str = "backup_pause_on_battery";
pub const BANDWIDTH_SETTING: &str = "backup_bandwidth_limit_kbps";
const PENDING_STATES: [BackupFileState; 2] = [BackupFileState::Pending, BackupFileState::Uploading];
pub(crate) const IN_CHUNK: usize = 500;
const ALL_FILE_STATES: [BackupFileState; 6] = [
    BackupFileState::Pending,
    BackupFileState::Uploading,
    BackupFileState::Done,
    BackupFileState::Skipped,
    BackupFileState::Failed,
    BackupFileState::Freed,
];

const SOURCE_COLUMNS: &str = "id, path, label, enabled, created_at, updated_at, last_scan_at, error_code, kind, \
     bucket_id, since_ms, bucket_kind, one_shot, space_id";
pub(crate) const FILE_COLUMNS: &str = "backup_files.source_id, backup_files.relative_path, backup_files.size_bytes, \
     backup_files.mtime_ns, backup_files.sha256, backup_files.asset_id, backup_files.state, backup_files.error_code, \
     backup_files.updated_at, backup_files.source_key, backup_files.space_id, backup_files.pinned";

fn state_values(states: &[BackupFileState]) -> Vec<Value> {
    states
        .iter()
        .map(|state| Value::Text(state.as_str().to_owned()))
        .collect()
}

pub struct SQLiteBackupSourceRepository {
    db: Database,
}

impl SQLiteBackupSourceRepository {
    pub fn new(db: Database) -> Self {
        Self { db }
    }

    pub async fn list(&self) -> Result<Vec<BackupSource>, DomainError> {
        self.db.read(|conn| {
            let sql = format!("SELECT {SOURCE_COLUMNS} FROM backup_sources ORDER BY created_at, id");
            let mut statement = conn.prepare(&sql).map_err(sql_err)?;
            let sources = statement
                .query_map([], source_from_row)
                .map_err(sql_err)?
                .collect::<rusqlite::Result<Vec<_>>>()
                .map_err(sql_err)?;
            Ok(sources)
        })
    }

    pub async fn get(&self, source_id: &str) -> Result<Option<BackupSource>, DomainError> {
        self.db.read(|conn| {
            let sql = format!("SELECT {SOURCE_COLUMNS} FROM backup_sources WHERE id = ?");
            conn.query_row(&sql, [source_id], source_from_row)
                .optional()
                .map_err(sql_err)
        })
    }

    pub async fn save(&self, source: &BackupSource) -> Result<(), DomainError> {
        self.db.write(|conn| {
            conn.upsert(
                "backup_sources",
                &[
                    ("id", Value::Text(source.id.clone())),
                    ("path", Value::Text(source.path.clone())),
                    ("label", Value::Text(source.label.clone())),
                    ("enabled", Value::Integer(i64::from(source.enabled))),
                    ("created_at", Value::Text(to_db_time(&source.created_at))),
                    ("updated_at", Value::Text(to_db_time(&source.updated_at))),
                    ("last_scan_at", opt_db_time(source.last_scan_at.as_ref())),
                    ("error_code", opt_text(source.error_code.as_deref())),
                    ("kind", Value::Text(source.kind.as_str().to_owned())),
                    ("bucket_id", opt_text(source.bucket_id.as_deref())),
                    ("since_ms", opt_int(source.since_ms)),
                    (
                        "bucket_kind",
                        opt_text(source.bucket_kind.as_ref().map(|kind| kind.as_str())),
                    ),
                    ("one_shot", Value::Integer(i64::from(source.one_shot))),
                    ("space_id", Value::Text(source.space_id.clone())),
                ],
            )
            .map_err(db_err)?;
            Ok(())
        })
    }

    pub async fn update(
        &self,
        source_id: &str,
        changes: &SourceChanges,
        at: DateTime<Utc>,
    ) -> Result<bool, DomainError> {
        let at = to_db_time(&at);
        let mut set = vec![("updated_at", Value::Text(at.clone()))];
        if let Some(label) = &changes.label {
            set.push(("label", Value::Text(label.clone())));
        }
        if let Some(enabled) = changes.enabled {
            set.push(("enabled", Value::Integer(i64::from(enabled))));
        }
        if let Some(since_ms) = changes.since_ms {
            set.push(("since_ms", opt_int(since_ms)));
        }
        if let Some(chosen) = &changes.destination {
            set.push(("space_id", Value::Text(chosen.space_id.clone())));
        }
        if changes.rescan {
            set.push(("last_scan_at", Value::Null));
        }
        let key = Value::Text(source_id.to_owned());
        self.db.write(|conn| {
            if conn
                .update_where("backup_sources", &set, "id = ?", std::slice::from_ref(&key))
                .map_err(db_err)?
                == 0
            {
                return Ok(false);
            }
            let Some(chosen) = &changes.destination else {
                return Ok(true);
            };
            let file_space = Some(chosen.space_id.as_str()).filter(|space_id| *space_id != PERSONAL_SPACE_ID);
            conn.update_where(
                "backup_files",
                &queued_again(file_space, &at),
                &format!("source_id = ? AND {}", lost_files(&chosen.mounted)),
                std::slice::from_ref(&key),
            )
            .map_err(db_err)?;
            conn.update_where(
                "backup_files",
                &[("pinned", Value::Integer(1))],
                "source_id = ? AND state IN ('pending', 'uploading', 'failed')",
                std::slice::from_ref(&key),
            )
            .map_err(db_err)?;
            if file_space.is_none() {
                // What the source skipped was sent nowhere: if it is wanted later, it stays with the person.
                conn.update_where(
                    "backup_files",
                    &[("space_id", Value::Null)],
                    &format!(
                        "source_id = ? AND state = 'skipped' AND coalesce(error_code, '') != '{SPACE_ENDED}' \
                         AND space_id IS NOT NULL"
                    ),
                    std::slice::from_ref(&key),
                )
                .map_err(db_err)?;
            }
            Ok(true)
        })
    }

    pub async fn save_scanned(
        &self,
        source: &BackupSource,
        files: &[BackupFile],
        gone: &GonePaths,
    ) -> Result<Option<i64>, DomainError> {
        self.db.write(|conn| {
            let unchanged: bool = conn
                .conn()
                .query_row(
                    &format!("SELECT EXISTS (SELECT 1 FROM backup_sources WHERE {SAME_CHOICES})"),
                    rusqlite::params_from_iter(choices(source).iter()),
                    |row| row.get(0),
                )
                .map_err(sql_err)?;
            if !unchanged {
                return Ok(None);
            }
            let removed = delete_paths(conn, &source.id, &gone.paths, &gone.prefixes).map_err(db_err)?;
            for file in files {
                upsert_file(conn, file).map_err(db_err)?;
            }
            Ok(Some(removed))
        })
    }

    pub async fn finish_scan(
        &self,
        source: &BackupSource,
        error_code: Option<&str>,
        at: DateTime<Utc>,
    ) -> Result<bool, DomainError> {
        let at = to_db_time(&at);
        let mut set = vec![
            ("error_code", opt_text(error_code)),
            ("updated_at", Value::Text(at.clone())),
        ];
        if error_code.is_none() {
            set.push(("last_scan_at", Value::Text(at)));
        }
        let mut params = choices(source);
        params.push(opt_db_time(source.last_scan_at.as_ref()));
        self.db.write(|conn| {
            let changed = conn
                .update_where(
                    "backup_sources",
                    &set,
                    &format!("{SAME_CHOICES} AND last_scan_at IS ?"),
                    &params,
                )
                .map_err(db_err)?;
            Ok(changed > 0)
        })
    }

    pub async fn delete(&self, source_id: &str) -> Result<(), DomainError> {
        self.db.write(|conn| {
            let key = [Value::Text(source_id.to_owned())];
            conn.delete_where("backup_files", "source_id = ?", &key)
                .map_err(db_err)?;
            conn.delete_where("backup_sources", "id = ?", &key).map_err(db_err)?;
            Ok(())
        })
    }
}

#[async_trait]
impl BackupSourceRepositoryPort for SQLiteBackupSourceRepository {
    async fn list(&self) -> Result<Vec<BackupSource>, DomainError> {
        SQLiteBackupSourceRepository::list(self).await
    }

    async fn get(&self, source_id: &str) -> Result<Option<BackupSource>, DomainError> {
        SQLiteBackupSourceRepository::get(self, source_id).await
    }

    async fn save(&self, source: &BackupSource) -> Result<(), DomainError> {
        SQLiteBackupSourceRepository::save(self, source).await
    }

    async fn update(&self, source_id: &str, changes: &SourceChanges, at: DateTime<Utc>) -> Result<bool, DomainError> {
        SQLiteBackupSourceRepository::update(self, source_id, changes, at).await
    }

    async fn save_scanned(
        &self,
        source: &BackupSource,
        files: &[BackupFile],
        gone: &GonePaths,
    ) -> Result<Option<i64>, DomainError> {
        SQLiteBackupSourceRepository::save_scanned(self, source, files, gone).await
    }

    async fn finish_scan(
        &self,
        source: &BackupSource,
        error_code: Option<&str>,
        at: DateTime<Utc>,
    ) -> Result<bool, DomainError> {
        SQLiteBackupSourceRepository::finish_scan(self, source, error_code, at).await
    }

    async fn delete(&self, source_id: &str) -> Result<(), DomainError> {
        SQLiteBackupSourceRepository::delete(self, source_id).await
    }
}

pub struct SQLiteBackupFileRepository {
    db: Database,
}

impl SQLiteBackupFileRepository {
    pub fn new(db: Database) -> Self {
        Self { db }
    }

    pub async fn get(&self, source_id: &str, relative_path: &str) -> Result<Option<BackupFile>, DomainError> {
        self.db.read(|conn| {
            let sql = format!("SELECT {FILE_COLUMNS} FROM backup_files WHERE source_id = ? AND relative_path = ?");
            conn.query_row(&sql, [source_id, relative_path], file_from_row)
                .optional()
                .map_err(sql_err)
        })
    }

    pub async fn save(&self, file: &BackupFile) -> Result<(), DomainError> {
        self.save_many(std::slice::from_ref(file)).await
    }

    pub async fn save_many(&self, files: &[BackupFile]) -> Result<(), DomainError> {
        self.db.write(|conn| {
            for file in files {
                upsert_file(conn, file).map_err(db_err)?;
            }
            Ok(())
        })
    }

    /// Files whose destination takes uploads now: the personal space, and the shared ones in `open`.
    pub async fn pending(&self, limit: i64, open: &[String]) -> Result<Vec<BackupFile>, DomainError> {
        let in_open: String = open.iter().map(|space_id| format!(", {}", quoted(space_id))).collect();
        let sql = format!(
            "SELECT {FILE_COLUMNS} FROM backup_files \
             JOIN backup_sources ON backup_sources.id = backup_files.source_id \
             WHERE backup_files.state IN (?, ?) AND backup_sources.enabled = 1 \
             AND coalesce(backup_files.space_id, '{PERSONAL_SPACE_ID}') IN ('{PERSONAL_SPACE_ID}'{in_open}) \
             ORDER BY backup_files.mtime_ns DESC, backup_files.updated_at ASC, backup_files.source_id, \
             backup_files.relative_path LIMIT ?"
        );
        let mut params = state_values(&PENDING_STATES);
        params.push(Value::Integer(limit.max(1)));
        self.db.read(|conn| query_files(conn, &sql, &params))
    }

    /// Counts by `BackupFileState` value plus `bytes_pending`.
    pub async fn counts(&self, source_id: &str) -> Result<HashMap<String, i64>, DomainError> {
        let rows: Vec<(String, i64, i64)> = self.db.read(|conn| {
            let mut statement = conn
                .prepare(
                    "SELECT state, COUNT(*), COALESCE(SUM(size_bytes), 0) FROM backup_files WHERE source_id = ? \
                     GROUP BY state",
                )
                .map_err(sql_err)?;
            let rows = statement
                .query_map([source_id], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
                .map_err(sql_err)?
                .collect::<rusqlite::Result<Vec<_>>>()
                .map_err(sql_err)?;
            Ok(rows)
        })?;
        let mut result: HashMap<String, i64> = ALL_FILE_STATES
            .iter()
            .map(|state| (state.as_str().to_owned(), 0))
            .collect();
        let mut bytes_pending = 0;
        for (state, count, size) in rows {
            if PENDING_STATES.iter().any(|pending| pending.as_str() == state) {
                bytes_pending += size;
            }
            result.insert(state, count);
        }
        result.insert("bytes_pending".to_owned(), bytes_pending);
        Ok(result)
    }

    pub async fn snapshot(&self, source_id: &str) -> Result<HashMap<String, BackupFile>, DomainError> {
        let sql = format!("SELECT {FILE_COLUMNS} FROM backup_files WHERE source_id = ?");
        let files = self
            .db
            .read(|conn| query_files(conn, &sql, &[Value::Text(source_id.to_owned())]))?;
        Ok(files
            .into_iter()
            .map(|file| (file.relative_path.clone(), file))
            .collect())
    }

    pub async fn by_source_keys(&self, source_ids: &[String], keys: &[String]) -> Result<Vec<BackupFile>, DomainError> {
        if source_ids.is_empty() || keys.is_empty() {
            return Ok(Vec::new());
        }
        self.db.read(|conn| {
            let mut result = Vec::new();
            for chunk in keys.chunks(IN_CHUNK) {
                let sql = format!(
                    "SELECT {FILE_COLUMNS} FROM backup_files WHERE source_id IN ({}) AND source_key IN ({})",
                    placeholders(source_ids.len()),
                    placeholders(chunk.len())
                );
                let mut params = text_values(source_ids);
                params.extend(text_values(chunk));
                result.extend(query_files(conn, &sql, &params)?);
            }
            Ok(result)
        })
    }

    /// Drop rows of removed phone items; `freed` rows stay (their original was deleted on purpose).
    pub async fn delete_source_keys(&self, source_ids: &[String], keys: &[String]) -> Result<i64, DomainError> {
        if source_ids.is_empty() || keys.is_empty() {
            return Ok(0);
        }
        self.db.write(|conn| {
            let mut removed = 0;
            for chunk in keys.chunks(IN_CHUNK) {
                let where_sql = format!(
                    "source_id IN ({}) AND source_key IN ({}) AND state != ?",
                    placeholders(source_ids.len()),
                    placeholders(chunk.len())
                );
                let mut params = text_values(source_ids);
                params.extend(text_values(chunk));
                params.push(Value::Text(BackupFileState::Freed.as_str().to_owned()));
                removed += conn.delete_where("backup_files", &where_sql, &params).map_err(db_err)? as i64;
            }
            Ok(removed)
        })
    }

    pub async fn requeue_failed(&self, source_id: &str, at: DateTime<Utc>) -> Result<i64, DomainError> {
        self.db.write(|conn| {
            let changed = conn
                .update_where(
                    "backup_files",
                    &[
                        ("state", Value::Text(BackupFileState::Pending.as_str().to_owned())),
                        ("error_code", Value::Null),
                        ("updated_at", Value::Text(to_db_time(&at))),
                    ],
                    "source_id = ? AND state = ?",
                    &[
                        Value::Text(source_id.to_owned()),
                        Value::Text(BackupFileState::Failed.as_str().to_owned()),
                    ],
                )
                .map_err(db_err)?;
            Ok(changed as i64)
        })
    }

    /// Files of the source that lost their space (see [`lost_files`]).
    pub async fn lost(&self, source_id: &str, mounted: &[String]) -> Result<i64, DomainError> {
        let sql = format!(
            "SELECT COUNT(*) FROM backup_files WHERE source_id = ? AND {}",
            lost_files(mounted)
        );
        self.db
            .read(|conn| conn.query_row(&sql, [source_id], |row| row.get(0)).map_err(sql_err))
    }

    /// Files of a space that ended, once they have a place again without anybody choosing one: their own space is back,
    /// or the source goes to the personal space.
    pub async fn resume_ended(
        &self,
        source_id: &str,
        mounted: &[String],
        at: DateTime<Utc>,
    ) -> Result<i64, DomainError> {
        let at = to_db_time(&at);
        let key = [Value::Text(source_id.to_owned())];
        let waiting = format!("source_id = ? AND state = 'skipped' AND error_code = '{SPACE_ENDED}'");
        let is_back = format!("space_id IN ({})", quoted_list(mounted));
        self.db.write(|conn| {
            let own: Vec<(&str, Value)> = queued_again(None, &at)
                .into_iter()
                .filter(|(column, _)| *column != "space_id")
                .collect();
            let mut changed = conn
                .update_where("backup_files", &own, &format!("{waiting} AND {is_back}"), &key)
                .map_err(db_err)?;
            changed += conn
                .update_where(
                    "backup_files",
                    &queued_again(None, &at),
                    &format!(
                        "source_id = ? AND state IN ('pending', 'uploading', 'failed', 'skipped') AND {} AND EXISTS \
                         (SELECT 1 FROM backup_sources s WHERE s.id = backup_files.source_id \
                         AND s.space_id = '{PERSONAL_SPACE_ID}')",
                        lost_files(mounted)
                    ),
                    &key,
                )
                .map_err(db_err)?;
            Ok(changed as i64)
        })
    }

    pub async fn delete_paths(
        &self,
        source_id: &str,
        relative_paths: &[String],
        prefixes: &[String],
    ) -> Result<i64, DomainError> {
        if relative_paths.is_empty() && prefixes.is_empty() {
            return Ok(0);
        }
        self.db
            .write(|conn| delete_paths(conn, source_id, relative_paths, prefixes).map_err(db_err))
    }
}

#[async_trait]
impl BackupFileRepositoryPort for SQLiteBackupFileRepository {
    async fn get(&self, source_id: &str, relative_path: &str) -> Result<Option<BackupFile>, DomainError> {
        SQLiteBackupFileRepository::get(self, source_id, relative_path).await
    }

    async fn save(&self, file: &BackupFile) -> Result<(), DomainError> {
        SQLiteBackupFileRepository::save(self, file).await
    }

    async fn pending(&self, limit: i64) -> Result<Vec<BackupFile>, DomainError> {
        SQLiteBackupFileRepository::pending(self, limit, &[]).await
    }

    async fn counts(&self, source_id: &str) -> Result<HashMap<String, i64>, DomainError> {
        SQLiteBackupFileRepository::counts(self, source_id).await
    }
}

/// A source that nobody changed since [`choices`] was read.
const SAME_CHOICES: &str = "id = ? AND space_id = ? AND since_ms IS ? AND enabled = ?";

fn choices(source: &BackupSource) -> Vec<Value> {
    vec![
        Value::Text(source.id.clone()),
        Value::Text(source.space_id.clone()),
        opt_int(source.since_ms),
        Value::Integer(i64::from(source.enabled)),
    ]
}

fn quoted_list(ids: &[String]) -> String {
    ids.iter().map(|id| quoted(id)).collect::<Vec<_>>().join(", ")
}

/// Condition on `backup_files`: the file goes to, or was only in, a shared space that is not on this device any more.
/// What somebody deleted there stays deleted.
fn lost_files(mounted: &[String]) -> String {
    format!(
        "(space_id IS NOT NULL AND space_id NOT IN ({}) AND (state IN ('pending', 'uploading', 'failed', 'done') \
         OR (state = 'skipped' AND error_code = '{SPACE_ENDED}')) AND NOT EXISTS (SELECT 1 FROM assets a \
         WHERE a.id = backup_files.asset_id AND a.deleted_at IS NOT NULL))",
        quoted_list(mounted)
    )
}

/// The columns of a file that is sent again, to `space_id`.
fn queued_again(space_id: Option<&str>, at: &str) -> Vec<(&'static str, Value)> {
    vec![
        ("state", Value::Text(BackupFileState::Pending.as_str().to_owned())),
        ("error_code", Value::Null),
        ("asset_id", Value::Null),
        ("space_id", opt_text(space_id)),
        ("pinned", Value::Integer(1)),
        ("updated_at", Value::Text(at.to_owned())),
    ]
}

fn delete_paths(
    session: &mut Session<'_>,
    source_id: &str,
    relative_paths: &[String],
    prefixes: &[String],
) -> Result<i64, DbError> {
    let source = Value::Text(source_id.to_owned());
    let mut removed = 0;
    for chunk in relative_paths.chunks(IN_CHUNK) {
        let mut params = vec![source.clone()];
        params.extend(text_values(chunk));
        let where_sql = format!("source_id = ? AND relative_path IN ({})", placeholders(chunk.len()));
        removed += session.delete_where("backup_files", &where_sql, &params)? as i64;
    }
    for prefix in prefixes {
        // `startswith(..., autoescape=True)`: `%`, `_` and `/` in the prefix are literal.
        let literal = format!("{}/", prefix.trim_end_matches('/'));
        let params = [source.clone(), Value::Text(format!("{}%", escape_like(&literal)))];
        removed += session.delete_where(
            "backup_files",
            "source_id = ? AND relative_path LIKE ? ESCAPE '/'",
            &params,
        )? as i64;
    }
    Ok(removed)
}

/// `LIKE` autoescape: escape `/` (the escape char), `%` and `_`.
fn escape_like(value: &str) -> String {
    let mut escaped = String::with_capacity(value.len());
    for ch in value.chars() {
        if matches!(ch, '/' | '%' | '_') {
            escaped.push('/');
        }
        escaped.push(ch);
    }
    escaped
}

/// Policy = device state (`paused`, `on_battery` in `sync_state`) + live settings
/// (`backup_pause_on_battery`, `backup_bandwidth_limit_kbps`), read on every call.
///
/// `locked` holds values forced by the environment or policy; changing them raises `settings_source_locked`.
pub struct SQLiteBackupPolicyRepository {
    db: Database,
    clock: Arc<dyn ClockPort>,
    settings: SQLiteSettingsRepository,
    locked: BTreeMap<String, JsonValue>,
}

impl SQLiteBackupPolicyRepository {
    pub fn new(db: Database, clock: Arc<dyn ClockPort>, locked: Option<BTreeMap<String, JsonValue>>) -> Self {
        let settings = SQLiteSettingsRepository::new(db.clone(), Arc::clone(&clock), None);
        Self {
            db,
            clock,
            settings,
            locked: locked.unwrap_or_default(),
        }
    }

    pub async fn get(&self) -> Result<BackupPolicy, DomainError> {
        let persisted = self.settings.load_sync().map_err(db_err)?;
        let state: HashMap<String, String> = self.db.read(|conn| {
            let sql = format!(
                "SELECT key, value FROM sync_state WHERE key IN ({})",
                placeholders(DEVICE_POLICY_KEYS.len())
            );
            let mut statement = conn.prepare(&sql).map_err(sql_err)?;
            let rows = statement
                .query_map(
                    rusqlite::params_from_iter(text_values(&DEVICE_POLICY_KEYS).iter()),
                    |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
                )
                .map_err(sql_err)?
                .collect::<rusqlite::Result<HashMap<_, _>>>()
                .map_err(sql_err)?;
            Ok(rows)
        })?;
        let flag = |key: &str, default: &str| state.get(key).map_or(default, String::as_str) == "1";
        let saved = |key: &str| persisted.values.get(key).cloned();
        Ok(BackupPolicy {
            paused: flag(POLICY_PAUSED_KEY, ""),
            pause_on_battery: as_bool(
                &self.setting(saved(PAUSE_ON_BATTERY_SETTING), PAUSE_ON_BATTERY_SETTING),
                true,
            ),
            bandwidth_limit_kbps: as_int(&self.setting(saved(BANDWIDTH_SETTING), BANDWIDTH_SETTING), 0),
            on_battery: flag(POLICY_ON_BATTERY_KEY, ""),
            camera_auto: flag(POLICY_CAMERA_AUTO_KEY, "1"),
            include_videos: flag(POLICY_INCLUDE_VIDEOS_KEY, "1"),
        })
    }

    pub async fn save(&self, policy: &BackupPolicy) -> Result<(), DomainError> {
        let current = self.get().await?;
        let mut changed: BTreeMap<String, JsonValue> = BTreeMap::new();
        if policy.pause_on_battery != current.pause_on_battery {
            changed.insert(
                PAUSE_ON_BATTERY_SETTING.to_owned(),
                JsonValue::Bool(policy.pause_on_battery),
            );
        }
        if policy.bandwidth_limit_kbps != current.bandwidth_limit_kbps {
            changed.insert(
                BANDWIDTH_SETTING.to_owned(),
                JsonValue::from(policy.bandwidth_limit_kbps),
            );
        }
        let locked: Vec<String> = changed
            .keys()
            .filter(|key| self.locked.contains_key(*key))
            .cloned()
            .collect();
        if !locked.is_empty() {
            return Err(DomainError::settings_source_locked(locked));
        }
        if !changed.is_empty() {
            self.write_settings(&changed).await?;
        }
        let now = self.clock.now();
        self.db.write(|conn| {
            for (key, value) in [
                (POLICY_PAUSED_KEY, policy.paused),
                (POLICY_ON_BATTERY_KEY, policy.on_battery),
                (POLICY_CAMERA_AUTO_KEY, policy.camera_auto),
                (POLICY_INCLUDE_VIDEOS_KEY, policy.include_videos),
            ] {
                upsert_sync_state(conn, key, if value { "1" } else { "0" }, &now).map_err(db_err)?;
            }
            Ok(())
        })
    }

    fn setting(&self, saved: Option<String>, key: &str) -> JsonValue {
        if let Some(value) = self.locked.get(key) {
            return value.clone();
        }
        match saved {
            None => JsonValue::Null,
            Some(raw) => serde_json::from_str(&raw).unwrap_or(JsonValue::String(raw)),
        }
    }

    async fn write_settings(&self, values: &BTreeMap<String, JsonValue>) -> Result<(), DomainError> {
        // `json.dumps(value, separators=(",", ":"))`: serde_json's compact form matches for bools and ints.
        let serialized: HashMap<String, String> = values
            .iter()
            .map(|(key, value)| (key.clone(), value.to_string()))
            .collect();
        let no_secrets = HashMap::new();
        let mut revision = 0;
        for _ in 0..3 {
            revision = self.settings.load_sync().map_err(db_err)?.revision;
            match self.settings.compare_and_set_sync(revision, &serialized, &no_secrets) {
                Ok(_) => return Ok(()),
                Err(err) if err.code == "settings_revision_conflict" => continue,
                Err(err) => return Err(err),
            }
        }
        Err(DomainError::settings_revision_conflict(revision, revision + 1))
    }
}

#[async_trait]
impl BackupPolicyRepositoryPort for SQLiteBackupPolicyRepository {
    async fn get(&self) -> Result<BackupPolicy, DomainError> {
        SQLiteBackupPolicyRepository::get(self).await
    }

    async fn save(&self, policy: &BackupPolicy) -> Result<(), DomainError> {
        SQLiteBackupPolicyRepository::save(self, policy).await
    }
}

/// `backup_seen_buckets`. A bucket is new when first seen after an acknowledgement; before the first
/// acknowledgement (setup) nothing is new.
pub struct SQLiteBackupSeenBuckets {
    db: Database,
}

impl SQLiteBackupSeenBuckets {
    pub fn new(db: Database) -> Self {
        Self { db }
    }

    pub async fn observe(&self, bucket_ids: &[String], at: DateTime<Utc>) -> Result<HashSet<String>, DomainError> {
        let mut ids: Vec<String> = Vec::new();
        for bucket_id in bucket_ids {
            if !bucket_id.is_empty() && !ids.contains(bucket_id) {
                ids.push(bucket_id.clone());
            }
        }
        let at_text = to_db_time(&at);
        let (ever_acknowledged, known) = self.db.write(|conn| {
            let acknowledged: i64 = conn
                .query_row(
                    "SELECT COUNT(*) FROM backup_seen_buckets WHERE acknowledged = 1",
                    [],
                    |row| row.get(0),
                )
                .map_err(sql_err)?;
            let mut known: HashMap<String, bool> = HashMap::new();
            for chunk in ids.chunks(IN_CHUNK) {
                let sql = format!(
                    "SELECT bucket_id, acknowledged FROM backup_seen_buckets WHERE bucket_id IN ({})",
                    placeholders(chunk.len())
                );
                let mut statement = conn.prepare(&sql).map_err(sql_err)?;
                let rows = statement
                    .query_map(rusqlite::params_from_iter(text_values(chunk).iter()), |row| {
                        Ok((
                            row.get::<_, String>(0)?,
                            row.get::<_, Option<bool>>(1)?.unwrap_or(false),
                        ))
                    })
                    .map_err(sql_err)?
                    .collect::<rusqlite::Result<Vec<_>>>()
                    .map_err(sql_err)?;
                known.extend(rows);
            }
            for bucket_id in &ids {
                if !known.contains_key(bucket_id) {
                    conn.insert(
                        "backup_seen_buckets",
                        &[
                            ("bucket_id", Value::Text(bucket_id.clone())),
                            ("first_seen_at", Value::Text(at_text.clone())),
                            ("acknowledged", Value::Integer(0)),
                        ],
                    )
                    .map_err(db_err)?;
                    known.insert(bucket_id.clone(), false);
                }
            }
            Ok((acknowledged > 0, known))
        })?;
        if !ever_acknowledged {
            return Ok(HashSet::new());
        }
        Ok(ids
            .into_iter()
            .filter(|bucket_id| !known.get(bucket_id).copied().unwrap_or(false))
            .collect())
    }

    pub async fn acknowledge_all(&self) -> Result<i64, DomainError> {
        self.db.write(|conn| {
            let changed = conn
                .update_where(
                    "backup_seen_buckets",
                    &[("acknowledged", Value::Integer(1))],
                    "acknowledged = 0",
                    &[],
                )
                .map_err(db_err)?;
            Ok(changed as i64)
        })
    }
}

#[async_trait]
impl BackupSeenBucketsPort for SQLiteBackupSeenBuckets {
    async fn observe(&self, bucket_ids: &[String], at: DateTime<Utc>) -> Result<HashSet<String>, DomainError> {
        SQLiteBackupSeenBuckets::observe(self, bucket_ids, at).await
    }

    async fn acknowledge_all(&self) -> Result<i64, DomainError> {
        SQLiteBackupSeenBuckets::acknowledge_all(self).await
    }
}

/// `media_store_cursor` (one row keyed by the bridge's volume version) plus the last full reconcile
/// (time and media-permission fingerprint) in `sync_state`.
pub struct SQLiteMediaStoreCursor {
    db: Database,
}

impl SQLiteMediaStoreCursor {
    pub fn new(db: Database) -> Self {
        Self { db }
    }

    pub async fn get(&self) -> Result<Option<(String, i64)>, DomainError> {
        self.db.read(|conn| {
            conn.query_row(
                "SELECT volume, generation FROM media_store_cursor ORDER BY updated_at DESC LIMIT 1",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()
            .map_err(sql_err)
        })
    }

    /// Replaces any other row.
    pub async fn save(&self, volume: &str, generation: i64, at: DateTime<Utc>) -> Result<(), DomainError> {
        self.db.write(|conn| {
            conn.delete_where("media_store_cursor", "volume != ?", &[Value::Text(volume.to_owned())])
                .map_err(db_err)?;
            conn.upsert(
                "media_store_cursor",
                &[
                    ("volume", Value::Text(volume.to_owned())),
                    ("generation", Value::Integer(generation)),
                    ("updated_at", Value::Text(to_db_time(&at))),
                ],
            )
            .map_err(db_err)?;
            Ok(())
        })
    }

    pub async fn clear(&self) -> Result<(), DomainError> {
        self.db.write(|conn| {
            conn.delete_where("media_store_cursor", "1 = 1", &[]).map_err(db_err)?;
            Ok(())
        })
    }

    pub async fn reconcile_state(&self) -> Result<MediaReconcileState, DomainError> {
        let (raw_at, access) = self.db.read(|conn| {
            Ok((
                get_sync_state(conn, MEDIA_RECONCILED_AT_KEY).map_err(sql_err)?,
                get_sync_state(conn, MEDIA_ACCESS_KEY).map_err(sql_err)?,
            ))
        })?;
        let last_full_at = raw_at.filter(|raw| !raw.is_empty()).and_then(|raw| parse_db_time(&raw));
        Ok(MediaReconcileState { last_full_at, access })
    }

    pub async fn mark_reconciled(&self, at: DateTime<Utc>, access: &str) -> Result<(), DomainError> {
        // `datetime.isoformat()` of an aware UTC value.
        let iso = at.format("%Y-%m-%dT%H:%M:%S%.6f+00:00").to_string();
        let iso = iso.replace(".000000+00:00", "+00:00");
        self.db.write(|conn| {
            upsert_sync_state(conn, MEDIA_RECONCILED_AT_KEY, &iso, &at).map_err(db_err)?;
            upsert_sync_state(conn, MEDIA_ACCESS_KEY, access, &at).map_err(db_err)?;
            Ok(())
        })
    }
}

#[async_trait]
impl MediaStoreCursorPort for SQLiteMediaStoreCursor {
    async fn get(&self) -> Result<Option<(String, i64)>, DomainError> {
        SQLiteMediaStoreCursor::get(self).await
    }

    async fn save(&self, volume: &str, generation: i64, at: DateTime<Utc>) -> Result<(), DomainError> {
        SQLiteMediaStoreCursor::save(self, volume, generation, at).await
    }

    async fn clear(&self) -> Result<(), DomainError> {
        SQLiteMediaStoreCursor::clear(self).await
    }

    async fn reconcile_state(&self) -> Result<MediaReconcileState, DomainError> {
        SQLiteMediaStoreCursor::reconcile_state(self).await
    }

    async fn mark_reconciled(&self, at: DateTime<Utc>, access: &str) -> Result<(), DomainError> {
        SQLiteMediaStoreCursor::mark_reconciled(self, at, access).await
    }
}

pub struct SQLiteBackupJobs {
    db: Database,
}

impl SQLiteBackupJobs {
    pub fn new(db: Database) -> Self {
        Self { db }
    }

    pub async fn has_waiting(&self, job_type: JobType, source_id: Option<&str>) -> Result<bool, DomainError> {
        let mut sql = "SELECT COUNT(*) FROM jobs WHERE jobs.type = ? AND jobs.status IN (?, ?)".to_owned();
        let mut params = vec![
            Value::Text(job_type.as_str().to_owned()),
            Value::Text(JobStatus::Queued.as_str().to_owned()),
            Value::Text(JobStatus::Retrying.as_str().to_owned()),
        ];
        if let Some(source_id) = source_id {
            sql.push_str(&format!(" AND {} = ?", job_payload_value("source_id")));
            params.push(Value::Text(source_id.to_owned()));
        }
        self.count(&sql, &params).map(|count| count > 0)
    }

    pub async fn has_running(&self, job_type: JobType) -> Result<bool, DomainError> {
        let sql = "SELECT COUNT(*) FROM jobs WHERE jobs.type = ? AND jobs.status = ?";
        let params = vec![
            Value::Text(job_type.as_str().to_owned()),
            Value::Text(JobStatus::Running.as_str().to_owned()),
        ];
        self.count(sql, &params).map(|count| count > 0)
    }

    pub async fn has_parked_retry(&self, source_id: &str) -> Result<bool, DomainError> {
        let sql = format!(
            "SELECT COUNT(*) FROM jobs WHERE jobs.type = ? AND jobs.status = ? AND jobs.attempts < jobs.max_attempts \
             AND {} = ?",
            job_payload_value("source_id")
        );
        let params = vec![
            Value::Text(JobType::BackupScan.as_str().to_owned()),
            Value::Text(JobStatus::Failed.as_str().to_owned()),
            Value::Text(source_id.to_owned()),
        ];
        self.count(&sql, &params).map(|count| count > 0)
    }

    pub async fn scanning_source_ids(&self) -> Result<HashSet<String>, DomainError> {
        let sql = format!(
            "SELECT {} FROM jobs WHERE jobs.type = ? AND jobs.status IN ({})",
            job_payload_value("source_id"),
            placeholders(ACTIVE_JOB_STATUSES.len())
        );
        let mut params = vec![Value::Text(JobType::BackupScan.as_str().to_owned())];
        params.extend(status_values(&ACTIVE_JOB_STATUSES));
        self.db.read(|conn| {
            let mut statement = conn.prepare(&sql).map_err(sql_err)?;
            let values = statement
                .query_map(rusqlite::params_from_iter(params.iter()), |row| row.get::<_, Value>(0))
                .map_err(sql_err)?
                .collect::<rusqlite::Result<Vec<_>>>()
                .map_err(sql_err)?;
            Ok(values
                .into_iter()
                .filter_map(value_to_string)
                .filter(|value| !value.is_empty())
                .collect())
        })
    }

    fn count(&self, sql: &str, params: &[Value]) -> Result<i64, DomainError> {
        self.db.read(|conn| {
            conn.query_row(sql, rusqlite::params_from_iter(params.iter()), |row| row.get(0))
                .map_err(sql_err)
        })
    }
}

/// `str(value)` of a JSON-extracted value (`None`/empty dropped by the caller).
pub(crate) fn value_to_string(value: Value) -> Option<String> {
    match value {
        Value::Null => None,
        Value::Integer(number) => Some(number.to_string()),
        Value::Real(number) => Some(number.to_string()),
        Value::Text(text) => Some(text),
        Value::Blob(bytes) => Some(String::from_utf8_lossy(&bytes).into_owned()),
    }
}

pub struct SQLiteFolderLookup {
    db: Database,
}

impl SQLiteFolderLookup {
    pub fn new(db: Database) -> Self {
        Self { db }
    }

    pub async fn find_child(
        &self,
        space_id: &str,
        parent_id: Option<&str>,
        name: &str,
    ) -> Result<Option<String>, DomainError> {
        self.db.read(|conn| {
            let parent_clause = if parent_id.is_none() {
                "parent_id IS NULL"
            } else {
                "parent_id = ?"
            };
            let sql = format!(
                "SELECT id FROM folders WHERE {parent_clause} AND name = ? AND deleted_at IS NULL AND {} \
                 ORDER BY created_at, id LIMIT 1",
                in_scope("folders", "folders", &SpaceScope::one(space_id))
            );
            let mut params = Vec::new();
            if let Some(parent_id) = parent_id {
                params.push(Value::Text(parent_id.to_owned()));
            }
            params.push(Value::Text(name.to_owned()));
            conn.query_row(&sql, rusqlite::params_from_iter(params.iter()), |row| row.get(0))
                .optional()
                .map_err(sql_err)
        })
    }
}

/// Finds the user's original file for a backed-up asset when it is unchanged since the backup.
#[derive(Clone)]
pub struct SQLiteBackupSourceLocator {
    db: Database,
}

impl SQLiteBackupSourceLocator {
    pub fn new(db: Database) -> Self {
        Self { db }
    }

    pub async fn find_source(&self, asset_id: &str, size_bytes: i64) -> Result<Option<PathBuf>, DomainError> {
        self.find_sync(asset_id, size_bytes)
    }

    pub fn find_sync(&self, asset_id: &str, size_bytes: i64) -> Result<Option<PathBuf>, DomainError> {
        let rows: Vec<(String, String, i64, i64)> = self.db.read(|conn| {
            let mut statement = conn
                .prepare(
                    "SELECT backup_sources.path, backup_files.relative_path, backup_files.size_bytes, \
                     backup_files.mtime_ns FROM backup_files \
                     JOIN backup_sources ON backup_sources.id = backup_files.source_id \
                     WHERE backup_files.asset_id = ? AND backup_files.state = ?",
                )
                .map_err(sql_err)?;
            let rows = statement
                .query_map(rusqlite::params![asset_id, BackupFileState::Done.as_str()], |row| {
                    Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
                })
                .map_err(sql_err)?
                .collect::<rusqlite::Result<Vec<_>>>()
                .map_err(sql_err)?;
            Ok(rows)
        })?;
        for (root, relative, recorded_size, recorded_mtime) in rows {
            if recorded_size != size_bytes {
                continue;
            }
            let Some(candidate) = inside(Path::new(&root), &relative) else {
                continue;
            };
            let Ok(info) = std::fs::symlink_metadata(&candidate) else {
                continue;
            };
            if info.file_type().is_file()
                && info.len() as i64 == recorded_size
                && mtime_ns(&info) == Some(recorded_mtime)
            {
                return Ok(Some(candidate));
            }
        }
        Ok(None)
    }
}

impl crate::storage::cache::SyncSourceLocatorPort for SQLiteBackupSourceLocator {
    fn find_sync(&self, asset_id: &str, size_bytes: i64) -> Result<Option<PathBuf>, DomainError> {
        SQLiteBackupSourceLocator::find_sync(self, asset_id, size_bytes)
    }
}

/// `st_mtime_ns` of a file.
pub(crate) fn mtime_ns(info: &std::fs::Metadata) -> Option<i64> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        Some(
            info.mtime()
                .saturating_mul(1_000_000_000)
                .saturating_add(info.mtime_nsec()),
        )
    }
    #[cfg(not(unix))]
    {
        let modified = info.modified().ok()?;
        let since = modified.duration_since(std::time::UNIX_EPOCH).ok()?;
        i64::try_from(since.as_nanos()).ok()
    }
}

/// `root / relative` for a POSIX relative path (`PurePosixPath(relative).parts`, which drops empty and `.`
/// segments) with no `..`; `None` for absolute, empty or escaping paths.
fn inside(root: &Path, relative: &str) -> Option<PathBuf> {
    if relative.starts_with('/') {
        return None;
    }
    let parts: Vec<&str> = relative
        .split('/')
        .filter(|part| !part.is_empty() && *part != ".")
        .collect();
    if parts.is_empty() || parts.contains(&"..") {
        return None;
    }
    let mut path = root.to_path_buf();
    for part in parts {
        if Path::new(part)
            .components()
            .any(|component| !matches!(component, Component::Normal(_)))
        {
            return None;
        }
        path.push(part);
    }
    Some(path)
}

fn source_from_row(row: &Row<'_>) -> rusqlite::Result<BackupSource> {
    let kind: Option<String> = row.get("kind")?;
    let bucket_kind: Option<String> = row.get("bucket_kind")?;
    let space_id: Option<String> = row.get("space_id")?;
    let one_shot: Option<bool> = row.get("one_shot")?;
    Ok(BackupSource {
        id: row.get("id")?,
        path: row.get("path")?,
        label: row.get("label")?,
        enabled: row.get("enabled")?,
        created_at: req_time(row, "created_at")?,
        updated_at: req_time(row, "updated_at")?,
        state: BackupSourceState::Idle,
        files_total: 0,
        files_done: 0,
        files_pending: 0,
        bytes_pending: 0,
        last_scan_at: opt_time(row, "last_scan_at")?,
        error_code: row.get("error_code")?,
        kind: parse_enum::<BackupSourceKind>(
            kind.as_deref()
                .filter(|value| !value.is_empty())
                .unwrap_or(BackupSourceKind::Folder.as_str()),
        )?,
        bucket_id: row.get("bucket_id")?,
        since_ms: row.get("since_ms")?,
        bucket_kind: match bucket_kind.as_deref().filter(|value| !value.is_empty()) {
            Some(value) => Some(parse_enum::<BucketKind>(value)?),
            None => None,
        },
        one_shot: one_shot.unwrap_or(false),
        space_id: space_id
            .filter(|value| !value.is_empty())
            .unwrap_or_else(|| PERSONAL_SPACE_ID.to_owned()),
        space_ended_files: 0,
    })
}

/// A `backup_files` row selected with `FILE_COLUMNS` (`_file_from_model`).
pub(crate) fn file_from_row(row: &Row<'_>) -> rusqlite::Result<BackupFile> {
    let state: String = row.get("state")?;
    Ok(BackupFile {
        source_id: row.get("source_id")?,
        relative_path: row.get("relative_path")?,
        size_bytes: row.get("size_bytes")?,
        mtime_ns: row.get("mtime_ns")?,
        state: parse_enum::<BackupFileState>(&state)?,
        updated_at: req_time(row, "updated_at")?,
        sha256: row.get("sha256")?,
        asset_id: row.get("asset_id")?,
        error_code: row.get("error_code")?,
        source_key: row.get("source_key")?,
        space_id: row.get("space_id")?,
        pinned: row.get("pinned")?,
    })
}

pub(crate) fn query_files(conn: &Connection, sql: &str, params: &[Value]) -> Result<Vec<BackupFile>, DomainError> {
    let mut statement = conn.prepare(sql).map_err(sql_err)?;
    let files = statement
        .query_map(rusqlite::params_from_iter(params.iter()), file_from_row)
        .map_err(sql_err)?
        .collect::<rusqlite::Result<Vec<_>>>()
        .map_err(sql_err)?;
    Ok(files)
}

/// Insert or update. Where a stored file goes (`space_id`, `pinned`) is not the writer's to change: a scan or an upload
/// that started before a new destination was chosen would undo it. Another phone item under the same name is another
/// file.
fn upsert_file(session: &mut Session<'_>, file: &BackupFile) -> Result<(), DbError> {
    let mut values = vec![
        ("size_bytes", Value::Integer(file.size_bytes)),
        ("mtime_ns", Value::Integer(file.mtime_ns)),
        ("sha256", opt_text(file.sha256.as_deref())),
        ("asset_id", opt_text(file.asset_id.as_deref())),
        ("state", Value::Text(file.state.as_str().to_owned())),
        ("error_code", opt_text(file.error_code.as_deref())),
        ("updated_at", Value::Text(to_db_time(&file.updated_at))),
        ("source_key", opt_text(file.source_key.as_deref())),
    ];
    let same_file = [
        Value::Text(file.source_id.clone()),
        Value::Text(file.relative_path.clone()),
        opt_text(file.source_key.as_deref()),
    ];
    let updated = session.update_where(
        "backup_files",
        &values,
        "source_id = ? AND relative_path = ? AND source_key IS ?",
        &same_file,
    )?;
    if updated > 0 {
        return Ok(());
    }
    values.extend([
        ("source_id", Value::Text(file.source_id.clone())),
        ("relative_path", Value::Text(file.relative_path.clone())),
        ("space_id", opt_text(file.space_id.as_deref())),
        ("pinned", Value::Integer(i64::from(file.pinned))),
    ]);
    session.upsert("backup_files", &values)
}

fn as_bool(value: &JsonValue, default: bool) -> bool {
    match value {
        JsonValue::Bool(flag) => *flag,
        JsonValue::Null => default,
        other => {
            let text = match other {
                JsonValue::String(text) => text.clone(),
                JsonValue::Number(number) => number_str(number),
                _ => other.to_string(),
            };
            match text.trim().to_lowercase().as_str() {
                "1" | "true" | "yes" | "on" => true,
                "0" | "false" | "no" | "off" => false,
                _ => default,
            }
        }
    }
}

/// `max(int(float(str(value))), 0)`, `default` when that fails (`None`, bools, non-numeric text).
fn as_int(value: &JsonValue, default: i64) -> i64 {
    let text = match value {
        JsonValue::Null | JsonValue::Bool(_) => return default,
        JsonValue::String(text) => text.clone(),
        JsonValue::Number(number) => number_str(number),
        other => other.to_string(),
    };
    match parse_float_text(&text) {
        Some(number) if number.is_finite() => (number.trunc() as i64).max(0),
        _ => default,
    }
}

/// `str(n)` of a JSON number in its display form (`1.0` stays `1.0`).
fn number_str(number: &serde_json::Number) -> String {
    if let Some(int) = number.as_i64() {
        return int.to_string();
    }
    match number.as_f64() {
        Some(float) if float.fract() == 0.0 && float.abs() < 1e16 => format!("{float:.1}"),
        Some(float) => float.to_string(),
        None => number.to_string(),
    }
}

/// `float(text)`: surrounding whitespace allowed, `_` between digits allowed, `inf`/`nan` spelled out.
fn parse_float_text(text: &str) -> Option<f64> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return None;
    }
    let cleaned: String = trimmed.chars().filter(|ch| *ch != '_').collect();
    cleaned.parse::<f64>().ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use bento_ports::backup::ChosenDestination;
    use serde_json::json;

    #[test]
    fn settings_values_coerce_by_type() {
        assert!(as_bool(&json!(true), false));
        assert!(as_bool(&JsonValue::Null, true));
        assert!(!as_bool(&json!("off"), true));
        assert!(as_bool(&json!(" YES "), false));
        assert!(as_bool(&json!(1), false));
        assert!(as_bool(&json!("maybe"), true));
        assert_eq!(as_int(&json!(512), 0), 512);
        assert_eq!(as_int(&json!("12.9"), 0), 12);
        assert_eq!(as_int(&json!(-5), 0), 0);
        assert_eq!(as_int(&json!(true), 7), 7);
        assert_eq!(as_int(&json!("fast"), 3), 3);
        assert_eq!(as_int(&JsonValue::Null, 3), 3);
    }

    #[test]
    fn like_prefixes_are_escaped() {
        assert_eq!(escape_like("a_b%c/"), "a/_b/%c//");
    }

    #[test]
    fn inside_rejects_traversal_and_absolute_paths() {
        let root = Path::new("/photos");
        assert_eq!(inside(root, "2024/a.jpg"), Some(PathBuf::from("/photos/2024/a.jpg")));
        assert_eq!(inside(root, "2024//a.jpg/"), Some(PathBuf::from("/photos/2024/a.jpg")));
        assert_eq!(inside(root, "../etc/passwd"), None);
        assert_eq!(inside(root, "a/./b"), Some(PathBuf::from("/photos/a/b")));
        assert_eq!(inside(root, "."), None);
        assert_eq!(inside(root, "/etc/passwd"), None);
        assert_eq!(inside(root, ""), None);
    }

    /// A source of a shared space and one file in every situation.
    fn space_source(state_of: &[(&str, &str, Option<&str>, Option<&str>)]) -> (tempfile::TempDir, Database) {
        let (dir, db) = crate::db::test_support::migrated_database();
        db.with_conn(|conn| {
            conn.execute(
                "INSERT INTO backup_sources (id, path, label, enabled, created_at, updated_at, kind, one_shot, space_id) \
                 VALUES ('src', '/fotos', 'Fotos', 1, '2026-01-01 00:00:00.000000', '2026-01-01 00:00:00.000000', 'folder', 0, 'spc_a')",
                [],
            )?;
            for (path, state, error, space) in state_of {
                conn.execute(
                    "INSERT INTO backup_files (source_id, relative_path, size_bytes, mtime_ns, state, error_code, \
                     updated_at, space_id) VALUES ('src', ?1, 1, 1, ?2, ?3, '2026-01-01 00:00:00.000000', ?4)",
                    rusqlite::params![path, state, error, space],
                )?;
            }
            Ok(())
        })
        .unwrap();
        (dir, db)
    }

    #[tokio::test]
    async fn files_wait_until_their_space_takes_uploads() {
        let (_dir, db) = space_source(&[
            ("a.jpg", "pending", None, Some("spc_a")),
            ("b.jpg", "pending", None, None),
            ("c.jpg", "pending", None, Some("spc_b")),
        ]);
        let files = SQLiteBackupFileRepository::new(db);
        let pending = async |open: &[String]| -> Vec<String> {
            let found = files.pending(10, open).await.unwrap();
            found.into_iter().map(|file| file.relative_path).collect()
        };
        assert_eq!(pending(&[]).await, ["b.jpg"]);
        assert_eq!(pending(&["spc_a".to_owned()]).await, ["a.jpg", "b.jpg"]);
    }

    /// `<name> <state> <error> <space>`, and `pinned`, of every file.
    fn file_lines(db: &Database) -> Vec<String> {
        db.with_conn(|conn| {
            let mut statement = conn.prepare(
                "SELECT relative_path || ' ' || state || ' ' || coalesce(error_code, '-') || ' ' || \
                 coalesce(space_id, 'personal') || CASE pinned WHEN 1 THEN ' pinned' ELSE '' END \
                 FROM backup_files ORDER BY relative_path",
            )?;
            let rows = statement.query_map([], |row| row.get(0))?;
            Ok(rows.collect::<rusqlite::Result<Vec<String>>>()?)
        })
        .unwrap()
    }

    fn chosen(space_id: &str, mounted: &[&str]) -> SourceChanges {
        SourceChanges {
            destination: Some(ChosenDestination {
                space_id: space_id.to_owned(),
                mounted: mounted.iter().map(|id| (*id).to_owned()).collect(),
            }),
            ..SourceChanges::default()
        }
    }

    const EVERY_SITUATION: [(&str, &str, Option<&str>, Option<&str>); 7] = [
        ("done.jpg", "done", None, Some("spc_a")),
        ("here.jpg", "done", None, Some("spc_b")),
        ("mine.jpg", "pending", None, None),
        ("old.jpg", "skipped", Some("before_since"), Some("spc_a")),
        ("other.jpg", "pending", None, Some("spc_b")),
        ("purged.jpg", "skipped", Some(SPACE_ENDED), Some("spc_a")),
        ("waiting.jpg", "failed", Some("x"), Some("spc_a")),
    ];

    #[tokio::test]
    async fn a_new_destination_takes_what_lost_its_space_and_nothing_else() {
        let (_dir, db) = space_source(&EVERY_SITUATION);
        let sources = SQLiteBackupSourceRepository::new(db.clone());
        let files = SQLiteBackupFileRepository::new(db.clone());
        let now = crate::db::test_support::now();
        // While `spc_a` is mounted nothing is lost, and the files keep their own destination.
        assert_eq!(
            files
                .lost("src", &["spc_a".to_owned(), "spc_b".to_owned()])
                .await
                .unwrap(),
            0
        );
        assert_eq!(files.lost("src", &["spc_b".to_owned()]).await.unwrap(), 3);

        assert!(sources.update("src", &chosen("spc_b", &["spc_b"]), now).await.unwrap());
        assert_eq!(files.lost("src", &["spc_b".to_owned()]).await.unwrap(), 0);
        assert_eq!(
            file_lines(&db),
            [
                "done.jpg pending - spc_b pinned",
                "here.jpg done - spc_b",
                "mine.jpg pending - personal pinned",
                "old.jpg skipped before_since spc_a",
                "other.jpg pending - spc_b pinned",
                "purged.jpg pending - spc_b pinned",
                "waiting.jpg pending - spc_b pinned",
            ]
        );
        assert!(!sources.update("gone", &chosen("spc_b", &[]), now).await.unwrap());
    }

    #[tokio::test]
    async fn the_personal_space_also_takes_what_was_skipped() {
        let (_dir, db) = space_source(&EVERY_SITUATION);
        let sources = SQLiteBackupSourceRepository::new(db.clone());
        let now = crate::db::test_support::now();
        let mounted = ["spc_a", "spc_b"];
        sources.update("src", &chosen("personal", &mounted), now).await.unwrap();
        let lines = file_lines(&db);
        assert!(lines.contains(&"old.jpg skipped before_since personal".to_owned()));
        assert!(lines.contains(&"done.jpg done - spc_a".to_owned()));
        // Its own space is mounted: a scan sends it back there.
        assert!(lines.contains(&format!("purged.jpg skipped {SPACE_ENDED} spc_a")));
    }

    #[tokio::test]
    async fn files_of_an_ended_space_resume_only_in_their_own_or_at_home() {
        let mounted = |ids: &[&str]| -> Vec<String> { ids.iter().map(|id| (*id).to_owned()).collect() };
        for (source_space, open, expected) in [
            ("spc_b", vec!["spc_b"], "purged.jpg skipped space_ended spc_a"),
            ("spc_b", vec!["spc_a", "spc_b"], "purged.jpg pending - spc_a pinned"),
            ("personal", vec!["spc_b"], "purged.jpg pending - personal pinned"),
        ] {
            let (_dir, db) = space_source(&EVERY_SITUATION);
            db.with_conn(|conn| {
                conn.execute("UPDATE backup_sources SET space_id = ?1", [source_space])?;
                Ok(())
            })
            .unwrap();
            let files = SQLiteBackupFileRepository::new(db.clone());
            let now = crate::db::test_support::now();
            files.resume_ended("src", &mounted(&open), now).await.unwrap();
            assert!(
                file_lines(&db).contains(&expected.to_owned()),
                "{source_space} {open:?}"
            );
        }
    }

    /// What a scan writes with an old copy of the source and of its rows.
    #[tokio::test]
    async fn a_scan_does_not_bring_back_what_changed_while_it_ran() {
        let (_dir, db) = space_source(&[("a.jpg", "pending", None, None)]);
        let sources = SQLiteBackupSourceRepository::new(db.clone());
        let files = SQLiteBackupFileRepository::new(db.clone());
        let now = crate::db::test_support::now();
        let read = sources.get("src").await.unwrap().unwrap();
        let changes = SourceChanges {
            label: Some("Familia".to_owned()),
            since_ms: Some(Some(5)),
            ..chosen("spc_b", &["spc_a", "spc_b"])
        };
        assert!(sources.update("src", &changes, now).await.unwrap());

        let mut row = files.get("src", "a.jpg").await.unwrap().unwrap();
        row.size_bytes = 9;
        let gone = GonePaths::paths(vec!["a.jpg".to_owned()]);
        assert_eq!(sources.save_scanned(&read, &[row.clone()], &gone).await.unwrap(), None);
        assert!(!sources.finish_scan(&read, None, now).await.unwrap());
        let stored = sources.get("src").await.unwrap().unwrap();
        assert_eq!(
            (
                stored.space_id.as_str(),
                stored.since_ms,
                stored.label.as_str(),
                stored.last_scan_at
            ),
            ("spc_b", Some(5), "Familia", None)
        );
        assert_eq!(files.get("src", "a.jpg").await.unwrap().unwrap().size_bytes, 1);

        // With what is stored now it goes through, and the row keeps its own destination.
        row.space_id = Some("spc_b".to_owned());
        row.pinned = false;
        let saved = sources
            .save_scanned(&stored, &[row.clone()], &GonePaths::default())
            .await;
        assert_eq!(saved.unwrap(), Some(0));
        assert!(sources.finish_scan(&stored, None, now).await.unwrap());
        assert_eq!(file_lines(&db), ["a.jpg pending - personal pinned"]);
        let finished = sources.get("src").await.unwrap().unwrap();
        assert_eq!(finished.last_scan_at, Some(now));
        assert!(
            sources
                .finish_scan(&finished, Some("source_unavailable"), now)
                .await
                .unwrap()
        );
        let failed = sources.get("src").await.unwrap().unwrap();
        assert_eq!(
            (failed.last_scan_at, failed.error_code.as_deref()),
            (Some(now), Some("source_unavailable"))
        );

        // Another phone item that took the name is another file.
        row.source_key = Some("7".to_owned());
        files.save(&row).await.unwrap();
        assert_eq!(file_lines(&db), ["a.jpg pending - spc_b"]);

        sources.delete("src").await.unwrap();
        assert!(!sources.finish_scan(&failed, None, now).await.unwrap());
        assert_eq!(
            sources
                .save_scanned(&failed, &[row], &GonePaths::default())
                .await
                .unwrap(),
            None
        );
        assert!(sources.list().await.unwrap().is_empty());
    }
}
