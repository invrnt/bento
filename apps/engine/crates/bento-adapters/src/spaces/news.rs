//! What the other members of a shared space added and sent to the trash, read from the items themselves.

use std::collections::{BTreeSet, HashSet};

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use rusqlite::{Connection, params};

use bento_domain::assets::AssetKind;
use bento_domain::errors::DomainError;
use bento_domain::space_news::{NewsItem, SpaceAction, SpaceEventKind};
use bento_domain::spaces::SpacePerson;
use bento_ports::spaces::SpaceNewsPort;

use super::attribution::member_names;
use super::trash_seen;
use crate::backup::sql::req_time;
use crate::db::Database;
use crate::db::models::format_datetime;
use crate::repositories::space_filter::in_live_folder;

pub struct SQLiteSpaceNews {
    db: Database,
}

impl SQLiteSpaceNews {
    pub fn new(db: Database) -> Self {
        Self { db }
    }
}

/// `?1` the space, `?2` this person, `?3` since when. An edited copy that another one replaced is not an item.
fn added_sql() -> String {
    format!(
        "SELECT added_by_user_id AS user_id, created_at AS at, id AS asset_id, \
         kind AS kind, filename AS name, folder_id AS folder_id, NULL AS replaced_by FROM assets INDEXED BY ix_assets_space_id \
         WHERE space_id = ?1 AND created_at >= ?3 AND added_by_user_id IS NOT NULL AND added_by_user_id != ?2 \
         AND deleted_at IS NULL AND replaced_by IS NULL AND {}",
        in_live_folder("assets")
    )
}

/// Only the folder itself is marked when one is sent to the trash: what is in it went there with it, or later when it
/// was put in it (`trash_seen`). An item counts from when this device saw it there, whatever date its op carried. The
/// modes are named so that `ix_assets_mode_deleted` finds the few rows in the trash. `replaced_by` is told only when it
/// is a version the same person added and is still here: any member can name a replacement.
fn trashed_sql() -> String {
    format!(
        "WITH RECURSIVE gone(folder_id, user_id, at) AS (\
         SELECT id, deleted_by_user_id, {folder_start} FROM folders WHERE deleted_at > '' AND +space_id = ?1 \
         UNION SELECT folders.id, CASE WHEN put.seen_at > gone.at THEN put.by_user_id ELSE gone.user_id END, \
         max(gone.at, coalesce(put.seen_at, gone.at)) \
         FROM folders JOIN gone ON folders.parent_id = gone.folder_id \
         LEFT JOIN trash_seen put ON put.entity = 'folder' AND put.entity_id = folders.id AND put.deleted_at IS NULL \
         WHERE folders.deleted_at IS NULL) \
         SELECT * FROM (\
         SELECT deleted_by_user_id AS user_id, {asset_start} AS at, id AS asset_id, kind AS kind, filename AS name, \
         folder_id AS folder_id, (SELECT newer.id FROM assets newer WHERE newer.id = assets.replaced_by \
         AND newer.space_id = assets.space_id AND newer.deleted_at IS NULL \
         AND newer.added_by_user_id = assets.deleted_by_user_id) AS replaced_by FROM assets \
         WHERE mode IN ('drive', 'photos') AND deleted_at > '' AND +space_id = ?1 \
         UNION ALL SELECT CASE WHEN put.seen_at > gone.at THEN put.by_user_id ELSE gone.user_id END, \
         max(gone.at, coalesce(put.seen_at, gone.at)), assets.id, assets.kind, assets.filename, assets.folder_id, NULL \
         FROM assets JOIN gone ON assets.folder_id = gone.folder_id \
         LEFT JOIN trash_seen put ON put.entity = 'asset' AND put.entity_id = assets.id AND put.deleted_at IS NULL \
         WHERE assets.deleted_at IS NULL) \
         WHERE at >= ?3 AND user_id IS NOT NULL AND user_id != ?2",
        folder_start = trash_seen::start_sql("folder", "folders"),
        asset_start = trash_seen::start_sql("asset", "assets"),
    )
}

