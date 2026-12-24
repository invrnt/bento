//! What was put in a dated folder of a shared space after its last purge, while nobody has created that folder again.
//!
//! The row is shown at the root meanwhile, but the clock of its `folder_id` / `parent_id` says that the newest value is
//! that folder, and every device has to end with it there once the folder is back, whatever came first. So the folder
//! is kept here (`SPACE_PLACEMENT_PREFIX`), snapshots carry it instead of the root, and it is put back with the folder.
//! A placement counts only while its field keeps that clock and no later purge covers it.

use std::collections::HashMap;

use chrono::{DateTime, Utc};
use rusqlite::{Connection, OptionalExtension};
use serde_json::{Value, json};

use bento_domain::errors::DomainError;
use bento_domain::ids::is_entity_id;
use bento_domain::sync::SyncEntity;
use bento_domain::sync_state::SPACE_PLACEMENT_PREFIX;

use super::records::{delete_state, put_state, sql_error};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Placement {
    pub entity: SyncEntity,
    pub entity_id: String,
    pub folder_id: String,
    /// The clock of the field that names the folder.
    pub hlc: String,
}

/// The table of an entity that goes in folders, and the field that names its folder.
pub fn parent_field(entity: &SyncEntity) -> Option<(&'static str, &'static str)> {
    match entity {
        SyncEntity::Folder => Some(("folders", "parent_id")),
        SyncEntity::Asset => Some(("assets", "folder_id")),
        _ => None,
    }
}

impl Placement {
    fn key(&self) -> String {
        format!("{SPACE_PLACEMENT_PREFIX}{}:{}", self.entity.as_str(), self.entity_id)
    }

    fn from_state(key: &str, value: &str) -> Option<Self> {
        let (entity, entity_id) = key.strip_prefix(SPACE_PLACEMENT_PREFIX)?.split_once(':')?;
        let entity = [SyncEntity::Folder, SyncEntity::Asset]
            .into_iter()
            .find(|known| known.as_str() == entity)?;
        let value: Value = serde_json::from_str(value).ok()?;
        Some(Self {
            entity,
            entity_id: entity_id.to_owned(),
            folder_id: value["folder_id"].as_str().filter(|id| is_entity_id(id))?.to_owned(),
            hlc: value["hlc"].as_str()?.to_owned(),
        })
    }

    pub fn keep(&self, conn: &Connection, space_id: &str, now: &DateTime<Utc>) -> Result<(), DomainError> {
        let value = json!({"folder_id": self.folder_id, "hlc": self.hlc}).to_string();
        put_state(conn, &self.key(), &value, now, space_id)
    }

    fn counts(&self, conn: &Connection, space_id: &str) -> Result<bool, DomainError> {
        let Some((table, field)) = parent_field(&self.entity) else {
            return Ok(false);
        };
        conn.query_row(
            &format!(
                "SELECT 1 FROM {table} t JOIN sync_field_clocks c ON c.space_id = t.space_id AND c.entity = ?1 \
                 AND c.entity_id = t.id AND c.field = ?2 \
                 WHERE t.id = ?3 AND t.space_id = ?4 AND t.{field} IS NULL AND c.hlc = ?5 \
                 AND NOT EXISTS (SELECT 1 FROM sync_purged p WHERE p.space_id = ?4 AND p.entity = 'folder' \
                 AND p.entity_id = ?6 AND p.hlc >= ?5)"
            ),
            [
                self.entity.as_str(),
                field,
                self.entity_id.as_str(),
                space_id,
                self.hlc.as_str(),
                self.folder_id.as_str(),
            ],
            |_| Ok(()),
        )
        .optional()
        .map(|found| found.is_some())
        .map_err(sql_error)
    }
}

/// Everything written down, whether or not it still counts.
fn stored(conn: &Connection, space_id: &str) -> Result<Vec<Placement>, DomainError> {
    let mut statement = conn
        .prepare("SELECT key, value FROM space_sync_state WHERE space_id = ?1 AND key >= ?2 AND key < ?3 ORDER BY key")
        .map_err(sql_error)?;
    // Every key with the prefix sorts below the prefix with its last character raised.
    let end = format!("{}/", SPACE_PLACEMENT_PREFIX.trim_end_matches('.'));
    let rows = statement
        .query_map([space_id, SPACE_PLACEMENT_PREFIX, end.as_str()], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })
        .map_err(sql_error)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(sql_error)?;
    Ok(rows
        .iter()
        .filter_map(|(key, value)| Placement::from_state(key, value))
        .collect())
}

/// The folder each item shown at the root belongs in, by entity and id.
pub fn waiting(conn: &Connection, space_id: &str) -> Result<HashMap<(SyncEntity, String), String>, DomainError> {
    let mut found = HashMap::new();
    for placement in stored(conn, space_id)? {
        if placement.counts(conn, space_id)? {
            found.insert((placement.entity, placement.entity_id), placement.folder_id);
        }
    }
    Ok(found)
}

/// `folder_id` is about to be purged at `hlc` and nobody created it since: keep what was put in it later.
pub fn keep_newer(
    conn: &Connection,
    space_id: &str,
    folder_id: &str,
    hlc: &str,
    now: &DateTime<Utc>,
) -> Result<(), DomainError> {
    for entity in [SyncEntity::Folder, SyncEntity::Asset] {
        let Some((table, field)) = parent_field(&entity) else {
            continue;
        };
        let newer = {
            let mut statement = conn
                .prepare(&format!(
                    "SELECT t.id, c.hlc FROM {table} t JOIN sync_field_clocks c ON c.space_id = t.space_id \
                     AND c.entity = ?1 AND c.entity_id = t.id AND c.field = ?2 \
                     WHERE t.{field} = ?3 AND t.space_id = ?4 AND c.hlc > ?5"
                ))
                .map_err(sql_error)?;
            statement
                .query_map([entity.as_str(), field, folder_id, space_id, hlc], |row| {
                    Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
                })
                .map_err(sql_error)?
                .collect::<Result<Vec<_>, _>>()
                .map_err(sql_error)?
        };
        for (entity_id, placed) in newer {
            let placement = Placement {
                entity,
                entity_id,
                folder_id: folder_id.to_owned(),
                hlc: placed,
            };
            placement.keep(conn, space_id, now)?;
        }
    }
    Ok(())
}

/// `folder_id` is here again: put back what waited for it. Returns what moved: a folder may close a cycle in its new
/// place, and the new place may be in the trash.
pub fn put_back(conn: &Connection, space_id: &str, folder_id: &str) -> Result<Vec<Placement>, DomainError> {
    let mut moved = Vec::new();
    for placement in stored(conn, space_id)? {
        if placement.folder_id != folder_id {
            continue;
        }
        delete_state(conn, &placement.key(), space_id)?;
        if placement.counts(conn, space_id)?
            && let Some((table, field)) = parent_field(&placement.entity)
        {
            conn.execute(
                &format!("UPDATE {table} SET {field} = ?1 WHERE id = ?2 AND space_id = ?3"),
                [folder_id, placement.entity_id.as_str(), space_id],
            )
            .map_err(sql_error)?;
            moved.push(placement);
        }
    }
    Ok(moved)
}
