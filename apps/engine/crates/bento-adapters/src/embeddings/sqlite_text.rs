//! Port of `bento/adapters/embeddings/sqlite_text.py`: embedding text and metadata context from the catalog.

use std::collections::BTreeSet;

use async_trait::async_trait;
use bento_domain::errors::DomainError;
use bento_domain::indexing::AssetIndexingMetadata;
use bento_ports::indexing::EmbeddingMetadataContextPort;
use rusqlite::OptionalExtension;

use crate::db::engine::Database;
use crate::search::sqlite_fts::preferred_text_rows;

#[derive(Clone)]
pub struct SQLiteEmbeddingTextCatalog {
    database: Database,
}

impl SQLiteEmbeddingTextCatalog {
    pub fn new(database: Database) -> Self {
        Self { database }
    }

    /// Document text (text files, PDF text layers) first, then metadata; OCR text only without document text.
    pub async fn text_for_asset(&self, asset_id: &str) -> Result<Option<String>, DomainError> {
        let asset_id = asset_id.to_string();
        let rows = self
            .database
            .with_conn_async(move |conn| {
                let mut statement =
                    conn.prepare("SELECT source, text FROM asset_text WHERE asset_id = ? ORDER BY source ASC, id ASC")?;
                let rows = statement
                    .query_map([&asset_id], |row| {
                        Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
                    })?
                    .collect::<rusqlite::Result<Vec<_>>>()?;
                Ok(rows)
            })
            .await
            .map_err(DomainError::from)?;
        let texts: Vec<String> = preferred_text_rows(&rows)
            .into_iter()
            .map(|(_, text)| text.trim().to_string())
            .filter(|text| !text.is_empty())
            .collect();
        let text = texts.join("\n");
        Ok((!text.is_empty()).then_some(text))
    }
}

/// `EmbeddingMetadataContextPort` reading live folder, album, and source context for an asset.
#[derive(Clone)]
pub struct SQLiteEmbeddingMetadataContext {
    database: Database,
}

impl SQLiteEmbeddingMetadataContext {
    pub fn new(database: Database) -> Self {
        Self { database }
    }
}

#[async_trait]
impl EmbeddingMetadataContextPort for SQLiteEmbeddingMetadataContext {
    async fn metadata_context_for_asset(&self, asset_id: &str) -> Result<AssetIndexingMetadata, DomainError> {
        let asset_id = asset_id.to_string();
        self.database
            .with_conn_async(move |conn| {
                let folder_name: Option<String> = conn
                    .query_row(
                        "SELECT folders.name FROM folders JOIN assets ON assets.folder_id = folders.id \
                         WHERE assets.id = ? AND folders.deleted_at IS NULL",
                        [&asset_id],
                        |row| row.get(0),
                    )
                    .optional()?;
                let mut statement = conn.prepare(
                    "SELECT albums.title FROM albums JOIN album_assets ON album_assets.album_id = albums.id \
                     WHERE album_assets.asset_id = ? AND albums.deleted_at IS NULL \
                     ORDER BY albums.title ASC, albums.id ASC",
                )?;
                let album_titles = statement
                    .query_map([&asset_id], |row| row.get::<_, Option<String>>(0))?
                    .collect::<rusqlite::Result<Vec<_>>>()?
                    .into_iter()
                    .flatten()
                    .filter(|title| !title.trim().is_empty())
                    .collect();
                let mut statement = conn.prepare("SELECT label, bucket_kind FROM asset_sources WHERE asset_id = ?")?;
                let source_rows = statement
                    .query_map([&asset_id], |row| {
                        Ok((row.get::<_, Option<String>>(0)?, row.get::<_, Option<String>>(1)?))
                    })?
                    .collect::<rusqlite::Result<Vec<_>>>()?;
                let labels: BTreeSet<String> = source_rows
                    .iter()
                    .filter_map(|(label, _)| {
                        label
                            .as_deref()
                            .map(str::trim)
                            .filter(|text| !text.is_empty())
                            .map(String::from)
                    })
                    .collect();
                let buckets: BTreeSet<String> = source_rows
                    .iter()
                    .filter_map(|(_, bucket)| {
                        bucket
                            .as_deref()
                            .map(str::trim)
                            .filter(|text| !text.is_empty())
                            .map(String::from)
                    })
                    .collect();
                Ok(AssetIndexingMetadata {
                    folder_name: folder_name.filter(|name| !name.is_empty()),
                    album_titles,
                    source_labels: labels.into_iter().collect(),
                    source_bucket_kinds: buckets.into_iter().collect(),
                })
            })
            .await
            .map_err(DomainError::from)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::test_support::migrated_database;

    #[tokio::test]
    async fn unknown_asset_has_no_text_and_empty_context() {
        let (_dir, database) = migrated_database();
        assert_eq!(
            SQLiteEmbeddingTextCatalog::new(database.clone())
                .text_for_asset("asset_x")
                .await
                .unwrap(),
            None
        );
        let context = SQLiteEmbeddingMetadataContext::new(database)
            .metadata_context_for_asset("asset_x")
            .await
            .unwrap();
        assert_eq!(context, AssetIndexingMetadata::default());
    }
}

#[async_trait]
impl bento_ports::indexing::EmbeddingTextCatalogPort for SQLiteEmbeddingTextCatalog {
    async fn text_for_asset(&self, asset_id: &str) -> Result<Option<String>, DomainError> {
        SQLiteEmbeddingTextCatalog::text_for_asset(self, asset_id).await
    }
}
