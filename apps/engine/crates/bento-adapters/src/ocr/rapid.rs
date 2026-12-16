//! RapidOCR through the `bento-ocr` helper process.
//!
//! The engine runs OCR in the downloadable `bento-ocr`
//! helper binary (no in-process OCR engine): command
//! (`bento-ocr <path>`), allowlist check before spawning, environment, timeout and exit codes, JSON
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
use crate::media::image_formats::ImageOpenError;
use crate::media::svg::{is_svg, render_svg};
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

    /// Runs the helper on `input`; block ids are derived from `source_ref` (the file OCR was asked for).
    fn extract_via_helper(
        helper: &Path,
        asset_id: &str,
        input: &str,
        source_ref: &str,
    ) -> Result<Vec<OCRBlock>, DomainError> {
        let mut command = Command::new(helper);
        command.arg(input);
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
        let text = display_str_or_empty(item.get("text"));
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
fn display_str_or_empty(value: Option<&Value>) -> String {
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
        let asset_id = asset_id.to_string();
        let source_ref = source_ref.to_string();
        tokio::task::spawn_blocking(move || {
            // The helper reads raster images only: an SVG is drawn to a temporary PNG first.
            let raster = if is_svg(&source) {
                Some(SvgRaster::render(&source)?)
            } else {
                ensure_ocr_image_format(&source)?;
                None
            };
            let input = raster.as_ref().map_or(source_ref.as_str(), |raster| raster.path_str());
            Self::extract_via_helper(&helper, &asset_id, input, &source_ref)
        })
        .await
        .map_err(|error| runtime_error(error.to_string()))?
    }
}

/// Longest side of an SVG drawn for OCR: large enough for small labels in a diagram.
pub const SVG_OCR_MAX_SIDE: u32 = 2400;

/// A temporary PNG of an SVG, deleted when dropped.
struct SvgRaster {
    path: PathBuf,
    path_str: String,
}

impl SvgRaster {
    fn render(source: &Path) -> Result<Self, DomainError> {
        let image = render_svg(source, SVG_OCR_MAX_SIDE).map_err(|error| match error {
            ImageOpenError::Unidentified => DomainError::unsupported_media_type(UNIDENTIFIED_MEDIA_TYPE),
            other => runtime_error(other.to_string()),
        })?;
        let path = std::env::temp_dir().join(format!("bento-ocr-svg-{}.png", uuid::Uuid::new_v4()));
        let path_str = path.to_string_lossy().into_owned();
        let raster = Self { path, path_str };
        image
            .save_with_format(&raster.path, image::ImageFormat::Png)
            .map_err(|error| runtime_error(format!("SVG raster for OCR: {error}")))?;
        Ok(raster)
    }

    fn path_str(&self) -> &str {
        &self.path_str
    }
}

impl Drop for SvgRaster {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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

    /// A PSD (a format outside the allowlist) under an image name, as a share sheet may label it.
    #[cfg(unix)]
    fn write_psd(path: &Path) {
        std::fs::write(path, b"8BPS\x00\x01\x00\x00\x00\x00\x00\x00\x00\x03").unwrap();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn rapid_adapter_checks_the_format_before_spawning_the_helper() {
        let dir = tempfile::tempdir().unwrap();
        let marker = dir.path().join("spawned");
        let helper = script(dir.path(), &format!("touch '{}'\necho '{{}}'", marker.display()));
        for name in ["layers.png", "shared.jpg"] {
            let psd = dir.path().join(name);
            write_psd(&psd);
            let adapter = RapidOCRAdapter::new(None, None, None, Some(helper.clone()));

            let error = adapter
                .extract_text("asset_1", psd.to_str().unwrap())
                .await
                .unwrap_err();

            assert_eq!(error.code, "unsupported_media_type");
            assert!(!marker.exists());
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn rapid_adapter_hands_the_helper_the_source_path_and_reads_its_lines() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("receipt.png");
        image::RgbImage::from_pixel(40, 20, image::Rgb([255, 255, 255]))
            .save(&source)
            .unwrap();
        let received = dir.path().join("received");
        let body = format!("printf '%s' \"$1\" > '{}'\n", received.display())
            + r#"echo '{"lines": [{"text": "Factura 2026", "confidence": 0.97}]}'"#;
        let helper = script(dir.path(), &body);
        let adapter = RapidOCRAdapter::new(None, None, None, Some(helper));

        let blocks = adapter.extract_text("ast_1", source.to_str().unwrap()).await.unwrap();

        assert_eq!(
            blocks.iter().map(|block| block.text.as_str()).collect::<Vec<_>>(),
            ["Factura 2026"]
        );
        assert_eq!(blocks[0].confidence, Some(0.97));
        assert_eq!(blocks[0].asset_id, "ast_1");
        assert_eq!(std::fs::read_to_string(&received).unwrap(), source.to_str().unwrap());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn rapid_adapter_draws_svg_to_a_temporary_png_for_the_helper() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("diagram.svg");
        std::fs::write(
            &source,
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="200" height="100"><rect width="50" height="50"/></svg>"#,
        )
        .unwrap();
        let received = dir.path().join("received");
        let copy = dir.path().join("copy.png");
        let body = format!(
            "printf '%s' \"$1\" > '{}'\ncp \"$1\" '{}'\n",
            received.display(),
            copy.display()
        ) + r#"echo '{"lines": [{"text": "Start", "confidence": 0.9}]}'"#;
        let adapter = RapidOCRAdapter::new(None, None, None, Some(script(dir.path(), &body)));

        let blocks = adapter.extract_text("ast_1", source.to_str().unwrap()).await.unwrap();

        assert_eq!(blocks[0].text, "Start");
        assert_eq!(blocks[0].id, ocr_block_id("ast_1", source.to_str().unwrap(), 0));
        let handed = std::fs::read_to_string(&received).unwrap();
        assert!(handed.ends_with(".png") && handed != source.to_str().unwrap());
        assert!(!Path::new(&handed).exists(), "the temporary PNG is removed");
        let png = image::open(&copy).unwrap();
        assert_eq!((png.width(), png.height()), (SVG_OCR_MAX_SIDE, SVG_OCR_MAX_SIDE / 2));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn rapid_adapter_maps_the_helper_unsupported_exit_code_and_reads_lines() {
        let dir = tempfile::tempdir().unwrap();
        let image = dir.path().join("scan.png");
        image::RgbImage::new(8, 8).save(&image).unwrap();

        let unsupported = RapidOCRAdapter::new(None, None, None, Some(script(dir.path(), "exit 3")));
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
                dir.path(),
                r#"echo '{"lines": [{"text": "hola", "confidence": 0.5}]}'"#,
            )),
        );
        assert!(ok.is_enabled().await.unwrap());
        let blocks = ok.extract_text("asset_1", image.to_str().unwrap()).await.unwrap();
        assert_eq!(blocks.len(), 1);
        assert_eq!(blocks[0].text, "hola");

        let failing = RapidOCRAdapter::new(None, None, None, Some(script(dir.path(), "exit 2")));
        let error = failing
            .extract_text("asset_1", image.to_str().unwrap())
            .await
            .unwrap_err();
        assert!(error.message.contains("exited with code 2"));
    }
}
