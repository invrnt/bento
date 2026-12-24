//! Micro thumbnails and previews of images (SVG rasterized by resvg), PDFs (first page, pdfium)
//! and videos (one ffmpeg frame).
//!
//! Output encoding: WebP when lossy WebP encoding is available, JPEG otherwise. The `image` crate only has a
//! lossless WebP encoder (far larger than a lossy Q=65/78 output), so this build reports WebP as unsupported
//! and writes JPEG with the same qualities; clients accept both MIME types.

use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use base64::Engine;
use bento_domain::assets::{Asset, AssetKind};
use bento_domain::errors::DomainError;
use bento_domain::ids::path_component;
use bento_domain::storage::BlobKind;
use bento_domain::thumbnail_pack::PackFormat;
use bento_ports::media::GeneratedMediaFile;
use image::DynamicImage;
use pdfium_render::prelude::PdfRenderConfig;

use super::image_formats::{ImageOpenError, open_formats, open_image, pdfium, thumbnail};
use super::svg::{is_svg, render_svg};
use super::thumbhash::{MAX_SIDE as THUMBHASH_MAX_SIDE, rgba_to_thumbhash};
use super::{CompletedProcess, format_g, harden_command, run_with_timeout, runtime_error, tool_path};

pub const MICRO_THUMB_MAX_SIDE: u32 = 256;
pub const PREVIEW_IMAGE_MAX_SIDE: u32 = 1600;
pub const PREVIEW_VIDEO_MAX_SIDE: u32 = 1024;
pub const WEBP_MICRO_QUALITY: u8 = 65;
pub const WEBP_PREVIEW_QUALITY: u8 = 78;
pub const WEBP_VIDEO_PREVIEW_QUALITY: u8 = 75;
pub const JPEG_MICRO_QUALITY: u8 = 72;
pub const JPEG_PREVIEW_QUALITY: u8 = 80;
/// Pre-optimization PDF render scale (pdfium points to pixels); pages are scaled down so the longest side fits
/// PREVIEW_IMAGE_MAX_SIDE, so a 200-inch page no longer renders a multi-gigabyte bitmap.
pub const PDF_MAX_RENDER_SCALE: f64 = 2.0;
/// Scaled JPEG decoding (DCT domain, up to 1/8) would keep this multiple of the largest output
/// side. The `image` crate has no scaled JPEG decode; the decompression-bomb check and its allocation limit bound
/// the full decode instead. Kept as the reference value.
pub const JPEG_DRAFT_REDUCING_GAP: u32 = 2;
/// ffmpeg/ffprobe wall-clock limit: a hostile or truncated stream must not pin the worker forever.
pub const MEDIA_TOOL_TIMEOUT_S: f64 = 300.0;

/// Formats of frames ffmpeg writes and of thumbnails re-read for packing.
const GENERATED_FORMATS: &[&str] = &["JPEG", "PNG", "WEBP"];

/// Whether lossy WebP output  is available: not with the `image` crate.
fn webp_supported() -> bool {
    false
}

/// Lossy WebP encoding at `quality`; unavailable in this build (see the module docs).
fn encode_webp(_rgb: &image::RgbImage, _quality: u8) -> Option<Vec<u8>> {
    None
}

fn image_error(error: ImageOpenError) -> DomainError {
    runtime_error(error.to_string())
}

fn io_error(error: std::io::Error) -> DomainError {
    runtime_error(error.to_string())
}

fn save_image(
    image: &DynamicImage,
    target_dir: &Path,
    label: &str,
    webp: bool,
    webp_quality: u8,
    jpeg_quality: u8,
) -> Result<(PathBuf, &'static str, &'static str), DomainError> {
    let rgb = image.to_rgb8();
    if webp {
        if let Some(bytes) = encode_webp(&rgb, webp_quality) {
            let output = target_dir.join(format!("{label}.webp"));
            std::fs::write(&output, bytes).map_err(io_error)?;
            return Ok((output, "image/webp", "webp"));
        }
    }
    let output = target_dir.join(format!("{label}.jpg"));
    let mut writer = BufWriter::new(File::create(&output).map_err(io_error)?);
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut writer, jpeg_quality)
        .encode_image(&rgb)
        .map_err(|error| runtime_error(error.to_string()))?;
    writer.flush().map_err(io_error)?;
    Ok((output, "image/jpeg", "jpg"))
}

