//! Port of `bento/adapters/sync/mapping.py`.
//!
//! Tracked tables ↔ synced entities: column → field mapping and JSON-safe values.
//!
//! Values on the wire: timestamps are ISO-8601 UTC strings (Python `datetime.isoformat()`: `+00:00`, microseconds
//! only when non-zero), `exif` is a JSON object, blob `parts` are `[{index, channel_id, message_id, size_bytes}]`
//! with integer ids, everything else is a JSON scalar.
//!
//! Rows are read as [`Row`] maps (column name → SQLite value), since the Rust adapters have no ORM. Timestamps are
//! stored the way SQLAlchemy writes them on SQLite (`YYYY-MM-DD HH:MM:SS.ffffff`, naive UTC).

use std::collections::{BTreeSet, HashMap};

use chrono::{DateTime, NaiveDate, NaiveDateTime, TimeZone, Utc};
use rusqlite::types::Value as SqlValue;
use rusqlite::{Connection, OptionalExtension};
use serde_json::{Map, Value};

use bento_domain::errors::DomainError;
use bento_domain::sync::SyncEntity;

use super::records::sql_error;

pub const REMOVED_FIELD: &str = "removed";
pub const PARTS_FIELD: &str = "parts";
pub const ASSET_IDS_FIELD: &str = "asset_ids";
/// `StorageBackend::Telegram` (`bento_domain::storage`).
pub const TELEGRAM_BACKEND: &str = "telegram";
/// `object_key` of blob refs created from peers' ops (remote refs are self-describing through their parts).
pub const REMOTE_OBJECT_KEY_PREFIX: &str = "vault/";
pub const BLOB_PARTS_TABLE: &str = "blob_parts";
pub const THUMBNAIL_PACK_ENTRIES_TABLE: &str = "thumbnail_pack_entries";

/// One table row: column name → stored SQLite value.
pub type Row = HashMap<String, SqlValue>;

static NULL: SqlValue = SqlValue::Null;

/// A synced table.
#[derive(Debug)]
pub struct TrackedModel {
    pub entity: SyncEntity,
    pub table: &'static str,
    /// Synced field → column name.
    pub columns: &'static [(&'static str, &'static str)],
    /// Fields always sent with upserts (needed by the hold rule on any later update).
    pub identity_fields: &'static [&'static str],
    pub datetimes: &'static [&'static str],
    /// Composite-key entities: the fields joined by `:` into the entity id (empty = the row's `id`).
    pub key_fields: &'static [&'static str],
    /// The table has its own `space_id` column (else its rows follow a parent, or the personal space).
    pub own_space: bool,
    /// The table has a local `updated_at` column (not synced).
    pub updated_at: bool,
}

impl TrackedModel {
    pub fn table(&self) -> &'static str {
        self.table
    }

    /// Column of a synced field.
    pub fn column(&self, field: &str) -> Option<&'static str> {
        self.columns.iter().find(|(name, _)| *name == field).map(|(_, column)| *column)
    }

    pub fn is_datetime(&self, field: &str) -> bool {
        self.datetimes.contains(&field)
    }

    /// Key columns in key order (`id` for plain-key entities).
    pub fn key_columns(&self) -> Vec<&'static str> {
        if self.key_fields.is_empty() {
            return vec!["id"];
        }
        self.key_fields.iter().map(|field| self.column(field).unwrap_or(field)).collect()
    }

    pub fn is(&self, other: &TrackedModel) -> bool {
        std::ptr::eq(self, other)
    }
}

pub static FOLDER: TrackedModel = TrackedModel {
    entity: SyncEntity::Folder,
    table: "folders",
    columns: &[("name", "name"), ("parent_id", "parent_id"), ("created_at", "created_at"), ("deleted_at", "deleted_at")],
    identity_fields: &[],
    datetimes: &["created_at", "deleted_at"],
    key_fields: &[],
    own_space: true,
    updated_at: true,
};

pub static ALBUM: TrackedModel = TrackedModel {
    entity: SyncEntity::Album,
    table: "albums",
    columns: &[("title", "title"), ("created_at", "created_at"), ("deleted_at", "deleted_at")],
    identity_fields: &[],
    datetimes: &["created_at", "deleted_at"],
    key_fields: &[],
    own_space: true,
    updated_at: true,
};

pub static ASSET: TrackedModel = TrackedModel {
    entity: SyncEntity::Asset,
    table: "assets",
    columns: &[
        ("kind", "kind"),
        ("mode", "mode"),
        ("folder_id", "folder_id"),
        ("filename", "filename"),
        ("original_filename", "original_filename"),
        ("mime_type", "mime_type"),
        ("size_bytes", "size_bytes"),
        ("sha256", "sha256"),
        ("taken_at", "taken_at"),
        ("exif", "exif"),
        ("favorite", "favorite"),
        ("created_at", "created_at"),
        ("deleted_at", "deleted_at"),
        ("taken_offset_min", "taken_offset_min"),
        ("taken_local", "taken_local"),
        ("taken_source", "taken_source"),
        ("width", "width"),
        ("height", "height"),
        ("duration_ms", "duration_ms"),
        ("gps_lat", "gps_lat"),
        ("gps_lon", "gps_lon"),
        ("camera_make", "camera_make"),
        ("camera_model", "camera_model"),
        ("media_subtype", "media_subtype"),
        ("motion_video_bytes", "motion_video_bytes"),
        ("thumbhash", "thumbhash"),
        ("placement", "placement"),
        ("rotation", "rotation"),
        ("replaced_by", "replaced_by"),
    ],
    identity_fields: &[],
    datetimes: &["taken_at", "created_at", "deleted_at"],
    key_fields: &[],
    own_space: true,
    updated_at: true,
};

