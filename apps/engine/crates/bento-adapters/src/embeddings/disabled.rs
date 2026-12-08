//! Port of `bento/adapters/embeddings/disabled.py`: the pre-Stage-24 provider used when embeddings are off.
//!
//! Like Python, it offers `embed_text`/`embed_image(asset_id, path)` (the application's
//! `EmbeddingVectorProviderPort` shape) rather than the smart-search `EmbeddingProviderPort`, which needs a space.

use std::path::Path;

use bento_domain::errors::DomainError;
use bento_domain::indexing::EmbeddingRecord;
use bento_domain::smart_search::Vector;

#[derive(Debug, Clone, Copy, Default)]
pub struct DisabledEmbeddingProvider;

impl DisabledEmbeddingProvider {
    pub async fn is_enabled(&self) -> Result<bool, DomainError> {
        Ok(false)
    }

    pub async fn embed_asset(&self, _asset_id: &str, _source_ref: &str) -> Result<EmbeddingRecord, DomainError> {
        Err(DomainError::embeddings_disabled())
    }

    pub async fn embed_text(&self, _asset_id: &str, _text: &str) -> Result<(EmbeddingRecord, Vector), DomainError> {
        Err(DomainError::embeddings_disabled())
    }

    pub async fn embed_image(
        &self,
        _asset_id: &str,
        _image_path: &Path,
    ) -> Result<(EmbeddingRecord, Vector), DomainError> {
        Err(DomainError::embeddings_disabled())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn disabled_embedding_provider_reports_disabled() {
        let provider = DisabledEmbeddingProvider;
        assert!(!provider.is_enabled().await.unwrap());
        assert_eq!(
            provider.embed_text("asset_1", "hello").await.unwrap_err().code,
            "embeddings_disabled"
        );
    }
}

#[async_trait::async_trait]
impl bento_ports::indexing::EmbeddingVectorProviderPort for DisabledEmbeddingProvider {
    async fn is_enabled(&self) -> Result<bool, DomainError> {
        DisabledEmbeddingProvider::is_enabled(self).await
    }

    async fn embed_text(&self, asset_id: &str, text: &str) -> Result<(EmbeddingRecord, Vector), DomainError> {
        DisabledEmbeddingProvider::embed_text(self, asset_id, text).await
    }

    async fn embed_image(&self, asset_id: &str, image_path: &Path) -> Result<(EmbeddingRecord, Vector), DomainError> {
        DisabledEmbeddingProvider::embed_image(self, asset_id, image_path).await
    }
}
