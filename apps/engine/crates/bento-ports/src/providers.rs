//! Port of `bento/ports/providers.py`. Owner: see docs/architecture/rust-migration.md.

use std::path::Path;
use std::sync::Arc;

use async_trait::async_trait;

use bento_domain::errors::DomainError;
use bento_domain::indexing::{EmbeddingRecord, ExtractedText, OCRBlock};
use bento_domain::smart_search::{EmbeddingSpace, Vector};

#[async_trait]
pub trait OCRProviderPort: Send + Sync {
    async fn is_enabled(&self) -> Result<bool, DomainError>;

    async fn extract_text(&self, asset_id: &str, source_ref: &str) -> Result<Vec<OCRBlock>, DomainError>;
}

/// Called between pages; an `Err` (e.g. a bounded worker run reaching `check_safe_boundary`) stops the
/// extraction and is propagated unchanged.
pub type Checkpoint = Arc<dyn Fn() -> Result<(), DomainError> + Send + Sync>;

/// Reads the text a document already contains (plain text files, a PDF's text layer); never OCR, never renders.
///
/// Implementations cap what they read (`domain::indexing` limits), return an empty `ExtractedText` for files that
/// hold no readable text (binary content, encrypted PDFs), and fail with `ValidationFailedError` for files they
/// cannot parse. `checkpoint` is called between pages: bounded worker runs stop there (`check_safe_boundary`).
#[async_trait]
pub trait TextExtractorPort: Send + Sync {
    fn supports(&self, mime_type: &str) -> bool;

    /// Python default: `checkpoint = None`.
    async fn extract(
        &self,
        source_path: &Path,
        mime_type: &str,
        checkpoint: Option<Checkpoint>,
    ) -> Result<ExtractedText, DomainError>;
}

/// Smart search (Stage 23 contract): vectors are already truncated to `space.dims` and L2-normalised; the
/// provider applies the model's query/document prefixes.
#[async_trait]
pub trait EmbeddingProviderPort: Send + Sync {
    async fn is_enabled(&self) -> Result<bool, DomainError>;

    async fn embed_asset(&self, asset_id: &str, source_ref: &str) -> Result<EmbeddingRecord, DomainError>;

    /// Python `@property space`.
    fn space(&self) -> EmbeddingSpace;

    async fn embed_query(&self, text: &str) -> Result<Vector, DomainError>;

    /// Python default: `title = None`.
    async fn embed_documents(&self, texts: &[String], title: Option<&str>) -> Result<Vec<Vector>, DomainError>;

    /// Fails with `UnsupportedModalityError` when the space is text-only.
    async fn embed_image(&self, path: &Path) -> Result<Vector, DomainError>;
}
