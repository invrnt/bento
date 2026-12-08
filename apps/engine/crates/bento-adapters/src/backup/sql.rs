//! Row helpers shared by the SQLite adapters of `backup/` and `storage/` (no Python counterpart: SQLAlchemy did this).
//!
//! Datetimes use SQLAlchemy's SQLite `DATETIME` text format (`YYYY-MM-DD HH:MM:SS.ffffff`, UTC, no offset) so rows
//! written by the Python backend compare and sort the same way. Wave 2: fold into `crate::db` / `repositories::mappers`
//! if A05 exposes equivalents.

use std::str::FromStr;

use bento_domain::assets::AssetMetadata;
use bento_domain::errors::DomainError;
use bento_domain::jobs::{Job, JobStatus, JobType};
use bento_domain::security::{EncryptionMetadata, EncryptionMode};
use bento_domain::spaces::PERSONAL_SPACE_ID;
use bento_domain::storage::{BlobKind, BlobPart, BlobRef, StorageBackend};
use chrono::{DateTime, NaiveDateTime, Utc};
use rusqlite::types::Value;
use rusqlite::{Connection, OptionalExtension, Row};
use serde_json::{Map, Value as JsonValue};

const DB_TIME_FORMAT: &str = "%Y-%m-%d %H:%M:%S%.6f";

/// A SQLite failure surfaced as a (non-domain, HTTP 500) error, like an unhandled SQLAlchemy exception.
pub(crate) fn sql_err(err: rusqlite::Error) -> DomainError {
    DomainError { code: "database_error".to_owned(), message: err.to_string(), details: Map::new() }
}

pub(crate) fn invalid_column(message: impl Into<String>) -> rusqlite::Error {
    rusqlite::Error::FromSqlConversionFailure(
        0,
        rusqlite::types::Type::Text,
        Box::new(std::io::Error::new(std::io::ErrorKind::InvalidData, message.into())),
    )
}

pub(crate) fn to_db_time(value: &DateTime<Utc>) -> String {
    value.naive_utc().format(DB_TIME_FORMAT).to_string()
}

/// Parses SQLAlchemy's storage format and ISO 8601 (`datetime.fromisoformat`); naive values are UTC (`aware`).
pub(crate) fn parse_db_time(raw: &str) -> Option<DateTime<Utc>> {
    let raw = raw.trim();
    if raw.is_empty() {
        return None;
    }
    if let Ok(value) = DateTime::parse_from_rfc3339(raw) {
        return Some(value.with_timezone(&Utc));
    }
    for format in ["%Y-%m-%d %H:%M:%S%.f%:z", "%Y-%m-%dT%H:%M:%S%.f%:z", "%Y-%m-%d %H:%M:%S%:z"] {
        if let Ok(value) = DateTime::parse_from_str(raw, format) {
            return Some(value.with_timezone(&Utc));
        }
    }
    for format in ["%Y-%m-%d %H:%M:%S%.f", "%Y-%m-%dT%H:%M:%S%.f", "%Y-%m-%d %H:%M", "%Y-%m-%dT%H:%M"] {
        if let Ok(value) = NaiveDateTime::parse_from_str(raw, format) {
            return Some(value.and_utc());
        }
    }
    if let Ok(date) = chrono::NaiveDate::parse_from_str(raw, "%Y-%m-%d") {
        return date.and_hms_opt(0, 0, 0).map(|value| value.and_utc());
    }
    None
}

pub(crate) fn opt_time(row: &Row<'_>, column: &str) -> rusqlite::Result<Option<DateTime<Utc>>> {
    let raw: Option<String> = row.get(column)?;
    match raw {
        None => Ok(None),
        Some(text) => parse_db_time(&text).map(Some).ok_or_else(|| invalid_column(format!("bad datetime in {column}"))),
    }
}

pub(crate) fn req_time(row: &Row<'_>, column: &str) -> rusqlite::Result<DateTime<Utc>> {
    opt_time(row, column)?.ok_or_else(|| invalid_column(format!("datetime value is required: {column}")))
}

pub(crate) fn parse_enum<E: FromStr>(raw: &str) -> rusqlite::Result<E> {
    raw.parse::<E>().map_err(|_| invalid_column(format!("unknown enum value {raw:?}")))
}

/// `?, ?, ?` for an `IN (...)` list of `count` items (at least one placeholder so SQL stays valid).
pub(crate) fn placeholders(count: usize) -> String {
    vec!["?"; count.max(1)].join(", ")
}

