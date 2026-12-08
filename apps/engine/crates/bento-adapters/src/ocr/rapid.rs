//! Port of `bento/adapters/ocr/rapid.py`: RapidOCR through the `bento-ocr` helper process.
//!
//! Python first tries RapidOCR in process (`rapidocr` + onnxruntime) and falls back to the downloadable `bento-ocr`
//! helper binary. The Rust engine has no in-process OCR engine, so it always takes the helper path: same command
//! (`bento-ocr <path>`), same allowlist check before spawning, same environment, timeout and exit codes, same JSON
//! (`{"lines": [{"text": ..., "confidence": ...}]}`).

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use async_trait::async_trait;
use bento_domain::errors::DomainError;
use bento_domain::indexing::{OCRBlock, ocr_block_id};
use bento_ports::providers::OCRProviderPort;
use serde_json::{Map, Value};

use super::image_input::{HELPER_UNSUPPORTED_EXIT_CODE, UNIDENTIFIED_MEDIA_TYPE, ensure_ocr_image_format};
use crate::media::{harden_command, run_with_timeout, runtime_error};
use crate::runtime::addon_manager::resolve_ocr_binary;

/// Wall-clock limit of one `bento-ocr` run.
pub const HELPER_TIMEOUT_S: u64 = 120;

#[derive(Debug, Clone, Default)]
pub struct RapidOCRAdapter {
    /// In-process RapidOCR parameters; kept for configuration parity, unused by the helper.
    params: Option<Map<String, Value>>,
    /// In-process RapidOCR config file; kept for configuration parity, unused by the helper.
    config_path: Option<String>,
    data_dir: Option<PathBuf>,
    binary: Option<PathBuf>,
}

impl RapidOCRAdapter {
    pub fn new(
        params: Option<Map<String, Value>>,
        config_path: Option<String>,
        data_dir: Option<PathBuf>,
        binary: Option<PathBuf>,
    ) -> Self {
        Self {
            params,
            config_path,
            data_dir,
            binary,
        }
    }

    fn resolve_helper(&self) -> Option<PathBuf> {
        if let Some(binary) = self.binary.as_ref().filter(|binary| binary.is_file()) {
            return Some(binary.clone());
        }
        resolve_ocr_binary(self.data_dir.as_deref(), None)
    }

    fn extract_via_helper(helper: &Path, asset_id: &str, source_ref: &str) -> Result<Vec<OCRBlock>, DomainError> {
        let mut command = Command::new(helper);
        command.arg(source_ref);
        harden_command(&mut command);
        let completed = match run_with_timeout(command, Duration::from_secs(HELPER_TIMEOUT_S)) {
            Ok(Some(completed)) => completed,
            Ok(None) => {
                return Err(runtime_error(format!(
                    "bento-ocr timed out after {HELPER_TIMEOUT_S} seconds"
                )));
            }
            Err(error) => return Err(runtime_error(format!("bento-ocr could not start: {error}"))),
        };
        if completed.returncode == HELPER_UNSUPPORTED_EXIT_CODE {
            return Err(DomainError::unsupported_media_type(UNIDENTIFIED_MEDIA_TYPE));
        }
        if completed.returncode != 0 {
            return Err(runtime_error(format!(
                "bento-ocr exited with code {}",
                completed.returncode
            )));
        }
        let stdout = if completed.stdout.is_empty() {
            "{}"
        } else {
            completed.stdout.as_str()
        };
        let payload: Value =
            serde_json::from_str(stdout).map_err(|error| runtime_error(format!("bento-ocr output: {error}")))?;
        Ok(helper_blocks(&payload, asset_id, source_ref))
    }
}

