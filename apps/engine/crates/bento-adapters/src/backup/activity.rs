//! SQLite counters behind `GET /activity` (jobs, upload sessions,
//! backup files, inbox items).

use std::collections::{BTreeMap, HashMap};

use chrono::{DateTime, Duration, Utc};
use rusqlite::types::Value;
use rusqlite::{Connection, params_from_iter};
use serde_json::{Map, Value as JsonValue};

use bento_domain::account::FLOOD_WAIT_UNTIL_KEY;
use bento_domain::activity::{MAX_ATTENTION_PER_KIND, THROUGHPUT_WINDOW_SECONDS, WORKER_FAILURE_KEY};
use bento_domain::backup::BackupFileState;
use bento_domain::errors::DomainError;
use bento_domain::imports::{IMPORT_INTERRUPTED, ImportItemStatus, PROCESS_OWNER, UNFINISHED_ITEM_STATUSES};
use bento_domain::jobs::{Job, JobStatus, JobType};
use bento_domain::spaces::{PERSONAL_SPACE_ID, job_space_id};
use bento_domain::storage::{BlobKind, StorageBackend};
use bento_ports::activity::{
    ActivitySnapshot, FailedBackupSource, FailedImport, FailedInboxItem, FailedUpload, NewDevice,
};

use crate::backup::pipeline::job_payload_value;
use crate::backup::repositories::value_to_string;
use crate::backup::sql::{
    DbExt, JOB_COLUMNS, get_sync_state, job_from_row, json_column, opt_time, parse_db_time, placeholders, sql_err,
    to_db_time,
};
use crate::db::Database;
use crate::repositories::space_filter::quoted;
use crate::sync::mapping::parse_iso_datetime;
use crate::upload_meter;

pub const MAX_BATCH_WIDENING_STEPS: usize = 50;
const WAITING: [JobStatus; 2] = [JobStatus::Queued, JobStatus::Retrying];
const FINISHED_SESSION_STATES: [&str; 6] = ["completed", "complete", "done", "failed", "discarded", "abandoned"];
const FAILED_INBOX_STATES: [&str; 2] = ["failed", "error"];

pub struct SQLiteActivitySource {
    db: Database,
}

impl SQLiteActivitySource {
    pub fn new(db: Database) -> Self {
        Self { db }
    }

    pub async fn snapshot(&self, now: DateTime<Utc>) -> Result<ActivitySnapshot, DomainError> {
        self.snapshot_of(now, None).await
    }

    /// `space`: only what concerns that space (`None`: everything). Waits and failures of the whole device, like a
    /// stopped worker or a Telegram flood wait, hold every space back and are in all of them.
    pub async fn snapshot_of(&self, now: DateTime<Utc>, space: Option<&str>) -> Result<ActivitySnapshot, DomainError> {
        self.db.read(|conn| snapshot(conn, now, OneSpace(space)))
    }
}

/// Narrows the queries of a snapshot to one space; nothing is added for `None`.
#[derive(Clone, Copy)]
struct OneSpace<'a>(Option<&'a str>);

impl OneSpace<'_> {
    /// ` AND ...` over `jobs`. Jobs of earlier versions carry no space: they are personal.
    fn jobs(self) -> String {
        let space_id = job_payload_value("space_id");
        self.and(&format!("coalesce({space_id}, '{PERSONAL_SPACE_ID}')"))
    }

    fn and(self, column: &str) -> String {
        match self.0 {
            Some(space_id) => format!(" AND {column} = {}", quoted(space_id)),
            None => String::new(),
        }
    }

    /// Whether this is about the personal vault too (devices, inbox).
    fn has_personal(self) -> bool {
        self.0.is_none_or(|space_id| space_id == PERSONAL_SPACE_ID)
    }
}

/// The destination of a backup file.
const FILE_SPACE: &str = "coalesce(backup_files.space_id, 'personal')";
/// What waits for a space that ended is not on its way: its source says so.
const OPEN_DESTINATION: &str = "(backup_files.space_id IS NULL OR backup_files.space_id IN \
     (SELECT id FROM spaces WHERE state IN ('active', 'bootstrapping')))";

