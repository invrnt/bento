//! Thumbnails, previews, PDF pages, and metadata through the `MediaTools` bridge (ImageDecoder,
//! MediaMetadataRetriever, PdfRenderer, ExifInterface). `LocalMediaGenerator` is the fallback for images the
//! system cannot decode; there is no ffmpeg or pdfium on Android, so `BridgeMediaMetadataReader` is the
//! `VideoTagReaderPort` of the upload metadata extractor there.

use std::collections::HashSet;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use async_trait::async_trait;
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};

use bento_domain::assets::{Asset, AssetKind};
use bento_domain::errors::DomainError;
use bento_domain::ids::path_component;
use bento_domain::playback::{PlaybackSpec, TRANSCODE_UNSUPPORTED};
use bento_domain::storage::BlobKind;
use bento_ports::media::GeneratedMediaFile;
use bento_ports::playback::{PlaybackSource, TranscodeOutcome, VideoTranscoderPort};

use crate::android::bridge::{BridgeError, BridgeException, call_json, json_int};
use crate::media::generator::{LocalMediaGenerator, thumbhash_of_file};
use bento_domain::playback::transcode_timeout;

use crate::media::transcode::TRANSCODE_FAILED;
use crate::media::video_tags::{VideoTagReaderPort, VideoTags, parse_tag_datetime};
use crate::ocr::pdf::PDFPageRender;

pub const MICRO_QUALITY: i64 = 65;
pub const PREVIEW_QUALITY: i64 = 78;
pub const VIDEO_PREVIEW_QUALITY: i64 = 75;

/// One generated output: (label, max side, kind, quality, format).
pub type ImageOutput = (&'static str, i64, BlobKind, i64, &'static str);

/// Grids use 256 WebP micro-thumbnails; viewers use 1600/1024 WebP previews.
pub const IMAGE_OUTPUTS: [ImageOutput; 2] = [
    ("thumb-sm", 256, BlobKind::Thumbnail, MICRO_QUALITY, "webp"),
    ("preview", 1600, BlobKind::Preview, PREVIEW_QUALITY, "webp"),
];
pub const VIDEO_OUTPUTS: [ImageOutput; 2] = [
    ("video-thumb-sm", 256, BlobKind::Thumbnail, MICRO_QUALITY, "webp"),
    ("video-preview", 1024, BlobKind::Preview, VIDEO_PREVIEW_QUALITY, "webp"),
];
/// (label, max side, kind, format).
pub const PDF_OUTPUTS: [(&str, i64, BlobKind, &str); 2] = [
    ("pdf-thumb", 256, BlobKind::Thumbnail, "webp"),
    ("pdf-preview", 1600, BlobKind::Preview, "webp"),
];
pub const VIDEO_FRAME_AT_MS: i64 = 1000;
pub const OCR_PAGE_MAX_SIDE: i64 = 2000;
pub const OCR_MAX_PAGES: i64 = 50;

/// The Kotlin `MediaTools` bridge. Each call writes `output` and returns JSON (`{width, height, thumbhash?}` for
/// images, `{page_count, …}` for PDF pages, the metadata object for `metadata`).
pub trait MediaToolsBridge: Send + Sync {
    fn thumbnail(
        &self,
        source: String,
        output: String,
        max_side: i64,
        quality: i64,
        format: String,
    ) -> Result<String, BridgeException>;

    /// Kotlin `videoFrame`.
    fn video_frame(
        &self,
        source: String,
        output: String,
        max_side: i64,
        quality: i64,
        at_ms: i64,
    ) -> Result<String, BridgeException>;

    /// Kotlin `pdfPage`.
    fn pdf_page(&self, source: String, output: String, index: i64, max_side: i64) -> Result<String, BridgeException>;

    fn metadata(&self, source: String, mime_type: String) -> Result<String, BridgeException>;

    /// Kotlin `transcodeVideo`: writes the playback copy (`spec_json` is the JSON of `PlaybackSpec`) and returns
    /// `{width, height, duration_ms, size_bytes}`. Code `transcode_unsupported` when this phone cannot make it.
    fn transcode_video(
        &self,
        source: String,
        output: String,
        spec_json: String,
        timeout_ms: i64,
    ) -> Result<String, BridgeException>;
}

fn unsupported_media_type(mime_type: &str) -> DomainError {
    let mut details = Map::new();
    details.insert("mime_type".to_string(), Value::from(mime_type));
    DomainError {
        code: "unsupported_media_type".to_string(),
        message: "Unsupported media type".to_string(),
        details,
    }
}

