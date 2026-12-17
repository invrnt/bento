//! `UploadMetadataExtractorPort` on the local file — MIME sniffing,
//! EXIF capture evidence and media facts, XMP Motion Photo layout, and video tags
//! (`docs/api/photo-backup-contract.md` §3.1).
//!
//! Capture time is not decided here: the raw evidence goes to `resolve_capture_time` in the ingestion service.
//!
//! EXIF is read with `kamadak-exif` and mapped to the Pillow-shaped JSON earlier Bento versions stored: IFD0,
//! the Exif sub-IFD and the GPS IFD under Pillow's tag names, numbers as Pillow decoded them (rationals as floats,
//! scalars vs. lists by Pillow's tag lengths, bytes as hex), so stored `exif` JSON stays identical.

use std::fs::File;
use std::io::{BufReader, Read};
use std::path::Path;
use std::sync::Arc;

use bento_domain::assets::MediaSubtype;
use bento_domain::errors::DomainError;
use bento_domain::exif::summarize_exif;
use bento_domain::file_io::IO_CHUNK_BYTES;
use bento_domain::filenames::sanitize_filename;
use bento_domain::photo_time::CaptureEvidence;
use bento_ports::ingestion::{ExtractedUploadMetadata, UNSET_UPLOADED_AT};
use chrono::{DateTime, NaiveDate, TimeZone, Utc};
use once_cell::sync::Lazy;
use regex::Regex;
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};

use super::image_formats::{SourceFormat, identify, open_formats};
use super::video_tags::{FfprobeVideoTagReader, VideoTagReaderPort, VideoTags};
use super::xmp::{XMP_SCAN_BYTES, detect_motion_photo, parse_xmp_facts, read_xmp_packet};

pub const HEADER_BYTES: usize = 512;
const HEIC_BRANDS: [&[u8]; 6] = [b"heic", b"heix", b"hevc", b"heim", b"heis", b"hevx"];
const HEIF_BRANDS: [&[u8]; 2] = [b"mif1", b"msf1"];
const AVIF_BRANDS: [&[u8]; 2] = [b"avif", b"avis"];
const MOTION_PHOTO_MIME_TYPES: [&str; 3] = ["image/jpeg", "image/heic", "image/heif"];
/// Long/short side ratios of phone, tablet and desktop screens (PNG screenshots carry no camera EXIF).
const SCREEN_RATIOS: [f64; 10] = [
    16.0 / 9.0,
    18.0 / 9.0,
    18.5 / 9.0,
    19.0 / 9.0,
    19.5 / 9.0,
    20.0 / 9.0,
    21.0 / 9.0,
    16.0 / 10.0,
    4.0 / 3.0,
    3.0 / 2.0,
];
static SCREENSHOT_NAME: Lazy<Regex> = Lazy::new(|| Regex::new(r"(?i)screenshot|captura").expect("valid regex"));
static SCREEN_RECORDING_NAME: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"(?i)screen[ _-]?record|grabaci[oó]n de pantalla").expect("valid regex"));
static PANORAMA_NAME: Lazy<Regex> = Lazy::new(|| Regex::new(r"(?i)^PANO_").expect("valid regex"));
static BURST_NAME: Lazy<Regex> = Lazy::new(|| Regex::new(r"(?i)BURST").expect("valid regex"));

pub struct LocalUploadMetadataExtractor {
    video_tags: Arc<dyn VideoTagReaderPort>,
}

impl Default for LocalUploadMetadataExtractor {
    fn default() -> Self {
        Self::new(None)
    }
}

impl LocalUploadMetadataExtractor {
    pub fn new(video_tags: Option<Arc<dyn VideoTagReaderPort>>) -> Self {
        Self {
            video_tags: video_tags.unwrap_or_else(|| Arc::new(FfprobeVideoTagReader::default())),
        }
    }

    pub async fn extract(
        &self,
        source_path: &Path,
        original_filename: &str,
        declared_mime_type: Option<&str>,
    ) -> Result<ExtractedUploadMetadata, DomainError> {
        let filename = sanitize_filename(original_filename);
        let path = source_path.to_path_buf();
        let (size_bytes, sha256, head) = blocking(move || file_size_sha256_head(&path))
            .await?
            .map_err(|error| super::runtime_error(format!("Cannot read the upload: {error}")))?;
        let mime_type = detect_mime_type(&filename, declared_mime_type, &head[..head.len().min(HEADER_BYTES)]);
        let mut image = ImageFacts::default();
        let mut video: Option<VideoTags> = None;
        let mut motion_video_bytes: Option<i64> = None;
        let mut panorama = false;
        if mime_type.starts_with("image/") {
            let path = source_path.to_path_buf();
            image = blocking(move || read_image_facts(&path)).await?;
            let xmp = read_xmp_packet(&head);
            panorama = parse_xmp_facts(xmp.as_deref(), size_bytes).panorama;
            if MOTION_PHOTO_MIME_TYPES.contains(&mime_type.as_str()) {
                let path = source_path.to_path_buf();
                motion_video_bytes = blocking(move || detect_motion_photo(&path, size_bytes, xmp.as_deref())).await?;
            }
        } else if mime_type.starts_with("video/") {
            video = self.video_tags.read_video_tags(source_path).await;
        }

        let summary = summarize_exif(image.exif.as_ref());
        let evidence = CaptureEvidence {
            filename: filename.clone(),
            uploaded_at: UNSET_UPLOADED_AT,
            zone: None,
            exif_datetime_original: image.datetime_original.clone(),
            exif_offset: image.offset.clone(),
            exif_subsec: image.subsec.clone(),
            gps_datetime_utc: image.gps_datetime_utc,
            video_creation_utc: video.as_ref().and_then(|tags| tags.creation_utc),
            video_offset_min: video.as_ref().and_then(|tags| tags.offset_min),
            sidecar_taken_ms: None,
            mediastore_taken_ms: None,
            file_mtime: None,
        };
        let has_camera_exif = summary
            .as_ref()
            .is_some_and(|summary| summary.camera_make.is_some() || summary.camera_model.is_some());
        let subtype = media_subtype(
            &filename,
            &mime_type,
            motion_video_bytes.is_some(),
            panorama,
            has_camera_exif,
            image.width,
            image.height,
        );
        Ok(ExtractedUploadMetadata {
            filename,
            mime_type,
            size_bytes,
            sha256,
            exif: image.exif.clone(),
            evidence,
            width: match &video {
                Some(tags) => tags.width,
                None => image.width,
            },
            height: match &video {
                Some(tags) => tags.height,
                None => image.height,
            },
            duration_ms: video.as_ref().and_then(|tags| tags.duration_ms),
            orientation: image.orientation,
            gps_lat: summary.as_ref().and_then(|summary| summary.latitude),
            gps_lon: summary.as_ref().and_then(|summary| summary.longitude),
            camera_make: summary.as_ref().and_then(|summary| cap(summary.camera_make.as_deref())),
            camera_model: summary
                .as_ref()
                .and_then(|summary| cap(summary.camera_model.as_deref())),
            media_subtype: subtype,
            motion_video_bytes,
        })
    }
}