// Older workers completed a job whenever they scheduled a replacement. Count only the latest
// completion per blob, and exclude blobs that are still local (including parked failures).
fn completed_uploads_sql(space: OneSpace<'_>) -> String {
    let in_space = space.jobs();
    let blob = job_payload_value("blob_id");
    let local = StorageBackend::Local.as_str();
    format!(
        "SELECT payload, max(updated_at) AS updated_at FROM jobs \
         WHERE type = ? AND status = ? AND updated_at >= ?{in_space} \
         AND NOT EXISTS (SELECT 1 FROM blob_refs WHERE id = {blob} AND backend = '{local}') \
         GROUP BY coalesce({blob}, jobs.id)"
    )
}

fn snapshot(conn: &Connection, now: DateTime<Utc>, space: OneSpace<'_>) -> Result<ActivitySnapshot, DomainError> {
    let upload_type = JobType::RemoteUpload.as_str();
    let sql = format!("SELECT {JOB_COLUMNS} FROM jobs WHERE jobs.type = ? AND jobs.status IN (?, ?, ?)");
    let mut statement = conn.prepare(&sql).map_err(sql_err)?;
    let mut uploads = statement
        .query_map(
            [
                upload_type,
                WAITING[0].as_str(),
                WAITING[1].as_str(),
                JobStatus::Running.as_str(),
            ],
            job_from_row,
        )
        .map_err(sql_err)?
        .collect::<rusqlite::Result<Vec<Job>>>()
        .map_err(sql_err)?;
    // The meter knows bytes, not spaces: it only speaks for a space when nothing else is being sent.
    let mut metered = true;
    if let Some(space_id) = space.0 {
        let is_running = |job: &&Job| job.status == JobStatus::Running;
        let running = uploads.iter().filter(is_running).count();
        uploads.retain(|job| job_space_id(Some(&job.payload)) == space_id);
        metered = uploads.iter().filter(is_running).count() == running;
    }
    let (running, waiting): (Vec<&Job>, Vec<&Job>) = uploads.iter().partition(|job| job.status == JobStatus::Running);
    let original = BlobKind::Original.as_str();
    let bytes_total: i64 = uploads.iter().map(size).sum();
    let sending = if metered { upload_meter::sending_bytes() } else { 0 };
    let mut bytes_done = sending;
    for job in &running {
        bytes_done += progress(conn, job)?;
    }
    let mut originals = running.iter().filter(|job| kind(job) == original);
    let current_upload = match (originals.next(), originals.next()) {
        (Some(job), None) if size(job) > 0 => Some(((progress(conn, job)? + sending).min(size(job)), size(job))),
        _ => None,
    };
    let (completed_bytes, completed_files) = batch_completed(conn, &uploads, space)?;
    let flood_until = waiting
        .iter()
        .filter_map(|job| flood_until(job))
        .filter(|until| *until > now)
        .max();

    let window_start = now - Duration::seconds(THROUGHPUT_WINDOW_SECONDS);
    let mut statement = conn.prepare(&completed_uploads_sql(space)).map_err(sql_err)?;
    let recent = statement
        .query_map(
            [
                upload_type.to_owned(),
                JobStatus::Succeeded.as_str().to_owned(),
                to_db_time(&window_start),
            ],
            |row| Ok((json_column(row.get("payload")?), opt_time(row, "updated_at")?)),
        )
        .map_err(sql_err)?
        .collect::<rusqlite::Result<Vec<_>>>()
        .map_err(sql_err)?;
    let recent_bytes: i64 = recent
        .iter()
        .map(|(payload, _)| payload_int(payload_map(payload), "size_bytes"))
        .sum();
    let oldest = recent.iter().filter_map(|(_, updated)| *updated).min();

    let (backup_files, backup_bytes): (i64, i64) = conn
        .query_row(
            &format!(
                "SELECT count(*), coalesce(sum(backup_files.size_bytes), 0) FROM backup_files \
                 JOIN backup_sources ON backup_sources.id = backup_files.source_id \
                 WHERE backup_files.state IN (?, ?) AND backup_sources.enabled = 1 \
                 AND {OPEN_DESTINATION}{}",
                space.and(FILE_SPACE)
            ),
            [BackupFileState::Pending.as_str(), BackupFileState::Uploading.as_str()],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .map_err(sql_err)?;

    let (worker_failed_at, worker_error) = worker_failure(conn)?;
    Ok(ActivitySnapshot {
        uploads_running: running.iter().filter(|job| kind(job) == original).count() as i64,
        uploads_queued: waiting.iter().filter(|job| kind(job) == original).count() as i64,
        derived_pending: uploads.iter().filter(|job| kind(job) != original).count() as i64,
        upload_bytes_total: bytes_total,
        upload_bytes_done: bytes_done,
        upload_bytes_per_second: metered.then(upload_meter::bytes_per_second).flatten(),
        upload_seconds_since_progress: metered.then(upload_meter::seconds_since_progress).flatten(),
        current_upload,
        upload_bytes_completed: completed_bytes,
        upload_files_completed: completed_files,
        backup_pending_files: backup_files,
        backup_pending_bytes: backup_bytes,
        recent_uploaded_bytes: recent_bytes,
        recent_window_seconds: oldest
            .map(|oldest| (now - oldest).num_microseconds().unwrap_or(0) as f64 / 1_000_000.0)
            .unwrap_or(0.0),
        flood_wait_until: flood_until,
        telegram_flood_wait_until: telegram_flood_until(conn, now)?,
        failed_uploads: failed_uploads(conn, space)?,
        failed_backups: failed_backups(conn, space)?,
        failed_inbox: match space.has_personal() {
            true => failed_inbox(conn)?,
            false => Vec::new(),
        },
        new_devices: match space.has_personal() {
            true => new_devices(conn)?,
            false => Vec::new(),
        },
        failed_imports: failed_imports(conn, space)?,
        worker_failed_at,
        worker_error,
    })
}

/// (bytes, original files) uploaded in the current batch: the uninterrupted stretch of upload work that the waiting
/// and running uploads (and the phone/folder files not uploaded yet) belong to.
///
/// It starts at the oldest pending work and reaches back through every finished upload that overlapped it, so
/// `done / total` grows from 0 to 100 % over the batch instead of only counting the file in flight.
fn batch_completed(conn: &Connection, uploads: &[Job], space: OneSpace<'_>) -> Result<(i64, i64), DomainError> {
    let mut anchors: Vec<DateTime<Utc>> = uploads.iter().map(|job| job.created_at).collect();
    let backup_oldest: Option<String> = conn
        .query_row(
            &format!(
                "SELECT min(backup_files.updated_at) FROM backup_files \
                 JOIN backup_sources ON backup_sources.id = backup_files.source_id \
                 WHERE backup_files.state IN (?, ?) AND backup_sources.enabled = 1 \
                 AND {OPEN_DESTINATION}{}",
                space.and(FILE_SPACE)
            ),
            [BackupFileState::Pending.as_str(), BackupFileState::Uploading.as_str()],
            |row| row.get(0),
        )
        .map_err(sql_err)?;
    if let Some(oldest) = backup_oldest.as_deref().and_then(parse_db_time) {
        anchors.push(oldest);
    }
    let Some(mut start) = anchors.into_iter().min() else {
        return Ok((0, 0));
    };
    let upload_type = JobType::RemoteUpload.as_str();
    let succeeded = JobStatus::Succeeded.as_str();
    for _ in 0..MAX_BATCH_WIDENING_STEPS {
        let earlier: Option<String> = conn
            .query_row(
                &format!(
                    "SELECT min(created_at) FROM jobs WHERE type = ? AND status = ? AND updated_at >= ?{}",
                    space.jobs()
                ),
                [upload_type.to_owned(), succeeded.to_owned(), to_db_time(&start)],
                |row| row.get(0),
            )
            .map_err(sql_err)?;
        match earlier.as_deref().and_then(parse_db_time) {
            Some(earlier) if earlier < start => start = earlier,
            _ => break,
        }
    }
    let original = BlobKind::Original.as_str();
    let (total, files): (Value, Value) = conn
        .query_row(
            &format!(
                "SELECT coalesce(sum(json_extract(payload, '$.size_bytes')), 0), \
                 coalesce(sum(CASE WHEN coalesce(json_extract(payload, '$.kind'), '{original}') = '{original}' \
                 THEN 1 ELSE 0 END), 0) \
                 FROM ({})",
                completed_uploads_sql(space)
            ),
            [upload_type.to_owned(), succeeded.to_owned(), to_db_time(&start)],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .map_err(sql_err)?;
    Ok((value_int(&total), value_int(&files)))
}

/// Plaintext bytes uploaded so far by a running upload, from its newest unfinished upload session.
fn progress(conn: &Connection, job: &Job) -> Result<i64, DomainError> {
    const COLUMNS: &str = "SELECT state, completed_parts, plaintext_size, ciphertext_size FROM upload_sessions";
    let read = |sql: &str, params: Vec<String>| -> Result<Vec<(String, Option<String>, i64, i64)>, DomainError> {
        let mut statement = conn.prepare(sql).map_err(sql_err)?;
        statement
            .query_map(params_from_iter(params), |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
            })
            .map_err(sql_err)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(sql_err)
    };
    let blob_id = job.payload.get("blob_id").filter(|value| truthy(value)).map(json_str);
    let mut candidates = match blob_id {
        Some(blob_id) => read(
            &format!("{COLUMNS} WHERE blob_ref_id = ? ORDER BY updated_at DESC LIMIT 5"),
            vec![blob_id],
        )?,
        None => Vec::new(),
    };
    if candidates.is_empty() {
        if let Some(asset_id) = &job.asset_id {
            candidates = read(
                &format!("{COLUMNS} WHERE asset_id = ? AND blob_kind = ? ORDER BY updated_at DESC LIMIT 5"),
                vec![asset_id.clone(), kind(job)],
            )?;
        }
    }
    for (state, completed_parts, plaintext_size, ciphertext_size) in candidates {
        if FINISHED_SESSION_STATES.contains(&state.as_str()) {
            continue;
        }
        let uploaded: i64 = match json_column(completed_parts) {
            Some(JsonValue::Array(parts)) => parts
                .iter()
                .filter_map(JsonValue::as_object)
                .map(|part| payload_int(part, "size_bytes"))
                .sum(),
            _ => 0,
        };
        if ciphertext_size <= 0 {
            return Ok(0);
        }
        let scaled = (i128::from(uploaded) * i128::from(plaintext_size)).div_euclid(i128::from(ciphertext_size));
        return Ok(i64::try_from(scaled.min(i128::from(plaintext_size))).unwrap_or(plaintext_size));
    }
    Ok(0)
}

fn failed_uploads(conn: &Connection, space: OneSpace<'_>) -> Result<Vec<FailedUpload>, DomainError> {
    let blob_id = job_payload_value("blob_id");
    let sql = format!(
        "SELECT jobs.id, jobs.asset_id, jobs.error, {blob_id} FROM jobs JOIN blob_refs ON blob_refs.id = {blob_id} \
         WHERE jobs.type = ? AND jobs.status = ? AND blob_refs.backend = ?{} \
         ORDER BY jobs.updated_at DESC, jobs.id DESC",
        space.jobs()
    );
    let mut statement = conn.prepare(&sql).map_err(sql_err)?;
    let rows = statement
        .query_map(
            [
                JobType::RemoteUpload.as_str(),
                JobStatus::Failed.as_str(),
                StorageBackend::Local.as_str(),
            ],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, Option<String>>(1)?,
                    row.get::<_, Option<String>>(2)?,
                    row.get::<_, Value>(3)?,
                ))
            },
        )
        .map_err(sql_err)?;
    let mut seen = std::collections::HashSet::new();
    let mut result = Vec::new();
    for row in rows {
        let (job_id, asset_id, error, blob_id) = row.map_err(sql_err)?;
        if !seen.insert(value_to_string(blob_id).unwrap_or_default()) {
            continue;
        }
        result.push(FailedUpload {
            job_id,
            asset_id,
            error,
        });
        if result.len() as i64 >= MAX_ATTENTION_PER_KIND {
            break;
        }
    }
    Ok(result)
}

