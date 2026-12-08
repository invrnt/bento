//! Port of `bento/adapters/embeddings/mock.py`: deterministic vectors from SHA hashes, for tests and `mock` mode.
//!
//! Like Python, it offers the pre-Stage-24 `embed_text`/`embed_image(asset_id, path)` shape.

use std::path::Path;

use bento_domain::errors::DomainError;
use bento_domain::indexing::{EmbeddingRecord, sha1_hex};
use bento_domain::smart_search::Vector;
use sha2::{Digest, Sha256};

#[derive(Debug, Clone)]
pub struct MockEmbeddingProvider {
    dimensions: i64,
    provider_name: String,
}

impl MockEmbeddingProvider {
    /// Python defaults: `dimensions = 8`, `provider_name = "mock"`.
    pub fn new(dimensions: i64, provider_name: impl Into<String>) -> Result<Self, DomainError> {
        if dimensions < 1 {
            return Err(DomainError::validation_failed("dimensions must be positive", None));
        }
        Ok(Self {
            dimensions,
            provider_name: provider_name.into(),
        })
    }

    pub fn dimensions(&self) -> i64 {
        self.dimensions
    }

    pub async fn is_enabled(&self) -> Result<bool, DomainError> {
        Ok(true)
    }

    pub async fn embed_asset(&self, asset_id: &str, source_ref: &str) -> Result<EmbeddingRecord, DomainError> {
        Ok(self.embed(asset_id, source_ref, "asset").0)
    }

    pub async fn embed_text(&self, asset_id: &str, text: &str) -> Result<(EmbeddingRecord, Vector), DomainError> {
        Ok(self.embed(asset_id, text, "text"))
    }

    pub async fn embed_image(
        &self,
        asset_id: &str,
        image_path: &Path,
    ) -> Result<(EmbeddingRecord, Vector), DomainError> {
        let seed = match std::fs::read(image_path) {
            Ok(bytes) if image_path.exists() => hex::encode(bytes),
            _ => image_path.display().to_string(),
        };
        Ok(self.embed(asset_id, &seed, "image"))
    }

    fn embed(&self, asset_id: &str, value: &str, kind: &str) -> (EmbeddingRecord, Vector) {
        let digest = sha1_hex(format!("{}:{asset_id}:{kind}:{value}", self.provider_name).as_bytes());
        let vector = unit_vector(&digest, self.dimensions as usize);
        let record = EmbeddingRecord {
            id: format!("emb_{}", &digest[..24]),
            asset_id: asset_id.to_string(),
            provider: self.provider_name.clone(),
            vector_ref: format!("{}:{}", self.provider_name, &digest[..32]),
            dimensions: self.dimensions,
        };
        (record, vector)
    }
}

fn unit_vector(seed: &str, dimensions: usize) -> Vector {
    let mut values: Vec<f64> = Vec::with_capacity(dimensions);
    let mut counter = 0u64;
    while values.len() < dimensions {
        let block = Sha256::digest(format!("{seed}:{counter}").as_bytes());
        for word in block.chunks_exact(4) {
            let raw = u32::from_be_bytes([word[0], word[1], word[2], word[3]]);
            values.push((f64::from(raw) / f64::from(u32::MAX)) * 2.0 - 1.0);
            if values.len() == dimensions {
                break;
            }
        }
        counter += 1;
    }
    let magnitude = values.iter().map(|value| value * value).sum::<f64>().sqrt();
    let magnitude = if magnitude == 0.0 { 1.0 } else { magnitude };
    values.into_iter().map(|value| value / magnitude).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn mock_embedding_provider_is_deterministic_for_text() {
        let provider = MockEmbeddingProvider::new(4, "mock").unwrap();
        let (first_record, first_vector) = provider.embed_text("asset_1", "Factura cafe").await.unwrap();
        let (second_record, second_vector) = provider.embed_text("asset_1", "Factura cafe").await.unwrap();
        assert_eq!(first_record, second_record);
        assert_eq!(first_vector, second_vector);
        assert_eq!(first_vector.len(), 4);
        let norm: f64 = first_vector.iter().map(|value| value * value).sum();
        assert!((norm - 1.0).abs() < 1e-12);
        assert!(first_record.id.starts_with("emb_") && first_record.id.len() == 28);
    }

    #[test]
    fn dimensions_must_be_positive() {
        assert!(MockEmbeddingProvider::new(0, "mock").is_err());
    }
}

#[async_trait::async_trait]
impl bento_ports::indexing::EmbeddingVectorProviderPort for MockEmbeddingProvider {
    async fn is_enabled(&self) -> Result<bool, DomainError> {
        MockEmbeddingProvider::is_enabled(self).await
    }

    async fn embed_text(&self, asset_id: &str, text: &str) -> Result<(EmbeddingRecord, Vector), DomainError> {
        MockEmbeddingProvider::embed_text(self, asset_id, text).await
    }

    async fn embed_image(&self, asset_id: &str, image_path: &Path) -> Result<(EmbeddingRecord, Vector), DomainError> {
        MockEmbeddingProvider::embed_image(self, asset_id, image_path).await
    }
}
