//! Port of `bento/domain/indexing.py`.

use std::collections::HashSet;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::asset_sources::AssetSourceKind;
use crate::assets::{Asset, AssetOrigin};
use crate::drive_paths::casefold;

crate::str_enum! {
    pub enum IndexProviderState {
        Disabled = "disabled",
        Pending = "pending",
        Ready = "ready",
        Failed = "failed",
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OCRBlock {
    pub id: String,
    pub asset_id: String,
    pub text: String,
    #[serde(default)]
    pub page_number: Option<i64>,
    #[serde(default)]
    pub confidence: Option<f64>,
}

/// Stable id of the `index`-th OCR block read from `source_ref`, so re-running OCR overwrites the same rows.
pub fn ocr_block_id(asset_id: &str, source_ref: &str, index: i64) -> String {
    let digest = sha1_hex(format!("{asset_id}:{source_ref}:{index}").as_bytes());
    format!("ocr_{}", &digest[..16])
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EmbeddingRecord {
    pub id: String,
    pub asset_id: String,
    pub provider: String,
    pub vector_ref: String,
    pub dimensions: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PDFPage {
    pub id: String,
    pub asset_id: String,
    pub page_number: i64,
    #[serde(default)]
    pub text: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VideoSegment {
    pub id: String,
    pub asset_id: String,
    pub start_ms: i64,
    pub end_ms: i64,
}

// Document text extraction (no OCR): plain text files and the text layer of PDFs -------------------------------

/// MIME types whose text is read directly. Everything else (images, scanned pages) needs OCR.
pub const TEXT_EXTRACTION_MIME_TYPES: &[&str] = &["text/plain", "text/markdown", "text/csv", "application/pdf"];
/// Bytes read from a plain text file; the rest of a bigger file is not indexed.
pub const MAX_TEXT_FILE_BYTES: i64 = 4 * 1024 * 1024;
/// PDF pages whose text layer is read, first pages first.
pub const MAX_TEXT_LAYER_PAGES: i64 = 500;
/// Characters kept per document after extraction (FTS and the embedding text read from these).
pub const MAX_DOCUMENT_TEXT_CHARS: usize = 2_000_000;
/// Below this many non-blank characters per page on average, a PDF's text layer counts as near-empty (a scan
/// with page numbers or a stamp): OCR, when enabled, reads the pages instead.
pub const MIN_TEXT_LAYER_CHARS_PER_PAGE: i64 = 16;

/// Text read from a document without OCR. `page_number` is 1-based for PDFs and None for plain text.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExtractedPage {
    pub text: String,
    #[serde(default)]
    pub page_number: Option<i64>,
}

impl ExtractedPage {
    pub fn new(text: impl Into<String>, page_number: Option<i64>) -> Self {
        Self {
            text: text.into(),
            page_number,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExtractedText {
    #[serde(default)]
    pub pages: Vec<ExtractedPage>,
    /// Pages looked at (PDFs), including blank ones; 1 for a plain text file.
    #[serde(default)]
    pub pages_read: i64,
    #[serde(default)]
    pub truncated: bool,
}

impl ExtractedText {
    pub fn text(&self) -> String {
        self.pages
            .iter()
            .filter(|page| !page.text.trim().is_empty())
            .map(|page| page.text.as_str())
            .collect::<Vec<_>>()
            .join("\n")
    }

    pub fn visible_chars(&self) -> i64 {
        self.pages
            .iter()
            .map(|page| page.text.chars().filter(|c| !c.is_whitespace()).count() as i64)
            .sum()
    }

    pub fn empty(&self) -> bool {
        self.visible_chars() == 0
    }
}

/// `Text/Plain; charset=utf-8` -> `text/plain`.
pub fn normalized_mime_type(mime_type: &str) -> String {
    mime_type.split(';').next().unwrap_or("").trim().to_lowercase()
}

pub fn supports_text_extraction(mime_type: &str) -> bool {
    TEXT_EXTRACTION_MIME_TYPES.contains(&normalized_mime_type(mime_type).as_str())
}

/// Whether a PDF's text layer is real text rather than near-empty: then OCR is not needed for it.
pub fn usable_text_layer(extracted: &ExtractedText) -> bool {
    if extracted.empty() {
        return false;
    }
    extracted.visible_chars() >= MIN_TEXT_LAYER_CHARS_PER_PAGE * extracted.pages_read.max(1)
}

/// Keep pages in order until `max_chars` characters (Python default [`MAX_DOCUMENT_TEXT_CHARS`]); returns the
/// kept pages and whether text was cut.
pub fn cap_extracted_pages(pages: Vec<ExtractedPage>, max_chars: usize) -> (Vec<ExtractedPage>, bool) {
    let mut kept = Vec::new();
    let mut budget = max_chars as i64;
    for page in pages {
        if budget <= 0 {
            return (kept, true);
        }
        let length = page.text.chars().count() as i64;
        if length > budget {
            let text: String = page.text.chars().take(budget as usize).collect();
            kept.push(ExtractedPage {
                text,
                page_number: page.page_number,
            });
            return (kept, true);
        }
        kept.push(page);
        budget -= length;
    }
    (kept, false)
}

// Peer-device indexing eligibility & enriched asset metadata text ---------------------------------------------

/// Synced `asset_sources.kind` values proving a peer asset is the person's own device file (never Telegram).
pub const PEER_INDEXABLE_SOURCE_KINDS: &[AssetSourceKind] = &[
    AssetSourceKind::PhoneFolder,
    AssetSourceKind::FolderBackup,
    AssetSourceKind::Upload,
    AssetSourceKind::Share,
];

/// Whether this device may run OCR or embeddings on `asset` (fail-closed Telegram ToS guard).
///
/// - Local assets (`origin` is set) keep the strict `origin == AssetOrigin::Device` rule: `telegram_inbox`
///   and `telegram_import` are always rejected.
/// - Peer assets (`origin` is `None`) are allowed only when `allow_peer_assets` is true AND `source_kinds` proves
///   at least one non-Telegram device source. Assets with no sources or only `telegram` are rejected.
pub fn can_index_asset<I>(asset: &Asset, source_kinds: I, allow_peer_assets: bool) -> bool
where
    I: IntoIterator,
    I::Item: std::borrow::Borrow<AssetSourceKind>,
{
    use std::borrow::Borrow;
    if let Some(origin) = asset.origin {
        return origin == AssetOrigin::Device;
    }
    if !allow_peer_assets {
        return false;
    }
    source_kinds
        .into_iter()
        .any(|kind| PEER_INDEXABLE_SOURCE_KINDS.contains(Borrow::<AssetSourceKind>::borrow(&kind)))
}

/// Supplemental catalog context embedded alongside an asset's own metadata and OCR text.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AssetIndexingMetadata {
    #[serde(default)]
    pub folder_name: Option<String>,
    #[serde(default)]
    pub album_titles: Vec<String>,
    #[serde(default)]
    pub source_labels: Vec<String>,
    #[serde(default)]
    pub source_bucket_kinds: Vec<String>,
}

fn bucket_label(bucket: &str) -> &str {
    match bucket {
        "camera" => "Cámara",
        "screenshots" => "Capturas de pantalla",
        "messaging" => "Mensajes",
        "social" => "Redes sociales",
        "downloads" => "Descargas",
        other => other,
    }
}

fn subtype_label(subtype: &str) -> &str {
    match subtype {
        "screenshot" => "Captura de pantalla",
        "screen_recording" => "Grabación de pantalla",
        "panorama" => "Panorámica",
        "motion_photo" => "Foto en movimiento",
        "burst" => "Ráfaga",
        other => other,
    }
}

/// Readable metadata summary for semantic embeddings (especially photos with little or no OCR text).
pub fn format_asset_metadata_text(asset: &Asset, context: Option<&AssetIndexingMetadata>) -> String {
    let mut parts: Vec<String> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut add = |value: Option<&str>| {
        let Some(value) = value else {
            return;
        };
        if value.is_empty() {
            return;
        }
        let cleaned = value.split_whitespace().collect::<Vec<_>>().join(" ");
        if cleaned.is_empty() {
            return;
        }
        if seen.insert(casefold(&cleaned)) {
            parts.push(cleaned);
        }
    };

    let metadata = &asset.metadata;
    add(Some(&asset.filename));
    add(Some(&metadata.original_filename));

    if let Some(taken_local) = metadata.taken_local.as_deref().filter(|value| !value.is_empty()) {
        let day: String = taken_local.chars().take(10).collect();
        add(Some(&day));
    } else if let Some(taken_at) = metadata.taken_at {
        add(Some(&taken_at.date_naive().format("%Y-%m-%d").to_string()));
    }

    if let Some(subtype) = metadata.media_subtype {
        add(Some(subtype_label(subtype.as_str())));
    }

    if let Some(context) = context {
        add(context.folder_name.as_deref());
        for title in &context.album_titles {
            add(Some(title));
        }
        for label in &context.source_labels {
            add(Some(label));
        }
        for bucket in &context.source_bucket_kinds {
            add(Some(bucket_label(bucket)));
        }
    }

    let camera = [metadata.camera_make.as_deref(), metadata.camera_model.as_deref()]
        .into_iter()
        .flatten()
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    add(Some(&camera));

    add(Some(&metadata.mime_type));
    if let Some(exif) = metadata.exif.as_ref().filter(|exif| !exif.is_empty()) {
        add(Some(&python_json_dumps(&Value::Object(exif.clone()))));
    }

    parts.join(" ")
}

/// `json.dumps(value, ensure_ascii=False, sort_keys=True)` with Python's default separators.
pub(crate) fn python_json_dumps(value: &Value) -> String {
    let mut out = String::new();
    write_json(value, &mut out);
    out
}

fn write_json(value: &Value, out: &mut String) {
    match value {
        Value::Null => out.push_str("null"),
        Value::Bool(flag) => out.push_str(if *flag { "true" } else { "false" }),
        Value::Number(number) => {
            if let Some(int) = number.as_i64() {
                out.push_str(&int.to_string());
            } else if let Some(unsigned) = number.as_u64() {
                out.push_str(&unsigned.to_string());
            } else if let Some(float) = number.as_f64() {
                out.push_str(&python_float_repr(float));
            } else {
                out.push_str(&number.to_string());
            }
        }
        Value::String(text) => write_json_string(text, out),
        Value::Array(items) => {
            out.push('[');
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    out.push_str(", ");
                }
                write_json(item, out);
            }
            out.push(']');
        }
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            out.push('{');
            for (index, key) in keys.into_iter().enumerate() {
                if index > 0 {
                    out.push_str(", ");
                }
                write_json_string(key, out);
                out.push_str(": ");
                write_json(&map[key.as_str()], out);
            }
            out.push('}');
        }
    }
}

fn write_json_string(text: &str, out: &mut String) {
    out.push('"');
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{08}' => out.push_str("\\b"),
            '\u{0c}' => out.push_str("\\f"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
}

/// Python `repr(float)`: shortest round-trip digits, exponent form outside `1e-4 <= |x| < 1e16`.
pub(crate) fn python_float_repr(value: f64) -> String {
    if value.is_nan() {
        return "NaN".into();
    }
    if value.is_infinite() {
        return if value > 0.0 {
            "Infinity".into()
        } else {
            "-Infinity".into()
        };
    }
    if value == 0.0 {
        return if value.is_sign_negative() {
            "-0.0".into()
        } else {
            "0.0".into()
        };
    }
    let scientific = format!("{value:e}");
    let (mantissa, exponent) = scientific.split_once('e').unwrap_or((&scientific, "0"));
    let exponent: i32 = exponent.parse().unwrap_or(0);
    let negative = mantissa.starts_with('-');
    let digits: String = mantissa.chars().filter(|c| c.is_ascii_digit()).collect();
    let sign = if negative { "-" } else { "" };
    if (-4..16).contains(&exponent) {
        let point = exponent + 1;
        let body = if point <= 0 {
            format!("0.{}{}", "0".repeat((-point) as usize), digits)
        } else if point as usize >= digits.len() {
            format!("{}{}.0", digits, "0".repeat(point as usize - digits.len()))
        } else {
            format!("{}.{}", &digits[..point as usize], &digits[point as usize..])
        };
        format!("{sign}{body}")
    } else {
        let fraction = if digits.len() > 1 {
            format!("{}.{}", &digits[..1], &digits[1..])
        } else {
            digits.clone()
        };
        let exp_sign = if exponent < 0 { '-' } else { '+' };
        format!("{sign}{fraction}e{exp_sign}{:02}", exponent.abs())
    }
}

/// SHA-1 hex digest (used only for stable, non-security ids like Python `hashlib.sha1(usedforsecurity=False)`).
pub fn sha1_hex(data: &[u8]) -> String {
    let mut h: [u32; 5] = [0x6745_2301, 0xEFCD_AB89, 0x98BA_DCFE, 0x1032_5476, 0xC3D2_E1F0];
    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut message = data.to_vec();
    message.push(0x80);
    while message.len() % 64 != 56 {
        message.push(0);
    }
    message.extend_from_slice(&bit_len.to_be_bytes());
    for chunk in message.chunks_exact(64) {
        let mut w = [0_u32; 80];
        for (index, word) in chunk.chunks_exact(4).enumerate() {
            w[index] = u32::from_be_bytes([word[0], word[1], word[2], word[3]]);
        }
        for index in 16..80 {
            w[index] = (w[index - 3] ^ w[index - 8] ^ w[index - 14] ^ w[index - 16]).rotate_left(1);
        }
        let [mut a, mut b, mut c, mut d, mut e] = h;
        for (index, word) in w.iter().enumerate() {
            let (f, k) = match index {
                0..=19 => ((b & c) | (!b & d), 0x5A82_7999),
                20..=39 => (b ^ c ^ d, 0x6ED9_EBA1),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8F1B_BCDC),
                _ => (b ^ c ^ d, 0xCA62_C1D6),
            };
            let temp = a
                .rotate_left(5)
                .wrapping_add(f)
                .wrapping_add(e)
                .wrapping_add(k)
                .wrapping_add(*word);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = temp;
        }
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
    }
    h.iter().map(|word| format!("{word:08x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::assets::{AssetKind, AssetMetadata, AssetMode, MediaSubtype, ProcessingState};
    use chrono::{DateTime, TimeZone, Utc};
    use serde_json::json;

    fn now() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 6, 1, 12, 0, 0).unwrap()
    }

    fn make_asset(filename: &str, original: Option<&str>, mime: &str, origin: Option<AssetOrigin>) -> Asset {
        Asset {
            origin,
            ..Asset::new(
                "asset_1",
                AssetKind::Image,
                AssetMode::Photos,
                None,
                filename,
                AssetMetadata::new(original.unwrap_or(filename), mime, 1024, "a".repeat(64)).unwrap(),
                ProcessingState::Indexed,
                false,
                now(),
                now(),
            )
            .unwrap()
        }
    }

    fn default_asset(origin: Option<AssetOrigin>) -> Asset {
        make_asset("IMG_20260601.jpg", None, "image/jpeg", origin)
    }

    #[test]
    fn sha1_known_vectors() {
        assert_eq!(sha1_hex(b"abc"), "a9993e364706816aba3e25717850c26c9cd0d89d");
        assert_eq!(sha1_hex(b""), "da39a3ee5e6b4b0d3255bfef95601890afd80709");
        assert_eq!(
            sha1_hex(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"),
            "84983e441c3bd26ebaae4aa1f95129e5e54670f1"
        );
    }

    #[test]
    fn ocr_block_id_is_stable_and_distinct() {
        let expected = &sha1_hex(b"asset-1:page.png:0")[..16];
        assert_eq!(ocr_block_id("asset-1", "page.png", 0), format!("ocr_{expected}"));
        assert_eq!(
            ocr_block_id("asset-1", "page.png", 0),
            ocr_block_id("asset-1", "page.png", 0)
        );
        assert_ne!(
            ocr_block_id("asset-1", "page.png", 1),
            ocr_block_id("asset-1", "page.png", 0)
        );
    }

    #[test]
    fn peer_indexable_source_kinds_exclude_telegram() {
        assert_eq!(PEER_INDEXABLE_SOURCE_KINDS.len(), 4);
        assert!(!PEER_INDEXABLE_SOURCE_KINDS.contains(&AssetSourceKind::Telegram));
    }

    #[test]
    fn local_device_asset_is_always_indexable() {
        let asset = default_asset(Some(AssetOrigin::Device));
        for allow in [false, true] {
            for kinds in [
                vec![],
                vec![AssetSourceKind::Telegram],
                vec![AssetSourceKind::PhoneFolder],
            ] {
                assert!(can_index_asset(&asset, &kinds, allow));
            }
        }
    }

    #[test]
    fn local_telegram_assets_are_never_indexable() {
        for origin in [AssetOrigin::TelegramInbox, AssetOrigin::TelegramImport] {
            let asset = default_asset(Some(origin));
            for allow in [false, true] {
                for kinds in [
                    vec![],
                    vec![AssetSourceKind::Telegram],
                    vec![AssetSourceKind::PhoneFolder],
                    PEER_INDEXABLE_SOURCE_KINDS.to_vec(),
                ] {
                    assert!(!can_index_asset(&asset, &kinds, allow));
                }
            }
        }
    }

    #[test]
    fn peer_assets_need_permission_and_a_device_source() {
        let peer = default_asset(None);
        for kind in AssetSourceKind::ALL {
            assert!(!can_index_asset(&peer, [*kind], false));
        }
        assert!(!can_index_asset(&peer, Vec::<AssetSourceKind>::new(), true));
        assert!(!can_index_asset(&peer, [AssetSourceKind::Telegram], true));
        for kind in PEER_INDEXABLE_SOURCE_KINDS {
            assert!(can_index_asset(&peer, [*kind], true));
        }
        assert!(can_index_asset(
            &peer,
            [AssetSourceKind::Telegram, AssetSourceKind::PhoneFolder],
            true
        ));
    }

    #[test]
    fn format_includes_enriched_fields_and_context() {
        let mut asset = make_asset(
            "factura_luz.png",
            Some("Screenshot_20260512_1830.png"),
            "image/png",
            None,
        );
        asset.metadata.taken_local = Some("2026-05-12T18:30:45".into());
        asset.metadata.taken_at = Some(Utc.with_ymd_and_hms(2026, 5, 11, 22, 0, 0).unwrap());
        asset.metadata.media_subtype = Some(MediaSubtype::Screenshot);
        asset.metadata.camera_make = Some("Google".into());
        asset.metadata.camera_model = Some("Pixel 8".into());
        asset.metadata.exif = Some(json!({"ISO": 200, "Ciudad": "Madrid"}).as_object().unwrap().clone());
        let context = AssetIndexingMetadata {
            folder_name: Some("Facturas".into()),
            album_titles: vec!["Casa 2026".into(), "Recibos".into()],
            source_labels: vec!["WhatsApp Images".into()],
            source_bucket_kinds: vec!["screenshots".into(), "messaging".into()],
        };
        let text = format_asset_metadata_text(&asset, Some(&context));
        for expected in [
            "factura_luz.png",
            "Screenshot_20260512_1830.png",
            "2026-05-12",
            "Captura de pantalla",
            "Facturas",
            "Casa 2026",
            "Recibos",
            "WhatsApp Images",
            "Capturas de pantalla",
            "Mensajes",
            "Google Pixel 8",
            "image/png",
            "{\"Ciudad\": \"Madrid\", \"ISO\": 200}",
        ] {
            assert!(text.contains(expected), "{expected} in {text}");
        }
        assert!(!text.contains("2026-05-11"));
    }

    #[test]
    fn format_deduplicates_identical_filenames() {
        let asset = make_asset(
            "playa_verano.jpg",
            Some("playa_verano.jpg"),
            "image/jpeg",
            Some(AssetOrigin::Device),
        );
        assert_eq!(format_asset_metadata_text(&asset, None), "playa_verano.jpg image/jpeg");
    }

    #[test]
    fn format_falls_back_to_taken_at() {
        let mut asset = make_asset("montana.jpg", None, "image/jpeg", Some(AssetOrigin::Device));
        asset.metadata.taken_at = Some(Utc.with_ymd_and_hms(2025, 11, 3, 9, 15, 0).unwrap());
        assert!(format_asset_metadata_text(&asset, None).contains("2025-11-03"));
    }

    #[test]
    fn format_maps_media_subtypes_and_buckets() {
        for (subtype, label) in [
            (MediaSubtype::Screenshot, "Captura de pantalla"),
            (MediaSubtype::ScreenRecording, "Grabación de pantalla"),
            (MediaSubtype::Panorama, "Panorámica"),
            (MediaSubtype::MotionPhoto, "Foto en movimiento"),
            (MediaSubtype::Burst, "Ráfaga"),
            (MediaSubtype::Photo, "photo"),
        ] {
            let mut asset = default_asset(Some(AssetOrigin::Device));
            asset.metadata.media_subtype = Some(subtype);
            assert!(format_asset_metadata_text(&asset, None).contains(label));
        }
        for (bucket, label) in [
            ("camera", "Cámara"),
            ("screenshots", "Capturas de pantalla"),
            ("messaging", "Mensajes"),
            ("social", "Redes sociales"),
            ("downloads", "Descargas"),
            ("custom_bucket", "custom_bucket"),
        ] {
            let context = AssetIndexingMetadata {
                source_bucket_kinds: vec![bucket.into()],
                ..Default::default()
            };
            let text = format_asset_metadata_text(&default_asset(Some(AssetOrigin::Device)), Some(&context));
            assert!(text.contains(label));
        }
    }

    #[test]
    fn format_handles_minimal_asset() {
        let asset = make_asset("photo.webp", None, "image/webp", Some(AssetOrigin::Device));
        assert_eq!(format_asset_metadata_text(&asset, None), "photo.webp image/webp");
    }

    #[test]
    fn python_json_and_float_repr() {
        assert_eq!(python_float_repr(0.004), "0.004");
        assert_eq!(python_float_repr(6.0), "6.0");
        assert_eq!(python_float_repr(1e16), "1e+16");
        assert_eq!(python_float_repr(1.5e-5), "1.5e-05");
        assert_eq!(python_float_repr(123456.789), "123456.789");
        assert_eq!(python_float_repr(0.0001), "0.0001");
        assert_eq!(
            python_json_dumps(&json!({"b": [1, 2.5, "ñ\"\n"], "a": {"z": null, "y": true}})),
            "{\"a\": {\"y\": true, \"z\": null}, \"b\": [1, 2.5, \"ñ\\\"\\n\"]}"
        );
    }

    #[test]
    fn text_extraction_helpers() {
        assert_eq!(normalized_mime_type("Text/Plain; charset=utf-8"), "text/plain");
        assert!(supports_text_extraction("application/PDF"));
        assert!(!supports_text_extraction("image/png"));
        let extracted = ExtractedText {
            pages: vec![
                ExtractedPage::new("hello world", Some(1)),
                ExtractedPage::new("  ", Some(2)),
            ],
            pages_read: 2,
            truncated: false,
        };
        assert_eq!(extracted.text(), "hello world");
        assert_eq!(extracted.visible_chars(), 10);
        assert!(!usable_text_layer(&extracted));
        let rich = ExtractedText {
            pages: vec![ExtractedPage::new("x".repeat(40), Some(1))],
            pages_read: 2,
            ..extracted
        };
        assert!(usable_text_layer(&rich));
        assert!(!usable_text_layer(&ExtractedText::default()));
    }

    #[test]
    fn cap_extracted_pages_cuts_at_the_budget() {
        let pages = vec![ExtractedPage::new("abcd", Some(1)), ExtractedPage::new("efgh", Some(2))];
        let (kept, cut) = cap_extracted_pages(pages.clone(), 6);
        assert!(cut);
        assert_eq!(
            kept,
            vec![ExtractedPage::new("abcd", Some(1)), ExtractedPage::new("ef", Some(2))]
        );
        let (kept, cut) = cap_extracted_pages(pages.clone(), 8);
        assert!(!cut);
        assert_eq!(kept, pages);
        let (kept, cut) = cap_extracted_pages(pages.into_iter().chain([ExtractedPage::new("i", None)]).collect(), 8);
        assert!(cut);
        assert_eq!(kept.len(), 2);
    }
}