pub static BLOB: TrackedModel = TrackedModel {
    entity: SyncEntity::Blob,
    table: "blob_refs",
    columns: &[
        ("asset_id", "asset_id"),
        ("kind", "kind"),
        ("size_bytes", "size_bytes"),
        ("sha256", "sha256"),
        ("encryption_mode", "encryption_mode"),
        ("key_epoch", "key_epoch"),
        ("format_version", "format_version"),
        ("cipher_header_sha256", "cipher_header_sha256"),
    ],
    identity_fields: &["asset_id", "kind"],
    datetimes: &[],
    key_fields: &[],
    own_space: true,
    updated_at: false,
};

pub static THUMBNAIL: TrackedModel = TrackedModel {
    entity: SyncEntity::Thumbnail,
    table: "thumbnails",
    columns: &[("asset_id", "asset_id"), ("blob_id", "blob_ref_id"), ("width", "width"), ("height", "height")],
    identity_fields: &["asset_id"],
    datetimes: &[],
    key_fields: &[],
    own_space: false,
    updated_at: false,
};

pub static THUMBNAIL_PACK: TrackedModel = TrackedModel {
    entity: SyncEntity::ThumbnailPack,
    table: "thumbnail_packs",
    columns: &[
        ("blob_id", "blob_ref_id"),
        ("min_taken_local", "min_taken_local"),
        ("max_taken_local", "max_taken_local"),
        ("entry_count", "entry_count"),
        ("created_at", "created_at"),
        ("deleted_at", "deleted_at"),
    ],
    identity_fields: &[],
    datetimes: &["created_at", "deleted_at"],
    key_fields: &[],
    own_space: true,
    updated_at: false,
};

pub static ALBUM_ITEM: TrackedModel = TrackedModel {
    entity: SyncEntity::AlbumItem,
    table: "album_assets",
    columns: &[("album_id", "album_id"), ("asset_id", "asset_id"), ("created_at", "created_at")],
    identity_fields: &["album_id", "asset_id"],
    datetimes: &["created_at"],
    key_fields: &["album_id", "asset_id"],
    own_space: false,
    updated_at: false,
};

pub static DEVICE: TrackedModel = TrackedModel {
    entity: SyncEntity::Device,
    table: "devices",
    columns: &[
        ("name", "name"),
        ("platform", "platform"),
        ("public_key", "public_key"),
        ("telegram_auth_hash", "telegram_auth_hash"),
        ("added_at", "added_at"),
        ("removed_at", "removed_at"),
    ],
    identity_fields: &[],
    datetimes: &["added_at", "removed_at"],
    key_fields: &[],
    own_space: false,
    updated_at: false,
};

/// Asset-scoped like album items (held until the asset's remote original exists). Rows are add-only: a local
/// delete is a `purge` of the source key, and an asset purge removes its sources on every device.
pub static ASSET_SOURCE: TrackedModel = TrackedModel {
    entity: SyncEntity::AssetSource,
    table: "asset_sources",
    columns: &[
        ("asset_id", "asset_id"),
        ("device_id", "device_id"),
        ("kind", "kind"),
        ("label", "label"),
        ("bucket_kind", "bucket_kind"),
        ("added_at", "added_at"),
    ],
    identity_fields: &["asset_id", "device_id", "kind", "label"],
    datetimes: &["added_at"],
    key_fields: &["asset_id", "device_id", "kind", "label"],
    own_space: false,
    updated_at: false,
};

/// Emission order within one flush: parents before children.
pub static TRACKED_MODELS: [&TrackedModel; 9] =
    [&FOLDER, &ALBUM, &ASSET, &BLOB, &THUMBNAIL, &THUMBNAIL_PACK, &ALBUM_ITEM, &ASSET_SOURCE, &DEVICE];

pub fn by_entity(entity: &SyncEntity) -> Option<&'static TrackedModel> {
    TRACKED_MODELS.iter().copied().find(|tracked| &tracked.entity == entity)
}

pub fn by_table(table: &str) -> Option<&'static TrackedModel> {
    TRACKED_MODELS.iter().copied().find(|tracked| tracked.table == table)
}

/// Emission order of an entity (`asset_index` last).
pub fn order(entity: &SyncEntity) -> usize {
    TRACKED_MODELS.iter().position(|tracked| &tracked.entity == entity).unwrap_or(TRACKED_MODELS.len())
}

// Keys

