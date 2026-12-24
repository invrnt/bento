//! Shared spaces: the `space` and `member` entities (architecture `shared-spaces.md` § Membership) and the attribution
//! columns of `folders`, `assets` and `albums` (§ Who may write what).
//!
//! `space` and `member` are synced like the library entities (field-level LWW on `sync_field_clocks`, driven by the
//! applier), but they are not tracked tables: change capture never sees them, the full-state publish never sends
//! them (each op is published by its writer), and only a shared space's applier and snapshot source read and write
//! them. `member` rows are `space_members (space_id, user_id)`; the `space` row updates `spaces` (created by mounting)
//! and keeps its synced `deleted_at` in `space_sync_state[space_id]['space.deleted_at']`.

use std::collections::BTreeSet;
use std::str::FromStr;

use chrono::{DateTime, Utc};
use rusqlite::types::Value as SqlValue;
use rusqlite::{Connection, OptionalExtension};
use serde_json::{Map, Value};

use bento_domain::errors::DomainError;
use bento_domain::space_rules::{ADDED_BY_COLUMN, Attribution, DELETED_BY_COLUMN};
use bento_domain::spaces::SpaceRole;
use bento_domain::sync::{SyncEntity, SyncOperation};
use bento_domain::sync_codec::b64url_decode;
use bento_ports::sync::{AttributionRow, EntityState};

use super::mapping::{
    Row, col, format_datetime, parse_datetime, parse_db_datetime, query_rows, to_db_datetime, wire_int,
};
use super::records::{delete_state, get_state, load_field_clocks, put_state, sql_error};

const LOGGER: &str = "bento.sync.space";

/// `space_sync_state` key holding a shared space's synced `deleted_at` (ISO-8601; absent when not deleted).
pub use bento_domain::sync_state::SPACE_DELETED_AT;

/// Synced `member` fields, in wire order.
pub const MEMBER_FIELDS: [&str; 9] = [
    "name",
    "username",
    "role",
    "sign_pub",
    "box_pub",
    "key_version",
    "added_at",
    "removed_at",
    "left_at",
];
/// Synced `space` fields.
pub const SPACE_FIELDS: [&str; 4] = ["name", "color", "created_at", "deleted_at"];

/// Entities that are written by this module rather than through a tracked table.
pub fn is_space_entity(entity: &SyncEntity) -> bool {
    matches!(entity, SyncEntity::Space | SyncEntity::Member)
}

fn warn_malformed(entity: &str, field: &str) {
    tracing::warn!(target: LOGGER, "Skipped a malformed {entity}.{field} value");
}

/// A wire timestamp as the catalog stores it (`Ok(None)` for null).
fn db_datetime(value: &Value) -> Result<Option<String>, String> {
    Ok(parse_datetime(value)?.map(|parsed| to_db_datetime(&parsed)))
}

/// A stored catalog timestamp on the wire.
fn wire_datetime(value: &SqlValue) -> Value {
    match value {
        SqlValue::Text(text) => match parse_db_datetime(text) {
            Some(parsed) => Value::String(format_datetime(&parsed)),
            None => Value::String(text.clone()),
        },
        _ => Value::Null,
    }
}

fn wire_text(value: &SqlValue) -> Value {
    match value {
        SqlValue::Text(text) => Value::String(text.clone()),
        SqlValue::Integer(number) => Value::String(number.to_string()),
        _ => Value::Null,
    }
}

fn nullable_text(value: &Value) -> Result<SqlValue, String> {
    match value {
        Value::Null => Ok(SqlValue::Null),
        Value::String(text) => Ok(SqlValue::Text(text.clone())),
        _ => Err("expected a string".to_owned()),
    }
}

// Member rows -----------------------------------------------------------------------------------------------