async fn blocking<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> Result<T, DomainError> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|error| super::runtime_error(error.to_string()))
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct ImageFacts {
    pub exif: Option<Map<String, Value>>,
    pub width: Option<i64>,
    pub height: Option<i64>,
    pub orientation: Option<i64>,
    pub datetime_original: Option<String>,
    pub offset: Option<String>,
    pub subsec: Option<String>,
    pub gps_datetime_utc: Option<DateTime<Utc>>,
}

pub fn detect_mime_type(filename: &str, declared_mime_type: Option<&str>, header: &[u8]) -> String {
    if let Some(sniffed) = sniff_mime_type(header) {
        return sniffed.to_string();
    }
    if let Some(guessed) = mime_guess::from_path(filename).first_raw() {
        if is_audio_or_video(guessed) && looks_like_text(header) {
            // Some extensions are shared by code and media (`go.mod` is not an MPEG `.mod` video, `app.ts` is
            // not an MPEG transport stream): a text body cannot be audio or video, so it must not go to ffmpeg.
            return "text/plain".to_string();
        }
        return guessed.to_string();
    }
    if let Some(declared) = declared_mime_type {
        if !declared.trim().is_empty() && declared != "application/octet-stream" {
            if is_audio_or_video(declared) && looks_like_text(header) {
                return "text/plain".to_string();
            }
            return declared.to_string();
        }
    }
    "application/octet-stream".to_string()
}

fn is_audio_or_video(mime_type: &str) -> bool {
    let lower = mime_type.to_ascii_lowercase();
    lower.starts_with("video/") || lower.starts_with("audio/")
}

/// True when the first bytes read as UTF-8 text: no NUL and no control characters other than tab, line feed,
/// form feed and carriage return (a multi-byte character cut at the end of the header still counts as text).
/// Audio and video containers have binary headers (MPEG sync bytes, `RIFF` sizes, `ftyp` boxes, ...), so text
/// there means the extension lied. An empty file is not media either.
pub fn looks_like_text(header: &[u8]) -> bool {
    let valid = match std::str::from_utf8(header) {
        Ok(text) => text,
        Err(error) if error.error_len().is_none() => {
            std::str::from_utf8(&header[..error.valid_up_to()]).unwrap_or_default()
        }
        Err(_) => return false,
    };
    valid
        .chars()
        .all(|c| !c.is_control() || matches!(c, '\t' | '\n' | '\r' | '\x0c'))
}

pub fn sniff_mime_type(header: &[u8]) -> Option<&'static str> {
    if header.starts_with(b"%PDF-") {
        return Some("application/pdf");
    }
    if header.starts_with(b"\xff\xd8\xff") {
        return Some("image/jpeg");
    }
    if header.starts_with(b"\x89PNG\r\n\x1a\n") {
        return Some("image/png");
    }
    if header.starts_with(b"GIF87a") || header.starts_with(b"GIF89a") {
        return Some("image/gif");
    }
    if header.len() >= 12 && &header[4..8] == b"ftyp" {
        return Some(ftyp_mime_type(header));
    }
    None
}

fn ftyp_mime_type(header: &[u8]) -> &'static str {
    let major = &header[8..12];
    let box_size = u32::from_be_bytes([header[0], header[1], header[2], header[3]]) as usize;
    let end = if box_size >= 16 { header.len().min(box_size) } else { 16 };
    let mut compatible: Vec<&[u8]> = Vec::new();
    let mut index = 16;
    while index + 4 <= end {
        compatible.push(&header[index..index + 4]);
        index += 4;
    }
    let any_of = |set: &[&[u8]]| compatible.iter().any(|brand| set.contains(brand));
    if HEIC_BRANDS.contains(&major) {
        return "image/heic";
    }
    if AVIF_BRANDS.contains(&major) {
        return "image/avif";
    }
    if HEIF_BRANDS.contains(&major) {
        if any_of(&HEIC_BRANDS) {
            return "image/heic";
        }
        if any_of(&AVIF_BRANDS) {
            return "image/avif";
        }
        return "image/heif";
    }
    if major == b"qt  " {
        return "video/quicktime";
    }
    if major.starts_with(b"3gp") || major.starts_with(b"3g2") {
        return "video/3gpp";
    }
    if major == b"M4A " {
        return "audio/mp4";
    }
    "video/mp4" // mp41/mp42/isom/iso*/M4V/dash/...
}

pub fn media_subtype(
    filename: &str,
    mime_type: &str,
    motion: bool,
    panorama: bool,
    has_camera_exif: bool,
    width: Option<i64>,
    height: Option<i64>,
) -> Option<MediaSubtype> {
    if mime_type.starts_with("video/") {
        return Some(if SCREEN_RECORDING_NAME.is_match(filename) {
            MediaSubtype::ScreenRecording
        } else {
            MediaSubtype::Video
        });
    }
    if !mime_type.starts_with("image/") {
        return None;
    }
    if motion {
        return Some(MediaSubtype::MotionPhoto);
    }
    if SCREENSHOT_NAME.is_match(filename) {
        return Some(MediaSubtype::Screenshot);
    }
    if mime_type == "image/png" && !has_camera_exif && screen_sized(width, height) {
        return Some(MediaSubtype::Screenshot);
    }
    if panorama || PANORAMA_NAME.is_match(filename) {
        return Some(MediaSubtype::Panorama);
    }
    if BURST_NAME.is_match(filename) {
        return Some(MediaSubtype::Burst);
    }
    Some(MediaSubtype::Photo)
}

fn screen_sized(width: Option<i64>, height: Option<i64>) -> bool {
    let (Some(width), Some(height)) = (width, height) else {
        return false;
    };
    if width == 0 || height == 0 || width.min(height) < 320 {
        return false;
    }
    let ratio = width.max(height) as f64 / width.min(height) as f64;
    SCREEN_RATIOS
        .iter()
        .any(|screen| (ratio - screen).abs() / screen <= 0.01)
}

