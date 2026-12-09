//! More cases of bounded decoding, the WebP generator and
//! ThumbHash processing.

use base64::Engine as _;
use chrono::{TimeZone, Utc};

use bento_domain::assets::{Asset, AssetKind, AssetMetadata, AssetMode, ProcessingState};
use bento_domain::storage::BlobKind;

use super::*;

fn asset(id: &str, kind: AssetKind, mime_type: &str) -> Asset {
    let now = Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).unwrap();
    Asset::new(
        id,
        kind,
        AssetMode::Photos,
        None,
        "a",
        AssetMetadata::new("a", mime_type, 10, "a".repeat(64)).unwrap(),
        ProcessingState::ThumbnailPending,
        false,
        now,
        now,
    )
    .unwrap()
}

fn shapes(outputs: &[GeneratedMediaFile]) -> Vec<(BlobKind, Option<i64>, Option<i64>)> {
    outputs
        .iter()
        .map(|item| (item.kind, item.width, item.height))
        .collect()
}

#[tokio::test]
async fn local_media_generator_produces_compact_micro_and_preview() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("photo.jpg");
    let mut jpeg = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, 92)
        .encode_image(&image::RgbImage::from_pixel(2000, 1500, image::Rgb([40, 120, 200])))
        .unwrap();
    std::fs::write(&source, jpeg).unwrap();
    let generator = LocalMediaGenerator::new(dir.path().join("cache"));

    let outputs = generator
        .generate(&asset("asset_webp_1", AssetKind::Image, "image/jpeg"), &source)
        .await
        .unwrap();

    assert_eq!(
        shapes(&outputs),
        vec![
            (BlobKind::Thumbnail, Some(256), Some(192)),
            (BlobKind::Preview, Some(1600), Some(1200))
        ]
    );
    assert!(outputs[0].thumbhash.is_some());
    assert!(outputs[1].thumbhash.is_none());
    if webp_supported() {
        for output in &outputs {
            assert_eq!(output.mime_type, "image/webp");
            assert_eq!(&std::fs::read(&output.path).unwrap()[..4], b"RIFF");
        }
    }
    generator.cleanup(&outputs).await;
    assert!(outputs.iter().all(|item| !item.path.exists()));
}

#[tokio::test]
async fn local_generator_sets_thumbhash_on_the_256_thumbnail_only() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("a.jpg");
    image::RgbImage::from_pixel(300, 200, image::Rgb([30, 140, 220]))
        .save(&source)
        .unwrap();
    let generator = LocalMediaGenerator::new(dir.path().join("cache"));

    let files = generator
        .generate(&asset("asset_1", AssetKind::Image, "image/jpeg"), &source)
        .await
        .unwrap();

    let small = files.iter().find(|file| file.width == Some(256)).unwrap();
    let raw = base64::engine::general_purpose::STANDARD
        .decode(small.thumbhash.as_deref().unwrap_or(""))
        .unwrap();
    assert!(
        (5..=32).contains(&raw.len()) && raw[4] & 0x80 != 0,
        "landscape: {raw:?}"
    );
    assert_eq!(files.iter().filter(|file| file.thumbhash.is_some()).count(), 1);
    assert!(thumbhash_of_file(&small.path).is_some());
    assert!(thumbhash_of_file(&dir.path().join("missing.jpg")).is_none());
    generator.cleanup(&files).await;
}

/// A one-page PDF of `side` points square; pdfium repairs the missing xref table.
fn square_pdf(side: u32) -> Vec<u8> {
    format!(
        "%PDF-1.4\n1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n\
         2 0 obj\n<< /Type /Pages /Kids [3 0 R] /Count 1 >>\nendobj\n\
         3 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {side} {side}] >>\nendobj\n\
         trailer\n<< /Root 1 0 R >>\n%%EOF\n"
    )
    .into_bytes()
}

#[test]
fn huge_pdf_page_renders_at_the_preview_size() {
    if pdfium().is_none() {
        eprintln!("skipping: no libpdfium on this machine");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("poster.pdf");
    // 200 x 200 inches: 28800 px square (~3 GB) at the old fixed 2x.
    std::fs::write(&source, square_pdf(14400)).unwrap();
    assert!(pdf_render_scale((14400.0, 14400.0)) * 14400.0 <= f64::from(PREVIEW_IMAGE_MAX_SIDE) + 1.0);

    let outputs = LocalMediaGenerator::new(dir.path().join("cache"))
        .generate_pdf("asset_bounded", "application/pdf", &source)
        .unwrap();

    assert_eq!(
        shapes(&outputs),
        vec![
            (BlobKind::Thumbnail, Some(256), Some(256)),
            (BlobKind::Preview, Some(1600), Some(1600))
        ]
    );
}

#[test]
fn video_frames_come_from_ffmpeg_without_stdin() {
    let Some(ffmpeg) = tool_path("ffmpeg") else {
        eprintln!("skipping: ffmpeg not found");
        return;
    };
    if tool_path("ffprobe").is_none() {
        eprintln!("skipping: ffprobe not found");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let clip = dir.path().join("clip.mp4");
    let status = std::process::Command::new(ffmpeg)
        .args([
            "-nostdin",
            "-loglevel",
            "error",
            "-f",
            "lavfi",
            "-i",
            "testsrc=size=64x36:rate=5:duration=1",
        ])
        .args(["-pix_fmt", "yuv420p", "-y"])
        .arg(&clip)
        .stdin(std::process::Stdio::null())
        .status()
        .unwrap();
    assert!(status.success());

    let outputs = LocalMediaGenerator::new(dir.path().join("cache"))
        .generate_video("asset_bounded", &clip)
        .unwrap();

    assert_eq!(
        outputs.iter().map(|item| item.kind).collect::<Vec<_>>(),
        [BlobKind::Thumbnail, BlobKind::Preview]
    );
    assert_eq!((outputs[1].width, outputs[1].height), (Some(64), Some(36)));
}