#[derive(Debug, Clone)]
pub struct LocalMediaGenerator {
    cache_dir: PathBuf,
}

impl LocalMediaGenerator {
    pub fn new(cache_dir: impl Into<PathBuf>) -> Self {
        Self {
            cache_dir: cache_dir.into(),
        }
    }

    pub async fn generate(&self, asset: &Asset, source_path: &Path) -> Result<Vec<GeneratedMediaFile>, DomainError> {
        let this = self.clone();
        let asset_id = asset.id.clone();
        let mime_type = asset.metadata.mime_type.clone();
        let source = source_path.to_path_buf();
        let kind = asset.kind;
        let work = move || match kind {
            AssetKind::Image => this.generate_image(&asset_id, &source),
            AssetKind::Pdf => this.generate_pdf(&asset_id, &mime_type, &source),
            AssetKind::Video => this.generate_video(&asset_id, &source),
            _ => Err(DomainError::unsupported_media_type(mime_type.clone())),
        };
        tokio::task::spawn_blocking(work)
            .await
            .map_err(|error| runtime_error(error.to_string()))?
    }

    pub async fn cleanup(&self, generated_files: &[GeneratedMediaFile]) {
        let paths: Vec<PathBuf> = generated_files.iter().map(|generated| generated.path.clone()).collect();
        let _ = tokio::task::spawn_blocking(move || cleanup_paths(&paths)).await;
    }

    fn generate_image(&self, asset_id: &str, source_path: &Path) -> Result<Vec<GeneratedMediaFile>, DomainError> {
        let target_dir = self.asset_cache_dir(asset_id)?;
        let webp = webp_supported();
        let image = if is_svg(source_path) {
            render_svg(source_path, PREVIEW_IMAGE_MAX_SIDE).map_err(image_error)?
        } else {
            open_image(source_path, &open_formats(), true)
                .map_err(image_error)?
                .image
        };
        let specs = [
            (
                "thumb-sm",
                MICRO_THUMB_MAX_SIDE,
                BlobKind::Thumbnail,
                WEBP_MICRO_QUALITY,
                JPEG_MICRO_QUALITY,
            ),
            (
                "preview",
                PREVIEW_IMAGE_MAX_SIDE,
                BlobKind::Preview,
                WEBP_PREVIEW_QUALITY,
                JPEG_PREVIEW_QUALITY,
            ),
        ];
        let mut generated = Vec::with_capacity(specs.len());
        for (label, max_side, kind, webp_q, jpeg_q) in specs {
            let copy = thumbnail(&image, max_side);
            let thumbhash = if kind == BlobKind::Thumbnail {
                thumbhash_of_image(&copy)
            } else {
                None
            };
            let (output, mime_type, ext) = save_image(&copy, &target_dir, label, webp, webp_q, jpeg_q)?;
            generated.push(generated_file(
                output,
                kind,
                format!("{asset_id}-{label}.{ext}"),
                mime_type,
                Some(i64::from(copy.width())),
                Some(i64::from(copy.height())),
                thumbhash,
            )?);
        }
        Ok(generated)
    }