fn failed_backups(conn: &Connection, space: OneSpace<'_>) -> Result<Vec<FailedBackupSource>, DomainError> {
    let mut statement = conn
        .prepare("SELECT source_id, count(*) FROM backup_files WHERE state = ? GROUP BY source_id")
        .map_err(sql_err)?;
    let failed_counts: BTreeMap<String, i64> = statement
        .query_map([BackupFileState::Failed.as_str()], |row| Ok((row.get(0)?, row.get(1)?)))
        .map_err(sql_err)?
        .collect::<rusqlite::Result<_>>()
        .map_err(sql_err)?;
    if failed_counts.is_empty() {
        return Ok(Vec::new());
    }
    let ids: Vec<&String> = failed_counts.keys().collect();
    let sql = format!(
        "SELECT id, label FROM backup_sources WHERE id IN ({}){}",
        placeholders(ids.len()),
        space.and("backup_sources.space_id")
    );
    let mut statement = conn.prepare(&sql).map_err(sql_err)?;
    let labels: HashMap<String, String> = statement
        .query_map(params_from_iter(ids), |row| Ok((row.get(0)?, row.get(1)?)))
        .map_err(sql_err)?
        .collect::<rusqlite::Result<_>>()
        .map_err(sql_err)?;
    let sql = format!(
        "SELECT jobs.id, {} FROM jobs WHERE jobs.type = ? AND jobs.status = ? AND jobs.attempts < jobs.max_attempts \
         ORDER BY jobs.updated_at DESC",
        job_payload_value("source_id")
    );
    let mut statement = conn.prepare(&sql).map_err(sql_err)?;
    let parked = statement
        .query_map([JobType::BackupScan.as_str(), JobStatus::Failed.as_str()], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, Value>(1)?))
        })
        .map_err(sql_err)?;
    let mut jobs: HashMap<String, String> = HashMap::new();
    for row in parked {
        let (job_id, source_id) = row.map_err(sql_err)?;
        // Display text of null.
        jobs.entry(value_to_string(source_id).unwrap_or_else(|| "None".to_owned()))
            .or_insert(job_id);
    }
    Ok(failed_counts
        .into_iter()
        .filter_map(|(source_id, count)| {
            let job_id = jobs.get(&source_id)?.clone();
            let label = labels.get(&source_id)?.clone();
            Some(FailedBackupSource {
                job_id,
                source_id,
                label,
                failed_files: count,
            })
        })
        .collect())
}

