//! What the other members of a shared space added and sent to the trash, read from the items themselves.

use std::collections::BTreeSet;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use rusqlite::{Connection, params};

use bento_domain::errors::DomainError;
use bento_domain::space_news::{NewsItem, SpaceAction, SpaceEventKind};
use bento_domain::spaces::SpacePerson;
use bento_ports::spaces::SpaceNewsPort;

use super::attribution::member_names;
use crate::backup::sql::{parse_enum, req_time};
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
         kind AS kind, filename AS name, folder_id AS folder_id FROM assets INDEXED BY ix_assets_space_id \
         WHERE space_id = ?1 AND created_at >= ?3 AND added_by_user_id IS NOT NULL AND added_by_user_id != ?2 \
         AND deleted_at IS NULL AND replaced_by IS NULL AND {}",
        in_live_folder("assets")
    )
}

/// Only the folder itself is marked when one is sent to the trash: what is in it went there with it. The modes are
/// named so that `ix_assets_mode_deleted` finds the few rows in the trash.
const TRASHED_SQL: &str = "WITH RECURSIVE gone(folder_id, user_id, at) AS (\
     SELECT id, deleted_by_user_id, deleted_at FROM folders WHERE deleted_at >= ?3 AND +space_id = ?1 \
     AND deleted_by_user_id IS NOT NULL AND deleted_by_user_id != ?2 \
     UNION SELECT folders.id, gone.user_id, gone.at FROM folders JOIN gone ON folders.parent_id = gone.folder_id \
     WHERE folders.deleted_at IS NULL) \
     SELECT deleted_by_user_id AS user_id, deleted_at AS at, id AS asset_id, kind AS kind, filename AS name, \
     folder_id AS folder_id FROM assets \
     WHERE mode IN ('drive', 'photos') AND deleted_at >= ?3 AND +space_id = ?1 AND deleted_by_user_id IS NOT NULL \
     AND deleted_by_user_id != ?2 AND replaced_by IS NULL \
     UNION ALL SELECT gone.user_id, gone.at, assets.id, assets.kind, assets.filename, assets.folder_id \
     FROM assets JOIN gone ON assets.folder_id = gone.folder_id \
     WHERE assets.deleted_at IS NULL AND assets.replaced_by IS NULL";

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
        SpaceEventKind::Trashed => TRASHED_SQL.to_owned(),
    };
    let mut statement = conn.prepare(&sql)?;
    let rows = statement.query_map(params![space_id, me, format_datetime(&since)], |row| {
        let user_id: i64 = row.get("user_id")?;
        Ok(SpaceAction {
            user: SpacePerson {
                user_id,
                name: names.get(&(space_id.to_owned(), user_id)).cloned(),
            },
            kind,
            at: req_time(row, "at")?,
            item: NewsItem {
                asset_id: row.get("asset_id")?,
                kind: parse_enum(&row.get::<_, String>("kind")?)?,
                name: row.get("name")?,
                folder_id: row.get("folder_id")?,
            },
        })
    })?;
    rows.collect()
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
    use bento_domain::assets::AssetKind;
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
}