/// Column value of one `member` field; `Ok(None)` when a null must be ignored (NOT NULL column).
fn member_value(field: &str, value: &Value) -> Result<Option<SqlValue>, String> {
    match field {
        "name" | "role" | "sign_pub" | "box_pub" if value.is_null() => Ok(None),
        "name" => match value {
            Value::String(text) => Ok(Some(SqlValue::Text(text.clone()))),
            _ => Err("expected a string".to_owned()),
        },
        "username" => nullable_text(value).map(Some),
        "role" => match value.as_str().map(SpaceRole::from_str) {
            Some(Ok(role)) => Ok(Some(SqlValue::Text(role.as_str().to_owned()))),
            _ => Err("unknown role".to_owned()),
        },
        // Stored as received (unpadded base64url); it must decode.
        "sign_pub" | "box_pub" => match value.as_str() {
            Some(text) if !text.is_empty() && b64url_decode(text).is_ok() => Ok(Some(SqlValue::Text(text.to_owned()))),
            _ => Err("expected base64url".to_owned()),
        },
        "key_version" if value.is_null() => Ok(None),
        "key_version" => match wire_int(value)? {
            version if (0..=i64::from(i32::MAX)).contains(&version) => Ok(Some(SqlValue::Integer(version))),
            _ => Err("key_version is out of range".to_owned()),
        },
        "added_at" => Ok(db_datetime(value)?.map(SqlValue::Text)),
        "removed_at" | "left_at" => Ok(Some(db_datetime(value)?.map_or(SqlValue::Null, SqlValue::Text))),
        _ => Err("unknown field".to_owned()),
    }
}

/// Whether `space_members` has the row of `entity_id` (a decimal Telegram user id).
pub fn member_exists(conn: &Connection, space_id: &str, entity_id: &str) -> Result<bool, DomainError> {
    let Ok(user_id) = entity_id.parse::<i64>() else {
        return Ok(false);
    };
    conn.query_row(
        "SELECT 1 FROM space_members WHERE space_id = ? AND user_id = ?",
        rusqlite::params![space_id, user_id],
        |_| Ok(()),
    )
    .optional()
    .map(|found| found.is_some())
    .map_err(sql_error)
}