/// Size, hex SHA-256 and the first `XMP_SCAN_BYTES` of a file, in one streaming pass.
fn file_size_sha256_head(path: &Path) -> std::io::Result<(i64, String, Vec<u8>)> {
    let mut digest = Sha256::new();
    let mut size: i64 = 0;
    let mut head = Vec::new();
    let mut handle = File::open(path)?;
    let chunk_bytes = IO_CHUNK_BYTES as usize;
    let mut buffer = vec![0u8; chunk_bytes];
    loop {
        let read = handle.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        let chunk = &buffer[..read];
        if head.len() < XMP_SCAN_BYTES {
            let take = (XMP_SCAN_BYTES - head.len()).min(read);
            head.extend_from_slice(&chunk[..take]);
        }
        size += read as i64;
        digest.update(chunk);
    }
    Ok((size, hex::encode(digest.finalize()), head))
}

/// Hex SHA-256 of a file (shared with the thumbnail generator).
pub(crate) fn sha256_of_file(path: &Path) -> std::io::Result<(i64, String)> {
    file_size_sha256_head(path).map(|(size, sha256, _)| (size, sha256))
}

pub fn read_image_facts(source_path: &Path) -> ImageFacts {
    let Ok((format, width, height)) = identify(source_path, &open_formats()) else {
        return ImageFacts::default(); // best-effort: any decoder failure yields empty facts
    };
    let (mut width, mut height) = (i64::from(width), i64::from(height));
    let mut mapped = read_exif_mapping(source_path);
    if matches!(format, SourceFormat::Heif | SourceFormat::Avif) && mapped.contains_key("Orientation") {
        // libheif applies the container transforms; the EXIF orientation then reads 1.
        mapped.insert("Orientation".into(), Value::from(1));
    }

    let orientation = orientation_of(mapped.get("Orientation"));
    if orientation.is_some_and(|value| value >= 5) {
        std::mem::swap(&mut width, &mut height);
    }
    let (original, offset, subsec) = capture_fields(&mapped);
    let gps = gps_datetime_utc(mapped.get("GPSDateStamp"), mapped.get("GPSTimeStamp"));
    ImageFacts {
        exif: if mapped.is_empty() { None } else { Some(mapped) },
        width: (width > 0).then_some(width),
        height: (height > 0).then_some(height),
        orientation,
        datetime_original: original,
        offset,
        subsec,
        gps_datetime_utc: gps,
    }
}

/// EXIF `DateTimeOriginal` (or `Digitized`) with its offset and subseconds, from a stored EXIF map.
pub(crate) fn capture_fields(exif: &Map<String, Value>) -> (Option<String>, Option<String>, Option<String>) {
    for suffix in ["Original", "Digitized"] {
        if let Some(value) = text(exif.get(&format!("DateTime{suffix}"))) {
            return (
                Some(value),
                text(exif.get(&format!("OffsetTime{suffix}"))),
                text(exif.get(&format!("SubsecTime{suffix}"))),
            );
        }
    }
    (None, None, None)
}

/// GPSDateStamp ("YYYY:MM:DD") + GPSTimeStamp ([h, m, s] UTC) -> aware UTC datetime.
pub fn gps_datetime_utc(date_stamp: Option<&Value>, time_stamp: Option<&Value>) -> Option<DateTime<Utc>> {
    let date_text = text(date_stamp)?;
    let Some(Value::Array(parts)) = time_stamp else {
        return None;
    };
    if parts.len() != 3 {
        return None;
    }
    let day = NaiveDate::parse_from_str(&date_text.replace('-', ":"), "%Y:%m:%d").ok()?;
    let mut numbers = [0.0f64; 3];
    for (slot, part) in numbers.iter_mut().zip(parts) {
        *slot = match part {
            Value::Number(number) => number.as_f64()?,
            Value::String(text) => text.trim().parse().ok()?,
            _ => return None,
        };
    }
    let [hours, minutes, seconds] = numbers;
    if !((0.0..24.0).contains(&hours) && (0.0..60.0).contains(&minutes) && (0.0..61.0).contains(&seconds)) {
        return None;
    }
    let whole = seconds.trunc() as u32;
    let micros = if whole < 60 {
        999_999f64.min(((seconds - f64::from(whole)) * 1_000_000.0).round_ties_even())
    } else {
        0.0
    };
    let naive = day.and_hms_micro_opt(
        hours.trunc() as u32,
        minutes.trunc() as u32,
        whole.min(59),
        micros as u32,
    )?;
    Some(Utc.from_utc_datetime(&naive))
}

fn orientation_of(value: Option<&Value>) -> Option<i64> {
    match value? {
        Value::Number(number) if number.is_i64() || number.is_u64() => {
            number.as_i64().filter(|value| (1..=8).contains(value))
        }
        _ => None,
    }
}

fn text(value: Option<&Value>) -> Option<String> {
    let raw = bento_domain::exif::text_value(value)?;
    let cleaned = raw.trim().trim_matches('\0').trim();
    (!cleaned.is_empty()).then(|| cleaned.to_string())
}

fn cap(value: Option<&str>) -> Option<String> {
    let value = value.filter(|text| !text.is_empty())?;
    Some(value.chars().take(128).collect())
}

// ------------------------------------------------------------------------------------------------------------------
// EXIF -> Pillow-shaped JSON mapping

/// A decoded EXIF value before JSON conversion, shaped like Pillow's `ImageFileDirectory_v2` values.
#[derive(Debug, Clone, PartialEq)]
enum ExifScalar {
    Text(String),
    Bytes(Vec<u8>),
    Int(i64),
    Float(f64),
    Ratio(i64, i64),
}

fn read_exif_mapping(path: &Path) -> Map<String, Value> {
    let mut mapped = Map::new();
    let Ok(file) = File::open(path) else {
        return mapped;
    };
    let mut reader = BufReader::new(file);
    let Ok(exif) = exif::Reader::new().read_from_container(&mut reader) else {
        return mapped;
    };
    // IFD0, then the Exif sub-IFD, then GPS: later names overwrite earlier ones.
    for context in [exif::Context::Tiff, exif::Context::Exif, exif::Context::Gps] {
        for field in exif
            .fields()
            .filter(|field| field.ifd_num == exif::In::PRIMARY && field.tag.context() == context)
        {
            let number = field.tag.number();
            let name = tag_name(context, number);
            if let Some(value) = exif_json_value(context, number, &field.value) {
                mapped.insert(name, value);
            }
        }
    }
    mapped
}

fn tag_name(context: exif::Context, number: u16) -> String {
    let table = if context == exif::Context::Gps {
        PIL_GPS_TAGS
    } else {
        PIL_EXIF_TAGS
    };
    match table.binary_search_by_key(&number, |(tag, _)| *tag) {
        Ok(index) => table[index].1.to_string(),
        Err(_) if context == exif::Context::Gps => format!("GPS{number}"),
        Err(_) => number.to_string(),
    }
}

