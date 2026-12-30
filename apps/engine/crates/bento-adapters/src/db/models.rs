//! One row struct per SQLite table of the catalog.
//!
//! Each model knows its table, primary key and column order (`COLUMNS`), reads itself from a row by position
//! (`from_row_at`, so joins can select several models side by side) and writes itself as a list of column values
//! (`to_values`). Values use the catalog encodings earlier Bento versions wrote, so a database written by either
//! side reads the same on the other:
//!
//! - `DateTime(timezone=True)` is TEXT `YYYY-MM-DD HH:MM:SS.ffffff` in UTC (no offset), see [`format_datetime`].
//! - `Boolean` is INTEGER 0/1.
//! - `JSON` is TEXT written in `json.dumps` form (`", "` and `": "` separators, ASCII-escaped).

use std::fmt::Write as _;

use chrono::{DateTime, FixedOffset, NaiveDate, NaiveDateTime, NaiveTime, TimeZone, Utc};
use rusqlite::types::{Value, ValueRef};
use rusqlite::{Connection, Row};
use serde_json::Value as JsonValue;

use bento_domain::spaces::PERSONAL_SPACE_ID;

/// Column values of one row, in column order.
pub type ModelValues = Vec<(&'static str, Value)>;

/// The catalog's `DATETIME` storage format.
pub const DATETIME_FORMAT: &str = "%Y-%m-%d %H:%M:%S%.6f";

/// A UTC instant in the catalog format (`2026-01-01 12:00:00.000000`).
pub fn format_datetime(value: &DateTime<Utc>) -> String {
    value.naive_utc().format(DATETIME_FORMAT).to_string()
}

/// Parse a stored datetime. Accepts the catalog format (with or without microseconds), `CURRENT_TIMESTAMP`
/// values, an ISO `T` separator, a date alone, and an optional `Z`/`±HH:MM` suffix (converted to UTC).
pub fn parse_datetime(text: &str) -> Option<DateTime<Utc>> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Ok(parsed) = DateTime::parse_from_rfc3339(trimmed) {
        return Some(parsed.with_timezone(&Utc));
    }
    let (body, offset) = split_offset(trimmed);
    let body = body.replacen('T', " ", 1);
    let naive = ["%Y-%m-%d %H:%M:%S%.f", "%Y-%m-%d %H:%M:%S", "%Y-%m-%d %H:%M"]
        .iter()
        .find_map(|format| NaiveDateTime::parse_from_str(&body, format).ok())
        .or_else(|| {
            NaiveDate::parse_from_str(&body, "%Y-%m-%d")
                .ok()
                .map(|date| date.and_time(NaiveTime::MIN))
        })?;
    match offset {
        Some(offset) => offset
            .from_local_datetime(&naive)
            .single()
            .map(|value| value.with_timezone(&Utc)),
        None => Some(Utc.from_utc_datetime(&naive)),
    }
}

fn split_offset(text: &str) -> (&str, Option<FixedOffset>) {
    if let Some(body) = text.strip_suffix('Z') {
        return (body, FixedOffset::east_opt(0));
    }
    // An offset can only follow the time part (`YYYY-MM-DD HH:MM...`), never the date's dashes.
    if text.len() > 19 {
        let tail_start = text.len() - 6;
        if let Some(tail) = text.get(tail_start..) {
            let bytes = tail.as_bytes();
            if (bytes[0] == b'+' || bytes[0] == b'-') && bytes[3] == b':' {
                let sign = if bytes[0] == b'-' { -1 } else { 1 };
                let hours: i32 = tail[1..3].parse().unwrap_or(0);
                let minutes: i32 = tail[4..6].parse().unwrap_or(0);
                return (
                    &text[..tail_start],
                    FixedOffset::east_opt(sign * (hours * 3600 + minutes * 60)),
                );
            }
        }
    }
    (text, None)
}

/// How JSON text is formatted (separators, ASCII escaping, key order).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct JsonDumpStyle {
    pub item_separator: &'static str,
    pub key_separator: &'static str,
    pub ensure_ascii: bool,
    pub sort_keys: bool,
}

impl JsonDumpStyle {
    /// `json.dumps(value)` form: what the catalog's JSON columns hold.
    pub const DEFAULT: JsonDumpStyle = JsonDumpStyle {
        item_separator: ", ",
        key_separator: ": ",
        ensure_ascii: true,
        sort_keys: false,
    };
    /// `json.dumps(value, separators=(",", ":"))`.
    pub const COMPACT: JsonDumpStyle = JsonDumpStyle {
        item_separator: ",",
        key_separator: ":",
        ensure_ascii: true,
        sort_keys: false,
    };
    /// `json.dumps(value, ensure_ascii=False, sort_keys=True)` (the manifest journal).
    pub const JOURNAL: JsonDumpStyle = JsonDumpStyle {
        item_separator: ", ",
        key_separator: ": ",
        ensure_ascii: false,
        sort_keys: true,
    };
}

/// Serialize `value` byte-for-byte in `json.dumps` form with `style`.
pub fn dump_json(value: &JsonValue, style: JsonDumpStyle) -> String {
    let mut out = String::new();
    write_json_value(value, style, &mut out);
    out
}