    fn generate_pdf(
        &self,
        asset_id: &str,
        mime_type: &str,
        source_path: &Path,
    ) -> Result<Vec<GeneratedMediaFile>, DomainError> {
        let pdfium = pdfium().ok_or_else(|| runtime_error("PDFium is required for PDF thumbnails"))?;
        let target_dir = self.asset_cache_dir(asset_id)?;
        let webp = webp_supported();
        let rendered = {
            let document = pdfium
                .load_pdf_from_file(source_path, None)
                .map_err(|error| runtime_error(error.to_string()))?;
            let pages = document.pages();
            if pages.len() < 1 {
                return Err(DomainError::unsupported_media_type(mime_type));
            }
            let page = pages.get(0).map_err(|error| runtime_error(error.to_string()))?;
            let scale = pdf_render_scale((f64::from(page.width().value), f64::from(page.height().value)));
            let config = PdfRenderConfig::new().scale_page_by_factor(scale as f32);
            let bitmap = page
                .render_with_config(&config)
                .map_err(|error| runtime_error(error.to_string()))?;
            bitmap.as_image().map_err(|error| runtime_error(error.to_string()))?
        };
        let preview_img = thumbnail(&rendered, PREVIEW_IMAGE_MAX_SIDE);
        let (preview, preview_mime, preview_ext) = save_image(
            &preview_img,
            &target_dir,
            "pdf-preview",
            webp,
            WEBP_PREVIEW_QUALITY,
            JPEG_PREVIEW_QUALITY,
        )?;
        let thumb_img = thumbnail(&preview_img, MICRO_THUMB_MAX_SIDE);
        let thumbhash = thumbhash_of_image(&thumb_img);
        let (thumb, thumb_mime, thumb_ext) = save_image(
            &thumb_img,
            &target_dir,
            "pdf-thumb",
            webp,
            WEBP_MICRO_QUALITY,
            JPEG_MICRO_QUALITY,
        )?;
        Ok(vec![
            generated_file(
                thumb,
                BlobKind::Thumbnail,
                format!("{asset_id}-pdf-thumb.{thumb_ext}"),
                thumb_mime,
                Some(i64::from(thumb_img.width())),
                Some(i64::from(thumb_img.height())),
                thumbhash,
            )?,
            generated_file(
                preview,
                BlobKind::Preview,
                format!("{asset_id}-pdf-preview.{preview_ext}"),
                preview_mime,
                Some(i64::from(preview_img.width())),
                Some(i64::from(preview_img.height())),
                None,
            )?,
        ])
    }

    fn generate_video(&self, asset_id: &str, source_path: &Path) -> Result<Vec<GeneratedMediaFile>, DomainError> {
        let (Some(ffmpeg), Some(ffprobe)) = (tool_path("ffmpeg"), tool_path("ffprobe")) else {
            return Err(runtime_error("ffmpeg and ffprobe are required for video thumbnails"));
        };
        let target_dir = self.asset_cache_dir(asset_id)?;
        let frame_path = target_dir.join("video-frame.jpg");
        let duration = video_duration_seconds(&ffprobe, source_path, &target_dir)?;
        let timestamp = match duration {
            Some(duration) if duration > 0.0 => (duration * 0.1).min(1.0),
            _ => 0.0,
        };
        let mut command = Command::new(&ffmpeg);
        command
            .args([
                "-nostdin",
                "-hide_banner",
                "-loglevel",
                "error",
                "-ss",
                &format!("{timestamp:.3}"),
                "-i",
            ])
            .arg(source_path)
            .args([
                "-frames:v",
                "1",
                "-vf",
                &format!("scale='min({PREVIEW_VIDEO_MAX_SIDE},iw)':-2"),
                "-y",
            ])
            .arg(&frame_path);
        let completed = run_tool("ffmpeg", command, &target_dir, MEDIA_TOOL_TIMEOUT_S)?;
        if completed.returncode != 0 {
            return Err(runtime_error(safe_process_error("ffmpeg", &completed.stderr)));
        }
        let webp = webp_supported();
        let frame = open_image(&frame_path, GENERATED_FORMATS, false)
            .map_err(image_error)?
            .image;
        let preview_img = thumbnail(&frame, PREVIEW_VIDEO_MAX_SIDE);
        let (preview, preview_mime, preview_ext) = save_image(
            &preview_img,
            &target_dir,
            "video-preview",
            webp,
            WEBP_VIDEO_PREVIEW_QUALITY,
            JPEG_PREVIEW_QUALITY,
        )?;
        let thumb_img = thumbnail(&preview_img, MICRO_THUMB_MAX_SIDE);
        let thumbhash = thumbhash_of_image(&thumb_img);
        let (thumb, thumb_mime, thumb_ext) = save_image(
            &thumb_img,
            &target_dir,
            "video-thumb-sm",
            webp,
            WEBP_MICRO_QUALITY,
            JPEG_MICRO_QUALITY,
        )?;
        let _ = std::fs::remove_file(&frame_path);
        Ok(vec![
            generated_file(
                thumb,
                BlobKind::Thumbnail,
                format!("{asset_id}-video-thumb-sm.{thumb_ext}"),
                thumb_mime,
                Some(i64::from(thumb_img.width())),
                Some(i64::from(thumb_img.height())),
                thumbhash,
            )?,
            generated_file(
                preview,
                BlobKind::Preview,
                format!("{asset_id}-video-preview.{preview_ext}"),
                preview_mime,
                Some(i64::from(preview_img.width())),
                Some(i64::from(preview_img.height())),
                None,
            )?,
        ])
    }

