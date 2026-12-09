//! Media metadata extraction and the Exif cases of
//! ingestion metadata, on files built by [`super::super::test_builders`].

use std::path::{Path, PathBuf};
use std::sync::Arc;

use chrono::{TimeZone, Utc};
use parking_lot::Mutex;

use bento_domain::assets::MediaSubtype;
use bento_domain::exif::summarize_exif;
use bento_domain::photo_time::resolve_capture_time;
use bento_ports::ingestion::ExtractedUploadMetadata;

use super::LocalUploadMetadataExtractor;
use crate::media::test_builders::{
    Exif, ExifSpec, ExifValue, FAKE_MP4, ftyp_header, google_motion_xmp, insert_xmp, jpeg_bytes, tags, with_exif,
    write_jpeg, write_motion_photo, write_png,
};
use crate::media::video_tags::{VideoTagReaderPort, VideoTags};

struct FixedVideoTags {
    tags: Option<VideoTags>,
    calls: Mutex<Vec<PathBuf>>,
}

#[async_trait::async_trait]
impl VideoTagReaderPort for FixedVideoTags {
    async fn read_video_tags(&self, path: &Path) -> Option<VideoTags> {
        self.calls.lock().push(path.to_path_buf());
        self.tags.clone()
    }
}

async fn extract(path: &Path, filename: Option<&str>, video: Option<VideoTags>) -> ExtractedUploadMetadata {
    let reader = Arc::new(FixedVideoTags {
        tags: video,
        calls: Mutex::new(Vec::new()),
    });
    let name = filename
        .map(str::to_string)
        .unwrap_or_else(|| path.file_name().unwrap().to_string_lossy().into_owned());
    LocalUploadMetadataExtractor::new(Some(reader))
        .extract(path, &name, None)
        .await
        .unwrap()
}

fn camera() -> ExifSpec {
    ExifSpec {
        make: Some(" Google ".into()),
        model: Some("Pixel 8 Pro\0".into()),
        orientation: Some(6),
        datetime_original: Some("2024:03:05 10:11:12".into()),
        offset_original: Some("-05:00".into()),
        subsec_original: Some("123".into()),
        gps_lat: Some([4.0, 36.0, 34.92]),
        gps_lat_ref: "N".into(),
        gps_lon: Some([74.0, 4.0, 54.36]),
        gps_lon_ref: "W".into(),
        gps_date: Some("2024:03:05".into()),
        gps_time: Some([15.0, 11.0, 12.5]),
    }
}

#[tokio::test]
async fn jpeg_exif_gives_capture_evidence_and_media_facts() {
    let dir = tempfile::tempdir().unwrap();
    let metadata = extract(
        &write_jpeg(&dir.path().join("IMG_1.jpg"), (64, 48), Some(&camera())),
        None,
        None,
    )
    .await;

    assert_eq!(metadata.mime_type, "image/jpeg");
    let evidence = &metadata.evidence;
    assert_eq!(evidence.filename, "IMG_1.jpg");
    assert_eq!(
        (
            evidence.exif_datetime_original.as_deref(),
            evidence.exif_offset.as_deref(),
            evidence.exif_subsec.as_deref()
        ),
        (Some("2024:03:05 10:11:12"), Some("-05:00"), Some("123"))
    );
    assert_eq!(
        evidence.gps_datetime_utc,
        Some(Utc.with_ymd_and_hms(2024, 3, 5, 15, 11, 12).unwrap() + chrono::TimeDelta::microseconds(500_000))
    );
    assert!(evidence.zone.is_none() && evidence.mediastore_taken_ms.is_none());
    assert_eq!(
        (metadata.width, metadata.height, metadata.orientation),
        (Some(48), Some(64), Some(6))
    );
    let (lat, lon) = (metadata.gps_lat.unwrap(), metadata.gps_lon.unwrap());
    assert!((lat - 4.6097).abs() < 1e-4, "{lat}");
    assert!((lon + 74.0817).abs() < 1e-4, "{lon}");
    assert_eq!(lat, (lat * 1e6).round() / 1e6);
    assert_eq!(
        (metadata.camera_make.as_deref(), metadata.camera_model.as_deref()),
        (Some("Google"), Some("Pixel 8 Pro"))
    );
    assert_eq!(metadata.media_subtype, Some(MediaSubtype::Photo));
    assert_eq!(metadata.motion_video_bytes, None);
    let exif = metadata.exif.as_ref().unwrap();
    assert!(exif["Model"].as_str().unwrap().starts_with("Pixel"));
    let facts = metadata.facts();
    assert_eq!(
        (facts.width, facts.height, facts.camera_make.as_deref()),
        (Some(48), Some(64), Some("Google"))
    );
}

