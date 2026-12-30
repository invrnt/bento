//! Tracked tables ↔ synced entities: column → field mapping and JSON-safe values.
//!
//! Values on the wire: timestamps are ISO-8601 UTC strings (`+00:00`, microseconds
//! only when non-zero), `exif` is a JSON object, blob `parts` are `[{index, channel_id, message_id, size_bytes}]`
//! with integer ids, everything else is a JSON scalar.
//!
//! Rows are read as [`Row`] maps (column name → SQLite value), since the Rust adapters have no ORM. Timestamps are
//! stored in the catalog format (`YYYY-MM-DD HH:MM:SS.ffffff`, naive UTC).

use std::collections::{BTreeSet, HashMap};

use chrono::{DateTime, Datelike, NaiveDate, NaiveDateTime, TimeZone, Utc};
use rusqlite::types::Value as SqlValue;
use rusqlite::{Connection, OptionalExtension};
use serde_json::{Map, Value};

use bento_domain::assets::AssetMode;
use bento_domain::errors::DomainError;
use bento_domain::ids::is_entity_id;
use bento_domain::storage::{MAX_BLOB_PARTS, MAX_PART_BYTES};
use bento_domain::sync::SyncEntity;
use bento_domain::sync_codec::{coerce_int, float_repr};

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
        self.columns
            .iter()
            .find(|(name, _)| *name == field)
            .map(|(_, column)| *column)
    }

    pub fn is_datetime(&self, field: &str) -> bool {
        self.datetimes.contains(&field)
    }

    /// Key columns in key order (`id` for plain-key entities).
    pub fn key_columns(&self) -> Vec<&'static str> {
        if self.key_fields.is_empty() {
            return vec!["id"];
        }
        self.key_fields
            .iter()
            .map(|field| self.column(field).unwrap_or(field))
            .collect()
    }

    pub fn is(&self, other: &TrackedModel) -> bool {
        std::ptr::eq(self, other)
    }
}

pub static FOLDER: TrackedModel = TrackedModel {
    entity: SyncEntity::Folder,
    table: "folders",
    columns: &[
        ("name", "name"),
        ("parent_id", "parent_id"),
        ("created_at", "created_at"),
        ("deleted_at", "deleted_at"),
    ],
    identity_fields: &[],
    datetimes: &["created_at", "deleted_at"],
    key_fields: &[],
    own_space: true,
    updated_at: true,
};

pub static ALBUM: TrackedModel = TrackedModel {
    entity: SyncEntity::Album,
    table: "albums",
    columns: &[
        ("title", "title"),
        ("created_at", "created_at"),
        ("deleted_at", "deleted_at"),
    ],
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
    columns: &[
        ("asset_id", "asset_id"),
        ("blob_id", "blob_ref_id"),
        ("width", "width"),
        ("height", "height"),
    ],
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
    columns: &[
        ("album_id", "album_id"),
        ("asset_id", "asset_id"),
        ("created_at", "created_at"),
    ],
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

/// People found in photos (personal space only, like devices). Releases before 0.9 do not know the entity: the
/// flush sends its ops in batches of their own.
pub static PERSON: TrackedModel = TrackedModel {
    entity: SyncEntity::Person,
    table: "people",
    columns: &[
        ("name", "name"),
        ("hidden", "hidden"),
        ("merged_into", "merged_into"),
        ("created_at", "created_at"),
        ("deleted_at", "deleted_at"),
    ],
    identity_fields: &[],
    datetimes: &["created_at", "deleted_at"],
    key_fields: &[],
    own_space: false,
    updated_at: true,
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
pub static TRACKED_MODELS: [&TrackedModel; 10] = [
    &FOLDER,
    &ALBUM,
    &ASSET,
    &BLOB,
    &THUMBNAIL,
    &THUMBNAIL_PACK,
    &ALBUM_ITEM,
    &ASSET_SOURCE,
    &DEVICE,
    &PERSON,
];

pub fn by_entity(entity: &SyncEntity) -> Option<&'static TrackedModel> {
    TRACKED_MODELS.iter().copied().find(|tracked| &tracked.entity == entity)
}

pub fn by_table(table: &str) -> Option<&'static TrackedModel> {
    TRACKED_MODELS.iter().copied().find(|tracked| tracked.table == table)
}

/// Emission order of an entity (`asset_index` last).
pub fn order(entity: &SyncEntity) -> usize {
    TRACKED_MODELS
        .iter()
        .position(|tracked| &tracked.entity == entity)
        .unwrap_or(TRACKED_MODELS.len())
}