fn actions(
    conn: &Connection,
    space_id: &str,
    me: i64,
    kind: SpaceEventKind,
    since: DateTime<Utc>,
) -> rusqlite::Result<Vec<SpaceAction>> {
    let names = member_names(conn, &BTreeSet::from([space_id]))?;
    let sql = match kind {
        SpaceEventKind::Added => added_sql(),
        SpaceEventKind::Trashed => trashed_sql(),
    };
    let mut statement = conn.prepare(&sql)?;
    let rows = statement.query_map(params![space_id, me, format_datetime(&since)], |row| {
        let user_id: i64 = row.get("user_id")?;
        let action = SpaceAction {
            user: SpacePerson {
                user_id,
                name: names.get(&(space_id.to_owned(), user_id)).cloned(),
            },
            kind,
            at: req_time(row, "at")?,
            item: NewsItem {
                asset_id: row.get("asset_id")?,
                // A kind of a newer version reads as any other file.
                kind: row.get::<_, String>("kind")?.parse().unwrap_or(AssetKind::Other),
                name: row.get("name")?,
                folder_id: row.get("folder_id")?,
            },
        };
        Ok((row.get::<_, Option<String>>("replaced_by")?, action))
    })?;
    let mut found = Vec::new();
    let mut versions = HashSet::new();
    for row in rows {
        // An edited copy takes the place of one item; whatever else says it was replaced by it is just gone.
        let (version, action) = row?;
        if !version.is_some_and(|version| versions.insert(version)) {
            found.push(action);
        }
    }
    Ok(found)
}

