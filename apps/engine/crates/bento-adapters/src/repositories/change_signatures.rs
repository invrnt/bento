//! SQLite change signatures, one aggregate query per
//! table (counts and latest timestamps).
//!
//! `ChangeSignaturesPort` lives in `bento_application::events`, which this crate cannot
//! depend on; the composition root wraps [`SQLiteChangeSignatures::signatures`] in that trait.

use std::collections::{HashMap, HashSet};

use rusqlite::Connection;
use rusqlite::types::Value;

use bento_domain::errors::DomainError;
use bento_domain::events::ChangeTopic;

use crate::db::engine::{Database, DbError};

#[derive(Clone)]
pub struct SQLiteChangeSignatures {
    db: Database,
}

impl SQLiteChangeSignatures {
    pub fn new(db: Database) -> Self {
        Self { db }
    }

    pub fn signatures_sync(&self, topics: &HashSet<ChangeTopic>) -> Result<HashMap<ChangeTopic, String>, DbError> {
        self.db.with_conn(|conn| {
            topics
                .iter()
                .map(|topic| Ok((*topic, signature(conn, *topic)?)))
                .collect()
        })
    }

    pub async fn signatures(&self, topics: &HashSet<ChangeTopic>) -> Result<HashMap<ChangeTopic, String>, DomainError> {
        Ok(self.signatures_sync(topics)?)
    }
}

/// One value each: every row's visible columns, in a fixed order.
const SPACES_CONTENT: [&str; 8] = [
    // Not `updated_at`: mounting a space again writes the same row.
    "SELECT group_concat(line, ';') FROM (SELECT id || ',' || coalesce(name, '') || ',' || coalesce(color, '') || ',' || \
     role || ',' || coalesce(owner_user_id, '') || ',' || state || ',' || notify || ',' || coalesce(ended_at, '') \
     AS line FROM spaces ORDER BY id)",
    "SELECT group_concat(line, ';') FROM (SELECT space_id || ',' || user_id || ',' || name || ',' || \
     coalesce(username, '') || ',' || role || ',' || \
     key_version || ',' || coalesce(removed_at, '') || ',' || coalesce(left_at, '') || ',' || \
     coalesce(verified_fingerprint, '') AS line FROM space_members ORDER BY space_id, user_id)",
    "SELECT group_concat(line, ';') FROM (SELECT id || ',' || state || ',' || coalesce(approved_user_id, '') AS line \
     FROM space_invites ORDER BY id)",
    "SELECT group_concat(line, ';') FROM (SELECT invite_id || ',' || user_id || ',' || state || ',' || name || ',' || \
     coalesce(username, '') || ',' || is_contact AS line \
     FROM space_invite_requests ORDER BY invite_id, user_id)",
    "SELECT group_concat(line, ';') FROM (SELECT id || ',' || state || ',' || coalesce(error_code, '') AS line \
     FROM space_joins ORDER BY id)",
    // What is under way, what a notice says, a key this device lacks and which news were seen. New ones come with the
    // library topic: they are the items themselves.
    "SELECT group_concat(line, ';') FROM (SELECT space_id || ',' || key || ',' || value AS line \
     FROM space_sync_state WHERE key IN ('space.steps', 'space.notices', 'space.keys_missing', 'space.news') ORDER BY space_id, key)",
    // Which spaces are still on their first download, not how far they got: the row of a space does not say it, and on
    // another device of the same person there is no join that ends with it.
    "SELECT group_concat(space_id, ';') FROM (SELECT space_id FROM space_sync_state WHERE key = 'bootstrap' \
     ORDER BY space_id)",
    // Who introduced their device for an invitation: those keys are shown to the organizer.
    "SELECT group_concat(line, ';') FROM (SELECT s.key || ',' || h.key || ',' || \
     coalesce(json_extract(h.value, '$.message_id'), '') AS line FROM space_sync_state s, \
     json_each(CASE WHEN json_valid(s.value) THEN s.value ELSE '{}' END, '$.hellos') h \
     WHERE s.key LIKE 'space.hello.%' ORDER BY s.key, h.key)",
];