fn write_json_value(value: &JsonValue, style: JsonDumpStyle, out: &mut String) {
    match value {
        JsonValue::Null => out.push_str("null"),
        JsonValue::Bool(true) => out.push_str("true"),
        JsonValue::Bool(false) => out.push_str("false"),
        JsonValue::Number(number) => out.push_str(&json_number_text(number)),
        JsonValue::String(text) => write_json_str(text, style.ensure_ascii, out),
        JsonValue::Array(items) => {
            out.push('[');
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    out.push_str(style.item_separator);
                }
                write_json_value(item, style, out);
            }
            out.push(']');
        }
        JsonValue::Object(map) => {
            out.push('{');
            let mut entries: Vec<(&String, &JsonValue)> = map.iter().collect();
            if style.sort_keys {
                entries.sort_by(|left, right| left.0.cmp(right.0));
            }
            for (index, (key, item)) in entries.into_iter().enumerate() {
                if index > 0 {
                    out.push_str(style.item_separator);
                }
                write_json_str(key, style.ensure_ascii, out);
                out.push_str(style.key_separator);
                write_json_value(item, style, out);
            }
            out.push('}');
        }
    }
}

fn json_number_text(number: &serde_json::Number) -> String {
    if let Some(value) = number.as_i64() {
        return value.to_string();
    }
    if let Some(value) = number.as_u64() {
        return value.to_string();
    }
    let value = number.as_f64().unwrap_or(0.0);
    if value.is_finite() && value.fract() == 0.0 && value.abs() < 1e16 {
        return format!("{value:.1}");
    }
    let text = number.to_string();
    // Float text writes exponents with an explicit sign (`1e+16`).
    match text.split_once('e') {
        Some((mantissa, exponent)) if !exponent.starts_with('-') && !exponent.starts_with('+') => {
            format!("{mantissa}e+{exponent}")
        }
        _ => text,
    }
}