#[tokio::test]
async fn jpeg_without_exif_has_no_evidence_but_has_dimensions() {
    let dir = tempfile::tempdir().unwrap();
    let metadata = extract(&write_jpeg(&dir.path().join("plain.jpg"), (30, 20), None), None, None).await;
    assert!(metadata.evidence.exif_datetime_original.is_none() && metadata.evidence.gps_datetime_utc.is_none());
    assert_eq!(
        (metadata.width, metadata.height, metadata.orientation),
        (Some(30), Some(20), None)
    );
    assert!(metadata.exif.is_none() && metadata.camera_make.is_none());
}

#[cfg(feature = "heif")]
fn write_heic(path: &Path, size: (u32, u32), exif: &ExifSpec) -> Option<PathBuf> {
    use libheif_rs::{Channel, ColorSpace, CompressionFormat, EncoderQuality, HeifContext, Image, LibHeif, RgbChroma};

    let mut image = Image::new(size.0, size.1, ColorSpace::Rgb(RgbChroma::Rgb)).ok()?;
    image.create_plane(Channel::Interleaved, size.0, size.1, 24).ok()?;
    let plane = image.planes_mut().interleaved?;
    for (index, byte) in plane.data.iter_mut().enumerate() {
        *byte = [40, 160, 90][index % 3];
    }
    let library = LibHeif::new();
    let mut encoder = library.encoder_for_format(CompressionFormat::Hevc).ok()?;
    encoder.set_quality(EncoderQuality::Lossy(80)).ok()?;
    let mut context = HeifContext::new().ok()?;
    let handle = context.encode_image(&image, &mut encoder, None).ok()?;
    context.add_exif_metadata(&handle, &exif.build().tiff()).ok()?;
    std::fs::write(path, context.write_to_bytes().ok()?).ok()?;
    Some(path.to_path_buf())
}

#[cfg(feature = "heif")]
#[tokio::test]
async fn heic_is_sniffed_and_read() {
    let dir = tempfile::tempdir().unwrap();
    let spec = ExifSpec {
        make: Some("Apple".into()),
        datetime_original: Some("2023:12:31 23:59:58".into()),
        ..ExifSpec::default()
    };
    let Some(path) = write_heic(&dir.path().join("IMG_2.bin"), (40, 30), &spec) else {
        eprintln!("skipping: libheif has no HEVC encoder here");
        return;
    };
    let metadata = extract(&path, Some("IMG_2.HEIC"), None).await;
    assert_eq!(metadata.mime_type, "image/heic");
    assert_eq!((metadata.width, metadata.height), (Some(40), Some(30)));
    assert_eq!(
        metadata.evidence.exif_datetime_original.as_deref(),
        Some("2023:12:31 23:59:58")
    );
    assert_eq!(metadata.camera_make.as_deref(), Some("Apple"));
    assert_eq!(metadata.media_subtype, Some(MediaSubtype::Photo));
}