fn join_error(_: tokio::task::JoinError) -> DomainError {
    DomainError::from(BridgeError::io("bridge call was interrupted"))
}

/// `MediaGeneratorPort` (`application/media/service.rs`) on the `MediaTools` bridge.
pub struct BridgeMediaGenerator {
    bridge: Arc<dyn MediaToolsBridge>,
    cache_dir: PathBuf,
    fallback: Arc<LocalMediaGenerator>,
}

impl BridgeMediaGenerator {
    pub fn new(bridge: Arc<dyn MediaToolsBridge>, cache_dir: impl Into<PathBuf>) -> Self {
        let cache_dir = cache_dir.into();
        let fallback = Arc::new(LocalMediaGenerator::new(cache_dir.clone()));
        Self {
            bridge,
            cache_dir,
            fallback,
        }
    }

    pub fn with_fallback(
        bridge: Arc<dyn MediaToolsBridge>,
        cache_dir: impl Into<PathBuf>,
        fallback: Arc<LocalMediaGenerator>,
    ) -> Self {
        Self {
            bridge,
            cache_dir: cache_dir.into(),
            fallback,
        }
    }

    pub async fn generate(&self, asset: &Asset, source_path: &Path) -> Result<Vec<GeneratedMediaFile>, DomainError> {
        let bridge = Arc::clone(&self.bridge);
        let cache_dir = self.cache_dir.clone();
        let asset_id = asset.id.clone();
        let source = source_path.to_path_buf();
        match asset.kind {
            AssetKind::Image => {
                let produced = tokio::task::spawn_blocking(move || images(&*bridge, &cache_dir, &asset_id, &source))
                    .await
                    .map_err(join_error)?;
                match produced {
                    Ok(files) => Ok(files),
                    Err(error) if error.is_unsupported() => self.fallback.generate(asset, source_path).await,
                    Err(error) => Err(error.into()),
                }
            }
            AssetKind::Video => {
                Ok(
                    tokio::task::spawn_blocking(move || video(&*bridge, &cache_dir, &asset_id, &source))
                        .await
                        .map_err(join_error)??,
                )
            }
            AssetKind::Pdf => Ok(
                tokio::task::spawn_blocking(move || pdf(&*bridge, &cache_dir, &asset_id, &source))
                    .await
                    .map_err(join_error)??,
            ),
            _ => Err(unsupported_media_type(&asset.metadata.mime_type)),
        }
    }

    /// Delete the generated files and then their (now empty) directories.
    pub async fn cleanup(&self, generated_files: &[GeneratedMediaFile]) {
        let paths: Vec<PathBuf> = generated_files.iter().map(|generated| generated.path.clone()).collect();
        let _ = tokio::task::spawn_blocking(move || {
            let mut parents: HashSet<PathBuf> = HashSet::new();
            for path in paths {
                match std::fs::remove_file(&path) {
                    Ok(()) => {}
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                    Err(_) => continue,
                }
                if let Some(parent) = path.parent() {
                    parents.insert(parent.to_path_buf());
                }
            }
            for parent in parents {
                let _ = std::fs::remove_dir(parent);
            }
        })
        .await;
    }
}

fn target_dir(cache_dir: &Path, asset_id: &str) -> Result<PathBuf, BridgeError> {
    let name = path_component(asset_id).map_err(|_| BridgeError::io("the asset id cannot name a directory"))?;
    let target = cache_dir.join(name);
    std::fs::create_dir_all(&target).map_err(|_| BridgeError::io("cannot create the output directory"))?;
    Ok(target)
}

fn extension(format: &str) -> &'static str {
    if format == "webp" { "webp" } else { "jpg" }
}

fn images(
    bridge: &dyn MediaToolsBridge,
    cache_dir: &Path,
    asset_id: &str,
    source: &Path,
) -> Result<Vec<GeneratedMediaFile>, BridgeError> {
    let target = target_dir(cache_dir, asset_id)?;
    let mut generated = Vec::new();
    for (label, max_side, kind, quality, format) in IMAGE_OUTPUTS {
        let ext = extension(format);
        let output = target.join(format!("{label}.{ext}"));
        let size = call_json(
            "thumbnail",
            bridge.thumbnail(
                path_text(source),
                path_text(&output),
                max_side,
                quality,
                format.to_string(),
            ),
        )?;
        generated.push(file(
            &output,
            kind,
            format!("{asset_id}-{label}.{ext}"),
            &size,
            max_side == 256,
        )?);
    }
    Ok(generated)
}