fn tag_length(context: exif::Context, number: u16) -> Option<u32> {
    let table = match context {
        exif::Context::Gps => PIL_GPS_TAG_LENGTHS,
        exif::Context::Exif => PIL_EXIF_TAG_LENGTHS,
        _ => PIL_IFD0_TAG_LENGTHS,
    };
    table
        .binary_search_by_key(&number, |(tag, _)| *tag)
        .ok()
        .map(|index| table[index].1)
}

/// The decoded value (scalar or tuple by its Pillow tag lengths), then [`json_safe_scalar`].
fn exif_json_value(context: exif::Context, number: u16, value: &exif::Value) -> Option<Value> {
    use exif::Value as V;
    let mut is_byte_type = false;
    let values: Vec<ExifScalar> = match value {
        V::Ascii(parts) => {
            let joined: Vec<u8> = parts.join(&0u8);
            vec![ExifScalar::Text(joined.iter().map(|byte| char::from(*byte)).collect())]
        }
        V::Byte(bytes) => {
            is_byte_type = true;
            vec![ExifScalar::Bytes(bytes.clone())]
        }
        V::Undefined(bytes, _) => vec![ExifScalar::Bytes(bytes.clone())],
        V::Short(items) => items.iter().map(|item| ExifScalar::Int(i64::from(*item))).collect(),
        V::Long(items) => items.iter().map(|item| ExifScalar::Int(i64::from(*item))).collect(),
        V::SByte(items) => items.iter().map(|item| ExifScalar::Int(i64::from(*item))).collect(),
        V::SShort(items) => items.iter().map(|item| ExifScalar::Int(i64::from(*item))).collect(),
        V::SLong(items) => items.iter().map(|item| ExifScalar::Int(i64::from(*item))).collect(),
        V::Rational(items) => items
            .iter()
            .map(|item| ExifScalar::Ratio(i64::from(item.num), i64::from(item.denom)))
            .collect(),
        V::SRational(items) => items
            .iter()
            .map(|item| ExifScalar::Ratio(i64::from(item.num), i64::from(item.denom)))
            .collect(),
        V::Float(items) => items.iter().map(|item| ExifScalar::Float(f64::from(*item))).collect(),
        V::Double(items) => items.iter().map(|item| ExifScalar::Float(*item)).collect(),
        V::Unknown(..) => return None,
    };
    if values.is_empty() {
        return None;
    }
    let length = tag_length(context, number);
    // ASCII is one string whatever the tag length (GPSLatitudeRef has length 2, GPSDateStamp 11).
    let is_text = matches!(value, V::Ascii(_));
    let scalar = length == Some(1) || is_byte_type || is_text || (length.is_none() && values.len() == 1);
    if scalar {
        return json_safe_scalar(&values[0]);
    }
    let items: Vec<Value> = values.iter().take(32).filter_map(json_safe_scalar).collect();
    Some(Value::Array(items))
}

/// JSON-safe form of one decoded EXIF value.
fn json_safe_scalar(value: &ExifScalar) -> Option<Value> {
    match value {
        ExifScalar::Text(text) => Some(Value::String(text.clone())),
        ExifScalar::Int(number) => Some(Value::from(*number)),
        ExifScalar::Float(number) => serde_json::Number::from_f64(*number).map(Value::Number),
        ExifScalar::Ratio(numerator, denominator) => {
            if *denominator == 0 {
                return None;
            }
            serde_json::Number::from_f64(*numerator as f64 / *denominator as f64).map(Value::Number)
        }
        ExifScalar::Bytes(bytes) => Some(Value::String(hex::encode(&bytes[..bytes.len().min(64)]))),
    }
}