pub fn value_text(value: &SqlValue) -> String {
    match value {
        SqlValue::Null => "None".to_owned(),
        SqlValue::Integer(number) => number.to_string(),
        SqlValue::Real(number) => py_float_repr(*number),
        SqlValue::Text(text) => text.clone(),
        SqlValue::Blob(bytes) => String::from_utf8_lossy(bytes).into_owned(),
    }
}

/// Column value of a row (NULL when the column is absent).
pub fn col<'a>(row: &'a Row, column: &str) -> &'a SqlValue {
    row.get(column).unwrap_or(&NULL)
}

/// Text value of a column, `None` when NULL or not text-like.
pub fn col_text(row: &Row, column: &str) -> Option<String> {
    match col(row, column) {
        SqlValue::Text(text) => Some(text.clone()),
        SqlValue::Integer(number) => Some(number.to_string()),
        _ => None,
    }
}

pub fn entity_key(tracked: &TrackedModel, row: &Row) -> String {
    if !tracked.key_fields.is_empty() {
        let parts: Vec<String> = tracked
            .key_fields
            .iter()
            .map(|name| value_text(col(row, tracked.column(name).unwrap_or(name))))
            .collect();
        return composite_key(&parts);
    }
    value_text(col(row, "id"))
}

pub fn composite_key<S: AsRef<str>>(parts: &[S]) -> String {
    parts.iter().map(|part| part.as_ref()).collect::<Vec<_>>().join(":")
}

/// Inverse of `entity_key` for composite-key entities; only the last part may contain `:` (labels).
///
/// Every part but the last must be non-empty (the last is an asset source's `label`, '' when none).
pub fn split_composite_key(tracked: &TrackedModel, key: &str) -> Result<Vec<String>, String> {
    let count = tracked.key_fields.len();
    if count == 0 {
        return Err(format!("{} has a plain id key", tracked.entity.as_str()));
    }
    let parts: Vec<String> = key.splitn(count, ':').map(str::to_owned).collect();
    if parts.len() != count || parts[..count - 1].iter().any(String::is_empty) {
        let shape: Vec<String> = tracked.key_fields.iter().map(|name| format!("<{name}>")).collect();
        return Err(format!("{} keys look like {}", tracked.entity.as_str(), shape.join(":")));
    }
    if tracked.entity == SyncEntity::AlbumItem && parts[count - 1].is_empty() {
        return Err("album item keys look like <album_id>:<asset_id>".to_owned());
    }
    Ok(parts)
}

pub fn asset_source_key(asset_id: &str, device_id: &str, kind: &str, label: &str) -> String {
    composite_key(&[asset_id, device_id, kind, label])
}

pub fn album_item_key(album_id: &str, asset_id: &str) -> String {
    format!("{album_id}:{asset_id}")
}

pub fn split_album_item_key(key: &str) -> Result<(String, String), String> {
    match key.split_once(':') {
        Some((album_id, asset_id)) if !album_id.is_empty() && !asset_id.is_empty() => {
            Ok((album_id.to_owned(), asset_id.to_owned()))
        }
        _ => Err("album item keys look like <album_id>:<asset_id>".to_owned()),
    }
}

// Wire values

/// Wire value of a stored column value.
pub fn to_wire(tracked: &TrackedModel, field: &str, value: &SqlValue) -> Value {
    if tracked.is_datetime(field) {
        return match value {
            SqlValue::Null => Value::Null,
            SqlValue::Text(text) => match parse_db_datetime(text) {
                Some(parsed) => Value::String(format_datetime(&parsed)),
                None => Value::String(text.clone()),
            },
            other => sql_to_json(other),
        };
    }
    if field == "exif" {
        return match value {
            SqlValue::Text(text) => match serde_json::from_str::<Value>(text) {
                Ok(Value::Object(map)) => Value::Object(map),
                _ => Value::Null,
            },
            _ => Value::Null,
        };
    }
    if field == "favorite" {
        return match value {
            SqlValue::Integer(number) => Value::Bool(*number != 0),
            SqlValue::Real(number) => Value::Bool(*number != 0.0),
            SqlValue::Null => Value::Null,
            other => sql_to_json(other),
        };
    }
    sql_to_json(value)
}

/// JSON value of a plain SQLite value.
pub fn sql_to_json(value: &SqlValue) -> Value {
    match value {
        SqlValue::Null => Value::Null,
        SqlValue::Integer(number) => Value::from(*number),
        SqlValue::Real(number) => serde_json::Number::from_f64(*number).map(Value::Number).unwrap_or(Value::Null),
        SqlValue::Text(text) => Value::String(text.clone()),
        SqlValue::Blob(_) => Value::Null,
    }
}

const PLAIN_INTS: [&str; 4] = ["size_bytes", "format_version", "rotation", "entry_count"];
const NULLABLE_INTS: [&str; 7] =
    ["key_epoch", "telegram_auth_hash", "width", "height", "taken_offset_min", "duration_ms", "motion_video_bytes"];