fn write_json_str(text: &str, ensure_ascii: bool, out: &mut String) {
    out.push('"');
    for character in text.chars() {
        match character {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{08}' => out.push_str("\\b"),
            '\u{0c}' => out.push_str("\\f"),
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c if ensure_ascii && !(' '..='~').contains(&c) => {
                let mut units = [0u16; 2];
                for unit in c.encode_utf16(&mut units) {
                    let _ = write!(out, "\\u{:04x}", unit);
                }
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

/// A Rust value stored in one SQLite column with the catalog encoding of its type.
pub trait SqlColumn: Sized {
    fn to_value(&self) -> Value;
    fn from_value_ref(value: ValueRef<'_>) -> Result<Self, String>;
}

fn text_of(value: ValueRef<'_>) -> Result<String, String> {
    match value {
        ValueRef::Text(bytes) => String::from_utf8(bytes.to_vec()).map_err(|error| error.to_string()),
        ValueRef::Integer(number) => Ok(number.to_string()),
        ValueRef::Real(number) => Ok(number.to_string()),
        ValueRef::Blob(bytes) => String::from_utf8(bytes.to_vec()).map_err(|error| error.to_string()),
        ValueRef::Null => Err("unexpected NULL".to_owned()),
    }
}

impl SqlColumn for String {
    fn to_value(&self) -> Value {
        Value::Text(self.clone())
    }
    fn from_value_ref(value: ValueRef<'_>) -> Result<Self, String> {
        text_of(value)
    }
}

impl SqlColumn for i64 {
    fn to_value(&self) -> Value {
        Value::Integer(*self)
    }
    fn from_value_ref(value: ValueRef<'_>) -> Result<Self, String> {
        match value {
            ValueRef::Integer(number) => Ok(number),
            ValueRef::Real(number) => Ok(number as i64),
            ValueRef::Text(bytes) => std::str::from_utf8(bytes)
                .map_err(|error| error.to_string())?
                .trim()
                .parse()
                .map_err(|error: std::num::ParseIntError| error.to_string()),
            ValueRef::Null => Err("unexpected NULL".to_owned()),
            ValueRef::Blob(_) => Err("expected an integer, found a blob".to_owned()),
        }
    }
}

impl SqlColumn for f64 {
    fn to_value(&self) -> Value {
        Value::Real(*self)
    }
    fn from_value_ref(value: ValueRef<'_>) -> Result<Self, String> {
        match value {
            ValueRef::Real(number) => Ok(number),
            ValueRef::Integer(number) => Ok(number as f64),
            ValueRef::Text(bytes) => std::str::from_utf8(bytes)
                .map_err(|error| error.to_string())?
                .trim()
                .parse()
                .map_err(|error: std::num::ParseFloatError| error.to_string()),
            ValueRef::Null => Err("unexpected NULL".to_owned()),
            ValueRef::Blob(_) => Err("expected a number, found a blob".to_owned()),
        }
    }
}

impl SqlColumn for bool {
    fn to_value(&self) -> Value {
        Value::Integer(i64::from(*self))
    }
    fn from_value_ref(value: ValueRef<'_>) -> Result<Self, String> {
        match value {
            ValueRef::Integer(number) => Ok(number != 0),
            ValueRef::Real(number) => Ok(number != 0.0),
            ValueRef::Text(bytes) => {
                let text = std::str::from_utf8(bytes).map_err(|error| error.to_string())?;
                Ok(matches!(text.trim().to_ascii_lowercase().as_str(), "1" | "true"))
            }
            ValueRef::Null => Err("unexpected NULL".to_owned()),
            ValueRef::Blob(_) => Err("expected a boolean, found a blob".to_owned()),
        }
    }
}

impl SqlColumn for DateTime<Utc> {
    fn to_value(&self) -> Value {
        Value::Text(format_datetime(self))
    }
    fn from_value_ref(value: ValueRef<'_>) -> Result<Self, String> {
        let text = text_of(value)?;
        parse_datetime(&text).ok_or_else(|| format!("invalid datetime {text:?}"))
    }
}

impl SqlColumn for Vec<u8> {
    fn to_value(&self) -> Value {
        Value::Blob(self.clone())
    }
    fn from_value_ref(value: ValueRef<'_>) -> Result<Self, String> {
        match value {
            ValueRef::Blob(bytes) | ValueRef::Text(bytes) => Ok(bytes.to_vec()),
            ValueRef::Null => Err("unexpected NULL".to_owned()),
            _ => Err("expected a blob".to_owned()),
        }
    }
}

impl SqlColumn for JsonValue {
    fn to_value(&self) -> Value {
        Value::Text(dump_json(self, JsonDumpStyle::DEFAULT))
    }
    fn from_value_ref(value: ValueRef<'_>) -> Result<Self, String> {
        match value {
            ValueRef::Null => Ok(JsonValue::Null),
            other => {
                let text = text_of(other)?;
                serde_json::from_str(&text).map_err(|error| error.to_string())
            }
        }
    }
}

impl<T: SqlColumn> SqlColumn for Option<T> {
    fn to_value(&self) -> Value {
        match self {
            Some(value) => value.to_value(),
            None => Value::Null,
        }
    }
    fn from_value_ref(value: ValueRef<'_>) -> Result<Self, String> {
        match value {
            ValueRef::Null => Ok(None),
            other => T::from_value_ref(other).map(Some),
        }
    }
}

/// Read column `index` of `row` as `T`.
pub fn read_column<T: SqlColumn>(row: &Row<'_>, index: usize) -> rusqlite::Result<T> {
    let value = row.get_ref(index)?;
    let data_type = value.data_type();
    T::from_value_ref(value).map_err(|message| {
        rusqlite::Error::FromSqlConversionFailure(index, data_type, Box::new(InvalidStoredValue(message)))
    })
}

#[derive(Debug)]
struct InvalidStoredValue(String);

impl std::fmt::Display for InvalidStoredValue {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl std::error::Error for InvalidStoredValue {}

/// Quote an SQL identifier (`"key"`).
pub fn quote_ident(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

/// A table row struct.
pub trait Model: Sized {
    const TABLE: &'static str;
    const PRIMARY_KEY: &'static [&'static str];
    const COLUMNS: &'static [&'static str];

    fn from_row_at(row: &Row<'_>, offset: usize) -> rusqlite::Result<Self>;
    fn to_values(&self) -> ModelValues;

    fn from_row(row: &Row<'_>) -> rusqlite::Result<Self> {
        Self::from_row_at(row, 0)
    }

    /// `alias."c1", alias."c2", ...` in `COLUMNS` order.
    fn select_columns(alias: &str) -> String {
        Self::COLUMNS
            .iter()
            .map(|column| format!("{alias}.{}", quote_ident(column)))
            .collect::<Vec<_>>()
            .join(", ")
    }

    /// `SELECT <every column> FROM <table>` (the table name is its own alias).
    fn select_sql() -> String {
        format!("SELECT {} FROM {}", Self::select_columns(Self::TABLE), Self::TABLE)
    }

    /// Values of every column except `skipped` (columns the mapper leaves unset, so `merge` keeps them).
    fn values_without(&self, skipped: &[&str]) -> ModelValues {
        self.to_values()
            .into_iter()
            .filter(|(column, _)| !skipped.contains(column))
            .collect()
    }

    /// The primary key values of this row, in `PRIMARY_KEY` order.
    fn key_values(&self) -> Vec<Value> {
        let values = self.to_values();
        Self::PRIMARY_KEY
            .iter()
            .map(|key| {
                values
                    .iter()
                    .find(|(column, _)| column == key)
                    .map(|(_, value)| value.clone())
                    .unwrap_or(Value::Null)
            })
            .collect()
    }
}

/// Run `sql` and read every row as `M` (columns selected with `M::select_columns`).
pub fn query_models<M: Model>(conn: &Connection, sql: &str, params: &[Value]) -> rusqlite::Result<Vec<M>> {
    let mut statement = conn.prepare(sql)?;
    let rows = statement.query_map(rusqlite::params_from_iter(params.iter()), |row| M::from_row(row))?;
    rows.collect()
}

/// The first row of `sql` as `M`, if any.
pub fn query_model<M: Model>(conn: &Connection, sql: &str, params: &[Value]) -> rusqlite::Result<Option<M>> {
    let mut statement = conn.prepare(sql)?;
    let mut rows = statement.query(rusqlite::params_from_iter(params.iter()))?;
    match rows.next()? {
        Some(row) => Ok(Some(M::from_row(row)?)),
        None => Ok(None),
    }
}

/// `session.get(Model, key)`: the row with this primary key.
pub fn get_model<M: Model>(conn: &Connection, key: &[Value]) -> rusqlite::Result<Option<M>> {
    let condition = M::PRIMARY_KEY
        .iter()
        .map(|column| format!("{}.{} = ?", M::TABLE, quote_ident(column)))
        .collect::<Vec<_>>()
        .join(" AND ");
    query_model(conn, &format!("{} WHERE {condition}", M::select_sql()), key)
}

macro_rules! model {
    (@col $field:ident) => { stringify!($field) };
    (@col $field:ident $col:literal) => { $col };
    (
        $(#[$meta:meta])*
        pub struct $name:ident in $table:literal, primary_key [$($pk:literal),+ $(,)?] {
            $( $(#[$fmeta:meta])* $field:ident $(@ $col:literal)? : $ty:ty ),+ $(,)?
        }
    ) => {
        $(#[$meta])*
        #[derive(Debug, Clone, PartialEq)]
        pub struct $name {
            $( $(#[$fmeta])* pub $field: $ty, )+
        }

        impl Model for $name {
            const TABLE: &'static str = $table;
            const PRIMARY_KEY: &'static [&'static str] = &[$($pk),+];
            const COLUMNS: &'static [&'static str] = &[$( model!(@col $field $($col)?) ),+];

            #[allow(unused_assignments)]
            fn from_row_at(row: &Row<'_>, offset: usize) -> rusqlite::Result<Self> {
                let mut index = offset;
                Ok(Self {
                    $( $field: {
                        let value = read_column::<$ty>(row, index)?;
                        index += 1;
                        value
                    }, )+
                })
            }

            fn to_values(&self) -> ModelValues {
                vec![ $( (model!(@col $field $($col)?), SqlColumn::to_value(&self.$field)) ),+ ]
            }
        }
    };
}

model! {
    pub struct FolderModel in "folders", primary_key ["id"] {
        id: String,
        name: String,
        parent_id: Option<String>,
        created_at: DateTime<Utc>,
        updated_at: DateTime<Utc>,
        deleted_at: Option<DateTime<Utc>>,
        space_id: String,
        /// Telegram user who added it to a shared space; always null in the personal space.
        added_by_user_id: Option<i64>,
        deleted_by_user_id: Option<i64>,
        /// Device-local pin order (0016); NULL when the folder is not pinned.
        pin_position: Option<f64>,
    }
}

model! {
    pub struct AssetModel in "assets", primary_key ["id"] {
        id: String,
        kind: String,
        mode: String,
        folder_id: Option<String>,
        filename: String,
        original_filename: String,
        mime_type: String,
        size_bytes: i64,
        sha256: String,
        taken_at: Option<DateTime<Utc>>,
        exif_json @ "exif": Option<JsonValue>,
        processing_state: String,
        favorite: bool,
        created_at: DateTime<Utc>,
        updated_at: DateTime<Utc>,
        deleted_at: Option<DateTime<Utc>>,
        /// Device-local provenance (`AssetOrigin`), not synced; NULL for assets that arrived from another device.
        origin: Option<String>,
        taken_offset_min: Option<i64>,
        taken_local: Option<String>,
        taken_source: Option<String>,
        width: Option<i64>,
        height: Option<i64>,
        duration_ms: Option<i64>,
        gps_lat: Option<f64>,
        gps_lon: Option<f64>,
        camera_make: Option<String>,
        camera_model: Option<String>,
        media_subtype: Option<String>,
        motion_video_bytes: Option<i64>,
        thumbhash: Option<String>,
        placement: String,
        rotation: i64,
        replaced_by: Option<String>,
        space_id: String,
        added_by_user_id: Option<i64>,
        deleted_by_user_id: Option<i64>,
    }
}

model! {
    /// Where an asset came from, per device (synced). `label` is '' when there is none (key column).
    pub struct AssetSourceModel in "asset_sources", primary_key ["asset_id", "device_id", "kind", "label"] {
        asset_id: String,
        device_id: String,
        kind: String,
        label: String,
        bucket_kind: Option<String>,
        added_at: DateTime<Utc>,
    }
}

model! {
    pub struct AlbumModel in "albums", primary_key ["id"] {
        id: String,
        title: String,
        created_at: DateTime<Utc>,
        updated_at: DateTime<Utc>,
        deleted_at: Option<DateTime<Utc>>,
        /// Device-local (not a synced `album` field).
        cover_asset_id: Option<String>,
        space_id: String,
        added_by_user_id: Option<i64>,
        deleted_by_user_id: Option<i64>,
    }
}

model! {
    /// A person found in photos: the synced `person` entity (personal space only).
    pub struct PersonModel in "people", primary_key ["id"] {
        id: String,
        name: Option<String>,
        hidden: bool,
        merged_into: Option<String>,
        created_at: DateTime<Utc>,
        updated_at: DateTime<Utc>,
        deleted_at: Option<DateTime<Utc>>,
    }
}

model! {
    pub struct AlbumAssetModel in "album_assets", primary_key ["album_id", "asset_id"] {
        album_id: String,
        asset_id: String,
        created_at: DateTime<Utc>,
    }
}

model! {
    pub struct BlobRefModel in "blob_refs", primary_key ["id"] {
        id: String,
        asset_id: Option<String>,
        backend: String,
        kind: String,
        object_key: String,
        size_bytes: i64,
        sha256: Option<String>,
        chat_id: Option<String>,
        message_id: Option<String>,
        file_id: Option<String>,
        file_unique_id: Option<String>,
        encryption_mode: String,
        encryption_key_id: Option<String>,
        encryption_nonce: Option<String>,
        encryption_tag: Option<String>,
        created_at: DateTime<Utc>,
        key_epoch: Option<i64>,
        format_version: i64,
        /// b64url SHA-256 of the 36-byte blob v2 header; binds the remote ciphertext to this ref.
        cipher_header_sha256: Option<String>,
        remote_deleted_at: Option<DateTime<Utc>>,
        /// Space whose keyring encrypts the blob (the asset's space).
        space_id: String,
    }
}

model! {
    pub struct BlobPartModel in "blob_parts", primary_key ["blob_ref_id", "part_index"] {
        blob_ref_id: String,
        part_index: i64,
        channel_id: String,
        message_id: String,
        size_bytes: i64,
    }
}

model! {
    pub struct ThumbnailModel in "thumbnails", primary_key ["id"] {
        id: String,
        asset_id: String,
        blob_ref_id: Option<String>,
        width: Option<i64>,
        height: Option<i64>,
        created_at: DateTime<Utc>,
    }
}

model! {
    pub struct ThumbnailPackModel in "thumbnail_packs", primary_key ["id"] {
        id: String,
        blob_ref_id: Option<String>,
        min_taken_local: Option<String>,
        max_taken_local: Option<String>,
        entry_count: i64,
        created_at: DateTime<Utc>,
        deleted_at: Option<DateTime<Utc>>,
        space_id: String,
    }
}

model! {
    pub struct ThumbnailPackEntryModel in "thumbnail_pack_entries", primary_key ["pack_id", "asset_id"] {
        pack_id: String,
        asset_id: String,
        width: Option<i64>,
        height: Option<i64>,
        format: Option<String>,
        payload_offset: Option<i64>,
        byte_offset: Option<i64>,
        byte_length: Option<i64>,
    }
}

model! {
    pub struct AssetTextModel in "asset_text", primary_key ["id"] {
        id: String,
        asset_id: String,
        source: String,
        text: String,
        language: Option<String>,
        created_at: DateTime<Utc>,
        updated_at: DateTime<Utc>,
    }
}

model! {
    /// Device-local marker recording that OCR completed on this device (even with 0 blocks); never synced.
    pub struct AssetOCRCheckModel in "asset_ocr_checks", primary_key ["asset_id"] {
        asset_id: String,
        checked_at: DateTime<Utc>,
    }
}

/// `space_id` for writers that predate embedding spaces and only pass `provider`/`dimensions`.
pub fn legacy_space_default(provider: &str, dimensions: i64) -> String {
    bento_domain::smart_search::legacy_space_id(provider, dimensions)
}

model! {
    pub struct AssetEmbeddingModel in "asset_embeddings", primary_key ["id"] {
        id: String,
        asset_id: String,
        provider: String,
        vector_ref: String,
        dimensions: i64,
        created_at: DateTime<Utc>,
        /// Embedding space of the vector (`domain.smart_search`); rows from before 0009 are
        /// `legacy:<provider>/<dims>` (see [`legacy_space_default`]).
        space_id: String,
    }
}

model! {
    /// One vector per text window (`chunk_pages`), keyed by space. `vector` is little-endian float32,
    /// L2-normalised to the space's dims. Device-local: synced vectors travel in `asset_index.embedding`.
    pub struct AssetEmbeddingChunkModel in "asset_embedding_chunks", primary_key ["space_id", "asset_id", "chunk_no"] {
        space_id: String,
        asset_id: String,
        chunk_no: i64,
        page: Option<i64>,
        vector: Vec<u8>,
        created_at: DateTime<Utc>,
    }
}

model! {
    /// Managed embedding spaces (blue/green re-indexing). `state` is `building | active | retired`; the partial
    /// unique index keeps at most one `active` row. `modalities` is a sorted JSON list such as `["text"]`.
    pub struct EmbeddingSpaceModel in "embedding_spaces", primary_key ["id"] {
        id: String,
        model_id: String,
        revision: String,
        dims: i64,
        modalities: JsonValue,
        state: String,
        created_at: DateTime<Utc>,
        activated_at: Option<DateTime<Utc>>,
    }
}

model! {
    /// Download/verification progress per model file. Device-local; never carries paths or URLs.
    pub struct ModelInstallModel in "model_installs", primary_key ["model_id", "revision", "file"] {
        model_id: String,
        revision: String,
        file: String,
        bytes_total: i64,
        bytes_done: i64,
        sha256: String,
        state: String,
        error_code: Option<String>,
        updated_at: DateTime<Utc>,
    }
}

model! {
    /// The persisted `SmartSearchStatus` (single row, `id = 1`, seeded `off`). Runtime state; device-local.
    pub struct SmartSearchStatusModel in "smart_search_status", primary_key ["id"] {
        id: i64,
        state: String,
        space_id: Option<String>,
        bytes_done: i64,
        bytes_total: i64,
        waiting_network: bool,
        indexed_done: i64,
        indexed_total: i64,
        error_code: Option<String>,
        failed_step: Option<String>,
        was_ready: bool,
        updated_at: DateTime<Utc>,
    }
}

model! {
    pub struct PDFPageModel in "pdf_pages", primary_key ["id"] {
        id: String,
        asset_id: String,
        page_number: i64,
        text: Option<String>,
        created_at: DateTime<Utc>,
    }
}

model! {
    pub struct OCRBlockModel in "ocr_blocks", primary_key ["id"] {
        id: String,
        asset_id: String,
        page_number: Option<i64>,
        text: String,
        confidence: Option<f64>,
        created_at: DateTime<Utc>,
    }
}

model! {
    pub struct JobModel in "jobs", primary_key ["id"] {
        id: String,
        type_ @ "type": String,
        status: String,
        priority: i64,
        payload_json @ "payload": JsonValue,
        attempts: i64,
        max_attempts: i64,
        abandoned: i64,
        asset_id: Option<String>,
        locked_by: Option<String>,
        locked_at: Option<DateTime<Utc>>,
        run_after: Option<DateTime<Utc>>,
        error: Option<String>,
        created_at: DateTime<Utc>,
        updated_at: DateTime<Utc>,
    }
}

model! {
    pub struct ManifestEventModel in "manifest_events", primary_key ["id"] {
        id: String,
        type_ @ "type": String,
        entity_type: String,
        entity_id: String,
        payload_json @ "payload": JsonValue,
        created_at: DateTime<Utc>,
    }
}

model! {
    pub struct SettingModel in "settings", primary_key ["key"] {
        key: String,
        value: String,
        updated_at: DateTime<Utc>,
    }
}

model! {
    pub struct SettingsMetaModel in "settings_meta", primary_key ["id"] {
        id: i64,
        revision: i64,
        updated_at: DateTime<Utc>,
    }
}

model! {
    pub struct SettingSecretReferenceModel in "setting_secret_references", primary_key ["key"] {
        key: String,
        reference: Option<String>,
        configured: bool,
        updated_at: DateTime<Utc>,
    }
}

model! {
    /// `seq` is `INTEGER PRIMARY KEY AUTOINCREMENT`: insert without it (see [`SyncOutboxModel::insert_values`]).
    pub struct SyncOutboxModel in "sync_outbox", primary_key ["seq"] {
        seq: i64,
        op_id: String,
        hlc: String,
        entity: String,
        entity_id: String,
        kind: String,
        fields_json @ "fields": JsonValue,
        size_bytes: i64,
        created_at: DateTime<Utc>,
        /// The space whose Sync log publishes the op.
        space_id: String,
    }
}

impl SyncOutboxModel {
    /// Column values for an INSERT that lets SQLite assign `seq`.
    pub fn insert_values(&self) -> ModelValues {
        self.values_without(&["seq"])
    }
}

model! {
    pub struct SyncFieldClockModel in "sync_field_clocks", primary_key ["space_id", "entity", "entity_id", "field"] {
        space_id: String,
        entity: String,
        entity_id: String,
        field: String,
        hlc: String,
    }
}

model! {
    pub struct SyncPurgedModel in "sync_purged", primary_key ["space_id", "entity", "entity_id"] {
        space_id: String,
        entity: String,
        entity_id: String,
        hlc: String,
        purged_at: DateTime<Utc>,
    }
}

model! {
    pub struct SyncAppliedBatchModel in "sync_applied_batches", primary_key ["space_id", "batch_id"] {
        space_id: String,
        batch_id: String,
        message_id: i64,
        applied_at: DateTime<Utc>,
    }
}

model! {
    /// Device-wide sync and device state; per-space keys live in `space_sync_state` (`domain.sync_state`).
    pub struct SyncStateModel in "sync_state", primary_key ["key"] {
        key: String,
        value: String,
        updated_at: DateTime<Utc>,
    }
}

model! {
    /// Sync state of one space: cursor, epoch floor, bootstrap, vault layout, keyring revision, ...
    pub struct SpaceSyncStateModel in "space_sync_state", primary_key ["space_id", "key"] {
        space_id: String,
        key: String,
        value: String,
        updated_at: DateTime<Utc>,
    }
}

model! {
    /// Mounted spaces (contract `shared-spaces-contract.md` § 2). The `personal` row always exists.
    pub struct SpaceModel in "spaces", primary_key ["id"] {
        id: String,
        kind: String,
        name: Option<String>,
        color: Option<String>,
        role: String,
        owner_user_id: Option<i64>,
        files_channel_id: Option<i64>,
        sync_channel_id: Option<i64>,
        state: String,
        created_at: DateTime<Utc>,
        joined_at: Option<DateTime<Utc>>,
        ended_at: Option<DateTime<Utc>>,
        notify: bool,
        updated_at: DateTime<Utc>,
    }
}

model! {
    pub struct SpaceMemberModel in "space_members", primary_key ["space_id", "user_id"] {
        space_id: String,
        user_id: i64,
        name: String,
        username: Option<String>,
        role: String,
        sign_pub: String,
        box_pub: String,
        key_version: i64,
        added_at: DateTime<Utc>,
        removed_at: Option<DateTime<Utc>>,
        left_at: Option<DateTime<Utc>>,
        /// Device-local.
        verified_fingerprint: Option<String>,
        /// Device-local.
        avatar_checked_at: Option<DateTime<Utc>>,
    }
}

model! {
    /// Local view of the personal `space_invite` entity; the secret is in the key store (`space.invite.<id>`).
    pub struct SpaceInviteModel in "space_invites", primary_key ["id"] {
        id: String,
        space_id: String,
        created_at: DateTime<Utc>,
        expires_at: DateTime<Utc>,
        sync_link: Option<String>,
        files_link: Option<String>,
        state: String,
        approved_user_id: Option<i64>,
        completed_at: Option<DateTime<Utc>>,
    }
}

model! {
    /// Join requests of one invite (device-local, refreshed from Telegram).
    pub struct SpaceInviteRequestModel in "space_invite_requests", primary_key ["invite_id", "user_id"] {
        invite_id: String,
        user_id: i64,
        name: String,
        username: Option<String>,
        is_contact: bool,
        requested_at: DateTime<Utc>,
        state: String,
    }
}

model! {
    /// Joins this device started (device-local); the link secret and new member keys are in the key store.
    pub struct SpaceJoinModel in "space_joins", primary_key ["id"] {
        id: String,
        space_id: String,
        invite_id: String,
        name: String,
        color: Option<String>,
        owner_name: Option<String>,
        owner_user_id: Option<i64>,
        state: String,
        error_code: Option<String>,
        created_at: DateTime<Utc>,
        expires_at: DateTime<Utc>,
        updated_at: DateTime<Utc>,
    }
}

model! {
    /// What other members did per day (device-local), for "Novedades" and notifications.
    pub struct SpaceEventModel in "space_events", primary_key ["space_id", "user_id", "day", "kind"] {
        space_id: String,
        user_id: i64,
        day: String,
        kind: String,
        count: i64,
        last_at: DateTime<Utc>,
        sample_asset_ids: JsonValue,
    }
}

model! {
    pub struct DeviceModel in "devices", primary_key ["id"] {
        id: String,
        name: String,
        platform: String,
        public_key: String,
        telegram_auth_hash: Option<i64>,
        added_at: DateTime<Utc>,
        last_seen_at: Option<DateTime<Utc>>,
        removed_at: Option<DateTime<Utc>>,
        is_current: bool,
        /// Device-local: id of the device whose sync data first created this row here; NULL when created locally.
        introduced_by: Option<String>,
        first_seen_at: Option<DateTime<Utc>>,
        /// Device-local: when the person acknowledged a device first seen through sync.
        reviewed_at: Option<DateTime<Utc>>,
    }
}

model! {
    pub struct BackupSourceModel in "backup_sources", primary_key ["id"] {
        id: String,
        path: String,
        label: String,
        enabled: bool,
        created_at: DateTime<Utc>,
        updated_at: DateTime<Utc>,
        last_scan_at: Option<DateTime<Utc>>,
        error_code: Option<String>,
        kind: String,
        bucket_id: Option<String>,
        since_ms: Option<i64>,
        bucket_kind: Option<String>,
        one_shot: bool,
        /// Destination space of the backed-up files.
        space_id: String,
    }
}

model! {
    /// MediaStore buckets already shown to the person (drives `BackupSuggestion.is_new`). Device-local.
    pub struct BackupSeenBucketModel in "backup_seen_buckets", primary_key ["bucket_id"] {
        bucket_id: String,
        first_seen_at: Option<DateTime<Utc>>,
        acknowledged: bool,
    }
}

model! {
    /// Last MediaStore generation scanned per volume (incremental backup diff). Device-local.
    pub struct MediaStoreCursorModel in "media_store_cursor", primary_key ["volume"] {
        volume: String,
        generation: i64,
        updated_at: Option<DateTime<Utc>>,
    }
}

model! {
    pub struct BackupFileModel in "backup_files", primary_key ["source_id", "relative_path"] {
        source_id: String,
        relative_path: String,
        size_bytes: i64,
        mtime_ns: i64,
        sha256: Option<String>,
        asset_id: Option<String>,
        state: String,
        error_code: Option<String>,
        updated_at: DateTime<Utc>,
        source_key: Option<String>,
        space_id: Option<String>,
        pinned: bool,
    }
}

model! {
    pub struct UploadSessionModel in "upload_sessions", primary_key ["id"] {
        id: String,
        asset_id: Option<String>,
        blob_ref_id: Option<String>,
        source_path: String,
        blob_kind: String,
        epoch: i64,
        file_salt: Vec<u8>,
        nonce_prefix: Vec<u8>,
        segment_size: i64,
        plaintext_size: i64,
        ciphertext_size: i64,
        completed_parts: JsonValue,
        state: String,
        error_code: Option<String>,
        created_at: DateTime<Utc>,
        updated_at: DateTime<Utc>,
        /// Space whose keyring encrypts the upload.
        space_id: String,
    }
}

model! {
    pub struct CacheEntryModel in "cache_entries", primary_key ["blob_ref_id"] {
        blob_ref_id: String,
        path: String,
        size_bytes: i64,
        last_accessed_at: DateTime<Utc>,
        pinned: bool,
    }
}

model! {
    pub struct InboxItemModel in "inbox_items", primary_key ["message_id"] {
        message_id: i64,
        state: String,
        asset_id: Option<String>,
        error_code: Option<String>,
        created_at: DateTime<Utc>,
        updated_at: DateTime<Utc>,
    }
}

model! {
    /// Android fd imports (`api/android-endpoints.md` §4), kept across process restarts. Device-local.
    pub struct ContentImportModel in "content_imports", primary_key ["id"] {
        id: String,
        /// Process that runs it; another process's unfinished import lost its fds.
        owner: String,
        folder_id: Option<String>,
        album_id: Option<String>,
        created_at: DateTime<Utc>,
        finished_at: Option<DateTime<Utc>>,
        dismissed_at: Option<DateTime<Utc>>,
        space_id: String,
    }
}

model! {
    pub struct ContentImportItemModel in "content_import_items", primary_key ["import_id", "client_index"] {
        import_id: String,
        client_index: i64,
        status: String,
        asset_id: Option<String>,
        error_code: Option<String>,
    }
}

/// Default `space_id` of the space-scoped tables.
pub fn default_space_id() -> String {
    PERSONAL_SPACE_ID.to_string()
}

/// Primary key columns of every mapped table (change capture and generic upserts use it).
pub fn primary_key_of(table: &str) -> Option<&'static [&'static str]> {
    macro_rules! lookup {
        ($($model:ty),+ $(,)?) => {
            $( if table == <$model as Model>::TABLE { return Some(<$model as Model>::PRIMARY_KEY); } )+
        };
    }
    lookup!(
        FolderModel,
        AssetModel,
        AssetSourceModel,
        AlbumModel,
        PersonModel,
        AlbumAssetModel,
        BlobRefModel,
        BlobPartModel,
        ThumbnailModel,
        ThumbnailPackModel,
        ThumbnailPackEntryModel,
        AssetTextModel,
        AssetOCRCheckModel,
        AssetEmbeddingModel,
        AssetEmbeddingChunkModel,
        EmbeddingSpaceModel,
        ModelInstallModel,
        SmartSearchStatusModel,
        PDFPageModel,
        OCRBlockModel,
        JobModel,
        ManifestEventModel,
        SettingModel,
        SettingsMetaModel,
        SettingSecretReferenceModel,
        SyncOutboxModel,
        SyncFieldClockModel,
        SyncPurgedModel,
        SyncAppliedBatchModel,
        SyncStateModel,
        SpaceSyncStateModel,
        SpaceModel,
        SpaceMemberModel,
        SpaceInviteModel,
        SpaceInviteRequestModel,
        SpaceJoinModel,
        SpaceEventModel,
        DeviceModel,
        BackupSourceModel,
        BackupSeenBucketModel,
        MediaStoreCursorModel,
        BackupFileModel,
        UploadSessionModel,
        CacheEntryModel,
        InboxItemModel,
        ContentImportModel,
        ContentImportItemModel,
    );
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn datetimes_use_the_catalog_format_and_parse_back() {
        let value = Utc.with_ymd_and_hms(2026, 1, 1, 12, 0, 0).unwrap();
        assert_eq!(format_datetime(&value), "2026-01-01 12:00:00.000000");
        assert_eq!(parse_datetime("2026-01-01 12:00:00.000000"), Some(value));
        assert_eq!(parse_datetime("2026-01-01 12:00:00"), Some(value));
        assert_eq!(parse_datetime("2026-01-01T12:00:00"), Some(value));
        assert_eq!(parse_datetime("2026-01-01T07:00:00-05:00"), Some(value));
        assert_eq!(parse_datetime("2026-01-01T12:00:00Z"), Some(value));
        assert_eq!(
            parse_datetime("2026-01-01"),
            Some(Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).unwrap())
        );
        assert_eq!(parse_datetime("nope"), None);
    }

    #[test]
    fn json_matches_the_stored_format() {
        let value = json!({"b": [1, 2.5, null], "a": "Cámara\u{7f}"});
        assert_eq!(dump_json(&json!(["x", 1]), JsonDumpStyle::COMPACT), "[\"x\",1]");
        assert_eq!(
            dump_json(&json!(["\u{7f}", ""]), JsonDumpStyle::COMPACT),
            "[\"\\u007f\",\"\"]"
        );
        let journal = dump_json(&value, JsonDumpStyle::JOURNAL);
        assert_eq!(journal, "{\"a\": \"Cámara\u{7f}\", \"b\": [1, 2.5, null]}");
        assert_eq!(dump_json(&json!("😀"), JsonDumpStyle::DEFAULT), "\"\\ud83d\\ude00\"");
        assert_eq!(dump_json(&json!(2.0), JsonDumpStyle::DEFAULT), "2.0");
    }

    #[test]
    fn models_round_trip_through_sqlite() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE jobs (id, type, status, priority, payload, attempts, max_attempts, abandoned, asset_id, \
             locked_by, locked_at, run_after, error, created_at, updated_at)",
        )
        .unwrap();
        let now = Utc.with_ymd_and_hms(2026, 1, 1, 12, 0, 0).unwrap();
        let job = JobModel {
            id: "job_1".into(),
            type_: "ocr".into(),
            status: "queued".into(),
            priority: 3,
            payload_json: json!({"asset_id": "a"}),
            attempts: 0,
            max_attempts: 3,
            abandoned: 0,
            asset_id: None,
            locked_by: None,
            locked_at: None,
            run_after: Some(now),
            error: None,
            created_at: now,
            updated_at: now,
        };
        let values = job.to_values();
        let columns = values
            .iter()
            .map(|(column, _)| quote_ident(column))
            .collect::<Vec<_>>()
            .join(", ");
        let marks = vec!["?"; values.len()].join(", ");
        conn.execute(
            &format!("INSERT INTO jobs ({columns}) VALUES ({marks})"),
            rusqlite::params_from_iter(values.iter().map(|(_, value)| value)),
        )
        .unwrap();
        let payload: String = conn
            .query_row("SELECT payload FROM jobs", [], |row| row.get(0))
            .unwrap();
        assert_eq!(payload, "{\"asset_id\": \"a\"}");
        let loaded: JobModel = get_model(&conn, &[Value::Text("job_1".into())]).unwrap().unwrap();
        assert_eq!(loaded, job);
        assert_eq!(primary_key_of("asset_sources"), Some(AssetSourceModel::PRIMARY_KEY));
        assert_eq!(JobModel::COLUMNS[1], "type");
    }
}