/// Pillow `ExifTags.TAGS` (Pillow 13): tag number -> name, so stored EXIF keys match what earlier Bento versions
/// wrote.
const PIL_EXIF_TAGS: &[(u16, &str)] = &[
    (0x0001, "InteropIndex"),
    (0x000B, "ProcessingSoftware"),
    (0x00FE, "NewSubfileType"),
    (0x00FF, "SubfileType"),
    (0x0100, "ImageWidth"),
    (0x0101, "ImageLength"),
    (0x0102, "BitsPerSample"),
    (0x0103, "Compression"),
    (0x0106, "PhotometricInterpretation"),
    (0x0107, "Thresholding"),
    (0x0108, "CellWidth"),
    (0x0109, "CellLength"),
    (0x010A, "FillOrder"),
    (0x010D, "DocumentName"),
    (0x010E, "ImageDescription"),
    (0x010F, "Make"),
    (0x0110, "Model"),
    (0x0111, "StripOffsets"),
    (0x0112, "Orientation"),
    (0x0115, "SamplesPerPixel"),
    (0x0116, "RowsPerStrip"),
    (0x0117, "StripByteCounts"),
    (0x0118, "MinSampleValue"),
    (0x0119, "MaxSampleValue"),
    (0x011A, "XResolution"),
    (0x011B, "YResolution"),
    (0x011C, "PlanarConfiguration"),
    (0x011D, "PageName"),
    (0x0120, "FreeOffsets"),
    (0x0121, "FreeByteCounts"),
    (0x0122, "GrayResponseUnit"),
    (0x0123, "GrayResponseCurve"),
    (0x0124, "T4Options"),
    (0x0125, "T6Options"),
    (0x0128, "ResolutionUnit"),
    (0x0129, "PageNumber"),
    (0x012D, "TransferFunction"),
    (0x0131, "Software"),
    (0x0132, "DateTime"),
    (0x013B, "Artist"),
    (0x013C, "HostComputer"),
    (0x013D, "Predictor"),
    (0x013E, "WhitePoint"),
    (0x013F, "PrimaryChromaticities"),
    (0x0140, "ColorMap"),
    (0x0141, "HalftoneHints"),
    (0x0142, "TileWidth"),
    (0x0143, "TileLength"),
    (0x0144, "TileOffsets"),
    (0x0145, "TileByteCounts"),
    (0x014A, "SubIFDs"),
    (0x014C, "InkSet"),
    (0x014D, "InkNames"),
    (0x014E, "NumberOfInks"),
    (0x0150, "DotRange"),
    (0x0151, "TargetPrinter"),
    (0x0152, "ExtraSamples"),
    (0x0153, "SampleFormat"),
    (0x0154, "SMinSampleValue"),
    (0x0155, "SMaxSampleValue"),
    (0x0156, "TransferRange"),
    (0x0157, "ClipPath"),
    (0x0158, "XClipPathUnits"),
    (0x0159, "YClipPathUnits"),
    (0x015A, "Indexed"),
    (0x015B, "JPEGTables"),
    (0x015F, "OPIProxy"),
    (0x0200, "JPEGProc"),
    (0x0201, "JpegIFOffset"),
    (0x0202, "JpegIFByteCount"),
    (0x0203, "JpegRestartInterval"),
    (0x0205, "JpegLosslessPredictors"),
    (0x0206, "JpegPointTransforms"),
    (0x0207, "JpegQTables"),
    (0x0208, "JpegDCTables"),
    (0x0209, "JpegACTables"),
    (0x0211, "YCbCrCoefficients"),
    (0x0212, "YCbCrSubSampling"),
    (0x0213, "YCbCrPositioning"),
    (0x0214, "ReferenceBlackWhite"),
    (0x02BC, "XMLPacket"),
    (0x1000, "RelatedImageFileFormat"),
    (0x1001, "RelatedImageWidth"),
    (0x1002, "RelatedImageLength"),
    (0x4746, "Rating"),
    (0x4749, "RatingPercent"),
    (0x800D, "ImageID"),
    (0x828D, "CFARepeatPatternDim"),
    (0x828E, "CFAPattern"),
    (0x828F, "BatteryLevel"),
    (0x8298, "Copyright"),
    (0x829A, "ExposureTime"),
    (0x829D, "FNumber"),
    (0x83BB, "IPTCNAA"),
    (0x8649, "ImageResources"),
    (0x8769, "ExifOffset"),
    (0x8773, "InterColorProfile"),
    (0x8822, "ExposureProgram"),
    (0x8824, "SpectralSensitivity"),
    (0x8825, "GPSInfo"),
    (0x8827, "ISOSpeedRatings"),
    (0x8828, "OECF"),
    (0x8829, "Interlace"),
    (0x882A, "TimeZoneOffset"),
    (0x882B, "SelfTimerMode"),
    (0x8830, "SensitivityType"),
    (0x8831, "StandardOutputSensitivity"),
    (0x8832, "RecommendedExposureIndex"),
    (0x8833, "ISOSpeed"),
    (0x8834, "ISOSpeedLatitudeyyy"),
    (0x8835, "ISOSpeedLatitudezzz"),
    (0x9000, "ExifVersion"),
    (0x9003, "DateTimeOriginal"),
    (0x9004, "DateTimeDigitized"),
    (0x9010, "OffsetTime"),
    (0x9011, "OffsetTimeOriginal"),
    (0x9012, "OffsetTimeDigitized"),
    (0x9101, "ComponentsConfiguration"),
    (0x9102, "CompressedBitsPerPixel"),
    (0x9201, "ShutterSpeedValue"),
    (0x9202, "ApertureValue"),
    (0x9203, "BrightnessValue"),
    (0x9204, "ExposureBiasValue"),
    (0x9205, "MaxApertureValue"),
    (0x9206, "SubjectDistance"),
    (0x9207, "MeteringMode"),
    (0x9208, "LightSource"),
    (0x9209, "Flash"),
    (0x920A, "FocalLength"),
    (0x920B, "FlashEnergy"),
    (0x920C, "SpatialFrequencyResponse"),
    (0x920D, "Noise"),
    (0x9211, "ImageNumber"),
    (0x9212, "SecurityClassification"),
    (0x9213, "ImageHistory"),
    (0x9214, "SubjectLocation"),
    (0x9215, "ExposureIndex"),
    (0x9216, "TIFF/EPStandardID"),
    (0x927C, "MakerNote"),
    (0x9286, "UserComment"),
    (0x9290, "SubsecTime"),
    (0x9291, "SubsecTimeOriginal"),
    (0x9292, "SubsecTimeDigitized"),
    (0x9400, "AmbientTemperature"),
    (0x9401, "Humidity"),
    (0x9402, "Pressure"),
    (0x9403, "WaterDepth"),
    (0x9404, "Acceleration"),
    (0x9405, "CameraElevationAngle"),
    (0x9C9B, "XPTitle"),
    (0x9C9C, "XPComment"),
    (0x9C9D, "XPAuthor"),
    (0x9C9E, "XPKeywords"),
    (0x9C9F, "XPSubject"),
    (0xA000, "FlashPixVersion"),
    (0xA001, "ColorSpace"),
    (0xA002, "ExifImageWidth"),
    (0xA003, "ExifImageHeight"),
    (0xA004, "RelatedSoundFile"),
    (0xA005, "ExifInteroperabilityOffset"),
    (0xA20B, "FlashEnergy"),
    (0xA20C, "SpatialFrequencyResponse"),
    (0xA20E, "FocalPlaneXResolution"),
    (0xA20F, "FocalPlaneYResolution"),
    (0xA210, "FocalPlaneResolutionUnit"),
    (0xA214, "SubjectLocation"),
    (0xA215, "ExposureIndex"),
    (0xA217, "SensingMethod"),
    (0xA300, "FileSource"),
    (0xA301, "SceneType"),
    (0xA302, "CFAPattern"),
    (0xA401, "CustomRendered"),
    (0xA402, "ExposureMode"),
    (0xA403, "WhiteBalance"),
    (0xA404, "DigitalZoomRatio"),
    (0xA405, "FocalLengthIn35mmFilm"),
    (0xA406, "SceneCaptureType"),
    (0xA407, "GainControl"),
    (0xA408, "Contrast"),
    (0xA409, "Saturation"),
    (0xA40A, "Sharpness"),
    (0xA40B, "DeviceSettingDescription"),
    (0xA40C, "SubjectDistanceRange"),
    (0xA420, "ImageUniqueID"),
    (0xA430, "CameraOwnerName"),
    (0xA431, "BodySerialNumber"),
    (0xA432, "LensSpecification"),
    (0xA433, "LensMake"),
    (0xA434, "LensModel"),
    (0xA435, "LensSerialNumber"),
    (0xA460, "CompositeImage"),
    (0xA461, "CompositeImageCount"),
    (0xA462, "CompositeImageExposureTimes"),
    (0xA500, "Gamma"),
    (0xC4A5, "PrintImageMatching"),
    (0xC612, "DNGVersion"),
    (0xC613, "DNGBackwardVersion"),
    (0xC614, "UniqueCameraModel"),
    (0xC615, "LocalizedCameraModel"),
    (0xC616, "CFAPlaneColor"),
    (0xC617, "CFALayout"),
    (0xC618, "LinearizationTable"),
    (0xC619, "BlackLevelRepeatDim"),
    (0xC61A, "BlackLevel"),
    (0xC61B, "BlackLevelDeltaH"),
    (0xC61C, "BlackLevelDeltaV"),
    (0xC61D, "WhiteLevel"),
    (0xC61E, "DefaultScale"),
    (0xC61F, "DefaultCropOrigin"),
    (0xC620, "DefaultCropSize"),
    (0xC621, "ColorMatrix1"),
    (0xC622, "ColorMatrix2"),
    (0xC623, "CameraCalibration1"),
    (0xC624, "CameraCalibration2"),
    (0xC625, "ReductionMatrix1"),
    (0xC626, "ReductionMatrix2"),
    (0xC627, "AnalogBalance"),
    (0xC628, "AsShotNeutral"),
    (0xC629, "AsShotWhiteXY"),
    (0xC62A, "BaselineExposure"),
    (0xC62B, "BaselineNoise"),
    (0xC62C, "BaselineSharpness"),
    (0xC62D, "BayerGreenSplit"),
    (0xC62E, "LinearResponseLimit"),
    (0xC62F, "CameraSerialNumber"),
    (0xC630, "LensInfo"),
    (0xC631, "ChromaBlurRadius"),
    (0xC632, "AntiAliasStrength"),
    (0xC633, "ShadowScale"),
    (0xC634, "DNGPrivateData"),
    (0xC635, "MakerNoteSafety"),
    (0xC65A, "CalibrationIlluminant1"),
    (0xC65B, "CalibrationIlluminant2"),
    (0xC65C, "BestQualityScale"),
    (0xC65D, "RawDataUniqueID"),
    (0xC68B, "OriginalRawFileName"),
    (0xC68C, "OriginalRawFileData"),
    (0xC68D, "ActiveArea"),
    (0xC68E, "MaskedAreas"),
    (0xC68F, "AsShotICCProfile"),
    (0xC690, "AsShotPreProfileMatrix"),
    (0xC691, "CurrentICCProfile"),
    (0xC692, "CurrentPreProfileMatrix"),
    (0xC6BF, "ColorimetricReference"),
    (0xC6F3, "CameraCalibrationSignature"),
    (0xC6F4, "ProfileCalibrationSignature"),
    (0xC6F6, "AsShotProfileName"),
    (0xC6F7, "NoiseReductionApplied"),
    (0xC6F8, "ProfileName"),
    (0xC6F9, "ProfileHueSatMapDims"),
    (0xC6FA, "ProfileHueSatMapData1"),
    (0xC6FB, "ProfileHueSatMapData2"),
    (0xC6FC, "ProfileToneCurve"),
    (0xC6FD, "ProfileEmbedPolicy"),
    (0xC6FE, "ProfileCopyright"),
    (0xC714, "ForwardMatrix1"),
    (0xC715, "ForwardMatrix2"),
    (0xC716, "PreviewApplicationName"),
    (0xC717, "PreviewApplicationVersion"),
    (0xC718, "PreviewSettingsName"),
    (0xC719, "PreviewSettingsDigest"),
    (0xC71A, "PreviewColorSpace"),
    (0xC71B, "PreviewDateTime"),
    (0xC71C, "RawImageDigest"),
    (0xC71D, "OriginalRawFileDigest"),
    (0xC71E, "SubTileBlockSize"),
    (0xC71F, "RowInterleaveFactor"),
    (0xC725, "ProfileLookTableDims"),
    (0xC726, "ProfileLookTableData"),
    (0xC740, "OpcodeList1"),
    (0xC741, "OpcodeList2"),
    (0xC74E, "OpcodeList3"),
    (0xC761, "NoiseProfile"),
    (0xC764, "FrameRate"),
];