#[tokio::test]
async fn motion_photos_are_detected_with_their_video_length() {
    for layout in ["container", "microvideo", "samsung"] {
        let dir = tempfile::tempdir().unwrap();
        let path = write_motion_photo(&dir.path().join("PXL_20240305_101112345.MP.jpg"), layout);
        let metadata = extract(&path, None, None).await;
        assert_eq!(metadata.media_subtype, Some(MediaSubtype::MotionPhoto), "{layout}");
        let bytes = std::fs::read(&path).unwrap();
        if layout == "samsung" {
            let marker = b"MotionPhoto_Data";
            let start = bytes.windows(marker.len()).position(|window| window == marker).unwrap() + marker.len();
            assert_eq!(metadata.motion_video_bytes, Some((bytes.len() - start) as i64));
            assert_eq!(&bytes[start + 4..start + 8], b"ftyp");
        } else {
            assert_eq!(metadata.motion_video_bytes, Some(FAKE_MP4.len() as i64), "{layout}");
        }
    }
}

#[tokio::test]
async fn xmp_motion_claim_without_a_trailing_mp4_is_ignored() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("fake.jpg");
    let mut bytes = insert_xmp(&jpeg_bytes((64, 48)), &google_motion_xmp(40));
    bytes.extend_from_slice(&[b'x'; 80]);
    std::fs::write(&path, bytes).unwrap();
    let metadata = extract(&path, None, None).await;
    assert_eq!(metadata.media_subtype, Some(MediaSubtype::Photo));
    assert_eq!(metadata.motion_video_bytes, None);
}

#[tokio::test]
async fn screenshots_and_panoramas() {
    let dir = tempfile::tempdir().unwrap();
    let path = |name: &str| dir.path().join(name);
    let subtype = |metadata: ExtractedUploadMetadata| metadata.media_subtype;
    assert_eq!(
        subtype(extract(&write_png(&path("a.png"), (1080, 2400)), None, None).await),
        Some(MediaSubtype::Screenshot)
    );
    assert_eq!(
        subtype(extract(&write_png(&path("b.png"), (500, 510)), None, None).await),
        Some(MediaSubtype::Photo)
    );
    let jpeg = |name: &str| write_jpeg(&path(name), (64, 48), None);
    assert_eq!(
        subtype(extract(&jpeg("x.jpg"), Some("Screenshot_20240305-101112.jpg"), None).await),
        Some(MediaSubtype::Screenshot)
    );
    assert_eq!(
        subtype(extract(&jpeg("y.jpg"), Some("Captura de pantalla.jpg"), None).await),
        Some(MediaSubtype::Screenshot)
    );
    assert_eq!(
        subtype(extract(&jpeg("z.jpg"), Some("PANO_20240305_101112.jpg"), None).await),
        Some(MediaSubtype::Panorama)
    );
}

#[tokio::test]
async fn video_tags_feed_evidence_and_facts() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("VID_1.mp4");
    std::fs::write(&path, ftyp_header(b"isom", &[b"mp41"])).unwrap();
    let created = Utc.with_ymd_and_hms(2024, 3, 5, 15, 11, 12).unwrap();
    let tags = VideoTags {
        creation_utc: Some(created),
        offset_min: Some(-300),
        duration_ms: Some(4200),
        width: Some(1080),
        height: Some(1920),
        rotation: 90,
    };
    let metadata = extract(&path, None, Some(tags)).await;
    assert_eq!(metadata.mime_type, "video/mp4");
    assert_eq!(
        (metadata.evidence.video_creation_utc, metadata.evidence.video_offset_min),
        (Some(created), Some(-300))
    );
    assert_eq!(
        (metadata.width, metadata.height, metadata.duration_ms),
        (Some(1080), Some(1920), Some(4200))
    );
    assert_eq!(metadata.media_subtype, Some(MediaSubtype::Video));
    let recording = extract(&path, Some("Screen_Recording_20240305.mp4"), None).await;
    assert_eq!(recording.media_subtype, Some(MediaSubtype::ScreenRecording));
    assert_eq!(recording.duration_ms, None);
}

#[tokio::test]
async fn documents_get_no_media_facts() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a.pdf");
    std::fs::write(&path, b"%PDF-1.7\n").unwrap();
    let metadata = extract(&path, None, None).await;
    assert_eq!(metadata.mime_type, "application/pdf");
    assert!(metadata.media_subtype.is_none() && metadata.width.is_none());
}