    fn asset_cache_dir(&self, asset_id: &str) -> Result<PathBuf, DomainError> {
        let target_dir = self.cache_dir.join(path_component(asset_id)?);
        std::fs::create_dir_all(&target_dir).map_err(io_error)?;
        Ok(target_dir)
    }
}

fn cleanup_paths(paths: &[PathBuf]) {
    let mut parents: Vec<PathBuf> = Vec::new();
    for path in paths {
        match std::fs::remove_file(path) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(_) => continue,
        }
        if let Some(parent) = path.parent() {
            if !parents.iter().any(|known| known == parent) {
                parents.push(parent.to_path_buf());
            }
        }
    }
    for parent in parents {
        let _ = std::fs::remove_dir(parent);
    }
}

/// pdfium scale that renders the page's longest side at most PREVIEW_IMAGE_MAX_SIDE px, never above 2x.
pub fn pdf_render_scale(page_size: (f64, f64)) -> f64 {
    let longest = page_size.0.max(page_size.1);
    if longest <= 0.0 {
        return PDF_MAX_RENDER_SCALE;
    }
    PDF_MAX_RENDER_SCALE.min(f64::from(PREVIEW_IMAGE_MAX_SIDE) / longest)
}

/// Run with an allowlisted environment and a Bento-owned working directory (no DLL planting). Past `timeout_s`
/// the child is killed and the job fails like any other tool failure.
pub(crate) fn run_tool(
    tool: &str,
    mut command: Command,
    working_directory: &Path,
    timeout_s: f64,
) -> Result<CompletedProcess, DomainError> {
    harden_command(&mut command);
    command.current_dir(working_directory);
    match run_with_timeout(command, Duration::from_secs_f64(timeout_s)) {
        Ok(Some(completed)) => Ok(completed),
        Ok(None) => Err(runtime_error(format!(
            "{tool} timed out after {} s",
            format_g(timeout_s)
        ))),
        Err(error) => Err(runtime_error(format!("{tool} could not start: {error}"))),
    }
}

fn video_duration_seconds(
    ffprobe: &Path,
    source_path: &Path,
    working_directory: &Path,
) -> Result<Option<f64>, DomainError> {
    let mut command = Command::new(ffprobe);
    command
        .args(["-v", "error", "-show_entries", "format=duration", "-of", "json"])
        .arg(source_path);
    let completed = run_tool("ffprobe", command, working_directory, MEDIA_TOOL_TIMEOUT_S)?;
    if completed.returncode != 0 {
        return Ok(None);
    }
    let Ok(payload) = serde_json::from_str::<serde_json::Value>(&completed.stdout) else {
        return Ok(None);
    };
    let duration = payload.get("format").and_then(|format| format.get("duration"));
    Ok(match duration {
        Some(serde_json::Value::Number(number)) => number.as_f64(),
        Some(serde_json::Value::String(text)) => text.trim().parse::<f64>().ok(),
        _ => None,
    })
}