/// Column value for a wire value; `Err` on malformed input (Python's `ValueError`/`TypeError`).
pub fn from_wire(tracked: &TrackedModel, field: &str, value: &Value) -> Result<SqlValue, String> {
    if tracked.is_datetime(field) {
        return Ok(match parse_datetime(value)? {
            Some(parsed) => SqlValue::Text(to_db_datetime(&parsed)),
            None => SqlValue::Null,
        });
    }
    if field == "exif" {
        return match value {
            Value::Null => Ok(SqlValue::Null),
            Value::Object(_) => Ok(SqlValue::Text(serde_json::to_string(value).map_err(|err| err.to_string())?)),
            _ => Err("exif must be an object".to_owned()),
        };
    }
    if field == "favorite" {
        return match value {
            Value::Bool(flag) => Ok(SqlValue::Integer(i64::from(*flag))),
            _ => Err(format!("{field} must be a boolean")),
        };
    }
    if PLAIN_INTS.contains(&field) {
        return Ok(SqlValue::Integer(wire_int(value)?));
    }
    if NULLABLE_INTS.contains(&field) {
        return if value.is_null() { Ok(SqlValue::Null) } else { Ok(SqlValue::Integer(wire_int(value)?)) };
    }
    if field == "gps_lat" || field == "gps_lon" {
        return if value.is_null() { Ok(SqlValue::Null) } else { Ok(SqlValue::Real(wire_float(value)?)) };
    }
    match value {
        Value::Null => Ok(SqlValue::Null),
        Value::String(text) => Ok(SqlValue::Text(text.clone())),
        _ => Err(format!("{field} must be a string")),
    }
}

/// Python `_int`: integers and integer strings (not booleans, not floats).
pub fn wire_int(value: &Value) -> Result<i64, String> {
    match value {
        Value::Number(number) => number.as_i64().ok_or_else(|| "expected an integer".to_owned()),
        Value::String(text) => parse_py_int(text).ok_or_else(|| format!("invalid literal for int(): {text:?}")),
        _ => Err("expected an integer".to_owned()),
    }
}

/// Python `_float`: any JSON number (not booleans).
pub fn wire_float(value: &Value) -> Result<f64, String> {
    match value {
        Value::Number(number) => number.as_f64().ok_or_else(|| "expected a number".to_owned()),
        _ => Err("expected a number".to_owned()),
    }
}

/// Python `int(text)` for base-10 strings: surrounding whitespace, a sign, digits with single `_` separators.
pub fn parse_py_int(text: &str) -> Option<i64> {
    let trimmed = text.trim();
    let (negative, digits) = match trimmed.as_bytes().first() {
        Some(b'-') => (true, &trimmed[1..]),
        Some(b'+') => (false, &trimmed[1..]),
        _ => (false, trimmed),
    };
    if digits.is_empty() || digits.starts_with('_') || digits.ends_with('_') || digits.contains("__") {
        return None;
    }
    let cleaned: String = digits.chars().filter(|ch| *ch != '_').collect();
    if cleaned.is_empty() || !cleaned.chars().all(|ch| ch.is_ascii_digit()) {
        return None;
    }
    let magnitude: i128 = cleaned.parse().ok()?;
    let signed = if negative { -magnitude } else { magnitude };
    i64::try_from(signed).ok()
}

/// Python `_int_or_text`: an integer when the text parses as one, else the text.
pub fn int_or_text(value: &SqlValue) -> Value {
    match value {
        SqlValue::Integer(number) => Value::from(*number),
        other => {
            let text = value_text(other);
            match parse_py_int(&text) {
                Some(number) => Value::from(number),
                None => Value::String(text),
            }
        }
    }
}

/// Python `str(value)` of a JSON value (used where Python stringifies wire input).
pub fn py_str(value: &Value) -> String {
    match value {
        Value::Null => "None".to_owned(),
        Value::Bool(flag) => if *flag { "True" } else { "False" }.to_owned(),
        Value::Number(number) => {
            if let Some(int) = number.as_i64() {
                int.to_string()
            } else if let Some(int) = number.as_u64() {
                int.to_string()
            } else {
                py_float_repr(number.as_f64().unwrap_or(0.0))
            }
        }
        Value::String(text) => text.clone(),
        other => other.to_string(),
    }
}

/// Python `repr(float)` for the common cases (shortest round-trip digits, `.0` for integral values).
pub fn py_float_repr(value: f64) -> String {
    if value.is_nan() {
        return "nan".to_owned();
    }
    if value.is_infinite() {
        return if value > 0.0 { "inf" } else { "-inf" }.to_owned();
    }
    let text = format!("{value:?}");
    if text.contains('e') || text.contains('.') || text.contains("inf") { text } else { format!("{text}.0") }
}

// Composite fields

/// One `blob_parts` row.
#[derive(Debug, Clone, PartialEq)]
pub struct BlobPartRow {
    pub blob_ref_id: String,
    pub part_index: i64,
    pub channel_id: SqlValue,
    pub message_id: SqlValue,
    pub size_bytes: i64,
}