fn signature(conn: &Connection, topic: ChangeTopic) -> Result<String, DbError> {
    let mut parts: Vec<Value> = Vec::new();
    match topic {
        ChangeTopic::Library => {
            parts.extend(row(conn, "assets", "updated_at")?);
            parts.extend(row(conn, "folders", "updated_at")?);
            parts.extend(row(conn, "albums", "updated_at")?);
            parts.push(scalar(conn, "SELECT count(*) FROM album_assets")?);
            parts.extend(row(conn, "thumbnails", "created_at")?);
            // People: new faces, people and corrections bump the revision (here or from a peer).
            parts.push(scalar(
                conn,
                "SELECT revision || ',' || enabled FROM people_meta WHERE id = 1",
            )?);
        }
        ChangeTopic::Jobs => {
            parts.extend(row(conn, "jobs", "updated_at")?);
            parts.extend(row(conn, "space_transfers", "updated_at")?);
            // Not `updated_at` nor `last_scan_at`: every scan moves them.
            parts.push(scalar(
                conn,
                "SELECT group_concat(line, ';') FROM (SELECT id || ',' || enabled || ',' || space_id || ',' || \
                 coalesce(error_code, '') AS line FROM backup_sources ORDER BY id)",
            )?);
        }
        ChangeTopic::Imports => {
            parts.extend(row(conn, "content_imports", "created_at")?);
            parts.push(scalar(conn, "SELECT max(finished_at) FROM content_imports")?);
            parts.push(scalar(conn, "SELECT max(dismissed_at) FROM content_imports")?);
            let (total, settled) = conn.query_row(
                "SELECT count(*), count(*) FILTER (WHERE status IN ('done', 'duplicate', 'failed')) FROM content_import_items",
                [],
                |row| Ok((row.get::<_, Value>(0)?, row.get::<_, Value>(1)?)),
            )?;
            parts.push(total);
            parts.push(settled);
            // Google Takeout imports: every item that settles moves `updated_at`.
            parts.extend(row(conn, "takeout_imports", "updated_at")?);
        }
        ChangeTopic::Sync => {
            parts.extend(row(conn, "sync_state", "updated_at")?);
            parts.extend(row(conn, "space_sync_state", "updated_at")?);
            parts.extend(row(conn, "devices", "added_at")?);
            parts.push(scalar(conn, "SELECT max(removed_at) FROM devices")?);
            parts.push(scalar(conn, "SELECT max(reviewed_at) FROM devices")?);
        }
        // Only what clients show: the loops and the reconciler write their own state on every pass.
        ChangeTopic::Spaces => {
            for sql in SPACES_CONTENT {
                parts.push(scalar(conn, sql)?);
            }
        }
    }
    Ok(parts.iter().map(render).collect::<Vec<_>>().join("|"))
}

fn row(conn: &Connection, table: &str, column: &str) -> Result<[Value; 2], DbError> {
    Ok(
        conn.query_row(&format!("SELECT count(*), max({column}) FROM {table}"), [], |row| {
            Ok([row.get::<_, Value>(0)?, row.get::<_, Value>(1)?])
        })?,
    )
}

fn scalar(conn: &Connection, sql: &str) -> Result<Value, DbError> {
    Ok(conn.query_row(sql, [], |row| row.get::<_, Value>(0))?)
}

