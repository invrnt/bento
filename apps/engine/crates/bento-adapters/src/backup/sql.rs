//! Row helpers shared by the SQLite adapters of `backup/` and `storage/` .
//!
//! Datetimes use the catalog's `DATETIME` text format (`crate::db::models::format_datetime`). Every write goes
//! through the `Session` helpers (`insert`/`upsert`/`update_where`/`delete_where`) so session hooks (sync capture)
//! see it. `DbExt` lets these adapters keep `DomainError` inside their closures.
//! Wave 2: fold the row mappers into `repositories::mappers` once A05 lands them.

use std::str::FromStr;

use bento_domain::assets::AssetMetadata;
use bento_domain::errors::DomainError;
use bento_domain::jobs::{Job, JobStatus, JobType};
use bento_domain::security::{EncryptionMetadata, EncryptionMode};
use bento_domain::spaces::PERSONAL_SPACE_ID;
use bento_domain::storage::{BlobKind, BlobPart, BlobRef, StorageBackend};
use chrono::{DateTime, Utc};
use rusqlite::types::Value;
use rusqlite::{Connection, OptionalExtension, Row};
use serde_json::{Map, Value as JsonValue};

use crate::db::models::{JsonDumpStyle, dump_json, format_datetime, parse_datetime};
use crate::db::{Database, DbError, Session};

/// A SQLite failure surfaced as a (non-domain, HTTP 500) error.
pub(crate) fn sql_err(err: rusqlite::Error) -> DomainError {
    DomainError::from(DbError::from(err))
}

