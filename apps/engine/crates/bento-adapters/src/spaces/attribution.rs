//! Who added what in shared spaces, for the listings (`added_by`, `deleted_by`).

use std::collections::{BTreeSet, HashMap};

use async_trait::async_trait;
use rusqlite::types::Value;
use rusqlite::{Connection, params_from_iter};

use bento_domain::errors::DomainError;
use bento_domain::spaces::SpacePerson;
use bento_ports::spaces::{SpaceAttributionPort, SpaceItemKind};

use crate::db::Database;
use crate::repositories::batching::{chunks, in_condition};

/// `(space id, user id)` to name.
pub(crate) type MemberNames = HashMap<(String, i64), String>;

/// Names of every member of `space_ids` this device knows, former ones included: a space has a handful of them.
pub(crate) fn member_names(conn: &Connection, space_ids: &BTreeSet<&str>) -> rusqlite::Result<MemberNames> {
    let mut names = MemberNames::new();
    let mut statement =
        conn.prepare("SELECT user_id, name FROM space_members WHERE space_id = ? AND name IS NOT NULL AND name != ''")?;
    for space_id in space_ids {
        let rows = statement.query_map([space_id], |row| Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?)))?;
        for row in rows {
            let (user_id, name) = row?;
            names.insert(((*space_id).to_owned(), user_id), name);
        }
    }
    Ok(names)
}

pub struct SQLiteSpaceAttribution {
    db: Database,
}

impl SQLiteSpaceAttribution {
    pub fn new(db: Database) -> Self {
        Self { db }
    }
}

#[async_trait]
impl SpaceAttributionPort for SQLiteSpaceAttribution {
    async fn added_by(&self, kind: SpaceItemKind, ids: &[String]) -> Result<HashMap<String, SpacePerson>, DomainError> {
        let table = match kind {
            SpaceItemKind::Asset => "assets",
            SpaceItemKind::Folder => "folders",
            SpaceItemKind::Album => "albums",
        };
        Ok(self.db.with_conn(|conn| {
            let mut people = HashMap::new();
            for chunk in chunks(ids) {
                let (condition, params): (String, Vec<Value>) = in_condition("item.id", &chunk);
                let mut statement = conn.prepare(&format!(
                    "SELECT item.id, item.added_by_user_id, member.name FROM {table} AS item \
                     LEFT JOIN space_members AS member \
                     ON member.space_id = item.space_id AND member.user_id = item.added_by_user_id \
                     WHERE {condition} AND item.added_by_user_id IS NOT NULL"
                ))?;
                let rows = statement.query_map(params_from_iter(params.iter()), |row| {
                    let name: Option<String> = row.get(2)?;
                    Ok((
                        row.get::<_, String>(0)?,
                        SpacePerson {
                            user_id: row.get(1)?,
                            name: name.filter(|name| !name.is_empty()),
                        },
                    ))
                })?;
                for row in rows {
                    let (id, person) = row?;
                    people.insert(id, person);
                }
            }
            Ok(people)
        })?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::test_support::migrated_database;

    const SEED: &str = "
INSERT INTO spaces (id, kind, role, created_at, updated_at) VALUES
  ('spc_a', 'shared', 'owner', '2026-01-01 12:00:00.000000', '2026-01-01 12:00:00.000000'),
  ('spc_b', 'shared', 'member', '2026-01-01 12:00:00.000000', '2026-01-01 12:00:00.000000');
INSERT INTO space_members (space_id, user_id, name, role, sign_pub, box_pub, key_version, added_at) VALUES
  ('spc_a', 7, 'Ana Demo', 'owner', '', '', 1, '2026-01-01 12:00:00.000000'),
  ('spc_b', 7, '', 'member', '', '', 1, '2026-01-01 12:00:00.000000');
INSERT INTO folders (id, name, created_at, updated_at, space_id, added_by_user_id) VALUES
  ('a', 'a', '2026-01-01 12:00:00.000000', '2026-01-01 12:00:00.000000', 'spc_a', 7),
  ('b', 'b', '2026-01-01 12:00:00.000000', '2026-01-01 12:00:00.000000', 'spc_b', 7),
  ('c', 'c', '2026-01-01 12:00:00.000000', '2026-01-01 12:00:00.000000', 'spc_a', 9),
  ('personal', 'p', '2026-01-01 12:00:00.000000', '2026-01-01 12:00:00.000000', 'personal', NULL);
";

    #[tokio::test]
    async fn authors_are_named_from_the_members_of_the_item_s_own_space() {
        let (_dir, db) = migrated_database();
        db.with_conn(|conn| {
            conn.execute_batch(SEED)?;
            Ok(())
        })
        .unwrap();
        let attribution = SQLiteSpaceAttribution::new(db.clone());
        let ids: Vec<String> = ["a", "b", "c", "personal", "missing"].map(String::from).to_vec();
        let people = attribution.added_by(SpaceItemKind::Folder, &ids).await.unwrap();
        let person = |user_id, name: Option<&str>| SpacePerson {
            user_id,
            name: name.map(str::to_owned),
        };
        // The same account may be known by another name in another space, or by none yet.
        assert_eq!(people.len(), 3);
        assert_eq!(people["a"], person(7, Some("Ana Demo")));
        assert_eq!(people["b"], person(7, None));
        assert_eq!(people["c"], person(9, None));
        assert!(
            attribution
                .added_by(SpaceItemKind::Asset, &ids)
                .await
                .unwrap()
                .is_empty()
        );

        let names = db
            .with_conn(|conn| Ok(member_names(conn, &BTreeSet::from(["spc_a", "spc_b"]))?))
            .unwrap();
        assert_eq!(
            names,
            MemberNames::from([(("spc_a".to_owned(), 7), "Ana Demo".to_owned())])
        );
    }
}