#[tokio::test]
async fn extract_upload_metadata_reads_camera_date_from_exif_sub_ifd() {
    let dir = tempfile::tempdir().unwrap();
    let exif = Exif {
        ifd0: vec![(tags::DATE_TIME, ExifValue::Ascii("2024:05:01 10:00:00".into()))],
        exif: vec![
            (tags::DATE_TIME_ORIGINAL, ExifValue::Ascii("2019:03:14 15:09:26".into())),
            (tags::EXPOSURE_TIME, ExifValue::floats(&[0.01])),
        ],
        gps: Vec::new(),
    };
    let image = image::RgbImage::from_pixel(8, 8, image::Rgb([255, 0, 0]));
    let mut jpeg = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, 90)
        .encode_image(&image)
        .unwrap();
    let source = dir.path().join("photo.jpg");
    std::fs::write(&source, with_exif(&jpeg, &exif)).unwrap();

    let metadata = LocalUploadMetadataExtractor::default()
        .extract(&source, "photo.jpg", Some("image/jpeg"))
        .await
        .unwrap();

    assert_eq!(
        metadata.evidence.exif_datetime_original.as_deref(),
        Some("2019:03:14 15:09:26")
    );
    let mut uploaded = metadata.evidence.clone();
    uploaded.uploaded_at = Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).unwrap();
    uploaded.zone = Some("UTC".into());
    let capture = resolve_capture_time(&uploaded);
    assert!(
        capture.taken_local.starts_with("2019-03-14T15:09:26"),
        "{}",
        capture.taken_local
    );
    assert_eq!(capture.taken_at, Utc.with_ymd_and_hms(2019, 3, 14, 15, 9, 26).unwrap());
    let exif = metadata.exif.as_ref().unwrap();
    assert_eq!(exif["DateTimeOriginal"], "2019:03:14 15:09:26");
    assert!(exif.contains_key("ExposureTime"));
    assert!(!exif.contains_key("ExifOffset"));
}

#[tokio::test]
async fn extract_upload_metadata_reads_gps_ifd_and_rationals_as_numbers() {
    let dir = tempfile::tempdir().unwrap();
    let exif = Exif {
        ifd0: vec![(tags::MAKE, ExifValue::Ascii("Canon".into()))],
        exif: vec![(tags::F_NUMBER, ExifValue::Rationals(vec![(28, 10)]))],
        gps: vec![
            (tags::GPS_LATITUDE_REF, ExifValue::Ascii("S".into())),
            (tags::GPS_LATITUDE, ExifValue::Rationals(vec![(33, 1), (52, 1), (0, 1)])),
            (tags::GPS_LONGITUDE_REF, ExifValue::Ascii("E".into())),
            (
                tags::GPS_LONGITUDE,
                ExifValue::Rationals(vec![(151, 1), (12, 1), (36, 1)]),
            ),
        ],
    };
    let image = image::RgbImage::from_pixel(8, 8, image::Rgb([0, 0, 255]));
    let mut jpeg = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, 90)
        .encode_image(&image)
        .unwrap();
    let source = dir.path().join("gps.jpg");
    std::fs::write(&source, with_exif(&jpeg, &exif)).unwrap();

    let metadata = LocalUploadMetadataExtractor::default()
        .extract(&source, "gps.jpg", Some("image/jpeg"))
        .await
        .unwrap();

    let exif = metadata.exif.as_ref().unwrap();
    assert_eq!(exif["FNumber"], serde_json::json!(2.8));
    assert!(!exif.contains_key("GPSInfo"));
    let summary = summarize_exif(Some(exif)).unwrap();
    assert_eq!(summary.camera_make.as_deref(), Some("Canon"));
    assert_eq!(summary.latitude, Some(-33.866667));
    assert_eq!(summary.longitude, Some(151.21));
}