fn generated_file(
    path: PathBuf,
    kind: BlobKind,
    filename: String,
    mime_type: &str,
    width: Option<i64>,
    height: Option<i64>,
    thumbhash: Option<String>,
) -> Result<GeneratedMediaFile, DomainError> {
    let (size_bytes, sha256) = super::metadata::sha256_of_file(&path).map_err(io_error)?;
    Ok(GeneratedMediaFile {
        path,
        kind,
        filename,
        mime_type: mime_type.to_string(),
        size_bytes,
        sha256,
        width,
        height,
        thumbhash,
    })
}

/// Base64 ThumbHash of an image, computed on its ≤ 100 px downscale; `None` when it cannot be encoded.
pub fn thumbhash_of_image(image: &DynamicImage) -> Option<String> {
    let small = thumbnail(image, THUMBHASH_MAX_SIDE);
    let rgba = small.to_rgba8();
    let hash = rgba_to_thumbhash(rgba.width(), rgba.height(), rgba.as_raw()).ok()?;
    Some(base64::engine::general_purpose::STANDARD.encode(hash))
}

/// `thumbhash_of_image` of a generated thumbnail file.
pub fn thumbhash_of_file(path: &Path) -> Option<String> {
    let opened = open_image(path, GENERATED_FORMATS, false).ok()?;
    thumbhash_of_image(&opened.image)
}

/// Re-encode an existing thumbnail file to a compact 256 px WebP Q=65 payload for `.tpack` packing; `None` (keep
/// the original bytes) when lossy WebP is unavailable or the file cannot be decoded.
pub fn transcode_micro_webp(path: &Path) -> Option<(Vec<u8>, i64, i64, PackFormat)> {
    if !webp_supported() {
        return None;
    }
    let opened = open_image(path, GENERATED_FORMATS, true).ok()?;
    let rgb = thumbnail(&opened.image, MICRO_THUMB_MAX_SIDE).to_rgb8();
    let bytes = encode_webp(&rgb, WEBP_MICRO_QUALITY)?;
    Some((bytes, i64::from(rgb.width()), i64::from(rgb.height()), PackFormat::Webp))
}