pub fn parts_to_wire(parts: &[BlobPartRow]) -> Value {
    let mut sorted: Vec<&BlobPartRow> = parts.iter().collect();
    sorted.sort_by_key(|part| part.part_index);
    Value::Array(
        sorted
            .into_iter()
            .map(|part| {
                let mut item = Map::new();
                item.insert("index".to_owned(), Value::from(part.part_index));
                item.insert("channel_id".to_owned(), int_or_text(&part.channel_id));
                item.insert("message_id".to_owned(), int_or_text(&part.message_id));
                item.insert("size_bytes".to_owned(), Value::from(part.size_bytes));
                Value::Object(item)
            })
            .collect(),
    )
}

pub fn parts_from_wire(blob_id: &str, value: &Value) -> Result<Vec<BlobPartRow>, String> {
    let Value::Array(items) = value else {
        return Err("parts must be a list".to_owned());
    };
    let mut parts = Vec::with_capacity(items.len());
    for item in items {
        let get = |name: &str| -> Result<&Value, String> {
            match item {
                Value::Object(map) => map.get(name).ok_or_else(|| format!("missing {name}")),
                _ => Err("part must be an object".to_owned()),
            }
        };
        parts.push(BlobPartRow {
            blob_ref_id: blob_id.to_owned(),
            part_index: wire_int(get("index")?)?,
            channel_id: SqlValue::Text(py_str(get("channel_id")?)),
            message_id: SqlValue::Text(py_str(get("message_id")?)),
            size_bytes: wire_int(get("size_bytes")?)?,
        });
    }
    let mut indexes: Vec<i64> = parts.iter().map(|part| part.part_index).collect();
    indexes.sort_unstable();
    if indexes.iter().enumerate().any(|(position, index)| *index != position as i64) {
        return Err("parts must be contiguous".to_owned());
    }
    Ok(parts)
}

pub fn asset_ids_to_wire<I, S>(asset_ids: I) -> Value
where
    I: IntoIterator<Item = Option<S>>,
    S: Into<String>,
{
    let unique: BTreeSet<String> =
        asset_ids.into_iter().flatten().map(Into::into).filter(|asset_id: &String| !asset_id.is_empty()).collect();
    Value::Array(unique.into_iter().map(Value::String).collect())
}

/// Asset ids of a thumbnail pack from the wire (deduplicated, in wire order).
pub fn asset_ids_from_wire(pack_id: &str, value: &Value) -> Result<Vec<String>, String> {
    let _ = pack_id;
    let Value::Array(items) = value else {
        return Err("asset_ids must be a list".to_owned());
    };
    if items.len() > 512 {
        return Err("too many asset_ids in thumbnail_pack".to_owned());
    }
    let mut seen = BTreeSet::new();
    let mut rows = Vec::new();
    for item in items {
        let Value::String(asset_id) = item else {
            return Err("invalid asset_id in thumbnail_pack".to_owned());
        };
        if asset_id.is_empty() || asset_id.chars().count() > 64 {
            return Err("invalid asset_id in thumbnail_pack".to_owned());
        }
        if seen.insert(asset_id.clone()) {
            rows.push(asset_id.clone());
        }
    }
    Ok(rows)
}

// Timestamps

/// Python `datetime.isoformat()` of a UTC timestamp: `YYYY-MM-DDTHH:MM:SS[.ffffff]+00:00`.
pub fn format_datetime(value: &DateTime<Utc>) -> String {
    let micros = value.timestamp_subsec_micros().min(999_999);
    let base = value.format("%Y-%m-%dT%H:%M:%S");
    if micros == 0 { format!("{base}+00:00") } else { format!("{base}.{micros:06}+00:00") }
}

/// How SQLAlchemy stores `DateTime` on SQLite (naive UTC, always with microseconds).
pub fn to_db_datetime(value: &DateTime<Utc>) -> String {
    let micros = value.timestamp_subsec_micros().min(999_999);
    format!("{}.{micros:06}", value.format("%Y-%m-%d %H:%M:%S"))
}

/// A stored timestamp (SQLAlchemy format, ISO-8601 with or without offset); naive values are UTC.
pub fn parse_db_datetime(text: &str) -> Option<DateTime<Utc>> {
    parse_iso_datetime(text)
}

/// Python `datetime.fromisoformat` (3.11+) for the shapes Bento writes; naive values are UTC.
pub fn parse_iso_datetime(text: &str) -> Option<DateTime<Utc>> {
    let trimmed = text.trim();
    if trimmed.len() < 10 || !trimmed.is_char_boundary(10) {
        return None;
    }
    let mut normalized = trimmed.to_owned();
    if normalized.len() > 10 {
        // Python accepts any single separator between date and time.
        let separator_end = normalized[10..].chars().next().map(char::len_utf8).unwrap_or(1);
        normalized.replace_range(10..10 + separator_end, "T");
    }
    if let Some(stripped) = normalized.strip_suffix('Z') {
        normalized = format!("{stripped}+00:00");
    }
    for format in ["%Y-%m-%dT%H:%M:%S%.f%:z", "%Y-%m-%dT%H:%M:%S%.f%z", "%Y-%m-%dT%H:%M%:z", "%Y-%m-%dT%H:%M%z"] {
        if let Ok(parsed) = DateTime::parse_from_str(&normalized, format) {
            return Some(parsed.with_timezone(&Utc));
        }
    }
    for format in ["%Y-%m-%dT%H:%M:%S%.f", "%Y-%m-%dT%H:%M"] {
        if let Ok(parsed) = NaiveDateTime::parse_from_str(&normalized, format) {
            return Some(Utc.from_utc_datetime(&parsed));
        }
    }
    if normalized.len() == 10 {
        if let Ok(date) = NaiveDate::parse_from_str(&normalized, "%Y-%m-%d") {
            return date.and_hms_opt(0, 0, 0).map(|naive| Utc.from_utc_datetime(&naive));
        }
    }
    None
}