fn new_devices(conn: &Connection) -> Result<Vec<NewDevice>, DomainError> {
    let mut statement = conn
        .prepare(
            "SELECT id, name, first_seen_at, introduced_by FROM devices \
             WHERE introduced_by IS NOT NULL AND reviewed_at IS NULL AND removed_at IS NULL AND is_current = 0 \
             ORDER BY first_seen_at DESC, id LIMIT ?",
        )
        .map_err(sql_err)?;
    statement
        .query_map([MAX_ATTENTION_PER_KIND], |row| {
            Ok(NewDevice {
                device_id: row.get("id")?,
                name: row.get("name")?,
                first_seen_at: opt_time(row, "first_seen_at")?,
                introduced_by: row.get("introduced_by")?,
            })
        })
        .map_err(sql_err)?
        .collect::<rusqlite::Result<Vec<_>>>()
        .map_err(sql_err)
}

/// Finished, undismissed imports with failed items, plus unfinished ones of an earlier process (their fds are gone;
/// the import service fails those items on its first use).
fn failed_imports(conn: &Connection, space: OneSpace<'_>) -> Result<Vec<FailedImport>, DomainError> {
    let sql = format!(
        "SELECT content_imports.id, content_import_items.status, content_import_items.error_code FROM content_imports \
         JOIN content_import_items ON content_import_items.import_id = content_imports.id \
         WHERE content_imports.dismissed_at IS NULL AND (\
         (content_imports.finished_at IS NOT NULL AND content_import_items.status = ?) OR \
         (content_imports.finished_at IS NULL AND content_imports.owner != ? AND content_import_items.status IN ({}))){} \
         ORDER BY content_imports.created_at DESC, content_imports.id",
        placeholders(UNFINISHED_ITEM_STATUSES.len()),
        space.and("content_imports.space_id")
    );
    let mut params: Vec<String> = vec![ImportItemStatus::Failed.as_str().to_owned(), PROCESS_OWNER.clone()];
    params.extend(UNFINISHED_ITEM_STATUSES.iter().map(|status| (*status).to_owned()));
    let mut statement = conn.prepare(&sql).map_err(sql_err)?;
    let rows = statement
        .query_map(params_from_iter(params), |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, Option<String>>(2)?,
            ))
        })
        .map_err(sql_err)?;
    // Insertion-ordered.
    let mut order: Vec<String> = Vec::new();
    let mut codes: HashMap<String, BTreeMap<String, i64>> = HashMap::new();
    for row in rows {
        let (import_id, status, error_code) = row.map_err(sql_err)?;
        let code = if UNFINISHED_ITEM_STATUSES.contains(&status.as_str()) {
            IMPORT_INTERRUPTED.to_owned()
        } else {
            error_code
                .filter(|code| !code.is_empty())
                .unwrap_or_else(|| "import_failed".to_owned())
        };
        let per_import = codes.entry(import_id.clone()).or_insert_with(|| {
            order.push(import_id);
            BTreeMap::new()
        });
        *per_import.entry(code).or_insert(0) += 1;
    }
    Ok(order
        .into_iter()
        .take(MAX_ATTENTION_PER_KIND as usize)
        .map(|import_id| {
            let counts = &codes[&import_id];
            // `max(sorted(counts), key=counts.get)`: the first (alphabetical) code with the highest count.
            let mut best: Option<(&String, i64)> = None;
            for (code, count) in counts {
                if best.is_none_or(|(_, best_count)| *count > best_count) {
                    best = Some((code, *count));
                }
            }
            FailedImport {
                failed_items: counts.values().sum(),
                error_code: best.map(|(code, _)| code.clone()),
                import_id,
            }
        })
        .collect())
}

