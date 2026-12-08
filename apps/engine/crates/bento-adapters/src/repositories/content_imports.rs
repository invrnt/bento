//! Port of `bento/adapters/repositories/content_imports.py`: SQLite `ContentImportStorePort`, Android fd imports
//! kept across process restarts (device-local).

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use rusqlite::Connection;
use rusqlite::types::Value;

use bento_domain::errors::DomainError;
use bento_domain::imports::{ContentImport, ImportItemState};
use bento_domain::spaces::PERSONAL_SPACE_ID;
use bento_ports::imports::ContentImportStorePort;

use crate::db::engine::{Database, DbError};
use crate::db::models::{ContentImportItemModel, ContentImportModel, Model, format_datetime, get_model, query_models};
use crate::repositories::batching::{in_condition, placeholders, text_values};

#[derive(Clone)]
pub struct SQLiteContentImportStore {
    db: Database,
}

impl SQLiteContentImportStore {
    pub fn new(db: Database) -> Self {
        Self { db }
    }

    pub fn create_sync(&self, job: &ContentImport, owner: &str, at: DateTime<Utc>) -> Result<(), DbError> {
        self.db.transaction(|session| {
            session.insert_model(&ContentImportModel {
                id: job.id.clone(),
                owner: owner.to_string(),
                folder_id: job.folder_id.clone(),
                album_id: job.album_id.clone(),
                created_at: at,
                finished_at: None,
                dismissed_at: None,
                space_id: PERSONAL_SPACE_ID.to_string(),
            })?;
            for item in &job.items {
                session.insert_model(&item_model(&job.id, item))?;
            }
            Ok(())
        })
    }

    pub fn save_item_sync(&self, import_id: &str, item: &ImportItemState) -> Result<(), DbError> {
        self.db
            .transaction(|session| session.merge_model(&item_model(import_id, item)))
    }

    pub fn finish_sync(&self, import_id: &str, at: DateTime<Utc>) -> Result<(), DbError> {
        self.db.transaction(|session| {
            session.update_where(
                ContentImportModel::TABLE,
                &[("finished_at", Value::Text(format_datetime(&at)))],
                "id = ? AND finished_at IS NULL",
                &[Value::Text(import_id.to_string())],
            )?;
            Ok(())
        })
    }

    pub fn get_sync(&self, import_id: &str) -> Result<Option<ContentImport>, DbError> {
        self.db.with_conn(
            |conn| match get_model::<ContentImportModel>(conn, &[Value::Text(import_id.to_string())])? {
                Some(model) => Ok(Some(job(conn, &model)?)),
                None => Ok(None),
            },
        )
    }

    pub fn unfinished_sync(&self, other_than_owner: &str) -> Result<Vec<ContentImport>, DbError> {
        self.db.with_conn(|conn| {
            let sql = format!(
                "{} WHERE content_imports.finished_at IS NULL AND content_imports.owner != ?",
                ContentImportModel::select_sql()
            );
            let models = query_models::<ContentImportModel>(conn, &sql, &[Value::Text(other_than_owner.to_string())])?;
            models.iter().map(|model| job(conn, model)).collect()
        })
    }

    pub fn replace_items_sync(&self, job: &ContentImport, finished_at: DateTime<Utc>) -> Result<(), DbError> {
        self.db.transaction(|session| {
            for item in &job.items {
                session.merge_model(&item_model(&job.id, item))?;
            }
            session.update_where(
                ContentImportModel::TABLE,
                &[("finished_at", Value::Text(format_datetime(&finished_at)))],
                "id = ? AND finished_at IS NULL",
                &[Value::Text(job.id.clone())],
            )?;
            Ok(())
        })
    }

    pub fn dismiss_sync(&self, import_id: &str, at: DateTime<Utc>) -> Result<bool, DbError> {
        self.db.transaction(|session| {
            let changed = session.update_where(
                ContentImportModel::TABLE,
                &[("dismissed_at", Value::Text(format_datetime(&at)))],
                "id = ? AND finished_at IS NOT NULL",
                &[Value::Text(import_id.to_string())],
            )?;
            Ok(changed > 0)
        })
    }

    pub fn prune_sync(&self, keep: i64) -> Result<(), DbError> {
        self.db.transaction(|session| {
            let stale: Vec<String> = {
                let mut statement = session.conn().prepare(
                    "SELECT id FROM content_imports WHERE finished_at IS NOT NULL \
                     ORDER BY finished_at DESC, id DESC LIMIT -1 OFFSET ?",
                )?;
                let rows = statement.query_map([keep.max(0)], |row| row.get::<_, String>(0))?;
                rows.collect::<rusqlite::Result<_>>()?
            };
            for chunk in stale.chunks(500) {
                let marks = placeholders(chunk.len());
                session.delete_where(
                    ContentImportItemModel::TABLE,
                    &format!("import_id IN ({marks})"),
                    &text_values(chunk),
                )?;
                session.delete_where(
                    ContentImportModel::TABLE,
                    &format!("id IN ({marks})"),
                    &text_values(chunk),
                )?;
            }
            Ok(())
        })
    }
}