/// A wire timestamp: `null` or an ISO-8601 string.
pub fn parse_datetime(value: &Value) -> Result<Option<DateTime<Utc>>, String> {
    match value {
        Value::Null => Ok(None),
        Value::String(text) => {
            parse_iso_datetime(text).map(Some).ok_or_else(|| format!("Invalid isoformat string: {text:?}"))
        }
        _ => Err("timestamps must be ISO-8601 strings".to_owned()),
    }
}

/// Equality after normalizing timestamps, JSON documents and numbers (stored values may differ in format).
pub fn same_value(tracked: &TrackedModel, field: &str, left: &SqlValue, right: &SqlValue) -> bool {
    if tracked.is_datetime(field) {
        let normalize = |value: &SqlValue| match value {
            SqlValue::Text(text) => parse_db_datetime(text).map(|parsed| format_datetime(&parsed)).or(Some(text.clone())),
            SqlValue::Null => None,
            other => Some(value_text(other)),
        };
        return normalize(left) == normalize(right);
    }
    if field == "exif" {
        return to_wire(tracked, field, left) == to_wire(tracked, field, right);
    }
    sql_equal(left, right)
}

/// Python `==` between stored values (`1 == 1.0`).
pub fn sql_equal(left: &SqlValue, right: &SqlValue) -> bool {
    match (left, right) {
        (SqlValue::Integer(a), SqlValue::Real(b)) | (SqlValue::Real(b), SqlValue::Integer(a)) => (*a as f64) == *b,
        _ => left == right,
    }
}

// Row access

/// Every column of the rows a query returns.
pub fn query_rows(conn: &Connection, sql: &str, params: &[SqlValue]) -> Result<Vec<Row>, DomainError> {
    let mut statement = conn.prepare(sql).map_err(sql_error)?;
    let names: Vec<String> = statement.column_names().into_iter().map(str::to_owned).collect();
    let mut rows = statement.query(rusqlite::params_from_iter(params.iter())).map_err(sql_error)?;
    let mut result = Vec::new();
    while let Some(row) = rows.next().map_err(sql_error)? {
        let mut values = Row::with_capacity(names.len());
        for (index, name) in names.iter().enumerate() {
            values.insert(name.clone(), row.get::<_, SqlValue>(index).map_err(sql_error)?);
        }
        result.push(values);
    }
    Ok(result)
}

/// The row of a tracked table with this entity key (`session.get`).
pub fn fetch_row(conn: &Connection, tracked: &TrackedModel, key: &str) -> Result<Option<Row>, DomainError> {
    let columns = tracked.key_columns();
    let values: Vec<SqlValue> = if tracked.key_fields.is_empty() {
        vec![SqlValue::Text(key.to_owned())]
    } else {
        match split_composite_key(tracked, key) {
            Ok(parts) => parts.into_iter().map(SqlValue::Text).collect(),
            Err(_) => return Ok(None),
        }
    };
    fetch_by_columns(conn, tracked.table, &columns, &values)
}

/// The row of `table` whose `columns` equal `values`.
pub fn fetch_by_columns(
    conn: &Connection,
    table: &str,
    columns: &[&str],
    values: &[SqlValue],
) -> Result<Option<Row>, DomainError> {
    let condition: Vec<String> = columns.iter().map(|column| format!("{column} = ?")).collect();
    let sql = format!("SELECT * FROM {table} WHERE {} LIMIT 1", condition.join(" AND "));
    Ok(query_rows(conn, &sql, values)?.into_iter().next())
}

/// The parts of a blob ref, in index order.
pub fn load_parts(conn: &Connection, blob_id: &str) -> Result<Vec<BlobPartRow>, DomainError> {
    Ok(load_parts_for(conn, &[blob_id.to_owned()])?.remove(blob_id).unwrap_or_default())
}