/// `with_conn` / `transaction` with closures that fail with `DomainError`.
pub(crate) trait DbExt {
    fn read<T>(&self, f: impl FnOnce(&Connection) -> Result<T, DomainError>) -> Result<T, DomainError>;
    fn write<T>(&self, f: impl FnOnce(&mut Session<'_>) -> Result<T, DomainError>) -> Result<T, DomainError>;
}

impl DbExt for Database {
    fn read<T>(&self, f: impl FnOnce(&Connection) -> Result<T, DomainError>) -> Result<T, DomainError> {
        self.with_conn(|conn| f(conn).map_err(DbError::from))
            .map_err(DomainError::from)
    }

    fn write<T>(&self, f: impl FnOnce(&mut Session<'_>) -> Result<T, DomainError>) -> Result<T, DomainError> {
        self.transaction(|session| f(session).map_err(DbError::from))
            .map_err(DomainError::from)
    }
}

/// A `DbError` from a `Session` helper as a `DomainError`.
pub(crate) fn db_err(err: DbError) -> DomainError {
    DomainError::from(err)
}

/// JSON text as the catalog's JSON columns store it (`", "`/`": "` separators, ASCII escapes).
pub(crate) fn json_text(value: &JsonValue) -> String {
    dump_json(value, JsonDumpStyle::DEFAULT)
}

pub(crate) fn invalid_column(message: impl Into<String>) -> rusqlite::Error {
    rusqlite::Error::FromSqlConversionFailure(
        0,
        rusqlite::types::Type::Text,
        Box::new(std::io::Error::new(std::io::ErrorKind::InvalidData, message.into())),
    )
}

pub(crate) fn to_db_time(value: &DateTime<Utc>) -> String {
    format_datetime(value)
}

/// Parses the catalog's datetime format and ISO 8601; naive values are UTC (`aware`).
pub(crate) fn parse_db_time(raw: &str) -> Option<DateTime<Utc>> {
    parse_datetime(raw)
}

pub(crate) fn opt_time(row: &Row<'_>, column: &str) -> rusqlite::Result<Option<DateTime<Utc>>> {
    let raw: Option<String> = row.get(column)?;
    match raw {
        None => Ok(None),
        Some(text) => parse_db_time(&text)
            .map(Some)
            .ok_or_else(|| invalid_column(format!("bad datetime in {column}"))),
    }
}

pub(crate) fn req_time(row: &Row<'_>, column: &str) -> rusqlite::Result<DateTime<Utc>> {
    opt_time(row, column)?.ok_or_else(|| invalid_column(format!("datetime value is required: {column}")))
}

pub(crate) fn parse_enum<E: FromStr>(raw: &str) -> rusqlite::Result<E> {
    raw.parse::<E>()
        .map_err(|_| invalid_column(format!("unknown enum value {raw:?}")))
}

/// `?, ?, ?` for an `IN (...)` list of `count` items (at least one placeholder so SQL stays valid).
pub(crate) fn placeholders(count: usize) -> String {
    vec!["?"; count.max(1)].join(", ")
}

/// A sum of bytes that stays a number whatever the rows hold (`sum` fails when integers overflow).
pub(crate) fn sum_sql(column: &str) -> String {
    format!("CAST(total({column}) AS INTEGER)")
}

/// `IN` list of any number of ids in one parameter ([`id_list`]).
pub(crate) const IN_LIST: &str = "IN (SELECT value FROM json_each(?))";

pub(crate) fn id_list<S: AsRef<str>>(ids: &[S]) -> Value {
    let ids: Vec<&str> = ids.iter().map(AsRef::as_ref).collect();
    Value::Text(JsonValue::from(ids).to_string())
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

/// Parses a `JSON` column (text). Anything else reads as `None`.
pub(crate) fn json_column(raw: Option<String>) -> Option<JsonValue> {
    raw.and_then(|text| serde_json::from_str(&text).ok())
}

// blob_refs (+ blob_parts), mirroring `repositories.mappers.blob_ref_from_model` / `blob_ref_to_model`.

pub(crate) const BLOB_REF_COLUMNS: &str = "blob_refs.id, blob_refs.asset_id, blob_refs.backend, blob_refs.kind, \
     blob_refs.object_key, blob_refs.size_bytes, blob_refs.sha256, blob_refs.chat_id, blob_refs.message_id, \
     blob_refs.file_id, blob_refs.file_unique_id, blob_refs.encryption_mode, blob_refs.encryption_key_id, \
     blob_refs.encryption_nonce, blob_refs.encryption_tag, blob_refs.key_epoch, blob_refs.format_version, \
     blob_refs.cipher_header_sha256, blob_refs.space_id, blob_refs.created_at, blob_refs.remote_deleted_at";

/// A `blob_refs` row selected with `BLOB_REF_COLUMNS` (parts loaded separately with `load_blob_parts`), or None for
/// a kind, backend or encryption this version does not know (a newer device synced it): readers skip such rows
/// instead of failing.
pub(crate) fn blob_ref_from_row(row: &Row<'_>) -> rusqlite::Result<Option<BlobRef>> {
    let (kind, backend, mode): (String, String, String) =
        (row.get("kind")?, row.get("backend")?, row.get("encryption_mode")?);
    let (Ok(kind), Ok(backend), Ok(mode)) = (
        kind.parse::<BlobKind>(),
        backend.parse::<StorageBackend>(),
        mode.parse::<EncryptionMode>(),
    ) else {
        return Ok(None);
    };
    let format_version: Option<i64> = row.get("format_version")?;
    let space_id: Option<String> = row.get("space_id")?;
    Ok(Some(BlobRef {
        id: row.get("id")?,
        asset_id: row.get("asset_id")?,
        backend,
        kind,
        object_key: row.get("object_key")?,
        size_bytes: row.get("size_bytes")?,
        sha256: row.get("sha256")?,
        chat_id: row.get("chat_id")?,
        message_id: row.get("message_id")?,
        file_id: row.get("file_id")?,
        file_unique_id: row.get("file_unique_id")?,
        encryption: EncryptionMetadata {
            mode,
            key_id: row.get("encryption_key_id")?,
            nonce: row.get("encryption_nonce")?,
            tag: row.get("encryption_tag")?,
            key_epoch: row.get("key_epoch")?,
            format_version: format_version.unwrap_or(1),
            cipher_header_sha256: row.get("cipher_header_sha256")?,
        },
        parts: Vec::new(),
        space_id: space_id
            .filter(|value| !value.is_empty())
            .unwrap_or_else(|| PERSONAL_SPACE_ID.to_owned()),
    }))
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
    let found = conn.query_row(&sql, [blob_id], blob_ref_from_row).optional()?.flatten();
    match found {
        Some(mut blob_ref) => {
            load_blob_parts(conn, &mut blob_ref)?;
            Ok(Some(blob_ref))
        }
        None => Ok(None),
    }
}

/// Every ref matching `where_sql` (a clause on `blob_refs`, with `params`), parts loaded. Rows this version cannot
/// read (`blob_ref_from_row`) are left out.
pub(crate) fn query_blob_refs(
    conn: &Connection,
    from_where_sql: &str,
    params: &[Value],
) -> rusqlite::Result<Vec<BlobRef>> {
    let sql = format!("SELECT {BLOB_REF_COLUMNS} {from_where_sql}");
    let mut statement = conn.prepare(&sql)?;
    let mut refs = statement
        .query_map(rusqlite::params_from_iter(params.iter()), blob_ref_from_row)?
        .filter_map(Result::transpose)
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for blob_ref in &mut refs {
        load_blob_parts(conn, blob_ref)?;
    }
    Ok(refs)
}

/// `session.merge(blob_ref_to_model(ref, created_at=...))`: upsert the row and replace its parts.
///
/// `remote_deleted_at` is not mapped, so a merge keeps the stored value.
pub(crate) fn upsert_blob_ref(session: &mut Session<'_>, blob_ref: &BlobRef, created_at: &str) -> Result<(), DbError> {
    session.upsert(
        "blob_refs",
        &[
            ("id", Value::Text(blob_ref.id.clone())),
            ("asset_id", opt_text(blob_ref.asset_id.as_deref())),
            ("backend", Value::Text(blob_ref.backend.as_str().to_owned())),
            ("kind", Value::Text(blob_ref.kind.as_str().to_owned())),
            ("object_key", Value::Text(blob_ref.object_key.clone())),
            ("size_bytes", Value::Integer(blob_ref.size_bytes)),
            ("sha256", opt_text(blob_ref.sha256.as_deref())),
            ("chat_id", opt_text(blob_ref.chat_id.as_deref())),
            ("message_id", opt_text(blob_ref.message_id.as_deref())),
            ("file_id", opt_text(blob_ref.file_id.as_deref())),
            ("file_unique_id", opt_text(blob_ref.file_unique_id.as_deref())),
            (
                "encryption_mode",
                Value::Text(blob_ref.encryption.mode.as_str().to_owned()),
            ),
            ("encryption_key_id", opt_text(blob_ref.encryption.key_id.as_deref())),
            ("encryption_nonce", opt_text(blob_ref.encryption.nonce.as_deref())),
            ("encryption_tag", opt_text(blob_ref.encryption.tag.as_deref())),
            ("created_at", Value::Text(created_at.to_owned())),
            ("key_epoch", opt_int(blob_ref.encryption.key_epoch)),
            ("format_version", Value::Integer(blob_ref.encryption.format_version)),
            (
                "cipher_header_sha256",
                opt_text(blob_ref.encryption.cipher_header_sha256.as_deref()),
            ),
            ("space_id", Value::Text(blob_ref.space_id.clone())),
        ],
    )?;
    // The ORM relationship replaces the collection: parts no longer listed are deleted, the rest merged.
    // Their indexes are contiguous from 0 (`BlobRef::validate`).
    let kept = Value::Integer(blob_ref.parts.len() as i64);
    session.delete_where(
        "blob_parts",
        "blob_ref_id = ? AND part_index >= ?",
        &[Value::Text(blob_ref.id.clone()), kept],
    )?;
    for part in &blob_ref.parts {
        session.upsert(
            "blob_parts",
            &[
                ("blob_ref_id", Value::Text(blob_ref.id.clone())),
                ("part_index", Value::Integer(part.index)),
                ("channel_id", Value::Text(part.channel_id.clone())),
                ("message_id", Value::Text(part.message_id.clone())),
                ("size_bytes", Value::Integer(part.size_bytes)),
            ],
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

/// `session.merge(job_to_model(job))`.
pub(crate) fn update_job(session: &mut Session<'_>, job: &Job) -> Result<(), DbError> {
    session.upsert(
        "jobs",
        &[
            ("id", Value::Text(job.id.clone())),
            ("type", Value::Text(job.type_.as_str().to_owned())),
            ("status", Value::Text(job.status.as_str().to_owned())),
            ("priority", Value::Integer(job.priority)),
            (
                "payload",
                Value::Text(json_text(&JsonValue::Object(job.payload.clone()))),
            ),
            ("attempts", Value::Integer(job.attempts)),
            ("max_attempts", Value::Integer(job.max_attempts)),
            ("abandoned", Value::Integer(job.abandoned)),
            ("asset_id", opt_text(job.asset_id.as_deref())),
            ("locked_by", opt_text(job.locked_by.as_deref())),
            ("locked_at", opt_db_time(job.locked_at.as_ref())),
            ("run_after", opt_db_time(job.run_after.as_ref())),
            ("error", opt_text(job.error.as_deref())),
            ("created_at", Value::Text(to_db_time(&job.created_at))),
            ("updated_at", Value::Text(to_db_time(&job.updated_at))),
        ],
    )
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

pub(crate) fn upsert_sync_state(
    session: &mut Session<'_>,
    key: &str,
    value: &str,
    at: &DateTime<Utc>,
) -> Result<(), DbError> {
    session.upsert(
        "sync_state",
        &[
            ("key", Value::Text(key.to_owned())),
            ("value", Value::Text(value.to_owned())),
            ("updated_at", Value::Text(to_db_time(at))),
        ],
    )
}

pub(crate) fn get_sync_state(conn: &Connection, key: &str) -> rusqlite::Result<Option<String>> {
    conn.query_row("SELECT value FROM sync_state WHERE key = ?", [key], |row| row.get(0))
        .optional()
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    #[test]
    fn db_time_round_trips_in_catalog_format() {
        let at = Utc.with_ymd_and_hms(2026, 1, 2, 3, 4, 5).unwrap() + chrono::Duration::microseconds(7);
        let text = to_db_time(&at);
        assert_eq!(text, "2026-01-02 03:04:05.000007");
        assert_eq!(parse_db_time(&text), Some(at));
        assert_eq!(parse_db_time("2026-01-02T03:04:05.000007+00:00"), Some(at));
        assert_eq!(
            parse_db_time("2026-01-02 03:04:05"),
            Some(at - chrono::Duration::microseconds(7))
        );
    }

    #[test]
    fn blob_refs_of_an_unknown_kind_are_skipped() {
        let (_dir, db) = crate::db::test_support::migrated_database();
        db.with_conn(|conn| {
            for (id, kind) in [("blob_known", "preview"), ("blob_future", "hologram")] {
                conn.execute(
                    "INSERT INTO blob_refs (id, asset_id, backend, kind, object_key, size_bytes, encryption_mode, \
                     format_version, created_at, space_id) \
                     VALUES (?1, NULL, 'telegram', ?2, 'k', 1, 'none', 1, '2026-01-01 00:00:00', 'personal')",
                    rusqlite::params![id, kind],
                )?;
            }
            assert!(get_blob_ref(conn, "blob_future")?.is_none());
            assert_eq!(get_blob_ref(conn, "blob_known")?.unwrap().kind, BlobKind::Preview);
            let refs = query_blob_refs(conn, "FROM blob_refs ORDER BY blob_refs.id", &[])?;
            assert_eq!(
                refs.iter().map(|blob_ref| blob_ref.id.as_str()).collect::<Vec<_>>(),
                vec!["blob_known"]
            );
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn placeholders_never_empty() {
        assert_eq!(placeholders(0), "?");
        assert_eq!(placeholders(3), "?, ?, ?");
    }
}
