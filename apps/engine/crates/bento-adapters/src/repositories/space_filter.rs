//! `WHERE` conditions that keep a query inside a [`SpaceScope`].
//!
//! Every listing, count and search over `assets`, `folders` or `albums` takes its condition from here. The conditions
//! hold no bound parameters, so adding one never shifts the parameters of a query.
//!
//! The personal space is written as "not one of the shared rows" instead of `space_id = 'personal'`: a comparison on
//! `space_id` would force a table lookup per row (it is in none of the listing indexes) and would invite SQLite to
//! walk `ix_<table>_space_id`, which holds the whole library. The rowids of shared items come from that same index,
//! so without shared spaces the condition costs one empty index probe.

use rusqlite::Connection;

use bento_domain::spaces::{PERSONAL_SPACE_ID, SpaceScope};

/// An SQL string literal.
pub(crate) fn quoted(value: &str) -> String {
    format!("'{}'", value.replace('\'', "''"))
}

/// Rows of `alias` (an alias of `table`) that belong to `scope`. It never drives the plan: for queries another
/// condition already narrows (a folder, ids, a text match), and for the personal space.
pub fn in_scope(table: &str, alias: &str, scope: &SpaceScope) -> String {
    if scope.is_personal() {
        return format!(
            "{alias}.rowid NOT IN (SELECT shared.rowid FROM {table} AS shared WHERE shared.space_id > {})",
            quoted(PERSONAL_SPACE_ID)
        );
    }
    let ids: Vec<String> = scope.spaces().iter().map(|space_id| quoted(space_id)).collect();
    format!("+{alias}.space_id IN ({})", ids.join(", "))
}

/// `alias` (a row of `assets`) is not inside a folder that is in the trash, at any depth: trashing a folder marks only
/// that folder. For queries that name their assets one by one.
pub fn in_live_folder(alias: &str) -> String {
    format!(
        "NOT EXISTS (WITH RECURSIVE above(id, parent_id, deleted_at) AS (\
         SELECT id, parent_id, deleted_at FROM folders WHERE id = {alias}.folder_id UNION \
         SELECT folders.id, folders.parent_id, folders.deleted_at FROM folders JOIN above ON folders.id = above.parent_id) \
         SELECT 1 FROM above WHERE deleted_at IS NOT NULL)"
    )
}

/// `alias` (a row of `assets`) is of the personal space, or says that this person added it. An item of a shared space
/// names nobody until its creation is met in the channel.
pub fn added_by_me(alias: &str) -> String {
    format!(
        "({alias}.space_id = 'personal' OR {alias}.added_by_user_id = (SELECT json_extract(value, '$.account_user_id') \
         FROM space_sync_state WHERE space_id = 'personal' AND key = 'vault.layout'))"
    )
}

/// Over `blob_refs` joined with `assets`: the blob is of the asset's own space, so what a member of one space writes
/// never shows on an item of another. Local refs are this device's own.
pub const BLOB_OF_ITS_SPACE: &str = "(blob_refs.backend = 'local' OR blob_refs.space_id = assets.space_id)";

/// Over `blob_refs` joined with `assets`: in a shared space an original has the content its asset names, whoever wrote
/// the row and whichever of the two arrived first.
pub const ORIGINAL_OF_ITS_ASSET: &str = "(blob_refs.kind != 'original' OR assets.space_id = 'personal' \
     OR blob_refs.sha256 IS NULL OR blob_refs.sha256 = assets.sha256)";

/// `(hint, condition)` for queries that would otherwise read the whole library: `hint` goes right after `FROM
/// <table>`. One shared space is read through its own index; the personal space and `all` keep the listing index.
pub fn by_space(table: &str, scope: &SpaceScope) -> (String, String) {
    match scope.single() {
        Some(space_id) if space_id != PERSONAL_SPACE_ID => (
            format!(" INDEXED BY ix_{table}_space_id"),
            format!("{table}.space_id = {}", quoted(space_id)),
        ),
        _ => (String::new(), in_scope(table, table, scope)),
    }
}

/// A new folder takes no child that another space filed under its id before it existed (the ids of the dated folders
/// can be known in advance): those go to the root of their own space.
pub fn release_foreign_children(conn: &Connection, folder_id: &str, space_id: &str) -> rusqlite::Result<()> {
    for (table, column) in [("folders", "parent_id"), ("assets", "folder_id")] {
        conn.execute(
            &format!("UPDATE {table} SET {column} = NULL WHERE {column} = ? AND +space_id != ?"),
            [folder_id, space_id],
        )?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn conditions_name_the_resolved_spaces() {
        let personal = in_scope("assets", "a", &SpaceScope::default());
        assert!(personal.starts_with("a.rowid NOT IN (SELECT shared.rowid FROM assets AS shared"));
        let all = SpaceScope::all(["spc_a".to_string()]);
        assert_eq!(in_scope("assets", "a", &all), "+a.space_id IN ('personal', 'spc_a')");
        assert_eq!(by_space("albums", &all).0, "");
        assert_eq!(
            by_space("albums", &SpaceScope::one("spc_a")),
            (
                " INDEXED BY ix_albums_space_id".to_string(),
                "albums.space_id = 'spc_a'".to_string()
            )
        );
        assert_eq!(
            by_space("folders", &SpaceScope::one("x'y")).1,
            "folders.space_id = 'x''y'"
        );
    }
}