/// Pillow `ExifTags.GPSTAGS`.
const PIL_GPS_TAGS: &[(u16, &str)] = &[
    (0, "GPSVersionID"),
    (1, "GPSLatitudeRef"),
    (2, "GPSLatitude"),
    (3, "GPSLongitudeRef"),
    (4, "GPSLongitude"),
    (5, "GPSAltitudeRef"),
    (6, "GPSAltitude"),
    (7, "GPSTimeStamp"),
    (8, "GPSSatellites"),
    (9, "GPSStatus"),
    (10, "GPSMeasureMode"),
    (11, "GPSDOP"),
    (12, "GPSSpeedRef"),
    (13, "GPSSpeed"),
    (14, "GPSTrackRef"),
    (15, "GPSTrack"),
    (16, "GPSImgDirectionRef"),
    (17, "GPSImgDirection"),
    (18, "GPSMapDatum"),
    (19, "GPSDestLatitudeRef"),
    (20, "GPSDestLatitude"),
    (21, "GPSDestLongitudeRef"),
    (22, "GPSDestLongitude"),
    (23, "GPSDestBearingRef"),
    (24, "GPSDestBearing"),
    (25, "GPSDestDistanceRef"),
    (26, "GPSDestDistance"),
    (27, "GPSProcessingMethod"),
    (28, "GPSAreaInformation"),
    (29, "GPSDateStamp"),
    (30, "GPSDifferential"),
    (31, "GPSHPositioningError"),
];

/// Pillow `TiffTags.lookup(tag, None).length` where known (absent: variable count).
const PIL_IFD0_TAG_LENGTHS: &[(u16, u32)] = &[
    (0x00FE, 1),
    (0x00FF, 1),
    (0x0100, 1),
    (0x0101, 1),
    (0x0102, 0),
    (0x0103, 1),
    (0x0106, 1),
    (0x0107, 1),
    (0x0108, 1),
    (0x0109, 1),
    (0x010A, 1),
    (0x010D, 1),
    (0x010E, 1),
    (0x010F, 1),
    (0x0110, 1),
    (0x0111, 0),
    (0x0112, 1),
    (0x0115, 1),
    (0x0116, 1),
    (0x0117, 0),
    (0x0118, 0),
    (0x0119, 0),
    (0x011A, 1),
    (0x011B, 1),
    (0x011C, 1),
    (0x011D, 1),
    (0x0120, 1),
    (0x0121, 1),
    (0x0122, 1),
    (0x0123, 0),
    (0x0124, 1),
    (0x0125, 1),
    (0x0128, 1),
    (0x0129, 2),
    (0x012D, 0),
    (0x0131, 1),
    (0x0132, 1),
    (0x013B, 1),
    (0x013C, 1),
    (0x013D, 1),
    (0x013E, 2),
    (0x013F, 6),
    (0x0140, 0),
    (0x0141, 2),
    (0x0142, 1),
    (0x0143, 1),
    (0x0144, 0),
    (0x0145, 0),
    (0x014A, 0),
    (0x014C, 1),
    (0x014D, 1),
    (0x014E, 1),
    (0x0150, 0),
    (0x0151, 1),
    (0x0152, 0),
    (0x0153, 0),
    (0x0154, 0),
    (0x0155, 0),
    (0x0156, 6),
    (0x015B, 1),
    (0x0200, 1),
    (0x0201, 1),
    (0x0202, 1),
    (0x0203, 1),
    (0x0205, 0),
    (0x0206, 0),
    (0x0207, 0),
    (0x0208, 0),
    (0x0209, 0),
    (0x0211, 3),
    (0x0212, 2),
    (0x0213, 1),
    (0x0214, 6),
    (0x02BC, 0),
    (0x8298, 1),
    (0x83BB, 1),
    (0x8649, 0),
    (0x8769, 1),
    (0x8773, 1),
    (0x8825, 1),
    (0x9000, 1),
    (0xA000, 1),
    (0xA005, 1),
    (0xA302, 1),
    (0xC635, 1),
    (0xC65C, 1),
];