/// OCR blocks of the helper's JSON; blank lines are skipped but keep their index (stable block ids).
fn helper_blocks(payload: &Value, asset_id: &str, source_ref: &str) -> Vec<OCRBlock> {
    let Some(Value::Array(raw_lines)) = payload.get("lines") else {
        return Vec::new();
    };
    let mut blocks = Vec::new();
    for (index, item) in raw_lines.iter().enumerate() {
        let Some(item) = item.as_object() else {
            continue;
        };
        let text = python_str_or_empty(item.get("text"));
        if text.trim().is_empty() {
            continue;
        }
        let confidence = match item.get("confidence") {
            Some(Value::Number(number)) => number.as_f64(),
            Some(Value::Bool(flag)) => Some(if *flag { 1.0 } else { 0.0 }),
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

/// `str(value or "")`.
fn python_str_or_empty(value: Option<&Value>) -> String {
    match value {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Number(number)) if number.as_f64() != Some(0.0) => number.to_string(),
        Some(Value::Bool(true)) => "True".to_string(),
        Some(Value::Array(items)) if !items.is_empty() => Value::Array(items.clone()).to_string(),
        Some(Value::Object(map)) if !map.is_empty() => Value::Object(map.clone()).to_string(),
        _ => String::new(),
    }
}

#[async_trait]
impl OCRProviderPort for RapidOCRAdapter {
    async fn is_enabled(&self) -> Result<bool, DomainError> {
        Ok(self.resolve_helper().is_some())
    }

    async fn extract_text(&self, asset_id: &str, source_ref: &str) -> Result<Vec<OCRBlock>, DomainError> {
        let helper = self
            .resolve_helper()
            .ok_or_else(|| runtime_error("RapidOCR is not available: the bento-ocr helper is not installed"))?;
        let source = PathBuf::from(source_ref);
        tokio::task::spawn_blocking(move || ensure_ocr_image_format(&source))
            .await
            .map_err(|error| runtime_error(error.to_string()))??;
        let asset_id = asset_id.to_string();
        let source_ref = source_ref.to_string();
        tokio::task::spawn_blocking(move || Self::extract_via_helper(&helper, &asset_id, &source_ref))
            .await
            .map_err(|error| runtime_error(error.to_string()))?
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir() -> PathBuf {
        let dir = std::env::temp_dir().join(format!("bento-rapid-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn helper_json_becomes_blocks() {
        let payload = serde_json::json!({"lines": [
            {"text": "Factura", "confidence": 0.98},
            {"text": "   "},
            "garbage",
            {"text": "Total", "confidence": "high"},
        ]});
        let blocks = helper_blocks(&payload, "asset_1", "/tmp/a.png");
        assert_eq!(blocks.len(), 2);
        assert_eq!((blocks[0].text.as_str(), blocks[0].confidence), ("Factura", Some(0.98)));
        assert_eq!(blocks[1].id, ocr_block_id("asset_1", "/tmp/a.png", 3));
        assert_eq!(blocks[1].confidence, None);
        assert!(helper_blocks(&serde_json::json!({}), "a", "b").is_empty());
    }

    #[cfg(unix)]
    fn script(dir: &Path, body: &str) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let path = dir.join("bento-ocr");
        std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        path
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn rapid_adapter_checks_the_format_before_spawning_the_helper() {
        let dir = temp_dir();
        let marker = dir.join("spawned");
        let helper = script(&dir, &format!("touch {}", marker.display()));
        let psd = dir.join("layers.png");
        std::fs::write(&psd, b"8BPS\x00\x01\x00\x00\x00\x00\x00\x00").unwrap();
        let adapter = RapidOCRAdapter::new(None, None, None, Some(helper));

        let error = adapter
            .extract_text("asset_1", psd.to_str().unwrap())
            .await
            .unwrap_err();

        assert_eq!(error.code, "unsupported_media_type");
        assert!(!marker.exists());
        std::fs::remove_dir_all(dir).ok();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn rapid_adapter_maps_the_helper_unsupported_exit_code_and_reads_lines() {
        let dir = temp_dir();
        let image = dir.join("scan.png");
        image::RgbImage::new(8, 8).save(&image).unwrap();

        let unsupported = RapidOCRAdapter::new(None, None, None, Some(script(&dir, "exit 3")));
        let error = unsupported
            .extract_text("asset_1", image.to_str().unwrap())
            .await
            .unwrap_err();
        assert_eq!(error.code, "unsupported_media_type");

        let ok = RapidOCRAdapter::new(
            None,
            None,
            None,
            Some(script(
                &dir,
                r#"echo '{"lines": [{"text": "hola", "confidence": 0.5}]}'"#,
            )),
        );
        assert!(ok.is_enabled().await.unwrap());
        let blocks = ok.extract_text("asset_1", image.to_str().unwrap()).await.unwrap();
        assert_eq!(blocks.len(), 1);
        assert_eq!(blocks[0].text, "hola");

        let failing = RapidOCRAdapter::new(None, None, None, Some(script(&dir, "exit 2")));
        let error = failing
            .extract_text("asset_1", image.to_str().unwrap())
            .await
            .unwrap_err();
        assert!(error.message.contains("exited with code 2"));
        std::fs::remove_dir_all(dir).ok();
    }
}