/// Parts of many blob refs (blob id → parts in index order).
pub fn load_parts_for(conn: &Connection, blob_ids: &[String]) -> Result<HashMap<String, Vec<BlobPartRow>>, DomainError> {
    let mut found: HashMap<String, Vec<BlobPartRow>> = HashMap::new();
    for chunk in blob_ids.chunks(500) {
        let placeholders = vec!["?"; chunk.len()].join(", ");
        let sql = format!(
            "SELECT blob_ref_id, part_index, channel_id, message_id, size_bytes FROM {BLOB_PARTS_TABLE} \
             WHERE blob_ref_id IN ({placeholders}) ORDER BY blob_ref_id, part_index"
        );
        let mut statement = conn.prepare(&sql).map_err(sql_error)?;
        let rows = statement
            .query_map(rusqlite::params_from_iter(chunk.iter()), |row| {
                Ok(BlobPartRow {
                    blob_ref_id: row.get(0)?,
                    part_index: row.get(1)?,
                    channel_id: row.get(2)?,
                    message_id: row.get(3)?,
                    size_bytes: row.get(4)?,
                })
            })
            .map_err(sql_error)?;
        for part in rows {
            let part = part.map_err(sql_error)?;
            found.entry(part.blob_ref_id.clone()).or_default().push(part);
        }
    }
    Ok(found)
}

/// Asset ids of thumbnail packs' entries (pack id → asset ids).
pub fn load_pack_asset_ids(conn: &Connection, pack_ids: &[String]) -> Result<HashMap<String, Vec<String>>, DomainError> {
    let mut found: HashMap<String, Vec<String>> = HashMap::new();
    for chunk in pack_ids.chunks(500) {
        let placeholders = vec!["?"; chunk.len()].join(", ");
        let sql = format!(
            "SELECT pack_id, asset_id FROM {THUMBNAIL_PACK_ENTRIES_TABLE} WHERE pack_id IN ({placeholders})"
        );
        let mut statement = conn.prepare(&sql).map_err(sql_error)?;
        let rows = statement
            .query_map(rusqlite::params_from_iter(chunk.iter()), |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, Option<String>>(1)?))
            })
            .map_err(sql_error)?;
        for item in rows {
            let (pack_id, asset_id) = item.map_err(sql_error)?;
            let entry = found.entry(pack_id).or_default();
            if let Some(asset_id) = asset_id {
                entry.push(asset_id);
            }
        }
    }
    Ok(found)
}

/// Whether a table exists in the main database.
pub fn table_exists(conn: &Connection, table: &str) -> Result<bool, DomainError> {
    conn.query_row("SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?", [table], |_| Ok(()))
        .optional()
        .map(|found| found.is_some())
        .map_err(sql_error)
}

pub fn model_fields(tracked: &TrackedModel, row: &Row) -> Map<String, Value> {
    tracked.columns.iter().map(|(field, column)| ((*field).to_owned(), to_wire(tracked, field, col(row, column)))).collect()
}