fn video(
    bridge: &dyn MediaToolsBridge,
    cache_dir: &Path,
    asset_id: &str,
    source: &Path,
) -> Result<Vec<GeneratedMediaFile>, BridgeError> {
    let target = target_dir(cache_dir, asset_id)?;
    let mut generated = Vec::new();
    for (label, max_side, kind, quality, format) in VIDEO_OUTPUTS {
        let ext = extension(format);
        let output = target.join(format!("{label}.{ext}"));
        let size = call_json(
            "videoFrame",
            bridge.video_frame(
                path_text(source),
                path_text(&output),
                max_side,
                quality,
                VIDEO_FRAME_AT_MS,
            ),
        )?;
        generated.push(file(
            &output,
            kind,
            format!("{asset_id}-{label}.{ext}"),
            &size,
            max_side == 256,
        )?);
    }
    Ok(generated)
}

fn pdf(
    bridge: &dyn MediaToolsBridge,
    cache_dir: &Path,
    asset_id: &str,
    source: &Path,
) -> Result<Vec<GeneratedMediaFile>, BridgeError> {
    let target = target_dir(cache_dir, asset_id)?;
    let mut generated = Vec::new();
    for (label, max_side, kind, format) in PDF_OUTPUTS {
        let ext = extension(format);
        let output = target.join(format!("{label}.{ext}"));
        let size = call_json(
            "pdfPage",
            bridge.pdf_page(path_text(source), path_text(&output), 0, max_side),
        )?;
        generated.push(file(
            &output,
            kind,
            format!("{asset_id}-{label}.{ext}"),
            &size,
            max_side == 256,
        )?);
    }
    Ok(generated)
}

fn path_text(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

/// Size and hex SHA-256 of a generated file.
fn digest_file(path: &Path) -> std::io::Result<(i64, String)> {
    let mut file = std::fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0u8; 64 * 1024];
    let mut size: i64 = 0;
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
        size += read as i64;
    }
    Ok((size, hex::encode(hasher.finalize())))
}

fn file(
    path: &Path,
    kind: BlobKind,
    filename: String,
    size: &Value,
    thumbhash: bool,
) -> Result<GeneratedMediaFile, BridgeError> {
    let empty = Map::new();
    let dimensions = size.as_object().unwrap_or(&empty);
    if !path.is_file() {
        return Err(BridgeError::unsupported("bridge produced no output"));
    }
    let resolved_hash = if thumbhash {
        match dimensions.get("thumbhash") {
            Some(Value::String(inline)) if !inline.is_empty() => Some(inline.clone()),
            _ => thumbhash_of_file(path),
        }
    } else {
        None
    };
    let is_webp = path
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("webp"));
    let (size_bytes, sha256) = digest_file(path).map_err(|_| BridgeError::io("cannot read the generated file"))?;
    Ok(GeneratedMediaFile {
        path: path.to_path_buf(),
        kind,
        filename,
        mime_type: if is_webp { "image/webp" } else { "image/jpeg" }.to_string(),
        size_bytes,
        sha256,
        width: json_int(dimensions.get("width")),
        height: json_int(dimensions.get("height")),
        thumbhash: resolved_hash,
    })
}

/// `PDFPageRendererPort` for OCR: every page (up to `max_pages`) rendered by `PdfRenderer`.
pub struct BridgePDFPageRenderer {
    bridge: Arc<dyn MediaToolsBridge>,
    output_dir: PathBuf,
    max_pages: i64,
}

impl BridgePDFPageRenderer {
    pub fn new(bridge: Arc<dyn MediaToolsBridge>, output_dir: impl Into<PathBuf>) -> Self {
        Self::with_max_pages(bridge, output_dir, OCR_MAX_PAGES)
    }

    pub fn with_max_pages(bridge: Arc<dyn MediaToolsBridge>, output_dir: impl Into<PathBuf>, max_pages: i64) -> Self {
        Self {
            bridge,
            output_dir: output_dir.into(),
            max_pages,
        }
    }

    pub async fn render_pages(&self, asset_id: &str, source_path: &Path) -> Result<Vec<PDFPageRender>, DomainError> {
        let bridge = Arc::clone(&self.bridge);
        let target = self.output_dir.join(path_component(asset_id)?);
        let source = source_path.to_path_buf();
        let max_pages = self.max_pages;
        Ok(
            tokio::task::spawn_blocking(move || render(&*bridge, &target, &source, max_pages))
                .await
                .map_err(join_error)??,
        )
    }
}