fn render(value: &Value) -> String {
    match value {
        Value::Null => String::new(),
        Value::Integer(number) => number.to_string(),
        Value::Real(number) => number.to_string(),
        Value::Text(text) => text.clone(),
        Value::Blob(bytes) => hex::encode(bytes),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::test_support::{SHA, make_asset, migrated_database, now};
    use crate::repositories::assets::SQLiteAssetRepository;
    use bento_domain::assets::{AssetKind, AssetMode};
    use bento_ports::repositories::AssetRepositoryPort;

    #[tokio::test]
    async fn library_signature_changes_when_an_asset_changes() {
        let (_dir, db) = migrated_database();
        let signatures = SQLiteChangeSignatures::new(db.clone());
        let topics: HashSet<ChangeTopic> = ChangeTopic::ALL.iter().copied().collect();
        let before = signatures.signatures(&topics).await.unwrap();
        assert_eq!(before.len(), 5);
        assert_eq!(before[&ChangeTopic::Jobs], "0||0||");

        let assets = SQLiteAssetRepository::new(db);
        let asset = make_asset("asset_1", SHA, None, AssetKind::Pdf, AssetMode::Drive);
        assets.add(&asset).await.unwrap();
        let after = signatures.signatures(&topics).await.unwrap();
        assert_ne!(after[&ChangeTopic::Library], before[&ChangeTopic::Library]);
        assert_eq!(after[&ChangeTopic::Jobs], before[&ChangeTopic::Jobs]);

        assets
            .save(
                &asset
                    .rename("other.pdf", now() + chrono::TimeDelta::seconds(1))
                    .unwrap(),
            )
            .await
            .unwrap();
        let renamed = signatures.signatures(&topics).await.unwrap();
        assert_ne!(renamed[&ChangeTopic::Library], after[&ChangeTopic::Library]);
    }

    #[tokio::test]
    async fn the_spaces_topic_moves_with_what_people_see_and_not_with_idle_passes() {
        let (_dir, db) = migrated_database();
        let signatures = SQLiteChangeSignatures::new(db.clone());
        let topics = HashSet::from([ChangeTopic::Spaces]);
        let mut last = signatures.signatures(&topics).await.unwrap()[&ChangeTopic::Spaces].clone();
        let at = "2026-03-01 12:00:00.000000";
        let visible = [
            "INSERT INTO spaces (id, kind, role, state, created_at, notify, updated_at) \
             VALUES ('spc_a', 'shared', 'owner', 'active', ?1, 1, ?1)",
            "INSERT INTO space_members (space_id, user_id, name, role, sign_pub, box_pub, key_version, added_at) \
             VALUES ('spc_a', 2, 'Carlos', 'member', 'k', 'k', 1, ?1)",
            "UPDATE space_members SET removed_at = ?1",
            "INSERT INTO space_invites (id, space_id, created_at, expires_at, state) \
             VALUES ('inv_a', 'spc_a', ?1, ?1, 'open')",
            "INSERT INTO space_invite_requests (invite_id, user_id, name, is_contact, requested_at, state) \
             VALUES ('inv_a', 3, 'Beto', 0, ?1, 'pending')",
            "INSERT INTO space_sync_state (space_id, key, value, updated_at) \
             VALUES ('spc_a', 'space.hello.inv_a', '{\"after\": 1, \"hellos\": {\"3\": {\"message_id\": 7}}}', ?1)",
            "INSERT INTO space_joins (id, space_id, invite_id, name, state, created_at, expires_at, updated_at) \
             VALUES ('join_a', 'spc_b', 'inv_b', 'Primos', 'waiting_approval', ?1, ?1, ?1)",
            "UPDATE space_joins SET state = 'joining'",
            "UPDATE space_joins SET state = 'completed'",
            "DELETE FROM space_joins",
            "UPDATE space_invite_requests SET is_contact = 1",
            "UPDATE space_invite_requests SET state = 'approved'",
            "UPDATE space_invites SET state = 'approved', approved_user_id = 3",
            "UPDATE space_members SET username = 'carlos'",
            "UPDATE space_members SET left_at = ?1",
            "INSERT INTO space_sync_state (space_id, key, value, updated_at) \
             VALUES ('personal', 'space.steps', '{\"spc_a\": {\"removals\": [{\"user_id\": 2}]}}', ?1)",
            "UPDATE spaces SET state = 'bootstrapping' WHERE id = 'spc_a'",
            "UPDATE spaces SET state = 'active' WHERE id = 'spc_a'",
            // The first download starts and ends.
            "INSERT INTO space_sync_state (space_id, key, value, updated_at) \
             VALUES ('spc_a', 'bootstrap', '{\"done\": 0, \"total\": 0}', ?1)",
            "DELETE FROM space_sync_state WHERE key = 'bootstrap'",
            "INSERT INTO space_sync_state (space_id, key, value, updated_at) \
             VALUES ('spc_a', 'bootstrap', '{\"done\": 0, \"total\": 40}', ?1)",
        ];
        for sql in visible {
            db.with_conn(|conn| {
                let mut statement = conn.prepare(sql)?;
                match statement.parameter_count() {
                    0 => statement.execute([])?,
                    _ => statement.execute([at])?,
                };
                Ok(())
            })
            .unwrap();
            let now = signatures.signatures(&topics).await.unwrap()[&ChangeTopic::Spaces].clone();
            assert_ne!(now, last, "{sql}");
            last = now;
        }
        for sql in [
            "INSERT INTO space_sync_state (space_id, key, value, updated_at) VALUES ('spc_a', 'loop', '{}', 'x')",
            "UPDATE space_sync_state SET value = '{\"done\": 20, \"total\": 40}' WHERE key = 'bootstrap'",
            "UPDATE space_sync_state SET value = '{\"after\": 9, \"hellos\": {\"3\": {\"message_id\": 7}}}' \
             WHERE key = 'space.hello.inv_a'",
        ] {
            db.with_conn(|conn| {
                conn.execute(sql, [])?;
                Ok(())
            })
            .unwrap();
            let now = signatures.signatures(&topics).await.unwrap()[&ChangeTopic::Spaces].clone();
            assert_eq!(now, last, "{sql}");
        }
        // The space ends, and its notice is dismissed.
        for sql in [
            "UPDATE spaces SET state = 'closed', ended_at = 'x' WHERE id = 'spc_a'",
            "DELETE FROM spaces WHERE id = 'spc_a'",
        ] {
            db.with_conn(|conn| {
                conn.execute(sql, [])?;
                Ok(())
            })
            .unwrap();
            let now = signatures.signatures(&topics).await.unwrap()[&ChangeTopic::Spaces].clone();
            assert_ne!(now, last, "{sql}");
            last = now;
        }
    }
}

#[async_trait::async_trait]
impl bento_ports::events::ChangeSignaturesPort for SQLiteChangeSignatures {
    async fn signatures(&self, topics: &HashSet<ChangeTopic>) -> Result<HashMap<ChangeTopic, String>, DomainError> {
        SQLiteChangeSignatures::signatures(self, topics).await
    }
}