// Keys

pub fn value_text(value: &SqlValue) -> String {
    match value {
        SqlValue::Null => "None".to_owned(),
        SqlValue::Integer(number) => number.to_string(),
        SqlValue::Real(number) => float_repr(*number),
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
        return Err(format!(
            "{} keys look like {}",
            tracked.entity.as_str(),
            shape.join(":")
        ));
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
        SqlValue::Real(number) => serde_json::Number::from_f64(*number)
            .map(Value::Number)
            .unwrap_or(Value::Null),
        SqlValue::Text(text) => Value::String(text.clone()),
        SqlValue::Blob(_) => Value::Null,
    }
}

// What a peer may write. Every device drops the same fields (no clock is recorded for them), so the newest value that
// passes wins everywhere. Widening a rule needs a new field: older devices never keep what they dropped.

/// Text columns and labels, in characters.
const MAX_TEXT_CHARS: usize = 4096;
/// 64 TiB: sums over a library stay far from the integer limits.
const MAX_FILE_BYTES: i64 = 1 << 46;
const PLAIN_INTS: [&str; 4] = ["size_bytes", "format_version", "rotation", "entry_count"];
const NULLABLE_INTS: [&str; 7] = [
    "key_epoch",
    "telegram_auth_hash",
    "width",
    "height",
    "taken_offset_min",
    "duration_ms",
    "motion_video_bytes",
];

/// The values an integer field may take.
fn int_in_range(field: &str, value: i64) -> bool {
    match field {
        "size_bytes" | "motion_video_bytes" => (0..=MAX_FILE_BYTES).contains(&value),
        "format_version" => (1..=i64::from(i32::MAX)).contains(&value),
        "key_epoch" => (0..=i64::from(i32::MAX)).contains(&value),
        "entry_count" | "width" | "height" => (0..=1_000_000).contains(&value),
        "duration_ms" => (0..=1_000_000_000_000).contains(&value),
        "taken_offset_min" => (-1440..=1440).contains(&value),
        "rotation" => matches!(value, 0 | 90 | 180 | 270),
        _ => true,
    }
}

fn wire_int_in_range(field: &str, value: &Value) -> Result<SqlValue, String> {
    let number = wire_int(value)?;
    if int_in_range(field, number) {
        Ok(SqlValue::Integer(number))
    } else {
        Err(format!("{field} is out of range"))
    }
}

/// Enumerations that may grow: a value this version does not know is stored as it came and read as unknown, so it is
/// there when the device updates. It only has to look like one.
fn is_open_enum(entity: &SyncEntity, field: &str) -> bool {
    match entity {
        SyncEntity::Asset => matches!(field, "kind" | "media_subtype" | "placement" | "taken_source"),
        SyncEntity::Blob => matches!(field, "kind" | "encryption_mode"),
        _ => false,
    }
}

fn is_enum_token(text: &str) -> bool {
    (1..=32).contains(&text.len())
        && text
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
}

/// Fields that name another synced row.
fn is_reference(field: &str) -> bool {
    matches!(
        field,
        "asset_id" | "blob_id" | "folder_id" | "parent_id" | "album_id" | "replaced_by"
    )
}

/// A wall time as `format_taken_local` writes it (`YYYY-MM-DDTHH:MM:SS.ffffff`), or at least its date.
fn is_local_time(text: &str) -> bool {
    let is_wall_time = text
        .bytes()
        .all(|byte| byte.is_ascii_digit() || matches!(byte, b'-' | b':' | b'.' | b'T' | b' '));
    is_wall_time
        && text.len() <= 32
        && text.as_bytes().first().is_some_and(u8::is_ascii_digit)
        && text
            .get(..10)
            .is_some_and(|day| NaiveDate::parse_from_str(day, "%Y-%m-%d").is_ok())
}

fn check_text(entity: &SyncEntity, field: &str, text: &str) -> Result<(), String> {
    if is_open_enum(entity, field) {
        return if is_enum_token(text) {
            Ok(())
        } else {
            Err(format!("{field} is not a known kind of value"))
        };
    }
    // Which app an item shows in: a row of an unknown one would show in neither.
    if *entity == SyncEntity::Asset && field == "mode" && text.parse::<AssetMode>().is_err() {
        return Err("mode is not a known one".to_owned());
    }
    if matches!(field, "taken_local" | "min_taken_local" | "max_taken_local")
        && !text.is_empty()
        && !is_local_time(text)
    {
        return Err(format!("{field} is not a local time"));
    }
    if is_reference(field) && !text.is_empty() && !is_entity_id(text) {
        return Err(format!("{field} is not an id"));
    }
    if text.chars().count() > MAX_TEXT_CHARS {
        return Err(format!("{field} is too long"));
    }
    Ok(())
}