fn render(
    bridge: &dyn MediaToolsBridge,
    target: &Path,
    source: &Path,
    max_pages: i64,
) -> Result<Vec<PDFPageRender>, BridgeError> {
    if target.exists() {
        std::fs::remove_dir_all(target).map_err(|_| BridgeError::io("cannot clear the page directory"))?;
    }
    std::fs::create_dir_all(target).map_err(|_| BridgeError::io("cannot create the page directory"))?;
    let mut renders = Vec::new();
    let mut page_count: i64 = 1;
    let mut index: i64 = 0;
    while index < page_count.min(max_pages) {
        let output = target.join(format!("page-{:04}.jpg", index + 1));
        let info = call_json(
            "pdfPage",
            bridge.pdf_page(path_text(source), path_text(&output), index, OCR_PAGE_MAX_SIDE),
        )?;
        page_count = json_int(info.as_object().and_then(|info| info.get("page_count")))
            .filter(|count| *count != 0)
            .unwrap_or(1);
        renders.push(PDFPageRender {
            page_number: index + 1,
            image_path: output,
        });
        index += 1;
    }
    Ok(renders)
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct MediaMetadata {
    pub width: Option<i64>,
    pub height: Option<i64>,
    pub duration_ms: Option<i64>,
    pub taken_at: Option<String>,
    pub orientation: Option<i64>,
    pub exif: Option<Map<String, Value>>,
}

/// `metadata(source, mime)`: dimensions (orientation applied), duration, capture time, and EXIF summary.
pub struct BridgeMediaMetadataReader {
    bridge: Arc<dyn MediaToolsBridge>,
}

impl BridgeMediaMetadataReader {
    pub fn new(bridge: Arc<dyn MediaToolsBridge>) -> Self {
        Self { bridge }
    }

    pub async fn read(&self, source: &str, mime_type: &str) -> Result<MediaMetadata, BridgeError> {
        let bridge = Arc::clone(&self.bridge);
        let source = source.to_string();
        let mime_type = mime_type.to_string();
        let data = tokio::task::spawn_blocking(move || call_json("metadata", bridge.metadata(source, mime_type)))
            .await
            .map_err(|_| BridgeError::io("bridge call was interrupted"))??;
        let Value::Object(data) = data else {
            return Ok(MediaMetadata::default());
        };
        let taken_at = match data.get("taken_at") {
            Some(Value::String(text)) if !text.is_empty() => Some(text.clone()),
            _ => None,
        };
        let exif = match data.get("exif") {
            Some(Value::Object(exif)) => Some(
                exif.iter()
                    .filter(|(_, value)| !value.is_null())
                    .map(|(k, v)| (k.clone(), v.clone()))
                    .collect(),
            ),
            _ => None,
        };
        Ok(MediaMetadata {
            width: json_int(data.get("width")),
            height: json_int(data.get("height")),
            duration_ms: json_int(data.get("duration_ms")),
            taken_at,
            orientation: json_int(data.get("orientation")),
            exif,
        })
    }

    /// `VideoTagReaderPort`: MediaMetadataRetriever's size (rotation applied), duration, and UTC date.
    pub async fn read_video_tags(&self, path: &Path) -> Option<VideoTags> {
        // Unreadable video: capture time falls back to other evidence.
        let metadata = self.read(&path_text(path), "video/mp4").await.ok()?;
        let creation_utc = metadata
            .taken_at
            .as_deref()
            .and_then(|taken_at| parse_tag_datetime(taken_at, false).0);
        let positive = |value: Option<i64>| value.filter(|value| *value > 0);
        Some(VideoTags {
            creation_utc,
            offset_min: None,
            duration_ms: positive(metadata.duration_ms),
            width: positive(metadata.width),
            height: positive(metadata.height),
            rotation: 0,
        })
    }
}

#[async_trait]
impl VideoTagReaderPort for BridgeMediaMetadataReader {
    async fn read_video_tags(&self, path: &Path) -> Option<VideoTags> {
        BridgeMediaMetadataReader::read_video_tags(self, path).await
    }
}

/// `VideoTranscoderPort` on the `MediaTools` bridge (Media3 Transformer). The source may be a path or a
/// `content://` URI; the timeout is `transcode_timeout` of the duration the bridge's `metadata` reports.
pub struct BridgeVideoTranscoder {
    bridge: Arc<dyn MediaToolsBridge>,
}

impl BridgeVideoTranscoder {
    pub fn new(bridge: Arc<dyn MediaToolsBridge>) -> Self {
        Self { bridge }
    }
}

fn transcode_with(
    bridge: &dyn MediaToolsBridge,
    source: String,
    output: &Path,
    spec: &PlaybackSpec,
) -> Result<TranscodeOutcome, DomainError> {
    let spec_json =
        serde_json::to_string(spec).map_err(|_| DomainError::simple(TRANSCODE_FAILED, "cannot encode the spec"))?;
    let duration_ms = bridge
        .metadata(source.clone(), "video/mp4".to_string())
        .ok()
        .and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
        .and_then(|data| json_int(data.get("duration_ms")))
        .filter(|ms| *ms > 0);
    let timeout_ms = i64::try_from(transcode_timeout(duration_ms).as_millis()).unwrap_or(i64::MAX);
    let raw = bridge
        .transcode_video(source, path_text(output), spec_json, timeout_ms)
        .map_err(|exc| transcode_error(&exc))?;
    let Ok(Value::Object(data)) = serde_json::from_str::<Value>(&raw) else {
        return Err(DomainError::simple(
            TRANSCODE_FAILED,
            "transcodeVideo returned malformed JSON",
        ));
    };
    let size_bytes = json_int(data.get("size_bytes"))
        .filter(|size| *size > 0)
        .or_else(|| std::fs::metadata(output).ok().map(|meta| meta.len() as i64))
        .unwrap_or(0);
    match (json_int(data.get("width")), json_int(data.get("height"))) {
        (Some(width), Some(height)) if width > 0 && height > 0 && size_bytes > 0 => Ok(TranscodeOutcome {
            width,
            height,
            duration_ms: json_int(data.get("duration_ms")).filter(|ms| *ms > 0),
            size_bytes,
        }),
        _ => Err(DomainError::simple(
            TRANSCODE_FAILED,
            "transcodeVideo wrote no usable copy",
        )),
    }
}

/// `transcode_unsupported` passes through; every other bridge failure is a failed attempt (its message, which may
/// name a path or URI, is dropped and only the bridge code is kept).
fn transcode_error(exc: &BridgeException) -> DomainError {
    match exc.code.as_deref() {
        Some(TRANSCODE_UNSUPPORTED) => DomainError::simple(TRANSCODE_UNSUPPORTED, "this phone cannot make the copy"),
        code => {
            let code = code.filter(|code| !code.is_empty()).unwrap_or("unexpected");
            let mut details = Map::new();
            details.insert("bridge_code".to_string(), Value::from(code));
            DomainError::new(TRANSCODE_FAILED, format!("transcodeVideo failed: {code}"), details)
        }
    }
}

#[async_trait]
impl VideoTranscoderPort for BridgeVideoTranscoder {
    async fn transcode(
        &self,
        source: &PlaybackSource,
        output: &Path,
        spec: &PlaybackSpec,
    ) -> Result<TranscodeOutcome, DomainError> {
        let bridge = Arc::clone(&self.bridge);
        let source = match source {
            PlaybackSource::Path(path) => path_text(path),
            PlaybackSource::ContentUri(uri) => uri.clone(),
        };
        let output = output.to_path_buf();
        let spec = *spec;
        tokio::task::spawn_blocking(move || transcode_with(&*bridge, source, &output, &spec))
            .await
            .map_err(join_error)?
    }
}

#[cfg(test)]
mod tests {
    use chrono::{TimeZone, Utc};
    use parking_lot::Mutex;
    use serde_json::json;

    use super::*;

    struct FakeMediaTools {
        unsupported: bool,
        page_count: i64,
        metadata: Value,
        /// The bridge error code `transcode_video` fails with, if any.
        transcode_error: Option<&'static str>,
        calls: Mutex<Vec<String>>,
    }

    impl FakeMediaTools {
        fn new() -> Self {
            Self {
                unsupported: false,
                page_count: 1,
                metadata: json!({
                    "width": 4000, "height": 3000, "taken_at": "2024-03-05T10:11:12Z", "orientation": 1,
                    "exif": {"model": "Pixel 7a", "lens": null}
                }),
                transcode_error: None,
                calls: Mutex::default(),
            }
        }

        fn write(&self, output: &str, max_side: i64) -> Result<String, BridgeException> {
            std::fs::write(output, b"RIFF....WEBP").map_err(|_| BridgeException::new("io", output))?;
            Ok(json!({"width": max_side, "height": max_side * 3 / 4, "thumbhash": "aGFzaA==", "page_count": self.page_count})
                .to_string())
        }
    }

    impl MediaToolsBridge for FakeMediaTools {
        fn thumbnail(
            &self,
            _s: String,
            output: String,
            max_side: i64,
            _q: i64,
            _f: String,
        ) -> Result<String, BridgeException> {
            self.calls.lock().push("thumbnail".into());
            if self.unsupported {
                return Err(BridgeException::new("unsupported", "no decoder"));
            }
            self.write(&output, max_side)
        }

        fn video_frame(
            &self,
            _s: String,
            output: String,
            max_side: i64,
            _q: i64,
            _at: i64,
        ) -> Result<String, BridgeException> {
            self.calls.lock().push("videoFrame".into());
            self.write(&output, max_side)
        }

        fn pdf_page(&self, _s: String, output: String, _index: i64, max_side: i64) -> Result<String, BridgeException> {
            self.calls.lock().push("pdfPage".into());
            self.write(&output, max_side)
        }

        fn metadata(&self, _source: String, mime_type: String) -> Result<String, BridgeException> {
            self.calls.lock().push(format!("metadata:{mime_type}"));
            Ok(self.metadata.to_string())
        }

        fn transcode_video(
            &self,
            source: String,
            output: String,
            spec_json: String,
            timeout_ms: i64,
        ) -> Result<String, BridgeException> {
            self.calls
                .lock()
                .push(format!("transcode:{source}:{timeout_ms}:{spec_json}"));
            if let Some(code) = self.transcode_error {
                return Err(BridgeException::new(code, format!("cannot open {source}")));
            }
            std::fs::write(&output, b"mp4 copy").map_err(|_| BridgeException::new("io", output))?;
            Ok(json!({"width": 720, "height": 1280, "duration_ms": 29_545, "size_bytes": 8}).to_string())
        }
    }

    #[tokio::test]
    async fn media_tools_generate_videos_and_pdfs_and_clean_up() {
        let dir = tempfile::tempdir().unwrap();
        let bridge = Arc::new(FakeMediaTools::new());
        let generator = BridgeMediaGenerator::new(bridge.clone(), dir.path().join("cache"));
        let source = dir.path().join("source.bin");
        std::fs::write(&source, b"x").unwrap();

        let files = tokio::task::spawn_blocking({
            let bridge = bridge.clone();
            let cache = dir.path().join("cache");
            let source = source.clone();
            move || images(&*bridge, &cache, "asset_image", &source)
        })
        .await
        .unwrap()
        .unwrap();
        assert_eq!(
            files
                .iter()
                .map(|f| (f.kind.clone(), f.width, f.mime_type.clone()))
                .collect::<Vec<_>>(),
            vec![
                (BlobKind::Thumbnail, Some(256), "image/webp".to_string()),
                (BlobKind::Preview, Some(1600), "image/webp".to_string())
            ]
        );
        assert!(files.iter().all(|f| f.path.is_file() && f.sha256.len() == 64));
        assert_eq!(files[0].thumbhash.as_deref(), Some("aGFzaA=="));
        assert_eq!(files[1].thumbhash, None);

        let videos = video(&*bridge, &dir.path().join("cache"), "asset_video", &source).unwrap();
        {
            let calls = bridge.calls.lock();
            assert_eq!(
                calls[calls.len() - 2..],
                ["videoFrame".to_string(), "videoFrame".to_string()]
            );
        }
        assert_eq!(
            videos.iter().map(|f| f.width).collect::<Vec<_>>(),
            vec![Some(256), Some(1024)]
        );
        let pdfs = pdf(&*bridge, &dir.path().join("cache"), "asset_pdf", &source).unwrap();
        assert_eq!(
            pdfs.iter().map(|f| f.kind.clone()).collect::<Vec<_>>(),
            vec![BlobKind::Thumbnail, BlobKind::Preview]
        );

        let all: Vec<GeneratedMediaFile> = files.into_iter().chain(videos).chain(pdfs).collect();
        generator.cleanup(&all).await;
        assert!(all.iter().all(|f| !f.path.exists()));

        let unsupported = Arc::new(FakeMediaTools {
            unsupported: true,
            ..FakeMediaTools::new()
        });
        let error = images(&*unsupported, &dir.path().join("cache2"), "asset_x", &source).unwrap_err();
        assert!(
            error.is_unsupported(),
            "the generator falls back to LocalMediaGenerator on this error"
        );
    }

    #[tokio::test]
    async fn pdf_pages_and_metadata() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("source.pdf");
        std::fs::write(&source, b"%PDF").unwrap();
        let pages_bridge = Arc::new(FakeMediaTools {
            page_count: 3,
            ..FakeMediaTools::new()
        });
        let pages = BridgePDFPageRenderer::new(pages_bridge, dir.path().join("pages"))
            .render_pages("asset_pdf", &source)
            .await
            .unwrap();
        assert_eq!(
            pages.iter().map(|page| page.page_number).collect::<Vec<_>>(),
            vec![1, 2, 3]
        );

        let bridge = Arc::new(FakeMediaTools::new());
        let metadata = BridgeMediaMetadataReader::new(bridge)
            .read(&path_text(&source), "image/jpeg")
            .await
            .unwrap();
        assert_eq!(metadata.taken_at.as_deref(), Some("2024-03-05T10:11:12Z"));
        let exif = metadata.exif.unwrap();
        assert_eq!(exif.get("model"), Some(&Value::from("Pixel 7a")));
        assert!(!exif.contains_key("lens"));
    }

    #[tokio::test]
    async fn bridge_metadata_reader_is_a_video_tag_reader() {
        let dir = tempfile::tempdir().unwrap();
        let bridge = Arc::new(FakeMediaTools {
            metadata: json!({
                "width": 1080, "height": 1920, "duration_ms": 4200, "taken_at": "2024-03-05T15:11:12Z",
                "orientation": null, "exif": {}
            }),
            ..FakeMediaTools::new()
        });
        let tags = BridgeMediaMetadataReader::new(bridge.clone())
            .read_video_tags(&dir.path().join("v.mp4"))
            .await
            .unwrap();
        assert_eq!(
            tags.creation_utc,
            Some(Utc.with_ymd_and_hms(2024, 3, 5, 15, 11, 12).unwrap())
        );
        assert_eq!(tags.offset_min, None);
        assert_eq!(
            (tags.width, tags.height, tags.duration_ms),
            (Some(1080), Some(1920), Some(4200))
        );
        assert!(bridge.calls.lock()[0].starts_with("metadata:video/"));

        let empty_bridge = Arc::new(FakeMediaTools {
            metadata: json!({"duration_ms": 0}),
            ..FakeMediaTools::new()
        });
        let empty = BridgeMediaMetadataReader::new(empty_bridge)
            .read_video_tags(&dir.path().join("v.mp4"))
            .await
            .unwrap();
        assert_eq!(empty.creation_utc, None);
        assert_eq!(empty.duration_ms, None);
    }

    #[tokio::test]
    async fn bridge_transcoder_passes_the_spec_and_a_duration_based_timeout() {
        use bento_domain::playback::PLAYBACK_SPEC;

        let dir = tempfile::tempdir().unwrap();
        let bridge = Arc::new(FakeMediaTools {
            metadata: json!({"width": 1080, "height": 1920, "duration_ms": 100_000}),
            ..FakeMediaTools::new()
        });
        let output = dir.path().join("clip.playback.mp4");
        let outcome = BridgeVideoTranscoder::new(bridge.clone())
            .transcode(
                &PlaybackSource::ContentUri("content://media/external/video/media/42".into()),
                &output,
                &PLAYBACK_SPEC,
            )
            .await
            .unwrap();
        assert_eq!(
            outcome,
            TranscodeOutcome {
                width: 720,
                height: 1280,
                duration_ms: Some(29_545),
                size_bytes: 8
            }
        );
        let calls = bridge.calls.lock();
        assert_eq!(calls[0], "metadata:video/mp4");
        let spec_json = serde_json::to_string(&PLAYBACK_SPEC).unwrap();
        assert_eq!(
            calls[1],
            format!("transcode:content://media/external/video/media/42:300000:{spec_json}")
        );
    }

    #[tokio::test]
    async fn bridge_transcoder_maps_unsupported_and_drops_other_messages() {
        use bento_domain::playback::PLAYBACK_SPEC;

        let dir = tempfile::tempdir().unwrap();
        let source = PlaybackSource::Path(dir.path().join("private.mp4"));
        let unsupported = Arc::new(FakeMediaTools {
            transcode_error: Some("transcode_unsupported"),
            metadata: json!({}),
            ..FakeMediaTools::new()
        });
        let error = BridgeVideoTranscoder::new(unsupported.clone())
            .transcode(&source, &dir.path().join("a.mp4"), &PLAYBACK_SPEC)
            .await
            .unwrap_err();
        assert_eq!(error.code, TRANSCODE_UNSUPPORTED);
        assert!(
            unsupported.calls.lock()[1].contains(":1200000:"),
            "an unknown duration gets the 20 minute timeout"
        );

        let failing = Arc::new(FakeMediaTools {
            transcode_error: Some("io"),
            ..FakeMediaTools::new()
        });
        let error = BridgeVideoTranscoder::new(failing)
            .transcode(&source, &dir.path().join("b.mp4"), &PLAYBACK_SPEC)
            .await
            .unwrap_err();
        assert_eq!(error.code, TRANSCODE_FAILED);
        assert!(!error.message.contains("private.mp4"), "{}", error.message);
        assert_eq!(error.details.get("bridge_code"), Some(&Value::from("io")));
    }

    fn asset(kind: AssetKind, mime_type: &str) -> Asset {
        use bento_domain::assets::{AssetMetadata, AssetMode, ProcessingState};
        let now = Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).unwrap();
        Asset::new(
            format!("asset_{}", kind.as_str()),
            kind,
            AssetMode::Photos,
            None,
            "x",
            AssetMetadata::new("x", mime_type, 10, "c".repeat(64)).unwrap(),
            ProcessingState::ThumbnailPending,
            false,
            now,
            now,
        )
        .unwrap()
    }

    #[tokio::test]
    async fn generator_routes_kinds_and_falls_back_to_the_local_generator_for_unsupported_images() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("source.bin");
        std::fs::write(&source, b"x").unwrap();
        let bridge = Arc::new(FakeMediaTools::new());
        let generator = BridgeMediaGenerator::new(bridge.clone(), dir.path().join("cache"));
        let heic = generator
            .generate(&asset(AssetKind::Image, "image/heic"), &source)
            .await
            .unwrap();
        assert_eq!(
            heic.iter().map(|f| (f.kind.clone(), f.width)).collect::<Vec<_>>(),
            vec![(BlobKind::Thumbnail, Some(256)), (BlobKind::Preview, Some(1600))]
        );
        let videos = generator
            .generate(&asset(AssetKind::Video, "video/mp4"), &source)
            .await
            .unwrap();
        assert_eq!(
            videos.iter().map(|f| f.width).collect::<Vec<_>>(),
            vec![Some(256), Some(1024)]
        );
        generator.cleanup(&heic).await;
        generator.cleanup(&videos).await;

        // A bridge without a decoder for the image: the bundled decoder takes over.
        let real = dir.path().join("real.jpg");
        image::RgbImage::from_pixel(40, 30, image::Rgb([200, 10, 10]))
            .save(&real)
            .unwrap();
        let unsupported = Arc::new(FakeMediaTools {
            unsupported: true,
            ..FakeMediaTools::new()
        });
        let fallback = BridgeMediaGenerator::new(unsupported.clone(), dir.path().join("cache2"));
        let produced = fallback
            .generate(&asset(AssetKind::Image, "image/jpeg"), &real)
            .await
            .unwrap();
        assert!(!produced.is_empty());
        assert!(["image/webp", "image/jpeg"].contains(&produced[0].mime_type.as_str()));
        assert!(produced.iter().all(|f| f.path.is_file()));
        assert_eq!(unsupported.calls.lock().first().map(String::as_str), Some("thumbnail"));
    }
}

#[async_trait::async_trait]
impl bento_ports::media::MediaGeneratorPort for BridgeMediaGenerator {
    async fn generate(&self, asset: &Asset, source_path: &Path) -> Result<Vec<GeneratedMediaFile>, DomainError> {
        BridgeMediaGenerator::generate(self, asset, source_path).await
    }

    async fn cleanup(&self, generated_files: &[GeneratedMediaFile]) -> Result<(), DomainError> {
        BridgeMediaGenerator::cleanup(self, generated_files).await;
        Ok(())
    }
}

#[async_trait::async_trait]
impl bento_ports::indexing::PDFPageRendererPort for BridgePDFPageRenderer {
    async fn render_pages(&self, asset_id: &str, source_path: &Path) -> Result<Vec<PDFPageRender>, DomainError> {
        BridgePDFPageRenderer::render_pages(self, asset_id, source_path).await
    }
}
