//! Port of `bento/adapters/ocr/sqlite_pages.py`: PDF page text and OCR completion on the SQLite catalog.

use std::collections::HashSet;
use std::sync::Arc;

use async_trait::async_trait;
use bento_domain::errors::DomainError;
use bento_domain::sync::SyncEntity;
use bento_ports::indexing::OCRCompletionPort;
use bento_ports::repositories::ClockPort;
use chrono::{DateTime, Utc};
use rusqlite::types::Value;

use crate::db::engine::Database;
use crate::db::models::format_datetime;
use crate::repositories::batching::{chunks, placeholders, text_values};
use crate::repositories::ids::new_id;

#[derive(Clone)]
pub struct SQLitePDFPageTextCatalog {
    database: Database,
    clock: Arc<dyn ClockPort>,
}

impl SQLitePDFPageTextCatalog {
    pub fn new(database: Database, clock: Arc<dyn ClockPort>) -> Self {
        Self { database, clock }
    }

    pub async fn save_page_text(&self, asset_id: &str, page_number: i64, text: &str) -> Result<(), DomainError> {
        let asset_id = asset_id.to_string();
        let text = text.to_string();
        let created_at = format_datetime(&self.clock.now());
        self.database
            .transaction_async(move |session| {
                session.delete_where(
                    "pdf_pages",
                    "asset_id = ? AND page_number = ?",
                    &[Value::Text(asset_id.clone()), Value::Integer(page_number)],
                )?;
                session.insert(
                    "pdf_pages",
                    &[
                        ("id", Value::Text(new_id("pdfpage"))),
                        ("asset_id", Value::Text(asset_id)),
                        ("page_number", Value::Integer(page_number)),
                        ("text", Value::Text(text)),
                        ("created_at", Value::Text(created_at)),
                    ],
                )
            })
            .await
            .map_err(DomainError::from)
    }
}

/// `OCRCompletionPort` backed by local checks, synced `asset_index.ocr_text` clocks, and `ocr_blocks`.
#[derive(Clone)]
pub struct SQLiteOCRCompletionStore {
    database: Database,
}

impl SQLiteOCRCompletionStore {
    pub fn new(database: Database) -> Self {
        Self { database }
    }
}

#[async_trait]
impl OCRCompletionPort for SQLiteOCRCompletionStore {
    async fn has_ocr_completed(&self, asset_id: &str) -> Result<bool, DomainError> {
        let completed = self.assets_with_ocr_completed(&[asset_id.to_string()]).await?;
        Ok(completed.contains(asset_id))
    }

    async fn assets_with_ocr_completed(&self, asset_ids: &[String]) -> Result<HashSet<String>, DomainError> {
        if asset_ids.is_empty() {
            return Ok(HashSet::new());
        }
        let batches = chunks(asset_ids);
        self.database
            .with_conn_async(move |conn| {
                let mut completed: HashSet<String> = HashSet::new();
                let ids_where = |conn: &rusqlite::Connection, sql: &str, params: Vec<Value>| -> rusqlite::Result<Vec<String>> {
                    let mut statement = conn.prepare(sql)?;
                    let rows = statement.query_map(rusqlite::params_from_iter(params.iter()), |row| row.get::<_, String>(0))?;
                    rows.collect()
                };
                for batch in batches {
                    completed.extend(ids_where(
                        conn,
                        &format!("SELECT asset_id FROM asset_ocr_checks WHERE asset_id IN ({})", placeholders(batch.len())),
                        text_values(&batch),
                    )?);
                    let remaining: Vec<&String> = batch.iter().filter(|id| !completed.contains(*id)).collect();
                    if remaining.is_empty() {
                        continue;
                    }
                    let mut params =
                        vec![Value::Text(SyncEntity::AssetIndex.as_str().to_string()), Value::Text("ocr_text".to_string())];
                    params.extend(text_values(&remaining));
                    completed.extend(ids_where(
                        conn,
                        &format!(
                            "SELECT entity_id FROM sync_field_clocks WHERE entity = ? AND field = ? AND entity_id IN ({})",
                            placeholders(remaining.len())
                        ),
                        params,
                    )?);
                    let remaining: Vec<&String> = batch.iter().filter(|id| !completed.contains(*id)).collect();
                    if remaining.is_empty() {
                        continue;
                    }
                    completed.extend(ids_where(
                        conn,
                        &format!(
                            "SELECT DISTINCT asset_id FROM ocr_blocks WHERE asset_id IN ({})",
                            placeholders(remaining.len())
                        ),
                        text_values(&remaining),
                    )?);
                }
                Ok(completed)
            })
            .await
            .map_err(DomainError::from)
    }

    async fn mark_ocr_checked(&self, asset_id: &str, at: DateTime<Utc>) -> Result<(), DomainError> {
        let values = vec![
            ("asset_id", Value::Text(asset_id.to_string())),
            ("checked_at", Value::Text(format_datetime(&at))),
        ];
        self.database
            .transaction_async(move |session| session.upsert("asset_ocr_checks", &values))
            .await
            .map_err(DomainError::from)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::test_support::migrated_database;

    #[tokio::test]
    async fn no_assets_means_no_query_and_unknown_assets_are_not_completed() {
        let (_dir, database) = migrated_database();
        let store = SQLiteOCRCompletionStore::new(database);
        assert!(store.assets_with_ocr_completed(&[]).await.unwrap().is_empty());
        assert!(!store.has_ocr_completed("asset_missing").await.unwrap());
    }
}

#[async_trait]
impl bento_ports::indexing::PDFPageTextCatalogPort for SQLitePDFPageTextCatalog {
    async fn save_page_text(&self, asset_id: &str, page_number: i64, text: &str) -> Result<(), DomainError> {
        SQLitePDFPageTextCatalog::save_page_text(self, asset_id, page_number, text).await
    }
}

#[async_trait]
impl bento_ports::indexing::PDFPageTextPort for SQLitePDFPageTextCatalog {
    async fn save_page_text(&self, asset_id: &str, page_number: i64, text: &str) -> Result<(), DomainError> {
        SQLitePDFPageTextCatalog::save_page_text(self, asset_id, page_number, text).await
    }
}
