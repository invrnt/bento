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

fn signature(conn: &Connection, topic: ChangeTopic) -> Result<String, DbError> {
    let mut parts: Vec<Value> = Vec::new();
    match topic {
        ChangeTopic::Library => {
            parts.extend(row(conn, "assets", "updated_at")?);
            parts.extend(row(conn, "folders", "updated_at")?);
            parts.extend(row(conn, "albums", "updated_at")?);
            parts.push(scalar(conn, "SELECT count(*) FROM album_assets")?);
            parts.extend(row(conn, "thumbnails", "created_at")?);
        }
        ChangeTopic::Jobs => parts.extend(row(conn, "jobs", "updated_at")?),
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
        assert_eq!(before.len(), 4);
        assert_eq!(before[&ChangeTopic::Jobs], "0|");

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
}

#[async_trait::async_trait]
impl bento_ports::events::ChangeSignaturesPort for SQLiteChangeSignatures {
    async fn signatures(&self, topics: &HashSet<ChangeTopic>) -> Result<HashMap<ChangeTopic, String>, DomainError> {
        SQLiteChangeSignatures::signatures(self, topics).await
    }
}