/// Pillow `TiffTags.lookup(tag, 34665).length` where known (absent: variable count).
const PIL_EXIF_TAG_LENGTHS: &[(u16, u32)] = &[(0x9000, 1), (0xA000, 1), (0xA005, 1), (0xA302, 1)];

/// Pillow `TiffTags.lookup(tag, 34853).length` where known (absent: variable count).
const PIL_GPS_TAG_LENGTHS: &[(u16, u32)] = &[
    (0x0000, 4),
    (0x0001, 2),
    (0x0002, 3),
    (0x0003, 2),
    (0x0004, 3),
    (0x0005, 1),
    (0x0006, 1),
    (0x0007, 3),
    (0x0008, 0),
    (0x0009, 2),
    (0x000A, 2),
    (0x000B, 1),
    (0x000C, 2),
    (0x000D, 1),
    (0x000E, 2),
    (0x000F, 1),
    (0x0010, 2),
    (0x0011, 1),
    (0x0012, 0),
    (0x0013, 2),
    (0x0014, 3),
    (0x0015, 2),
    (0x0016, 3),
    (0x0017, 2),
    (0x0018, 1),
    (0x0019, 2),
    (0x001A, 1),
    (0x001B, 0),
    (0x001C, 0),
    (0x001D, 11),
    (0x001E, 1),
    (0x001F, 1),
];

#[cfg(test)]
mod tests {
    use super::*;

    fn ftyp_header(major: &[u8; 4], compatible: &[&[u8; 4]]) -> Vec<u8> {
        let size = 16 + 4 * compatible.len();
        let mut out = (size as u32).to_be_bytes().to_vec();
        out.extend_from_slice(b"ftyp");
        out.extend_from_slice(major);
        out.extend_from_slice(&[0, 0, 0, 0]);
        for brand in compatible {
            out.extend_from_slice(*brand);
        }
        out
    }

    #[test]
    fn ftyp_brand_sniffing() {
        let cases: Vec<(Vec<u8>, Option<&str>)> = vec![
            (ftyp_header(b"heic", &[b"mif1", b"heic"]), Some("image/heic")),
            (ftyp_header(b"heix", &[]), Some("image/heic")),
            (ftyp_header(b"hevc", &[]), Some("image/heic")),
            (ftyp_header(b"heim", &[]), Some("image/heic")),
            (ftyp_header(b"heis", &[]), Some("image/heic")),
            (ftyp_header(b"hevx", &[]), Some("image/heic")),
            (ftyp_header(b"mif1", &[b"heic"]), Some("image/heic")),
            (ftyp_header(b"mif1", &[b"mif1"]), Some("image/heif")),
            (ftyp_header(b"msf1", &[]), Some("image/heif")),
            (ftyp_header(b"avif", &[b"mif1"]), Some("image/avif")),
            (ftyp_header(b"avis", &[]), Some("image/avif")),
            (ftyp_header(b"qt  ", &[]), Some("video/quicktime")),
            (ftyp_header(b"isom", &[b"mp41"]), Some("video/mp4")),
            (ftyp_header(b"mp42", &[]), Some("video/mp4")),
            (ftyp_header(b"iso5", &[]), Some("video/mp4")),
            (ftyp_header(b"M4V ", &[]), Some("video/mp4")),
            (ftyp_header(b"3gp4", &[]), Some("video/3gpp")),
            (ftyp_header(b"3gp5", &[]), Some("video/3gpp")),
            (b"\xff\xd8\xff\xe0".to_vec(), Some("image/jpeg")),
            (b"\x89PNG\r\n\x1a\n".to_vec(), Some("image/png")),
            (b"plain text".to_vec(), None),
        ];
        for (header, expected) in cases {
            assert_eq!(
                sniff_mime_type(&header[..header.len().min(512)]),
                expected,
                "{header:?}"
            );
        }
    }

    #[test]
    fn gps_datetime_parsing() {
        let time = serde_json::json!([23.0, 59.0, 59.9999999]);
        assert_eq!(
            gps_datetime_utc(Some(&Value::from("2024:03:05")), Some(&time)),
            Some(
                Utc.from_utc_datetime(
                    &NaiveDate::from_ymd_opt(2024, 3, 5)
                        .unwrap()
                        .and_hms_micro_opt(23, 59, 59, 999_999)
                        .unwrap()
                )
            )
        );
        assert_eq!(
            gps_datetime_utc(
                Some(&Value::from("2024:03:05")),
                Some(&serde_json::json!([25.0, 0.0, 0.0]))
            ),
            None
        );
        assert_eq!(
            gps_datetime_utc(Some(&Value::from("garbage")), Some(&serde_json::json!([1.0, 2.0, 3.0]))),
            None
        );
        assert_eq!(gps_datetime_utc(Some(&Value::from("2024:03:05")), None), None);
    }

    #[test]
    fn media_subtypes() {
        let png = |w, h| media_subtype("a.png", "image/png", false, false, false, Some(w), Some(h));
        assert_eq!(png(1080, 2400), Some(MediaSubtype::Screenshot));
        assert_eq!(png(500, 510), Some(MediaSubtype::Photo));
        let jpeg = |name: &str| media_subtype(name, "image/jpeg", false, false, true, Some(64), Some(48));
        assert_eq!(jpeg("Screenshot_20240305-101112.jpg"), Some(MediaSubtype::Screenshot));
        assert_eq!(jpeg("Captura de pantalla.jpg"), Some(MediaSubtype::Screenshot));
        assert_eq!(jpeg("PANO_20240305_101112.jpg"), Some(MediaSubtype::Panorama));
        assert_eq!(jpeg("IMG_BURST_1.jpg"), Some(MediaSubtype::Burst));
        let video = |name: &str| media_subtype(name, "video/mp4", false, false, false, None, None);
        assert_eq!(video("VID_1.mp4"), Some(MediaSubtype::Video));
        assert_eq!(
            video("Screen_Recording_20240305.mp4"),
            Some(MediaSubtype::ScreenRecording)
        );
        assert_eq!(
            media_subtype("a.pdf", "application/pdf", false, false, false, None, None),
            None
        );
    }

