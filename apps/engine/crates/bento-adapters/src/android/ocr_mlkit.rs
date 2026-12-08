//! Port of `bento/adapters/android/ocr_mlkit.py`. Owner: see docs/architecture/rust-migration.md.
//!
//! `OCRProviderPort` on the `Ocr` bridge (ML Kit Text Recognition v2, bundled Latin model, on-device).

use std::sync::Arc;

use async_trait::async_trait;
use parking_lot::Mutex;
use serde_json::Value;

use bento_domain::errors::DomainError;
use bento_domain::indexing::{OCRBlock, ocr_block_id};
use bento_ports::providers::OCRProviderPort;

use crate::android::bridge::{BridgeError, BridgeException, call, call_json, json_str_or_empty};

pub const OCR_MAX_SIDE: i64 = 2048;

/// The Kotlin `Ocr` bridge.
pub trait OcrBridge: Send + Sync {
    fn available(&self) -> Result<bool, BridgeException>;

    /// JSON `{lines: [{text, confidence}], text}` for the image at `source_ref`, downscaled to `max_side`.
    fn recognize(&self, source_ref: String, max_side: i64) -> Result<String, BridgeException>;
}

/// Same result shape as `RapidOCRAdapter`: one `OCRBlock` per recognized line, with its confidence.
pub struct MLKitOCRAdapter {
    bridge: Arc<dyn OcrBridge>,
    max_side: i64,
    available: Mutex<Option<bool>>,
}

impl MLKitOCRAdapter {
    pub fn new(bridge: Arc<dyn OcrBridge>) -> Self {
        Self::with_max_side(bridge, OCR_MAX_SIDE)
    }

    pub fn with_max_side(bridge: Arc<dyn OcrBridge>, max_side: i64) -> Self {
        Self {
            bridge,
            max_side,
            available: Mutex::new(None),
        }
    }

    pub async fn is_enabled(&self) -> bool {
        if let Some(available) = *self.available.lock() {
            return available;
        }
        let bridge = Arc::clone(&self.bridge);
        let probed = tokio::task::spawn_blocking(move || call(bridge.available())).await;
        match probed {
            Ok(Ok(available)) => {
                *self.available.lock() = Some(available);
                available
            }
            _ => false,
        }
    }

    pub async fn extract_text(&self, asset_id: &str, source_ref: &str) -> Result<Vec<OCRBlock>, BridgeError> {
        let bridge = Arc::clone(&self.bridge);
        let source = source_ref.to_string();
        let max_side = self.max_side;
        let result = tokio::task::spawn_blocking(move || call_json("recognize", bridge.recognize(source, max_side)))
            .await
            .map_err(|_| BridgeError::io("bridge call was interrupted"))??;
        Ok(blocks_of(asset_id, source_ref, &result))
    }
}

fn blocks_of(asset_id: &str, source_ref: &str, result: &Value) -> Vec<OCRBlock> {
    let object = result.as_object();
    let lines: Vec<Value> = match object.and_then(|object| object.get("lines")) {
        Some(Value::Array(lines)) if !lines.is_empty() => lines.clone(),
        _ => {
            let text = json_str_or_empty(object.and_then(|object| object.get("text")));
            text.lines().map(|line| serde_json::json!({"text": line})).collect()
        }
    };
    let mut blocks = Vec::new();
    for (index, line) in lines.iter().enumerate() {
        let Some(line) = line.as_object() else {
            continue;
        };
        let text = json_str_or_empty(line.get("text"));
        if text.trim().is_empty() {
            continue;
        }
        let confidence = match line.get("confidence") {
            Some(Value::Number(number)) => number.as_f64(),
            _ => None,
        };
        blocks.push(OCRBlock {
            id: ocr_block_id(asset_id, source_ref, index as i64),
            asset_id: asset_id.to_string(),
            text,
            page_number: None,
            confidence,
        });
    }
    blocks
}

#[async_trait]
impl OCRProviderPort for MLKitOCRAdapter {
    async fn is_enabled(&self) -> Result<bool, DomainError> {
        Ok(MLKitOCRAdapter::is_enabled(self).await)
    }

    async fn extract_text(&self, asset_id: &str, source_ref: &str) -> Result<Vec<OCRBlock>, DomainError> {
        Ok(MLKitOCRAdapter::extract_text(self, asset_id, source_ref).await?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct FakeOcr {
        available: bool,
    }

    impl OcrBridge for FakeOcr {
        fn available(&self) -> Result<bool, BridgeException> {
            Ok(self.available)
        }

        fn recognize(&self, _source_ref: String, _max_side: i64) -> Result<String, BridgeException> {
            Ok(serde_json::json!({
                "text": "Factura\nTotal 12.000",
                "lines": [
                    {"text": "Factura", "confidence": 0.98},
                    {"text": "  ", "confidence": 0.5},
                    {"text": "Total 12.000", "confidence": 0.91}
                ]
            })
            .to_string())
        }
    }

    #[tokio::test]
    async fn mlkit_ocr_returns_the_rapidocr_block_shape() {
        let adapter = MLKitOCRAdapter::new(Arc::new(FakeOcr { available: true }));
        assert!(adapter.is_enabled().await);
        let blocks = adapter.extract_text("asset_1", "/data/page.jpg").await.unwrap();
        assert_eq!(
            blocks
                .iter()
                .map(|block| (block.text.clone(), block.confidence))
                .collect::<Vec<_>>(),
            vec![
                ("Factura".to_string(), Some(0.98)),
                ("Total 12.000".to_string(), Some(0.91))
            ]
        );
        assert!(
            blocks
                .iter()
                .all(|block| block.asset_id == "asset_1" && block.id.starts_with("ocr_"))
        );
        assert!(
            !MLKitOCRAdapter::new(Arc::new(FakeOcr { available: false }))
                .is_enabled()
                .await
        );
    }

    #[test]
    fn plain_text_results_become_one_block_per_line() {
        let blocks = blocks_of("a", "s", &serde_json::json!({"text": "one\n\ntwo"}));
        assert_eq!(
            blocks.iter().map(|block| block.text.as_str()).collect::<Vec<_>>(),
            vec!["one", "two"]
        );
        assert!(blocks.iter().all(|block| block.confidence.is_none()));
    }
}
