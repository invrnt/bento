//! Port of `bento/adapters/ocr/disabled.py`.

use async_trait::async_trait;
use bento_domain::errors::DomainError;
use bento_domain::indexing::OCRBlock;
use bento_ports::providers::OCRProviderPort;

#[derive(Debug, Clone, Copy, Default)]
pub struct DisabledOCRAdapter;

#[async_trait]
impl OCRProviderPort for DisabledOCRAdapter {
    async fn is_enabled(&self) -> Result<bool, DomainError> {
        Ok(false)
    }

    async fn extract_text(&self, _asset_id: &str, _source_ref: &str) -> Result<Vec<OCRBlock>, DomainError> {
        Ok(Vec::new())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn disabled_adapter_reads_nothing() {
        assert!(!DisabledOCRAdapter.is_enabled().await.unwrap());
        assert!(
            DisabledOCRAdapter
                .extract_text("asset_1", "/x.png")
                .await
                .unwrap()
                .is_empty()
        );
    }
}