pub(crate) fn text_values<S: AsRef<str>>(items: &[S]) -> Vec<Value> {
    items.iter().map(|item| Value::Text(item.as_ref().to_owned())).collect()
}

pub(crate) fn opt_text(value: Option<&str>) -> Value {
    value.map_or(Value::Null, |text| Value::Text(text.to_owned()))
}

pub(crate) fn opt_int(value: Option<i64>) -> Value {
    value.map_or(Value::Null, Value::Integer)
}

pub(crate) fn opt_db_time(value: Option<&DateTime<Utc>>) -> Value {
    value.map_or(Value::Null, |at| Value::Text(to_db_time(at)))
}

/// Parses a SQLAlchemy `JSON` column (text). Anything else reads as `None`.
pub(crate) fn json_column(raw: Option<String>) -> Option<JsonValue> {
    raw.and_then(|text| serde_json::from_str(&text).ok())
}

// blob_refs (+ blob_parts), mirroring `repositories.mappers.blob_ref_from_model` / `blob_ref_to_model`.

pub(crate) const BLOB_REF_COLUMNS: &str = "blob_refs.id, blob_refs.asset_id, blob_refs.backend, blob_refs.kind, \
     blob_refs.object_key, blob_refs.size_bytes, blob_refs.sha256, blob_refs.chat_id, blob_refs.message_id, \
     blob_refs.file_id, blob_refs.file_unique_id, blob_refs.encryption_mode, blob_refs.encryption_key_id, \
     blob_refs.encryption_nonce, blob_refs.encryption_tag, blob_refs.key_epoch, blob_refs.format_version, \
     blob_refs.cipher_header_sha256, blob_refs.space_id, blob_refs.created_at, blob_refs.remote_deleted_at";

/// A `blob_refs` row selected with `BLOB_REF_COLUMNS` (parts loaded separately with `load_blob_parts`).
pub(crate) fn blob_ref_from_row(row: &Row<'_>) -> rusqlite::Result<BlobRef> {
    let backend: String = row.get("backend")?;
    let kind: String = row.get("kind")?;
    let mode: String = row.get("encryption_mode")?;
    let format_version: Option<i64> = row.get("format_version")?;
    let space_id: Option<String> = row.get("space_id")?;
    Ok(BlobRef {
        id: row.get("id")?,
        asset_id: row.get("asset_id")?,
        backend: parse_enum::<StorageBackend>(&backend)?,
        kind: parse_enum::<BlobKind>(&kind)?,
        object_key: row.get("object_key")?,
        size_bytes: row.get("size_bytes")?,
        sha256: row.get("sha256")?,
        chat_id: row.get("chat_id")?,
        message_id: row.get("message_id")?,
        file_id: row.get("file_id")?,
        file_unique_id: row.get("file_unique_id")?,
        encryption: EncryptionMetadata {
            mode: parse_enum::<EncryptionMode>(&mode)?,
            key_id: row.get("encryption_key_id")?,
            nonce: row.get("encryption_nonce")?,
            tag: row.get("encryption_tag")?,
            key_epoch: row.get("key_epoch")?,
            format_version: format_version.unwrap_or(1),
            cipher_header_sha256: row.get("cipher_header_sha256")?,
        },
        parts: Vec::new(),
        space_id: space_id.filter(|value| !value.is_empty()).unwrap_or_else(|| PERSONAL_SPACE_ID.to_owned()),
    })
}