fn failed_inbox(conn: &Connection) -> Result<Vec<FailedInboxItem>, DomainError> {
    let mut statement = conn
        .prepare(
            "SELECT message_id, error_code FROM inbox_items WHERE state IN (?, ?) ORDER BY updated_at DESC LIMIT ?",
        )
        .map_err(sql_err)?;
    statement
        .query_map(
            params_from_iter([
                Value::Text(FAILED_INBOX_STATES[0].to_owned()),
                Value::Text(FAILED_INBOX_STATES[1].to_owned()),
                Value::Integer(MAX_ATTENTION_PER_KIND),
            ]),
            |row| {
                Ok(FailedInboxItem {
                    message_id: row.get(0)?,
                    error_code: row.get(1)?,
                })
            },
        )
        .map_err(sql_err)?
        .collect::<rusqlite::Result<Vec<_>>>()
        .map_err(sql_err)
}

fn worker_failure(conn: &Connection) -> Result<(Option<DateTime<Utc>>, Option<String>), DomainError> {
    let Some(raw) = get_sync_state(conn, WORKER_FAILURE_KEY)
        .map_err(sql_err)?
        .filter(|value| !value.is_empty())
    else {
        return Ok((None, None));
    };
    let Ok(JsonValue::Object(data)) = serde_json::from_str::<JsonValue>(&raw) else {
        return Ok((None, None));
    };
    let Some(at) = data.get("at").and_then(parse_until) else {
        return Ok((None, None));
    };
    let error = data
        .get("error")
        .filter(|value| truthy(value))
        .map(|value| json_str(value).chars().take(80).collect());
    Ok((Some(at), error))
}

