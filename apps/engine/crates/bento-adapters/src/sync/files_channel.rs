//! The Files channel of a space, as this device recorded it: the only channel its blobs' parts are read from and
//! deleted in. What a peer writes never changes it.

use rusqlite::{Connection, OptionalExtension};
use serde_json::Value;

use bento_domain::errors::DomainError;
use bento_domain::spaces::PERSONAL_SPACE_ID;
use bento_domain::sync_codec::coerce_int;
use bento_domain::sync_state::VAULT_LAYOUT;

use super::records::{get_state, sql_error};

/// `None` when this device does not know it (yet): local storage, or a space it has not finished joining.
pub fn files_channel_id(conn: &Connection, space_id: &str) -> Result<Option<i64>, DomainError> {
    if space_id == PERSONAL_SPACE_ID {
        let Some(raw) = get_state(conn, VAULT_LAYOUT, PERSONAL_SPACE_ID)? else {
            return Ok(None);
        };
        let layout: Value = serde_json::from_str(&raw).unwrap_or(Value::Null);
        return Ok(layout.get("files").and_then(|value| coerce_int(value).ok()));
    }
    conn.query_row("SELECT files_channel_id FROM spaces WHERE id = ?", [space_id], |row| {
        row.get::<_, Option<i64>>(0)
    })
    .optional()
    .map(Option::flatten)
    .map_err(sql_error)
}