pub(crate) fn load_blob_parts(conn: &Connection, blob_ref: &mut BlobRef) -> rusqlite::Result<()> {
    let mut statement = conn.prepare_cached(
        "SELECT part_index, channel_id, message_id, size_bytes FROM blob_parts WHERE blob_ref_id = ? \
         ORDER BY part_index",
    )?;
    let parts = statement
        .query_map([&blob_ref.id], |row| {
            Ok(BlobPart {
                index: row.get(0)?,
                channel_id: row.get(1)?,
                message_id: row.get(2)?,
                size_bytes: row.get(3)?,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    blob_ref.parts = parts.into_iter().collect();
    Ok(())
}

pub(crate) fn get_blob_ref(conn: &Connection, blob_id: &str) -> rusqlite::Result<Option<BlobRef>> {
    let sql = format!("SELECT {BLOB_REF_COLUMNS} FROM blob_refs WHERE blob_refs.id = ?");
    let found = conn.query_row(&sql, [blob_id], blob_ref_from_row).optional()?;
    match found {
        Some(mut blob_ref) => {
            load_blob_parts(conn, &mut blob_ref)?;
            Ok(Some(blob_ref))
        }
        None => Ok(None),
    }
}

/// Every ref matching `where_sql` (a clause on `blob_refs`, with `params`), parts loaded.
pub(crate) fn query_blob_refs(
    conn: &Connection,
    from_where_sql: &str,
    params: &[Value],
) -> rusqlite::Result<Vec<BlobRef>> {
    let sql = format!("SELECT {BLOB_REF_COLUMNS} {from_where_sql}");
    let mut statement = conn.prepare(&sql)?;
    let mut refs = statement
        .query_map(rusqlite::params_from_iter(params.iter()), blob_ref_from_row)?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for blob_ref in &mut refs {
        load_blob_parts(conn, blob_ref)?;
    }
    Ok(refs)
}

/// `session.merge(blob_ref_to_model(ref, created_at=...))`: upsert the row and replace its parts.
pub(crate) fn upsert_blob_ref(conn: &Connection, blob_ref: &BlobRef, created_at: &str) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT INTO blob_refs (id, asset_id, backend, kind, object_key, size_bytes, sha256, chat_id, message_id, \
         file_id, file_unique_id, encryption_mode, encryption_key_id, encryption_nonce, encryption_tag, key_epoch, \
         format_version, cipher_header_sha256, space_id, created_at) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20) \
         ON CONFLICT(id) DO UPDATE SET asset_id = excluded.asset_id, backend = excluded.backend, \
         kind = excluded.kind, object_key = excluded.object_key, size_bytes = excluded.size_bytes, \
         sha256 = excluded.sha256, chat_id = excluded.chat_id, message_id = excluded.message_id, \
         file_id = excluded.file_id, file_unique_id = excluded.file_unique_id, \
         encryption_mode = excluded.encryption_mode, encryption_key_id = excluded.encryption_key_id, \
         encryption_nonce = excluded.encryption_nonce, encryption_tag = excluded.encryption_tag, \
         key_epoch = excluded.key_epoch, format_version = excluded.format_version, \
         cipher_header_sha256 = excluded.cipher_header_sha256, space_id = excluded.space_id, \
         created_at = excluded.created_at",
        rusqlite::params![
            blob_ref.id,
            blob_ref.asset_id,
            blob_ref.backend.as_str(),
            blob_ref.kind.as_str(),
            blob_ref.object_key,
            blob_ref.size_bytes,
            blob_ref.sha256,
            blob_ref.chat_id,
            blob_ref.message_id,
            blob_ref.file_id,
            blob_ref.file_unique_id,
            blob_ref.encryption.mode.as_str(),
            blob_ref.encryption.key_id,
            blob_ref.encryption.nonce,
            blob_ref.encryption.tag,
            blob_ref.encryption.key_epoch,
            blob_ref.encryption.format_version,
            blob_ref.encryption.cipher_header_sha256,
            blob_ref.space_id,
            created_at,
        ],
    )?;
    conn.execute("DELETE FROM blob_parts WHERE blob_ref_id = ?", [&blob_ref.id])?;
    for part in blob_ref.parts.iter() {
        conn.execute(
            "INSERT INTO blob_parts (blob_ref_id, part_index, channel_id, message_id, size_bytes) \
             VALUES (?1, ?2, ?3, ?4, ?5)",
            rusqlite::params![blob_ref.id, part.index, part.channel_id, part.message_id, part.size_bytes],
        )?;
    }
    Ok(())
}

// jobs, mirroring `job_from_model` / `job_to_model`.

pub(crate) const JOB_COLUMNS: &str = "jobs.id, jobs.type, jobs.status, jobs.priority, jobs.payload, jobs.attempts, \
     jobs.max_attempts, jobs.abandoned, jobs.asset_id, jobs.locked_by, jobs.locked_at, jobs.run_after, jobs.error, \
     jobs.created_at, jobs.updated_at";

pub(crate) fn job_from_row(row: &Row<'_>) -> rusqlite::Result<Job> {
    let job_type: String = row.get("type")?;
    let status: String = row.get("status")?;
    let payload = match json_column(row.get("payload")?) {
        Some(JsonValue::Object(map)) => map,
        _ => Map::new(),
    };
    let abandoned: Option<i64> = row.get("abandoned")?;
    Ok(Job {
        id: row.get("id")?,
        type_: parse_enum::<JobType>(&job_type)?,
        status: parse_enum::<JobStatus>(&status)?,
        priority: row.get("priority")?,
        payload,
        attempts: row.get("attempts")?,
        max_attempts: row.get("max_attempts")?,
        abandoned: abandoned.unwrap_or(0),
        created_at: req_time(row, "created_at")?,
        updated_at: req_time(row, "updated_at")?,
        asset_id: row.get("asset_id")?,
        locked_by: row.get("locked_by")?,
        locked_at: opt_time(row, "locked_at")?,
        run_after: opt_time(row, "run_after")?,
        error: row.get("error")?,
    })
}

/// `session.merge(job_to_model(job))` for a job that already exists.
pub(crate) fn update_job(conn: &Connection, job: &Job) -> rusqlite::Result<()> {
    conn.execute(
        "UPDATE jobs SET type = ?2, status = ?3, priority = ?4, payload = ?5, attempts = ?6, max_attempts = ?7, \
         abandoned = ?8, asset_id = ?9, locked_by = ?10, locked_at = ?11, run_after = ?12, error = ?13, \
         created_at = ?14, updated_at = ?15 WHERE id = ?1",
        rusqlite::params![
            job.id,
            job.type_.as_str(),
            job.status.as_str(),
            job.priority,
            JsonValue::Object(job.payload.clone()).to_string(),
            job.attempts,
            job.max_attempts,
            job.abandoned,
            job.asset_id,
            job.locked_by,
            job.locked_at.as_ref().map(to_db_time),
            job.run_after.as_ref().map(to_db_time),
            job.error,
            to_db_time(&job.created_at),
            to_db_time(&job.updated_at),
        ],
    )?;
    Ok(())
}

// assets → (AssetMetadata, is_deleted), mirroring the metadata half of `asset_from_model`.

pub(crate) fn asset_metadata_from_row(row: &Row<'_>) -> rusqlite::Result<(AssetMetadata, bool)> {
    let exif = match json_column(row.get("exif")?) {
        Some(JsonValue::Object(map)) => Some(map),
        _ => None,
    };
    let taken_source: Option<String> = row.get("taken_source")?;
    let media_subtype: Option<String> = row.get("media_subtype")?;
    let deleted_at: Option<String> = row.get("deleted_at")?;
    let metadata = AssetMetadata {
        original_filename: row.get("original_filename")?,
        mime_type: row.get("mime_type")?,
        size_bytes: row.get("size_bytes")?,
        sha256: row.get("sha256")?,
        taken_at: opt_time(row, "taken_at")?,
        exif,
        taken_offset_min: row.get("taken_offset_min")?,
        taken_local: row.get("taken_local")?,
        // Synced values from a newer peer may be unknown here: they read as absent.
        taken_source: taken_source.and_then(|value| value.parse().ok()),
        width: row.get("width")?,
        height: row.get("height")?,
        duration_ms: row.get("duration_ms")?,
        gps_lat: row.get("gps_lat")?,
        gps_lon: row.get("gps_lon")?,
        camera_make: row.get("camera_make")?,
        camera_model: row.get("camera_model")?,
        media_subtype: media_subtype.and_then(|value| value.parse().ok()),
        motion_video_bytes: row.get("motion_video_bytes")?,
        thumbhash: row.get("thumbhash")?,
    };
    Ok((metadata, deleted_at.is_some()))
}

// sync_state

pub(crate) fn upsert_sync_state(conn: &Connection, key: &str, value: &str, at: &DateTime<Utc>) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT INTO sync_state (key, value, updated_at) VALUES (?1, ?2, ?3) \
         ON CONFLICT(key) DO UPDATE SET value = excluded.value, updated_at = excluded.updated_at",
        rusqlite::params![key, value, to_db_time(at)],
    )?;
    Ok(())
}

pub(crate) fn get_sync_state(conn: &Connection, key: &str) -> rusqlite::Result<Option<String>> {
    conn.query_row("SELECT value FROM sync_state WHERE key = ?", [key], |row| row.get(0)).optional()
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    #[test]
    fn db_time_round_trips_in_sqlalchemy_format() {
        let at = Utc.with_ymd_and_hms(2026, 1, 2, 3, 4, 5).unwrap() + chrono::Duration::microseconds(7);
        let text = to_db_time(&at);
        assert_eq!(text, "2026-01-02 03:04:05.000007");
        assert_eq!(parse_db_time(&text), Some(at));
        assert_eq!(parse_db_time("2026-01-02T03:04:05.000007+00:00"), Some(at));
        assert_eq!(parse_db_time("2026-01-02 03:04:05"), Some(at - chrono::Duration::microseconds(7)));
        assert_eq!(parse_db_time("garbage"), None);
    }

    #[test]
    fn placeholders_never_empty() {
        assert_eq!(placeholders(0), "?");
        assert_eq!(placeholders(3), "?, ?, ?");
    }
}
