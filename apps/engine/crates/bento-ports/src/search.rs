//! Port of `bento/ports/search.py`. Owner: see docs/architecture/rust-migration.md.

use async_trait::async_trait;

use bento_domain::assets::Asset;
use bento_domain::errors::DomainError;
use bento_domain::indexing::{EmbeddingRecord, OCRBlock};
use bento_domain::search::{SearchQuery, SearchResults};

#[async_trait]
pub trait SearchIndexPort: Send + Sync {
    async fn index_asset(&self, asset: &Asset) -> Result<(), DomainError>;

    async fn index_ocr(&self, block: &OCRBlock) -> Result<(), DomainError>;

    async fn index_embedding(&self, record: &EmbeddingRecord) -> Result<(), DomainError>;

    async fn remove_asset(&self, asset_id: &str) -> Result<(), DomainError>;

    async fn search(&self, query: &SearchQuery) -> Result<SearchResults, DomainError>;
}