/// Every synced field of a persisted row (initial publish, snapshots). `parts` and `pack_asset_ids` are the
/// blob's parts and the pack's entries (ignored for other entities).
pub fn row_fields(
    tracked: &TrackedModel,
    row: &Row,
    parts: &[BlobPartRow],
    pack_asset_ids: &[String],
) -> Map<String, Value> {
    let mut fields = model_fields(tracked, row);
    if tracked.entity == SyncEntity::AlbumItem {
        fields.insert(REMOVED_FIELD.to_owned(), Value::Bool(false));
    }
    if tracked.entity == SyncEntity::Blob {
        fields.insert(PARTS_FIELD.to_owned(), parts_to_wire(parts));
    }
    if tracked.entity == SyncEntity::ThumbnailPack {
        fields.insert(ASSET_IDS_FIELD.to_owned(), asset_ids_to_wire(pack_asset_ids.iter().map(|id| Some(id.clone()))));
    }
    fields
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn utc(text: &str) -> DateTime<Utc> {
        parse_iso_datetime(text).unwrap()
    }

    #[test]
    fn timestamps_follow_python_isoformat() {
        let whole = Utc.with_ymd_and_hms(2026, 3, 1, 12, 0, 0).unwrap();
        assert_eq!(format_datetime(&whole), "2026-03-01T12:00:00+00:00");
        let fraction = whole + chrono::Duration::microseconds(1_500);
        assert_eq!(format_datetime(&fraction), "2026-03-01T12:00:00.001500+00:00");
        assert_eq!(to_db_datetime(&whole), "2026-03-01 12:00:00.000000");
        assert_eq!(parse_db_datetime("2026-03-01 12:00:00.000000"), Some(whole));
        assert_eq!(utc("2026-03-01T14:00:00+02:00"), whole);
        assert_eq!(utc("2026-03-01T12:00:00Z"), whole);
        assert_eq!(utc("2026-03-01"), Utc.with_ymd_and_hms(2026, 3, 1, 0, 0, 0).unwrap());
        assert!(parse_datetime(&json!(5)).is_err());
        assert!(parse_datetime(&json!("yesterday")).is_err());
    }

    #[test]
    fn stored_timestamps_and_flags_go_to_the_wire_like_python() {
        let value = to_wire(&FOLDER, "created_at", &SqlValue::Text("2026-03-01 12:00:00.000000".into()));
        assert_eq!(value, json!("2026-03-01T12:00:00+00:00"));
        assert_eq!(to_wire(&ASSET, "favorite", &SqlValue::Integer(1)), json!(true));
        assert_eq!(to_wire(&ASSET, "exif", &SqlValue::Text("{\"a\": 1}".into())), json!({"a": 1}));
        assert_eq!(to_wire(&ASSET, "exif", &SqlValue::Text("[1]".into())), Value::Null);
        assert_eq!(to_wire(&ASSET, "gps_lat", &SqlValue::Real(4.5)), json!(4.5));
        assert!(same_value(
            &FOLDER,
            "created_at",
            &SqlValue::Text("2026-03-01 12:00:00.000000".into()),
            &SqlValue::Text("2026-03-01T12:00:00+00:00".into())
        ));
    }

    #[test]
    fn wire_values_are_validated_per_column() {
        assert_eq!(from_wire(&ASSET, "favorite", &json!(true)), Ok(SqlValue::Integer(1)));
        assert!(from_wire(&ASSET, "favorite", &json!(1)).is_err());
        assert_eq!(from_wire(&ASSET, "size_bytes", &json!("12")), Ok(SqlValue::Integer(12)));
        assert!(from_wire(&ASSET, "size_bytes", &json!(true)).is_err());
        assert!(from_wire(&ASSET, "size_bytes", &json!(1.5)).is_err());
        assert_eq!(from_wire(&ASSET, "width", &Value::Null), Ok(SqlValue::Null));
        assert_eq!(from_wire(&ASSET, "gps_lat", &json!(3)), Ok(SqlValue::Real(3.0)));
        assert!(from_wire(&ASSET, "exif", &json!([1])).is_err());
        assert!(from_wire(&ASSET, "filename", &json!(3)).is_err());
        assert_eq!(
            from_wire(&FOLDER, "created_at", &json!("2026-03-01T12:00:00+00:00")),
            Ok(SqlValue::Text("2026-03-01 12:00:00.000000".into()))
        );
    }

    #[test]
    fn parts_use_integer_ids_on_the_wire_and_must_be_contiguous() {
        let parts = vec![
            BlobPartRow {
                blob_ref_id: "blob_1".into(),
                part_index: 1,
                channel_id: SqlValue::Text("-1001".into()),
                message_id: SqlValue::Text("11".into()),
                size_bytes: 100,
            },
            BlobPartRow {
                blob_ref_id: "blob_1".into(),
                part_index: 0,
                channel_id: SqlValue::Text("-1001".into()),
                message_id: SqlValue::Text("abc".into()),
                size_bytes: 100,
            },
        ];
        assert_eq!(
            parts_to_wire(&parts),
            json!([
                {"index": 0, "channel_id": -1001, "message_id": "abc", "size_bytes": 100},
                {"index": 1, "channel_id": -1001, "message_id": 11, "size_bytes": 100},
            ])
        );
        let back = parts_from_wire("blob_1", &json!([{"index": 0, "channel_id": -5, "message_id": 4, "size_bytes": 5}]))
            .unwrap();
        assert_eq!(back[0].channel_id, SqlValue::Text("-5".into()));
        assert!(parts_from_wire("b", &json!([{"index": 1, "channel_id": 1, "message_id": 1, "size_bytes": 1}])).is_err());
        assert!(parts_from_wire("b", &json!({})).is_err());
    }

    #[test]
    fn composite_keys_split_with_labels_keeping_colons() {
        assert_eq!(
            split_composite_key(&ASSET_SOURCE, "asset_1:dev_phone:phone_folder:WhatsApp: Images").unwrap(),
            vec!["asset_1", "dev_phone", "phone_folder", "WhatsApp: Images"]
        );
        assert_eq!(split_composite_key(&ASSET_SOURCE, "asset_1:dev:upload:").unwrap()[3], "");
        assert!(split_composite_key(&ASSET_SOURCE, "asset_1::upload:").is_err());
        assert!(split_composite_key(&ALBUM_ITEM, "album_1:").is_err());
        assert!(split_composite_key(&FOLDER, "x").is_err());
        assert_eq!(split_album_item_key("a:b:c").unwrap(), ("a".to_owned(), "b:c".to_owned()));
        assert!(split_album_item_key("a").is_err());
    }

    #[test]
    fn pack_asset_ids_are_sorted_unique_on_the_wire_and_bounded_from_it() {
        assert_eq!(asset_ids_to_wire(vec![Some("b"), None, Some("a"), Some("b"), Some("")]), json!(["a", "b"]));
        assert_eq!(asset_ids_from_wire("p", &json!(["x", "x", "y"])).unwrap(), vec!["x", "y"]);
        assert!(asset_ids_from_wire("p", &json!([""])).is_err());
        assert!(asset_ids_from_wire("p", &json!("x")).is_err());
    }

    #[test]
    fn python_int_parsing() {
        assert_eq!(parse_py_int(" -12 "), Some(-12));
        assert_eq!(parse_py_int("1_000"), Some(1000));
        assert_eq!(parse_py_int("1.5"), None);
        assert_eq!(parse_py_int("_1"), None);
        assert_eq!(py_float_repr(1.0), "1.0");
    }
}
