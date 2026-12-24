//! When this device first saw something of a shared space in the trash (`shared-spaces.md` § Trash).
//!
//! `deleted_at` is a value of whoever trashed the item, so in a shared space retention and the notices count from the
//! device's own clock. A stamp stands for the `deleted_at` it was written with: a local restore or trash changes that
//! column, and the stamp stops counting without anyone touching it. The personal space has no stamps.

use rusqlite::{Connection, OptionalExtension, params};

/// The moment something in the trash counts from, as an expression over a row of `table` (its name or alias). `NULL`
/// for a row that is neither trashed itself nor stamped as put inside a trashed folder.
pub fn start_sql(entity: &str, table: &str) -> String {
    format!(
        "coalesce((SELECT seen.seen_at FROM trash_seen seen WHERE seen.entity = '{entity}' \
         AND seen.entity_id = {table}.id AND seen.deleted_at IS {table}.deleted_at), {table}.deleted_at)"
    )
}

/// The moment a row whose `deleted_at` was `deleted_at` counted from.
pub fn start_of(conn: &Connection, entity: &str, entity_id: &str, deleted_at: &str) -> Result<String, rusqlite::Error> {
    Ok(conn
        .query_row(
            "SELECT seen_at FROM trash_seen WHERE entity = ? AND entity_id = ? AND deleted_at IS ?",
            [entity, entity_id, deleted_at],
            |row| row.get(0),
        )
        .optional()?
        .unwrap_or_else(|| deleted_at.to_owned()))
}

pub struct Stamp<'a> {
    pub entity: &'a str,
    pub entity_id: &'a str,
    pub space_id: &'a str,
    pub deleted_at: Option<&'a str>,
    pub seen_at: &'a str,
    /// Who did it, when a signed op did.
    pub by_user_id: Option<i64>,
}

pub fn put(conn: &Connection, stamp: &Stamp<'_>) -> Result<(), rusqlite::Error> {
    conn.execute(
        "INSERT INTO trash_seen (entity, entity_id, space_id, deleted_at, seen_at, by_user_id) \
         VALUES (?, ?, ?, ?, ?, ?) ON CONFLICT (entity, entity_id) DO UPDATE SET space_id = excluded.space_id, \
         deleted_at = excluded.deleted_at, seen_at = excluded.seen_at, by_user_id = excluded.by_user_id",
        params![
            stamp.entity,
            stamp.entity_id,
            stamp.space_id,
            stamp.deleted_at,
            stamp.seen_at,
            stamp.by_user_id
        ],
    )
    .map(|_| ())
}

pub fn remove(conn: &Connection, entity: &str, entity_id: &str) -> Result<(), rusqlite::Error> {
    conn.execute(
        "DELETE FROM trash_seen WHERE entity = ? AND entity_id = ?",
        [entity, entity_id],
    )
    .map(|_| ())
}

/// Folders of the space were purged and what they held is at the root now: nothing there is in the trash because of the
/// folder it is in.
pub fn forget_put_at_root(conn: &Connection, space_id: &str) -> Result<(), rusqlite::Error> {
    conn.execute(
        "DELETE FROM trash_seen WHERE space_id = ? AND deleted_at IS NULL AND CASE entity \
         WHEN 'asset' THEN EXISTS (SELECT 1 FROM assets WHERE assets.id = trash_seen.entity_id \
         AND assets.folder_id IS NULL) \
         ELSE EXISTS (SELECT 1 FROM folders WHERE folders.id = trash_seen.entity_id \
         AND folders.parent_id IS NULL) END",
        [space_id],
    )
    .map(|_| ())
}

/// Whether the folder, or one it is in, is in the trash.
pub fn is_in_trash(conn: &Connection, space_id: &str, folder_id: &str) -> Result<bool, rusqlite::Error> {
    conn.query_row(
        "WITH RECURSIVE up(id, parent_id, deleted_at) AS (\
         SELECT id, parent_id, deleted_at FROM folders WHERE id = ?1 AND space_id = ?2 \
         UNION SELECT f.id, f.parent_id, f.deleted_at FROM folders f JOIN up ON f.id = up.parent_id \
         WHERE f.space_id = ?2) \
         SELECT EXISTS (SELECT 1 FROM up WHERE deleted_at IS NOT NULL)",
        [folder_id, space_id],
        |row| row.get(0),
    )
}