/// Column value for a wire value; `Err` on malformed or out of range input.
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
            Value::Object(_) => Ok(SqlValue::Text(crate::db::models::dump_json(
                value,
                crate::db::models::JsonDumpStyle::DEFAULT,
            ))),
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
        return wire_int_in_range(field, value);
    }
    if NULLABLE_INTS.contains(&field) {
        return if value.is_null() {
            Ok(SqlValue::Null)
        } else {
            wire_int_in_range(field, value)
        };
    }
    if field == "gps_lat" || field == "gps_lon" {
        if value.is_null() {
            return Ok(SqlValue::Null);
        }
        let degrees = wire_float(value)?;
        let limit = if field == "gps_lat" { 90.0 } else { 180.0 };
        return if (-limit..=limit).contains(&degrees) {
            Ok(SqlValue::Real(degrees))
        } else {
            Err(format!("{field} is out of range"))
        };
    }
    match value {
        Value::Null => Ok(SqlValue::Null),
        Value::String(text) => {
            check_text(&tracked.entity, field, text)?;
            Ok(SqlValue::Text(text.clone()))
        }
        _ => Err(format!("{field} must be a string")),
    }
}

/// Integers and integer strings (not booleans, not floats).
pub fn wire_int(value: &Value) -> Result<i64, String> {
    match value {
        Value::Number(number) => number.as_i64().ok_or_else(|| "expected an integer".to_owned()),
        Value::String(text) => parse_int_text(text).ok_or_else(|| format!("invalid literal for int(): {text:?}")),
        _ => Err("expected an integer".to_owned()),
    }
}

/// Any JSON number (not booleans).
pub fn wire_float(value: &Value) -> Result<f64, String> {
    match value {
        Value::Number(number) => number.as_f64().ok_or_else(|| "expected a number".to_owned()),
        _ => Err("expected a number".to_owned()),
    }
}

/// Integer literal for base-10 strings (whitespace, sign, `_` separators).
pub fn parse_int_text(text: &str) -> Option<i64> {
    coerce_int(&Value::String(text.to_owned())).ok()
}

/// An integer when the text parses as one, else the text.
pub fn int_or_text(value: &SqlValue) -> Value {
    match value {
        SqlValue::Integer(number) => Value::from(*number),
        other => {
            let text = value_text(other);
            match parse_int_text(&text) {
                Some(number) => Value::from(number),
                None => Value::String(text),
            }
        }
    }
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
    if items.len() > MAX_BLOB_PARTS {
        return Err("too many parts".to_owned());
    }
    let mut parts = Vec::with_capacity(items.len());
    for item in items {
        let get = |name: &str| -> Result<&Value, String> {
            match item {
                Value::Object(map) => map.get(name).ok_or_else(|| format!("missing {name}")),
                _ => Err("part must be an object".to_owned()),
            }
        };
        let message_id = wire_int(get("message_id")?)?;
        if !(1..=i64::from(i32::MAX)).contains(&message_id) {
            return Err("message_id is out of range".to_owned());
        }
        let size_bytes = wire_int(get("size_bytes")?)?;
        if !(0..=MAX_PART_BYTES).contains(&size_bytes) {
            return Err("part size is out of range".to_owned());
        }
        parts.push(BlobPartRow {
            blob_ref_id: blob_id.to_owned(),
            part_index: wire_int(get("index")?)?,
            channel_id: SqlValue::Text(wire_int(get("channel_id")?)?.to_string()),
            message_id: SqlValue::Text(message_id.to_string()),
            size_bytes,
        });
    }
    let mut indexes: Vec<i64> = parts.iter().map(|part| part.part_index).collect();
    indexes.sort_unstable();
    if indexes
        .iter()
        .enumerate()
        .any(|(position, index)| *index != position as i64)
    {
        return Err("parts must be contiguous".to_owned());
    }
    Ok(parts)
}