fn item_model(import_id: &str, item: &ImportItemState) -> ContentImportItemModel {
    ContentImportItemModel {
        import_id: import_id.to_string(),
        client_index: item.client_index,
        status: item.status.clone(),
        asset_id: item.asset_id.clone(),
        error_code: item.error.clone(),
    }
}

fn job(conn: &Connection, model: &ContentImportModel) -> Result<ContentImport, DbError> {
    let (condition, params) = in_condition("content_import_items.import_id", &[model.id.as_str()]);
    let sql = format!(
        "{} WHERE {condition} ORDER BY content_import_items.client_index",
        ContentImportItemModel::select_sql()
    );
    let items = query_models::<ContentImportItemModel>(conn, &sql, &params)?;
    Ok(ContentImport {
        id: model.id.clone(),
        items: items
            .into_iter()
            .map(|row| ImportItemState {
                client_index: row.client_index,
                status: row.status,
                asset_id: row.asset_id,
                error: row.error_code,
            })
            .collect(),
        folder_id: model.folder_id.clone(),
        album_id: model.album_id.clone(),
        done: model.finished_at.is_some(),
        dismissed: model.dismissed_at.is_some(),
    })
}

#[async_trait]
impl ContentImportStorePort for SQLiteContentImportStore {
    async fn create(&self, job: &ContentImport, owner: &str, at: DateTime<Utc>) -> Result<(), DomainError> {
        Ok(self.create_sync(job, owner, at)?)
    }

    async fn save_item(&self, import_id: &str, item: &ImportItemState) -> Result<(), DomainError> {
        Ok(self.save_item_sync(import_id, item)?)
    }

    async fn finish(&self, import_id: &str, at: DateTime<Utc>) -> Result<(), DomainError> {
        Ok(self.finish_sync(import_id, at)?)
    }

    async fn get(&self, import_id: &str) -> Result<Option<ContentImport>, DomainError> {
        Ok(self.get_sync(import_id)?)
    }

    async fn unfinished(&self, other_than_owner: &str) -> Result<Vec<ContentImport>, DomainError> {
        Ok(self.unfinished_sync(other_than_owner)?)
    }

    async fn replace_items(&self, job: &ContentImport, finished_at: DateTime<Utc>) -> Result<(), DomainError> {
        Ok(self.replace_items_sync(job, finished_at)?)
    }

    async fn dismiss(&self, import_id: &str, at: DateTime<Utc>) -> Result<bool, DomainError> {
        Ok(self.dismiss_sync(import_id, at)?)
    }

    async fn prune(&self, keep: i64) -> Result<(), DomainError> {
        Ok(self.prune_sync(keep)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::test_support::{migrated_database, now};

    fn import(id: &str) -> ContentImport {
        ContentImport {
            id: id.into(),
            items: vec![ImportItemState::new(0), ImportItemState::new(1)],
            folder_id: None,
            album_id: None,
            done: false,
            dismissed: false,
        }
    }

    #[tokio::test]
    async fn imports_survive_restarts_finish_dismiss_and_prune() {
        let (_dir, db) = migrated_database();
        let store = SQLiteContentImportStore::new(db);
        store.create(&import("imp_1"), "owner_a", now()).await.unwrap();
        store.create(&import("imp_2"), "owner_b", now()).await.unwrap();
        let mut item = ImportItemState::new(1);
        item.status = "done".into();
        item.asset_id = Some("asset_1".into());
        store.save_item("imp_1", &item).await.unwrap();

        let loaded = store.get("imp_1").await.unwrap().unwrap();
        assert_eq!(loaded.items[1], item);
        assert!(!loaded.done);
        assert_eq!(
            store
                .unfinished("owner_b")
                .await
                .unwrap()
                .iter()
                .map(|job| job.id.clone())
                .collect::<Vec<_>>(),
            vec!["imp_1"]
        );

        assert!(!store.dismiss("imp_1", now()).await.unwrap());
        store.finish("imp_1", now()).await.unwrap();
        assert!(store.dismiss("imp_1", now()).await.unwrap());
        let finished = store.get("imp_1").await.unwrap().unwrap();
        assert!(finished.done && finished.dismissed);

        store
            .replace_items(&import("imp_2"), now() + chrono::TimeDelta::seconds(1))
            .await
            .unwrap();
        store.prune(1).await.unwrap();
        assert!(store.get("imp_1").await.unwrap().is_none());
        assert!(store.get("imp_2").await.unwrap().is_some());
    }
}