fn telegram_flood_until(conn: &Connection, now: DateTime<Utc>) -> Result<Option<DateTime<Utc>>, DomainError> {
    let raw = get_sync_state(conn, FLOOD_WAIT_UNTIL_KEY).map_err(sql_err)?;
    let until = raw.and_then(|raw| parse_until(&JsonValue::String(raw)));
    Ok(until.filter(|until| *until > now))
}

fn parse_until(raw: &JsonValue) -> Option<DateTime<Utc>> {
    if !truthy(raw) {
        return None;
    }
    parse_iso_datetime(&json_str(raw))
}

fn flood_until(job: &Job) -> Option<DateTime<Utc>> {
    job.payload.get("flood_wait_until").and_then(parse_until)
}

fn size(job: &Job) -> i64 {
    payload_int(&job.payload, "size_bytes")
}

fn kind(job: &Job) -> String {
    match job.payload.get("kind") {
        Some(value) if truthy(value) => json_str(value),
        _ => BlobKind::Original.as_str().to_owned(),
    }
}

fn payload_map(payload: &Option<JsonValue>) -> &Map<String, JsonValue> {
    static EMPTY: std::sync::OnceLock<Map<String, JsonValue>> = std::sync::OnceLock::new();
    match payload {
        Some(JsonValue::Object(map)) => map,
        _ => EMPTY.get_or_init(Map::new),
    }
}

/// `int(payload.get(key) or 0)`.
fn payload_int(payload: &Map<String, JsonValue>, key: &str) -> i64 {
    match payload.get(key) {
        Some(JsonValue::Number(number)) => number.as_i64().unwrap_or_else(|| number.as_f64().unwrap_or(0.0) as i64),
        Some(JsonValue::String(text)) => text.trim().parse().unwrap_or(0),
        Some(JsonValue::Bool(flag)) => i64::from(*flag),
        _ => 0,
    }
}