pub fn asset_ids_to_wire<I, S>(asset_ids: I) -> Value
where
    I: IntoIterator<Item = Option<S>>,
    S: Into<String>,
{
    let unique: BTreeSet<String> = asset_ids
        .into_iter()
        .flatten()
        .map(Into::into)
        .filter(|asset_id: &String| !asset_id.is_empty())
        .collect();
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
        if !is_entity_id(asset_id) {
            return Err("invalid asset_id in thumbnail_pack".to_owned());
        }
        if seen.insert(asset_id.clone()) {
            rows.push(asset_id.clone());
        }
    }
    Ok(rows)
}

// Timestamps

/// ISO-8601 of a UTC timestamp: `YYYY-MM-DDTHH:MM:SS[.ffffff]+00:00`.
pub fn format_datetime(value: &DateTime<Utc>) -> String {
    let micros = value.timestamp_subsec_micros().min(999_999);
    let base = value.format("%Y-%m-%dT%H:%M:%S");
    if micros == 0 {
        format!("{base}+00:00")
    } else {
        format!("{base}.{micros:06}+00:00")
    }
}

/// The catalog's `DateTime` format (naive UTC, always with microseconds).
pub fn to_db_datetime(value: &DateTime<Utc>) -> String {
    crate::db::models::format_datetime(value)
}

/// A stored timestamp (catalog format, ISO-8601 with or without offset); naive values are UTC.
pub fn parse_db_datetime(text: &str) -> Option<DateTime<Utc>> {
    crate::db::models::parse_datetime(text)
}