#[async_trait]
impl SpaceNewsPort for SQLiteSpaceNews {
    async fn others_did(
        &self,
        space_id: &str,
        me: i64,
        kind: SpaceEventKind,
        since: DateTime<Utc>,
    ) -> Result<Vec<SpaceAction>, DomainError> {
        Ok(self
            .db
            .with_conn(|conn| Ok(actions(conn, space_id, me, kind, since)?))?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::test_support::{migrated_database, now};
    use chrono::Duration;

    const SPACE: &str = "spc_a";

    fn text(at: DateTime<Utc>) -> String {
        format_datetime(&at)
    }

    struct Item {
        id: &'static str,
        kind: &'static str,
        folder: Option<&'static str>,
        by: Option<i64>,
        created: DateTime<Utc>,
        trashed: Option<(i64, DateTime<Utc>)>,
    }

    fn item(id: &'static str, by: Option<i64>, created: DateTime<Utc>) -> Item {
        Item {
            id,
            kind: "image",
            folder: None,
            by,
            created,
            trashed: None,
        }
    }

    fn add(db: &Database, space_id: &str, item: Item) {
        db.with_conn(|conn| {
            conn.execute(
                "INSERT INTO assets (id, kind, mode, folder_id, filename, original_filename, mime_type, size_bytes, sha256, \
                 processing_state, created_at, updated_at, deleted_at, space_id, added_by_user_id, deleted_by_user_id) \
                 VALUES (?1, ?8, 'photos', ?2, 'x.jpg', 'x.jpg', 'image/jpeg', 1, ?1, 'stored', ?3, ?3, ?4, ?5, ?6, ?7)",
                params![
                    item.id,
                    item.folder,
                    text(item.created),
                    item.trashed.map(|(_, at)| text(at)),
                    space_id,
                    item.by,
                    item.trashed.map(|(by, _)| by),
                    item.kind,
                ],
            )?;
            Ok(())
        })
        .unwrap();
    }

    fn folder(db: &Database, id: &str, parent: Option<&str>, trashed: Option<(i64, DateTime<Utc>)>) {
        db.with_conn(|conn| {
            conn.execute(
                "INSERT INTO folders (id, name, parent_id, created_at, updated_at, deleted_at, space_id, deleted_by_user_id) \
                 VALUES (?1, ?1, ?2, ?3, ?3, ?4, ?5, ?6)",
                params![
                    id,
                    parent,
                    text(now()),
                    trashed.map(|(_, at)| text(at)),
                    SPACE,
                    trashed.map(|(by, _)| by)
                ],
            )?;
            Ok(())
        })
        .unwrap();
    }

    async fn ids(news: &SQLiteSpaceNews, kind: SpaceEventKind, since: DateTime<Utc>) -> Vec<(String, i64)> {
        let mut found: Vec<(String, i64)> = news
            .others_did(SPACE, 1, kind, since)
            .await
            .unwrap()
            .into_iter()
            .map(|action| (action.item.asset_id, action.user.user_id))
            .collect();
        found.sort();
        found
    }

    #[tokio::test]
    async fn only_what_others_added_to_this_space_since_then() {
        let (_dir, db) = migrated_database();
        let since = now();
        let later = since + Duration::hours(1);
        db.with_conn(|conn| {
            conn.execute(
                "INSERT INTO spaces (id, kind, role, created_at, updated_at) VALUES ('spc_a', 'shared', 'owner', 'x', 'x')",
                [],
            )?;
            conn.execute(
                "INSERT INTO space_members (space_id, user_id, name, role, sign_pub, box_pub, key_version, added_at) \
                 VALUES ('spc_a', 2, 'Carlos', 'member', 'k', 'k', 1, 'x')",
                [],
            )?;
            Ok(())
        })
        .unwrap();
        add(&db, SPACE, item("theirs", Some(2), later));
        add(&db, SPACE, item("mine", Some(1), later));
        add(&db, SPACE, item("unsent", None, later));
        add(&db, SPACE, item("history", Some(2), since - Duration::hours(1)));
        add(&db, "spc_b", item("elsewhere", Some(2), later));
        add(
            &db,
            SPACE,
            Item {
                trashed: Some((2, later)),
                ..item("gone", Some(2), later)
            },
        );
        let news = SQLiteSpaceNews::new(db);
        assert_eq!(
            ids(&news, SpaceEventKind::Added, since).await,
            [("theirs".to_string(), 2)]
        );
        let actions = news.others_did(SPACE, 1, SpaceEventKind::Added, since).await.unwrap();
        assert_eq!(actions[0].user.name.as_deref(), Some("Carlos"));
        assert_eq!(actions[0].at, later);
    }

    #[tokio::test]
    async fn photos_and_videos_are_told_from_other_files() {
        let (_dir, db) = migrated_database();
        let since = now();
        let later = since + Duration::hours(1);
        folder(&db, "f_gone", None, Some((2, later)));
        for (id, kind, folder, trashed) in [
            ("photo", "image", None, None),
            ("clip", "video", None, None),
            ("note", "document", None, None),
            ("song", "audio", None, None),
            ("gone_photo", "image", None, Some((2, later))),
            ("gone_pdf", "pdf", None, Some((2, later))),
            ("inside_clip", "video", Some("f_gone"), None),
            ("inside_zip", "other", Some("f_gone"), None),
        ] {
            add(
                &db,
                SPACE,
                Item {
                    kind,
                    folder,
                    trashed,
                    ..item(id, Some(2), later)
                },
            );
        }
        let news = SQLiteSpaceNews::new(db);
        for (kind, expected) in [
            (
                SpaceEventKind::Added,
                [
                    ("clip", AssetKind::Video, None),
                    ("note", AssetKind::Document, None),
                    ("photo", AssetKind::Image, None),
                    ("song", AssetKind::Audio, None),
                ],
            ),
            (
                SpaceEventKind::Trashed,
                [
                    ("gone_pdf", AssetKind::Pdf, None),
                    ("gone_photo", AssetKind::Image, None),
                    ("inside_clip", AssetKind::Video, Some("f_gone")),
                    ("inside_zip", AssetKind::Other, Some("f_gone")),
                ],
            ),
        ] {
            let actions = news.others_did(SPACE, 1, kind, since).await.unwrap();
            let mut items: Vec<NewsItem> = actions.into_iter().map(|action| action.item).collect();
            items.sort_by(|left, right| left.asset_id.cmp(&right.asset_id));
            let expected = expected.map(|(asset_id, kind, folder_id)| NewsItem {
                asset_id: asset_id.into(),
                kind,
                name: "x.jpg".into(),
                folder_id: folder_id.map(str::to_owned),
            });
            assert_eq!(items, expected);
        }
    }

    #[tokio::test]
    async fn a_folder_in_the_trash_counts_what_went_with_it() {
        let (_dir, db) = migrated_database();
        let since = now();
        let later = since + Duration::hours(1);
        folder(&db, "f_gone", None, Some((2, later)));
        folder(&db, "f_inside", Some("f_gone"), None);
        folder(&db, "f_before", Some("f_gone"), Some((3, since - Duration::hours(1))));
        folder(&db, "f_mine", None, Some((1, later)));
        for (id, folder) in [
            ("a", "f_gone"),
            ("b", "f_inside"),
            ("before", "f_before"),
            ("mine", "f_mine"),
        ] {
            add(
                &db,
                SPACE,
                Item {
                    folder: Some(folder),
                    ..item(id, Some(2), since)
                },
            );
        }
        add(
            &db,
            SPACE,
            Item {
                trashed: Some((3, later)),
                ..item("alone", Some(1), since)
            },
        );
        let news = SQLiteSpaceNews::new(db);
        assert_eq!(
            ids(&news, SpaceEventKind::Trashed, since).await,
            [("a".to_string(), 2), ("alone".to_string(), 3), ("b".to_string(), 2)]
        );
        assert!(
            ids(&news, SpaceEventKind::Added, since).await.is_empty(),
            "none is still there"
        );
    }

    fn exec(db: &Database, sql: &str) {
        db.with_conn(|conn| {
            conn.execute_batch(sql)?;
            Ok(())
        })
        .unwrap();
    }

    fn stamp(db: &Database, entity: &str, id: &str, deleted: Option<DateTime<Utc>>, seen: DateTime<Utc>, by: i64) {
        db.with_conn(|conn| {
            conn.execute(
                "INSERT INTO trash_seen (entity, entity_id, space_id, deleted_at, seen_at, by_user_id) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![entity, id, SPACE, deleted.map(text), text(seen), by],
            )?;
            Ok(())
        })
        .unwrap();
    }

    #[tokio::test]
    async fn a_date_of_long_ago_does_not_hide_what_just_went_to_the_trash() {
        let (_dir, db) = migrated_database();
        let since = now();
        let (later, long_ago) = (since + Duration::hours(1), since - Duration::days(900));
        folder(&db, "f_gone", None, Some((2, long_ago)));
        stamp(&db, "folder", "f_gone", Some(long_ago), later, 2);
        // Trashed before, by this person; somebody put more in it later.
        folder(&db, "f_mine", None, Some((1, long_ago)));
        folder(&db, "f_put", Some("f_mine"), None);
        stamp(&db, "folder", "f_put", None, later, 3);
        for (id, folder) in [
            ("inside", "f_gone"),
            ("put_a", "f_mine"),
            ("put_b", "f_put"),
            ("old", "f_mine"),
        ] {
            add(
                &db,
                SPACE,
                Item {
                    folder: Some(folder),
                    ..item(id, Some(1), long_ago)
                },
            );
        }
        stamp(&db, "asset", "put_a", None, later, 2);
        for (id, seen) in [("alone", later), ("before", since - Duration::hours(1))] {
            add(
                &db,
                SPACE,
                Item {
                    trashed: Some((2, long_ago)),
                    ..item(id, Some(1), long_ago)
                },
            );
            stamp(&db, "asset", id, Some(long_ago), seen, 2);
        }
        let news = SQLiteSpaceNews::new(db);
        assert_eq!(
            ids(&news, SpaceEventKind::Trashed, since).await,
            [("alone", 2), ("inside", 2), ("put_a", 2), ("put_b", 3)].map(|(id, by)| (id.to_string(), by))
        );
    }

    #[tokio::test]
    async fn only_a_version_of_the_same_person_explains_a_replaced_item() {
        let (_dir, db) = migrated_database();
        let since = now();
        let later = since + Duration::hours(1);
        add(&db, SPACE, item("edited", Some(2), since));
        add(&db, SPACE, item("somebody_elses", Some(3), since));
        for id in ["original", "twin", "blamed", "dangling"] {
            add(
                &db,
                SPACE,
                Item {
                    trashed: Some((2, later)),
                    ..item(id, Some(1), since)
                },
            );
        }
        exec(
            &db,
            "UPDATE assets SET replaced_by = 'edited' WHERE id IN ('original', 'twin'); \
             UPDATE assets SET replaced_by = 'somebody_elses' WHERE id = 'blamed'; \
             UPDATE assets SET replaced_by = 'nothing' WHERE id = 'dangling';",
        );
        let news = SQLiteSpaceNews::new(db);
        // One of the two is the version of `edited`.
        assert_eq!(ids(&news, SpaceEventKind::Trashed, since).await.len(), 3);
    }

    #[tokio::test]
    async fn a_kind_of_a_newer_version_is_told_as_a_file() {
        let (_dir, db) = migrated_database();
        let since = now();
        add(
            &db,
            SPACE,
            Item {
                kind: "hologram",
                ..item("future", Some(2), since)
            },
        );
        let news = SQLiteSpaceNews::new(db);
        let actions = news.others_did(SPACE, 1, SpaceEventKind::Added, since).await.unwrap();
        assert_eq!(actions[0].item.kind, AssetKind::Other);
    }
}