fn value_int(value: &Value) -> i64 {
    match value {
        Value::Integer(number) => *number,
        Value::Real(number) => *number as i64,
        Value::Text(text) => text.trim().parse().unwrap_or(0),
        _ => 0,
    }
}

/// Truthiness of a JSON value (null, false, zero and empty values are false).
fn truthy(value: &JsonValue) -> bool {
    match value {
        JsonValue::Null => false,
        JsonValue::Bool(flag) => *flag,
        JsonValue::Number(number) => number.as_f64().is_some_and(|number| number != 0.0),
        JsonValue::String(text) => !text.is_empty(),
        JsonValue::Array(items) => !items.is_empty(),
        JsonValue::Object(map) => !map.is_empty(),
    }
}

/// `str(value)` for the scalar shapes stored in payloads.
fn json_str(value: &JsonValue) -> String {
    match value {
        JsonValue::String(text) => text.clone(),
        JsonValue::Bool(true) => "True".to_owned(),
        JsonValue::Bool(false) => "False".to_owned(),
        JsonValue::Null => "None".to_owned(),
        other => other.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use chrono::TimeDelta;
    use serde_json::json;

    use super::*;
    use crate::db::test_support::{migrated_database, now};

    fn insert_job(
        db: &Database,
        id: &str,
        status: &str,
        payload: JsonValue,
        created: DateTime<Utc>,
        updated: DateTime<Utc>,
    ) {
        db.with_conn(|conn| {
            conn.execute(
                "INSERT INTO jobs (id, type, status, priority, payload, attempts, max_attempts, abandoned, asset_id, \
                 locked_by, locked_at, run_after, error, created_at, updated_at) \
                 VALUES (?, 'remote_upload', ?, 0, ?, 0, 5, 0, NULL, NULL, NULL, NULL, NULL, ?, ?)",
                rusqlite::params![
                    id,
                    status,
                    payload.to_string(),
                    to_db_time(&created),
                    to_db_time(&updated)
                ],
            )?;
            Ok(())
        })
        .unwrap();
    }

    #[tokio::test]
    async fn empty_catalog_has_zero_activity() {
        let (_dir, db) = migrated_database();
        let snapshot = SQLiteActivitySource::new(db).snapshot(now()).await.unwrap();
        assert_eq!(snapshot.uploads_running, 0);
        assert_eq!(snapshot.upload_bytes_total, 0);
        assert_eq!(snapshot.upload_bytes_completed, 0);
        assert_eq!(snapshot.recent_window_seconds, 0.0);
        assert!(snapshot.failed_uploads.is_empty());
        assert!(snapshot.worker_failed_at.is_none());
    }

    #[tokio::test]
    async fn counts_uploads_batch_and_recent_throughput() {
        let (_dir, db) = migrated_database();
        let at = now();
        insert_job(
            &db,
            "q1",
            "queued",
            json!({"size_bytes": 100, "kind": "original"}),
            at,
            at,
        );
        insert_job(
            &db,
            "q2",
            "queued",
            json!({"size_bytes": 10, "kind": "thumbnail"}),
            at,
            at,
        );
        let flood = (at + TimeDelta::minutes(5)).to_rfc3339();
        insert_job(
            &db,
            "q3",
            "retrying",
            json!({"size_bytes": 50, "flood_wait_until": flood}),
            at,
            at,
        );
        // Finished while the batch was pending: it belongs to the batch.
        insert_job(
            &db,
            "done",
            "succeeded",
            json!({"size_bytes": 40, "blob_id": "same"}),
            at - TimeDelta::minutes(2),
            at + TimeDelta::seconds(1),
        );
        insert_job(
            &db,
            "replaced",
            "succeeded",
            json!({"size_bytes": 40, "blob_id": "same"}),
            at - TimeDelta::minutes(2),
            at,
        );
        // Finished long before: outside the batch and the throughput window.
        insert_job(
            &db,
            "old",
            "succeeded",
            json!({"size_bytes": 7}),
            at - TimeDelta::days(2),
            at - TimeDelta::days(2),
        );
        let snapshot = SQLiteActivitySource::new(db)
            .snapshot(at + TimeDelta::minutes(1))
            .await
            .unwrap();
        assert_eq!(snapshot.uploads_queued, 2);
        assert_eq!(snapshot.derived_pending, 1);
        assert_eq!(snapshot.upload_bytes_total, 160);
        assert_eq!(snapshot.upload_bytes_completed, 40);
        assert_eq!(snapshot.upload_files_completed, 1);
        assert_eq!(snapshot.recent_uploaded_bytes, 40);
        assert_eq!(snapshot.recent_window_seconds, 59.0);
        assert_eq!(
            snapshot.flood_wait_until.map(|until| until.timestamp()),
            Some((at + TimeDelta::minutes(5)).timestamp())
        );
    }

    #[tokio::test]
    async fn a_space_counts_only_its_own_work() {
        let (_dir, db) = migrated_database();
        let at = now();
        // Jobs of earlier versions have no space.
        insert_job(&db, "mine", "queued", json!({"size_bytes": 100}), at, at);
        insert_job(
            &db,
            "a",
            "queued",
            json!({"size_bytes": 20, "space_id": "spc_a"}),
            at,
            at,
        );
        for (id, space_id, bytes) in [
            ("done_mine", "personal", 4),
            ("done_a", "spc_a", 2),
            ("done_b", "spc_b", 1),
        ] {
            let payload = json!({"size_bytes": bytes, "space_id": space_id});
            insert_job(&db, id, "succeeded", payload, at, at + TimeDelta::seconds(1));
        }
        db.with_conn(|conn| {
            let at = to_db_time(&at);
            conn.execute(
                "INSERT INTO inbox_items (message_id, state, created_at, updated_at) VALUES (1, 'failed', ?1, ?1)",
                [&at],
            )?;
            Ok(())
        })
        .unwrap();
        let source = SQLiteActivitySource::new(db);
        let mut seen = Vec::new();
        for space in [None, Some("personal"), Some("spc_a"), Some("spc_b")] {
            let of = source.snapshot_of(at + TimeDelta::minutes(1), space).await.unwrap();
            seen.push((
                of.uploads_queued,
                of.upload_bytes_total,
                of.upload_bytes_completed,
                of.recent_uploaded_bytes,
                of.failed_inbox.len(),
            ));
        }
        // Nothing is pending in the last one, so it has no batch either.
        assert_eq!(
            seen,
            [(2, 120, 7, 7, 1), (1, 100, 4, 4, 1), (1, 20, 2, 2, 0), (0, 0, 0, 1, 0)]
        );
    }

    #[tokio::test]
    async fn reads_worker_failure_and_telegram_flood_wait() {
        let (_dir, db) = migrated_database();
        let at = now();
        let failure = json!({"at": at.to_rfc3339(), "error": "x".repeat(100)}).to_string();
        let until = (at + TimeDelta::hours(1)).to_rfc3339();
        db.with_conn(|conn| {
            conn.execute(
                "INSERT INTO sync_state (key, value, updated_at) VALUES (?, ?, ?), (?, ?, ?)",
                rusqlite::params![
                    WORKER_FAILURE_KEY,
                    failure,
                    to_db_time(&at),
                    FLOOD_WAIT_UNTIL_KEY,
                    until,
                    to_db_time(&at)
                ],
            )?;
            Ok(())
        })
        .unwrap();
        let snapshot = SQLiteActivitySource::new(db).snapshot(at).await.unwrap();
        assert_eq!(snapshot.worker_failed_at, Some(at));
        assert_eq!(snapshot.worker_error.as_deref().map(str::len), Some(80));
        assert_eq!(snapshot.telegram_flood_wait_until, Some(at + TimeDelta::hours(1)));
    }

    #[test]
    fn payload_values_follow_coercion_rules() {
        let payload = json!({"a": 3, "b": "12", "c": null, "d": 2.9})
            .as_object()
            .unwrap()
            .clone();
        assert_eq!(payload_int(&payload, "a"), 3);
        assert_eq!(payload_int(&payload, "b"), 12);
        assert_eq!(payload_int(&payload, "c"), 0);
        assert_eq!(payload_int(&payload, "d"), 2);
        assert_eq!(payload_int(&payload, "missing"), 0);
        assert!(parse_until(&json!("")).is_none());
        assert!(parse_until(&json!("not a date")).is_none());
        assert!(parse_until(&json!("2026-01-01T12:00:00+00:00")).is_some());
    }
}