/// Parses ISO-8601 for the shapes Bento writes; naive values are UTC.
pub fn parse_iso_datetime(text: &str) -> Option<DateTime<Utc>> {
    let trimmed = text.trim();
    if trimmed.len() < 10 || !trimmed.is_char_boundary(10) {
        return None;
    }
    let mut normalized = trimmed.to_owned();
    if normalized.len() > 10 {
        // Any single separator is accepted between date and time.
        let separator_end = normalized[10..].chars().next().map(char::len_utf8).unwrap_or(1);
        normalized.replace_range(10..10 + separator_end, "T");
    }
    if let Some(stripped) = normalized.strip_suffix('Z') {
        normalized = format!("{stripped}+00:00");
    }
    for format in [
        "%Y-%m-%dT%H:%M:%S%.f%:z",
        "%Y-%m-%dT%H:%M:%S%.f%z",
        "%Y-%m-%dT%H:%M%:z",
        "%Y-%m-%dT%H:%M%z",
    ] {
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

/// A wire timestamp: `null` or an ISO-8601 string of the years the catalog format can order as text.
pub fn parse_datetime(value: &Value) -> Result<Option<DateTime<Utc>>, String> {
    match value {
        Value::Null => Ok(None),
        Value::String(text) => parse_iso_datetime(text)
            .filter(|parsed| (1..=9999).contains(&parsed.year()))
            .map(Some)
            .ok_or_else(|| format!("Invalid isoformat string: {text:?}")),
        _ => Err("timestamps must be ISO-8601 strings".to_owned()),
    }
}

/// Equality after normalizing timestamps, JSON documents and numbers (stored values may differ in format).
pub fn same_value(tracked: &TrackedModel, field: &str, left: &SqlValue, right: &SqlValue) -> bool {
    if tracked.is_datetime(field) {
        let normalize = |value: &SqlValue| match value {
            SqlValue::Text(text) => parse_db_datetime(text)
                .map(|parsed| format_datetime(&parsed))
                .or(Some(text.clone())),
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

/// Equality between stored values (`1 == 1.0`).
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
    let mut rows = statement
        .query(rusqlite::params_from_iter(params.iter()))
        .map_err(sql_error)?;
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
    Ok(load_parts_for(conn, &[blob_id.to_owned()])?
        .remove(blob_id)
        .unwrap_or_default())
}

/// Parts of many blob refs (blob id → parts in index order).
pub fn load_parts_for(
    conn: &Connection,
    blob_ids: &[String],
) -> Result<HashMap<String, Vec<BlobPartRow>>, DomainError> {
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
pub fn load_pack_asset_ids(
    conn: &Connection,
    pack_ids: &[String],
) -> Result<HashMap<String, Vec<String>>, DomainError> {
    let mut found: HashMap<String, Vec<String>> = HashMap::new();
    for chunk in pack_ids.chunks(500) {
        let placeholders = vec!["?"; chunk.len()].join(", ");
        let sql =
            format!("SELECT pack_id, asset_id FROM {THUMBNAIL_PACK_ENTRIES_TABLE} WHERE pack_id IN ({placeholders})");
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
    conn.query_row(
        "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?",
        [table],
        |_| Ok(()),
    )
    .optional()
    .map(|found| found.is_some())
    .map_err(sql_error)
}

pub fn model_fields(tracked: &TrackedModel, row: &Row) -> Map<String, Value> {
    tracked
        .columns
        .iter()
        .map(|(field, column)| ((*field).to_owned(), to_wire(tracked, field, col(row, column))))
        .collect()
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
        fields.insert(
            ASSET_IDS_FIELD.to_owned(),
            asset_ids_to_wire(pack_asset_ids.iter().map(|id| Some(id.clone()))),
        );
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
    fn timestamps_follow_isoformat() {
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
    fn stored_timestamps_and_flags_go_to_the_wire() {
        let value = to_wire(
            &FOLDER,
            "created_at",
            &SqlValue::Text("2026-03-01 12:00:00.000000".into()),
        );
        assert_eq!(value, json!("2026-03-01T12:00:00+00:00"));
        assert_eq!(to_wire(&ASSET, "favorite", &SqlValue::Integer(1)), json!(true));
        assert_eq!(
            to_wire(&ASSET, "exif", &SqlValue::Text("{\"a\": 1}".into())),
            json!({"a": 1})
        );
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
    fn values_out_of_range_are_refused() {
        let accepted = [
            (&ASSET, "size_bytes", json!(0)),
            (&ASSET, "size_bytes", json!(MAX_FILE_BYTES)),
            (&ASSET, "rotation", json!(270)),
            (&ASSET, "taken_offset_min", json!(-720)),
            (&ASSET, "gps_lat", json!(-90)),
            (&ASSET, "gps_lon", json!(180.0)),
            (&ASSET, "mode", json!("drive")),
            (&ASSET, "taken_local", json!("2026-11-28T21:30:00.000000")),
            (&THUMBNAIL_PACK, "min_taken_local", json!("2026-11-28T21:30:00")),
            (&ASSET, "folder_id", json!("folder_1")),
            (&ASSET, "folder_id", json!("")),
            (&BLOB, "key_epoch", json!(1)),
            (&DEVICE, "telegram_auth_hash", json!(i64::MIN)),
            (&FOLDER, "deleted_at", json!("9999-12-31T00:00:00+00:00")),
            (&FOLDER, "name", json!("n".repeat(MAX_TEXT_CHARS))),
        ];
        for (tracked, field, value) in accepted {
            assert!(from_wire(tracked, field, &value).is_ok(), "{field} {value}");
        }
        let refused = [
            (&ASSET, "size_bytes", json!(-1)),
            (&ASSET, "size_bytes", json!(i64::MAX)),
            (&ASSET, "size_bytes", json!(u64::MAX)),
            (&ASSET, "width", json!(-4)),
            (&ASSET, "duration_ms", json!(i64::MAX)),
            (&ASSET, "motion_video_bytes", json!(-1)),
            (&ASSET, "taken_offset_min", json!(100_000)),
            (&ASSET, "rotation", json!(45)),
            (&ASSET, "gps_lat", json!(90.5)),
            (&ASSET, "gps_lon", json!(-181)),
            (&ASSET, "mode", json!("elsewhere")),
            (&ASSET, "taken_local", json!("some day")),
            (&ASSET, "taken_local", json!("2026-13-01T00:00:00")),
            (&ASSET, "taken_local", json!("2026-11-28 ñ")),
            (&ASSET, "folder_id", json!("../folder")),
            (&ASSET, "replaced_by", json!("a/b")),
            (&BLOB, "asset_id", json!("..")),
            (&BLOB, "key_epoch", json!(-1)),
            (&BLOB, "format_version", json!(0)),
            (&BLOB, "size_bytes", json!(i64::MIN)),
            (&THUMBNAIL_PACK, "entry_count", json!(-1)),
            (&FOLDER, "deleted_at", json!("0000-01-01T00:00:00+00:00")),
            (&FOLDER, "name", json!("n".repeat(MAX_TEXT_CHARS + 1))),
        ];
        for (tracked, field, value) in refused {
            assert!(from_wire(tracked, field, &value).is_err(), "{field} {value}");
        }
    }

    #[test]
    fn a_kind_of_a_newer_version_is_kept_as_it_came() {
        for (tracked, field) in [
            (&ASSET, "kind"),
            (&ASSET, "media_subtype"),
            (&ASSET, "placement"),
            (&ASSET, "taken_source"),
            (&BLOB, "kind"),
            (&BLOB, "encryption_mode"),
        ] {
            assert_eq!(
                from_wire(tracked, field, &json!("hologram_2")),
                Ok(SqlValue::Text("hologram_2".into()))
            );
            for malformed in ["", "a b", "a\u{1b}[2J", &"x".repeat(33)] {
                assert!(from_wire(tracked, field, &json!(malformed)).is_err(), "{field}");
            }
        }
    }

    #[test]
    fn parts_are_bounded() {
        let part = |index: usize, channel: Value, message: Value, size: i64| json!({"index": index, "channel_id": channel, "message_id": message, "size_bytes": size});
        assert!(parts_from_wire("b", &json!([part(0, json!("-1001"), json!("7"), 0)])).is_ok());
        for bad in [
            part(0, json!("me"), json!(7), 1),
            part(0, json!(-1001), json!(0), 1),
            part(0, json!(-1001), json!(-7), 1),
            part(0, json!(-1001), json!(i64::from(i32::MAX) + 1), 1),
            part(0, json!(-1001), json!("abc"), 1),
            part(0, json!(-1001), json!(7), -1),
            part(0, json!(-1001), json!(7), i64::MAX),
        ] {
            assert!(parts_from_wire("b", &json!([bad.clone()])).is_err(), "{bad}");
        }
        let many: Vec<Value> = (0..=MAX_BLOB_PARTS)
            .map(|index| part(index, json!(-1001), json!(index + 1), 1))
            .collect();
        assert!(parts_from_wire("b", &Value::Array(many.clone())).is_err());
        assert!(parts_from_wire("b", &Value::Array(many[..MAX_BLOB_PARTS].to_vec())).is_ok());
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
        let back = parts_from_wire(
            "blob_1",
            &json!([{"index": 0, "channel_id": -5, "message_id": 4, "size_bytes": 5}]),
        )
        .unwrap();
        assert_eq!(back[0].channel_id, SqlValue::Text("-5".into()));
        assert!(
            parts_from_wire(
                "b",
                &json!([{"index": 1, "channel_id": 1, "message_id": 1, "size_bytes": 1}])
            )
            .is_err()
        );
        assert!(parts_from_wire("b", &json!({})).is_err());
    }

    #[test]
    fn composite_keys_split_with_labels_keeping_colons() {
        assert_eq!(
            split_composite_key(&ASSET_SOURCE, "asset_1:dev_phone:phone_folder:WhatsApp: Images").unwrap(),
            vec!["asset_1", "dev_phone", "phone_folder", "WhatsApp: Images"]
        );
        assert_eq!(
            split_composite_key(&ASSET_SOURCE, "asset_1:dev:upload:").unwrap()[3],
            ""
        );
        assert!(split_composite_key(&ASSET_SOURCE, "asset_1::upload:").is_err());
        assert!(split_composite_key(&ALBUM_ITEM, "album_1:").is_err());
        assert!(split_composite_key(&FOLDER, "x").is_err());
        assert_eq!(
            split_album_item_key("a:b:c").unwrap(),
            ("a".to_owned(), "b:c".to_owned())
        );
        assert!(split_album_item_key("a").is_err());
    }

    #[test]
    fn pack_asset_ids_are_sorted_unique_on_the_wire_and_bounded_from_it() {
        assert_eq!(
            asset_ids_to_wire(vec![Some("b"), None, Some("a"), Some("b"), Some("")]),
            json!(["a", "b"])
        );
        assert_eq!(
            asset_ids_from_wire("p", &json!(["x", "x", "y"])).unwrap(),
            vec!["x", "y"]
        );
        assert!(asset_ids_from_wire("p", &json!([""])).is_err());
        assert!(asset_ids_from_wire("p", &json!(["../x"])).is_err());
        assert!(asset_ids_from_wire("p", &json!("x")).is_err());
    }

    #[test]
    fn int_text_parsing() {
        assert_eq!(parse_int_text(" -12 "), Some(-12));
        assert_eq!(parse_int_text("1_000"), Some(1000));
        assert_eq!(parse_int_text("1.5"), None);
        assert_eq!(parse_int_text("_1"), None);
        assert_eq!(float_repr(1.0), "1.0");
    }
}