/// Write accepted `member` fields; returns the fields written (their clocks are recorded by the caller).
///
/// A row is created only when the fields carry every NOT NULL column without a default (`role`, `sign_pub`,
/// `box_pub`, `key_version`); `name` defaults to the username (or ''), `added_at` to now.
pub fn write_member(
    conn: &Connection,
    space_id: &str,
    entity_id: &str,
    fields: &Map<String, Value>,
    now: &DateTime<Utc>,
) -> Result<BTreeSet<String>, DomainError> {
    let Ok(user_id) = entity_id.parse::<i64>() else {
        tracing::warn!(target: LOGGER, "Skipped a member op with a malformed key");
        return Ok(BTreeSet::new());
    };
    let mut values: Vec<(&'static str, SqlValue)> = Vec::new();
    for field in MEMBER_FIELDS {
        let Some(value) = fields.get(field) else {
            continue;
        };
        match member_value(field, value) {
            Ok(Some(converted)) => values.push((field, converted)),
            Ok(None) => {}
            Err(_) => warn_malformed("member", field),
        }
    }
    if values.is_empty() {
        return Ok(BTreeSet::new());
    }
    let value_of = |name: &str| {
        values
            .iter()
            .find(|(field, _)| *field == name)
            .map(|(_, value)| value.clone())
    };
    if member_exists(conn, space_id, entity_id)? {
        let set_sql: Vec<String> = values.iter().map(|(column, _)| format!("{column} = ?")).collect();
        let mut params: Vec<SqlValue> = values.iter().map(|(_, value)| value.clone()).collect();
        params.push(SqlValue::Text(space_id.to_owned()));
        params.push(SqlValue::Integer(user_id));
        conn.execute(
            &format!(
                "UPDATE space_members SET {} WHERE space_id = ? AND user_id = ?",
                set_sql.join(", ")
            ),
            rusqlite::params_from_iter(params.iter()),
        )
        .map_err(sql_error)?;
    } else {
        if ["role", "sign_pub", "box_pub", "key_version"]
            .iter()
            .any(|field| value_of(field).is_none())
        {
            tracing::warn!(target: LOGGER, "Skipped a member op that cannot create its row");
            return Ok(BTreeSet::new());
        }
        let name = value_of("name").unwrap_or_else(|| match value_of("username") {
            Some(SqlValue::Text(username)) => SqlValue::Text(username),
            _ => SqlValue::Text(String::new()),
        });
        let added_at = value_of("added_at").unwrap_or_else(|| SqlValue::Text(to_db_datetime(now)));
        conn.execute(
            "INSERT INTO space_members (space_id, user_id, name, username, role, sign_pub, box_pub, key_version, \
             added_at, removed_at, left_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
            rusqlite::params![
                space_id,
                user_id,
                name,
                value_of("username").unwrap_or(SqlValue::Null),
                value_of("role"),
                value_of("sign_pub"),
                value_of("box_pub"),
                value_of("key_version"),
                added_at,
                value_of("removed_at").unwrap_or(SqlValue::Null),
                value_of("left_at").unwrap_or(SqlValue::Null),
            ],
        )
        .map_err(sql_error)?;
    }
    Ok(values.iter().map(|(field, _)| (*field).to_owned()).collect())
}

fn member_fields(row: &Row) -> Map<String, Value> {
    let mut fields = Map::new();
    for field in MEMBER_FIELDS {
        let value = col(row, field);
        let wire = match field {
            "key_version" => match value {
                SqlValue::Integer(number) => Value::from(*number),
                _ => Value::Null,
            },
            "added_at" | "removed_at" | "left_at" => wire_datetime(value),
            _ => wire_text(value),
        };
        fields.insert(field.to_owned(), wire);
    }
    fields
}

/// Every `member` row of a shared space as snapshot states.
pub fn member_states(conn: &Connection, space_id: &str) -> Result<Vec<EntityState>, DomainError> {
    let rows = query_rows(
        conn,
        "SELECT * FROM space_members WHERE space_id = ? ORDER BY user_id",
        &[SqlValue::Text(space_id.to_owned())],
    )?;
    let mut states = Vec::with_capacity(rows.len());
    for row in rows {
        let SqlValue::Integer(user_id) = col(&row, "user_id") else {
            continue;
        };
        let entity_id = user_id.to_string();
        states.push(EntityState {
            entity: SyncEntity::Member,
            clocks: load_field_clocks(conn, space_id, SyncEntity::Member.as_str(), &entity_id)?,
            fields: member_fields(&row),
            entity_id,
        });
    }
    Ok(states)
}

// The space row ---------------------------------------------------------------------------------------------

pub fn space_exists(conn: &Connection, space_id: &str) -> Result<bool, DomainError> {
    conn.query_row("SELECT 1 FROM spaces WHERE id = ?", [space_id], |_| Ok(()))
        .optional()
        .map(|found| found.is_some())
        .map_err(sql_error)
}

/// Write accepted `space` fields of this space (`entity_id` must be `space_id`); returns the fields written.
///
/// Without a `spaces` row (mounting creates it) the fields still count as written so their clocks are kept;
/// `deleted_at` always goes to the space's sync state.
pub fn write_space(
    conn: &Connection,
    space_id: &str,
    entity_id: &str,
    fields: &Map<String, Value>,
    now: &DateTime<Utc>,
) -> Result<BTreeSet<String>, DomainError> {
    if entity_id != space_id {
        tracing::warn!(target: LOGGER, "Integrity: ignored a space op for another space");
        return Ok(BTreeSet::new());
    }
    let mut written = BTreeSet::new();
    let mut columns: Vec<(&'static str, SqlValue)> = Vec::new();
    for field in SPACE_FIELDS {
        let Some(value) = fields.get(field) else {
            continue;
        };
        match field {
            "name" | "color" => match nullable_text(value) {
                Ok(converted) => {
                    columns.push((field, converted));
                    written.insert(field.to_owned());
                }
                Err(_) => warn_malformed("space", field),
            },
            "created_at" => match db_datetime(value) {
                Ok(Some(converted)) => {
                    columns.push((field, SqlValue::Text(converted)));
                    written.insert(field.to_owned());
                }
                // NOT NULL column: a null is ignored.
                Ok(None) => {}
                Err(_) => warn_malformed("space", field),
            },
            _ => match parse_datetime(value) {
                Ok(Some(at)) => {
                    put_state(conn, SPACE_DELETED_AT, &format_datetime(&at), now, space_id)?;
                    written.insert(field.to_owned());
                }
                Ok(None) => {
                    delete_state(conn, SPACE_DELETED_AT, space_id)?;
                    written.insert(field.to_owned());
                }
                Err(_) => warn_malformed("space", field),
            },
        }
    }
    if !columns.is_empty() && space_exists(conn, space_id)? {
        columns.push(("updated_at", SqlValue::Text(to_db_datetime(now))));
        let set_sql: Vec<String> = columns.iter().map(|(column, _)| format!("{column} = ?")).collect();
        let mut params: Vec<SqlValue> = columns.into_iter().map(|(_, value)| value).collect();
        params.push(SqlValue::Text(space_id.to_owned()));
        conn.execute(
            &format!("UPDATE spaces SET {} WHERE id = ?", set_sql.join(", ")),
            rusqlite::params_from_iter(params.iter()),
        )
        .map_err(sql_error)?;
    }
    Ok(written)
}

/// The `space` row of a shared space as a snapshot state (`None` without a `spaces` row).
pub fn space_state(conn: &Connection, space_id: &str) -> Result<Option<EntityState>, DomainError> {
    let Some(row) = query_rows(
        conn,
        "SELECT name, color, created_at FROM spaces WHERE id = ?",
        &[SqlValue::Text(space_id.to_owned())],
    )?
    .into_iter()
    .next() else {
        return Ok(None);
    };
    let mut fields = Map::new();
    fields.insert("name".to_owned(), wire_text(col(&row, "name")));
    fields.insert("color".to_owned(), wire_text(col(&row, "color")));
    fields.insert("created_at".to_owned(), wire_datetime(col(&row, "created_at")));
    let deleted_at = get_state(conn, SPACE_DELETED_AT, space_id)?;
    fields.insert("deleted_at".to_owned(), deleted_at.map_or(Value::Null, Value::String));
    Ok(Some(EntityState {
        entity: SyncEntity::Space,
        entity_id: space_id.to_owned(),
        fields,
        clocks: load_field_clocks(conn, space_id, SyncEntity::Space.as_str(), space_id)?,
    }))
}

// Attribution -----------------------------------------------------------------------------------------------

fn attributed_table(entity: &SyncEntity) -> Option<&'static str> {
    match entity {
        SyncEntity::Folder => Some("folders"),
        SyncEntity::Asset => Some("assets"),
        SyncEntity::Album => Some("albums"),
        _ => None,
    }
}

/// `added_by_user_id` of a folder, asset or album of this space (`None` when unknown or unattributed).
pub fn added_by(
    conn: &Connection,
    space_id: &str,
    entity: &SyncEntity,
    entity_id: &str,
) -> Result<Option<i64>, DomainError> {
    let Some(table) = attributed_table(entity) else {
        return Ok(None);
    };
    conn.query_row(
        &format!("SELECT {ADDED_BY_COLUMN} FROM {table} WHERE id = ? AND space_id = ?"),
        [entity_id, space_id],
        |row| row.get::<_, Option<i64>>(0),
    )
    .optional()
    .map(Option::flatten)
    .map_err(sql_error)
}

/// The attribution an applied upsert left: `added_by` only for a created row (never overwritten).
pub fn write_attribution(
    conn: &Connection,
    space_id: &str,
    entity: &SyncEntity,
    entity_id: &str,
    attribution: &Attribution,
) -> Result<(), DomainError> {
    let Some(table) = attributed_table(entity) else {
        return Ok(());
    };
    if let Some(user_id) = attribution.added_by {
        conn.execute(
            &format!("UPDATE {table} SET {ADDED_BY_COLUMN} = ? WHERE id = ? AND space_id = ?"),
            rusqlite::params![user_id, entity_id, space_id],
        )
        .map_err(sql_error)?;
    }
    if let Some(deleted_by) = attribution.deleted_by {
        conn.execute(
            &format!("UPDATE {table} SET {DELETED_BY_COLUMN} = ? WHERE id = ? AND space_id = ?"),
            rusqlite::params![deleted_by, entity_id, space_id],
        )
        .map_err(sql_error)?;
    }
    Ok(())
}

/// Name `user_id` as the author of a row that has none.
pub fn claim_unattributed(
    conn: &Connection,
    space_id: &str,
    entity: &SyncEntity,
    entity_id: &str,
    user_id: i64,
) -> Result<(), DomainError> {
    let Some(table) = attributed_table(entity) else {
        return Ok(());
    };
    conn.execute(
        &format!(
            "UPDATE {table} SET {ADDED_BY_COLUMN} = ? WHERE id = ? AND space_id = ? AND {ADDED_BY_COLUMN} IS NULL"
        ),
        rusqlite::params![user_id, entity_id, space_id],
    )
    .map(|_| ())
    .map_err(sql_error)
}

/// Name `user_id` as who trashed the row when their op still decides `deleted_at`; restoring it names nobody.
pub fn claim_deletion(
    conn: &Connection,
    space_id: &str,
    operation: &SyncOperation,
    user_id: i64,
) -> Result<(), DomainError> {
    let Some(table) = attributed_table(&operation.entity) else {
        return Ok(());
    };
    conn.execute(
        &format!(
            "UPDATE {table} SET {DELETED_BY_COLUMN} = CASE WHEN deleted_at IS NULL THEN NULL ELSE ?1 END \
             WHERE id = ?2 AND space_id = ?3 AND EXISTS (SELECT 1 FROM sync_field_clocks WHERE space_id = ?3 \
             AND entity = ?4 AND entity_id = ?2 AND field = 'deleted_at' AND hlc = ?5)"
        ),
        rusqlite::params![
            user_id,
            operation.entity_id,
            space_id,
            operation.entity.as_str(),
            operation.hlc
        ],
    )
    .map(|_| ())
    .map_err(sql_error)
}

/// Both attribution columns of a snapshot row, when that row exists in this space.
pub fn set_attribution(conn: &Connection, space_id: &str, row: &AttributionRow) -> Result<(), DomainError> {
    let Some(table) = attributed_table(&row.entity) else {
        return Ok(());
    };
    conn.execute(
        &format!("UPDATE {table} SET {ADDED_BY_COLUMN} = ?, {DELETED_BY_COLUMN} = ? WHERE id = ? AND space_id = ?"),
        rusqlite::params![row.added_by, row.deleted_by, row.entity_id, space_id],
    )
    .map(|_| ())
    .map_err(sql_error)
}

/// Attribution of every folder, asset and album of a space that has any.
pub fn attribution_rows(conn: &Connection, space_id: &str) -> Result<Vec<AttributionRow>, DomainError> {
    let mut rows = Vec::new();
    for entity in [SyncEntity::Folder, SyncEntity::Asset, SyncEntity::Album] {
        let Some(table) = attributed_table(&entity) else {
            continue;
        };
        let mut statement = conn
            .prepare(&format!(
                "SELECT id, {ADDED_BY_COLUMN}, {DELETED_BY_COLUMN} FROM {table} WHERE space_id = ? \
                 AND ({ADDED_BY_COLUMN} IS NOT NULL OR {DELETED_BY_COLUMN} IS NOT NULL) ORDER BY id"
            ))
            .map_err(sql_error)?;
        let found = statement
            .query_map([space_id], |row| {
                Ok(AttributionRow {
                    entity,
                    entity_id: row.get(0)?,
                    added_by: row.get(1)?,
                    deleted_by: row.get(2)?,
                })
            })
            .map_err(sql_error)?;
        for row in found {
            rows.push(row.map_err(sql_error)?);
        }
    }
    Ok(rows)
}
