//! Port of `bento/adapters/ocr/mock.py`.

use std::collections::HashMap;

use async_trait::async_trait;
use bento_domain::errors::DomainError;
use bento_domain::indexing::{OCRBlock, ocr_block_id};
use bento_ports::providers::OCRProviderPort;

/// The text a source yields: one string (Python `str`) or several blocks (Python `tuple[str, ...]`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MockOCRText {
    One(String),
    Many(Vec<String>),
}

impl From<&str> for MockOCRText {
    fn from(value: &str) -> Self {
        Self::One(value.to_string())
    }
}

impl From<String> for MockOCRText {
    fn from(value: String) -> Self {
        Self::One(value)
    }
}

impl From<Vec<String>> for MockOCRText {
    fn from(value: Vec<String>) -> Self {
        Self::Many(value)
    }
}

#[derive(Debug, Clone, Default)]
pub struct MockOCRAdapter {
    text_by_source: HashMap<String, MockOCRText>,
    default_text: String,
}

impl MockOCRAdapter {
    pub fn new(text_by_source: Option<HashMap<String, MockOCRText>>, default_text: impl Into<String>) -> Self {
        Self {
            text_by_source: text_by_source.unwrap_or_default(),
            default_text: default_text.into(),
        }
    }
}

#[async_trait]
impl OCRProviderPort for MockOCRAdapter {
    async fn is_enabled(&self) -> Result<bool, DomainError> {
        Ok(true)
    }

    async fn extract_text(&self, asset_id: &str, source_ref: &str) -> Result<Vec<OCRBlock>, DomainError> {
        let texts: Vec<String> = match self.text_by_source.get(source_ref) {
            Some(MockOCRText::One(text)) => vec![text.clone()],
            Some(MockOCRText::Many(texts)) => texts.clone(),
            None => vec![self.default_text.clone()],
        }
        .into_iter()
        .filter(|text| !text.is_empty())
        .collect();
        Ok(texts
            .into_iter()
            .enumerate()
            .map(|(index, text)| OCRBlock {
                id: ocr_block_id(asset_id, source_ref, index as i64),
                asset_id: asset_id.to_string(),
                text,
                page_number: None,
                confidence: Some(1.0),
            })
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn mock_returns_configured_blocks_with_stable_ids() {
        let mut by_source = HashMap::new();
        by_source.insert(
            "a.png".to_string(),
            MockOCRText::Many(vec!["uno".into(), String::new(), "dos".into()]),
        );
        let adapter = MockOCRAdapter::new(Some(by_source), "");
        let blocks = adapter.extract_text("asset_1", "a.png").await.unwrap();
        assert_eq!(
            blocks.iter().map(|block| block.text.as_str()).collect::<Vec<_>>(),
            ["uno", "dos"]
        );
        assert_eq!(blocks[0].id, ocr_block_id("asset_1", "a.png", 0));
        assert_eq!(blocks[0].confidence, Some(1.0));
        assert!(adapter.extract_text("asset_1", "other.png").await.unwrap().is_empty());
        let with_default = MockOCRAdapter::new(None, "factura");
        assert_eq!(with_default.extract_text("a", "b").await.unwrap()[0].text, "factura");
    }
}