    #[test]
    fn detect_mime_type_prefers_sniffing_then_extension_then_declared() {
        assert_eq!(
            detect_mime_type("scan.bin", Some("application/octet-stream"), b"%PDF-1.4"),
            "application/pdf"
        );
        assert_eq!(detect_mime_type("notes.txt", None, b"hello"), "text/plain");
        assert_eq!(
            detect_mime_type("blob", Some("application/x-custom"), b"??"),
            "application/x-custom"
        );
        assert_eq!(
            detect_mime_type("blob", Some("application/octet-stream"), b"??"),
            "application/octet-stream"
        );
    }

    #[test]
    fn text_files_with_media_extensions_are_not_audio_or_video() {
        let go_mod = b"module github.com/example/app\n\ngo 1.23\n\nrequire (\n\tgolang.org/x/net v0.30.0\n)\n";
        assert_eq!(detect_mime_type("go.mod", None, go_mod), "text/plain");
        assert_eq!(
            detect_mime_type("index.ts", None, b"export const answer = 42;\r\n"),
            "text/plain"
        );
        assert_eq!(detect_mime_type("empty.mod", None, b""), "text/plain");
        assert_eq!(
            detect_mime_type("blob", Some("video/mpeg"), b"plain words"),
            "text/plain"
        );
        // A multi-byte character cut by the header limit is still text.
        assert_eq!(
            detect_mime_type("notas.mod", None, &"canci\u{f3}n".as_bytes()[..6]),
            "text/plain"
        );
    }

    #[test]
    fn real_media_with_those_extensions_keeps_its_type() {
        let mpeg_ps = [0x00, 0x00, 0x01, 0xba, 0x44, 0x00, 0x04, 0x00, 0x04, 0x01];
        assert_eq!(detect_mime_type("clip.mod", None, &mpeg_ps), "video/mpeg");
        let mpeg_ts = [0x47, 0x40, 0x00, 0x10, 0x00, 0x00, 0xb0, 0x0d];
        assert_eq!(detect_mime_type("clip.ts", None, &mpeg_ts), "video/vnd.dlna.mpeg-tts");
        assert_eq!(
            detect_mime_type("song.mp3", None, b"ID3\x04\x00\x00\x00\x00\x00\x00"),
            "audio/mpeg"
        );
    }

    #[test]
    fn exif_values_follow_stored_shapes() {
        use exif::{Context, Rational, Value as V};
        // FNumber (Exif IFD, length 1) is a float; GPSLatitude (length 3) a list; ISOSpeedRatings (variable)
        // with one value a list too; an unknown tag with one value a scalar; bytes become hex.
        let f_number = exif_json_value(
            Context::Exif,
            0x829D,
            &V::Rational(vec![Rational { num: 28, denom: 10 }]),
        );
        assert_eq!(f_number, Some(serde_json::json!(2.8)));
        let latitude = exif_json_value(
            Context::Gps,
            2,
            &V::Rational(vec![
                Rational { num: 33, denom: 1 },
                Rational { num: 52, denom: 1 },
                Rational { num: 0, denom: 1 },
            ]),
        );
        assert_eq!(latitude, Some(serde_json::json!([33.0, 52.0, 0.0])));
        assert_eq!(
            exif_json_value(Context::Tiff, 0xEEEE, &V::Short(vec![7])),
            Some(serde_json::json!(7))
        );
        assert_eq!(
            exif_json_value(Context::Gps, 0, &V::Byte(vec![2, 2, 0, 0])),
            Some(serde_json::json!("02020000"))
        );
        assert_eq!(
            exif_json_value(Context::Exif, 0x829A, &V::Rational(vec![Rational { num: 1, denom: 0 }])),
            None
        );
        // ASCII is one string even when the tag length is not 1 (GPSLatitudeRef: 2, GPSDateStamp: 11).
        assert_eq!(
            exif_json_value(Context::Gps, 1, &V::Ascii(vec![b"S".to_vec()])),
            Some(serde_json::json!("S"))
        );
        assert_eq!(
            exif_json_value(Context::Gps, 29, &V::Ascii(vec![b"2024:03:05".to_vec()])),
            Some(serde_json::json!("2024:03:05"))
        );
        assert_eq!(tag_name(Context::Exif, 0x9003), "DateTimeOriginal");
        assert_eq!(tag_name(Context::Gps, 1), "GPSLatitudeRef");
        assert_eq!(tag_name(Context::Gps, 999), "GPS999");
    }

    #[tokio::test]
    async fn extract_upload_metadata_sniffs_pdf_and_computes_sha() {
        let dir = std::env::temp_dir().join(format!("bento-meta-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        let content = b"%PDF-1.4\n1 0 obj\n<<>>\nendobj\n";
        let source = dir.join("upload.tmp");
        std::fs::write(&source, content).unwrap();

        let metadata = LocalUploadMetadataExtractor::default()
            .extract(&source, "../scan.bin", Some("application/octet-stream"))
            .await
            .unwrap();

        assert_eq!(metadata.filename, "scan.bin");
        assert_eq!(metadata.mime_type, "application/pdf");
        assert_eq!(metadata.size_bytes, content.len() as i64);
        assert_eq!(metadata.sha256, hex::encode(Sha256::digest(content)));
        assert!(metadata.exif.is_none());
        assert!(metadata.media_subtype.is_none());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[tokio::test]
    async fn jpeg_orientation_swaps_the_reported_size() {
        let dir = std::env::temp_dir().join(format!("bento-meta-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut jpeg = Vec::new();
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, 90)
            .encode_image(&image::RgbImage::new(64, 48))
            .unwrap();
        let path = dir.join("photo.jpg");
        std::fs::write(
            &path,
            super::super::image_formats::tests::insert_orientation_app1(&jpeg, 6),
        )
        .unwrap();

        let facts = read_image_facts(&path);

        assert_eq!(facts.orientation, Some(6));
        assert_eq!((facts.width, facts.height), (Some(48), Some(64)));
        assert_eq!(
            facts.exif.as_ref().and_then(|exif| exif.get("Orientation")),
            Some(&Value::from(6))
        );
        std::fs::remove_dir_all(&dir).ok();
    }
}

#[async_trait::async_trait]
impl bento_ports::ingestion::UploadMetadataExtractorPort for LocalUploadMetadataExtractor {
    async fn extract(
        &self,
        source_path: &Path,
        original_filename: &str,
        declared_mime_type: Option<&str>,
    ) -> Result<ExtractedUploadMetadata, DomainError> {
        LocalUploadMetadataExtractor::extract(self, source_path, original_filename, declared_mime_type).await
    }
}

#[cfg(test)]
#[path = "metadata_extraction_tests.rs"]
mod extraction_tests;