fn safe_process_error(command: &str, stderr: &str) -> String {
    let summary: String = stderr
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(200)
        .collect();
    if summary.is_empty() {
        format!("{command} failed")
    } else {
        format!("{command} failed: {summary}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(prefix: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("{prefix}-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn pdf_render_scale_keeps_normal_pages_at_2x_and_bounds_huge_ones() {
        assert_eq!(pdf_render_scale((612.0, 792.0)), 2.0);
        assert_eq!(pdf_render_scale((595.0, 842.0)), 1600.0 / 842.0);
        assert!((pdf_render_scale((14400.0, 14400.0)) * 14400.0 - f64::from(PREVIEW_IMAGE_MAX_SIDE)).abs() < 1e-6);
        assert_eq!(pdf_render_scale((0.0, 0.0)), 2.0);
    }

    #[cfg(unix)]
    #[test]
    fn media_tool_timeout_kills_the_child_and_fails_the_job() {
        let dir = temp_dir("bento-tool");
        let started = std::time::Instant::now();
        let mut command = Command::new("sh");
        command.args(["-c", "sleep 30"]);
        let error = run_tool("ffmpeg", command, &dir, 0.5).unwrap_err();
        assert!(error.message.contains("ffmpeg timed out"), "{}", error.message);
        assert!(started.elapsed() < Duration::from_secs(20));
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn safe_process_error_collapses_and_caps_stderr() {
        assert_eq!(safe_process_error("ffmpeg", ""), "ffmpeg failed");
        assert_eq!(safe_process_error("ffmpeg", "bad\n  input"), "ffmpeg failed: bad input");
        assert_eq!(
            safe_process_error("ffmpeg", &"x".repeat(500)).len(),
            "ffmpeg failed: ".len() + 200
        );
    }

    #[test]
    fn image_thumbnails_keep_orientation_and_sizes() {
        let dir = temp_dir("bento-gen");
        let mut jpeg = Vec::new();
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, 90)
            .encode_image(&image::RgbImage::from_pixel(3400, 3300, image::Rgb([90, 140, 30])))
            .unwrap();
        let source = dir.join("photo.jpg");
        std::fs::write(
            &source,
            super::super::image_formats::tests::insert_orientation_app1(&jpeg, 6),
        )
        .unwrap();

        let outputs = LocalMediaGenerator::new(dir.join("cache"))
            .generate_image("asset_bounded", &source)
            .unwrap();

        let shapes: Vec<_> = outputs
            .iter()
            .map(|item| (item.kind, item.width, item.height))
            .collect();
        assert_eq!(
            shapes,
            vec![
                (BlobKind::Thumbnail, Some(248), Some(256)),
                (BlobKind::Preview, Some(1553), Some(1600))
            ]
        );
        assert!(outputs[0].thumbhash.is_some() && outputs[1].thumbhash.is_none());
        assert_eq!(outputs[0].filename, "asset_bounded-thumb-sm.jpg");
        assert_eq!(outputs[0].mime_type, "image/jpeg");
        assert_eq!(
            outputs[0].size_bytes,
            std::fs::metadata(&outputs[0].path).unwrap().len() as i64
        );
        cleanup_paths(&outputs.iter().map(|item| item.path.clone()).collect::<Vec<_>>());
        assert!(!dir.join("cache").join("asset_bounded").exists());
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn svg_images_get_a_thumbnail_and_a_preview() {
        let dir = temp_dir("bento-gen-svg");
        let source = dir.join("original");
        std::fs::write(
            &source,
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="300" height="150"><circle cx="75" cy="75" r="60"/></svg>"#,
        )
        .unwrap();

        let outputs = LocalMediaGenerator::new(dir.join("cache"))
            .generate_image("asset_svg", &source)
            .unwrap();

        let shapes: Vec<_> = outputs
            .iter()
            .map(|item| (item.kind, item.width, item.height))
            .collect();
        assert_eq!(
            shapes,
            vec![
                (BlobKind::Thumbnail, Some(256), Some(128)),
                (BlobKind::Preview, Some(1600), Some(800))
            ]
        );
        assert!(outputs[0].thumbhash.is_some());
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn thumbhash_of_file_reads_generated_jpegs() {
        let dir = temp_dir("bento-th");
        let path = dir.join("t.jpg");
        image::RgbImage::from_pixel(64, 36, image::Rgb([200, 10, 10]))
            .save(&path)
            .unwrap();
        assert!(thumbhash_of_file(&path).is_some());
        assert!(transcode_micro_webp(&path).is_none()); // lossy WebP unavailable: keep original bytes
        std::fs::remove_dir_all(dir).ok();
    }
}

#[async_trait::async_trait]
impl bento_ports::media::MediaGeneratorPort for LocalMediaGenerator {
    async fn generate(
        &self,
        asset: &bento_domain::assets::Asset,
        source_path: &Path,
    ) -> Result<Vec<GeneratedMediaFile>, DomainError> {
        LocalMediaGenerator::generate(self, asset, source_path).await
    }

    async fn cleanup(&self, generated_files: &[GeneratedMediaFile]) -> Result<(), DomainError> {
        LocalMediaGenerator::cleanup(self, generated_files).await;
        Ok(())
    }
}

#[cfg(test)]
#[path = "generator_more_tests.rs"]
mod more_tests;
