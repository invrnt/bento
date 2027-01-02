//! Public links: a photo, a video or an album anyone can open at `https://<site>/s/<id>#<key>`, with no Bento or
//! Telegram account.
//!
//! The device encrypts the photo with a key made for that link alone and the server keeps only the ciphertext; the key
//! travels in the URL fragment, which browsers never send (`docs/api/public-links-contract.md`). This module holds the
//! rules and the plaintext framing; the encryption and the upload live in an adapter.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::errors::DomainError;

/// How long a link may live, in days. The first is the default.
pub const TTL_DAYS: [u32; 2] = [7, 1];
/// The server refuses envelopes above 20 MiB; the envelope adds 29 bytes to the payload.
pub const MAX_PAYLOAD_BYTES: usize = 20 * 1024 * 1024 - 64;
/// Types every current browser shows. A photo in another format goes in its standard (preview) size.
pub const SHOWABLE_TYPES: [&str; 5] = ["image/jpeg", "image/png", "image/webp", "image/gif", "image/avif"];
/// Side of the standard size, the engine's preview (`PREVIEW_IMAGE_MAX_SIDE`), like most chat apps send.
pub const STANDARD_MAX_SIDE: i64 = 1600;
/// Links kept on this device; the oldest go first past this.
pub const MAX_KEPT_LINKS: usize = 500;
/// A video in a link, after re-encoding (the server takes 200 MiB per link; this leaves room for an album around it).
pub const MAX_VIDEO_BYTES: i64 = 90 * 1024 * 1024;
/// Everything one link holds, as the server counts it (`MAX_LINK_BYTES` in `apps/site/server/share.js`).
pub const MAX_LINK_BYTES: i64 = 200 * 1024 * 1024;
/// Photos and videos in one album link.
pub const MAX_ALBUM_ITEMS: usize = 50;
/// Plaintext per part of a multi-part link: well under the server's 20 MiB per envelope.
pub const CHUNK_BYTES: usize = 16 * 1024 * 1024;
/// Header, nonce and tag of each envelope, plus the part's own framing: counted against [`MAX_LINK_BYTES`].
pub const PART_OVERHEAD_BYTES: i64 = 64;
/// Below this average rate (video and audio, bits per second) a 720p video looks too poor to send.
pub const MIN_VIDEO_BITRATE: i64 = 500_000;

/// What a link shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LinkKind {
    #[default]
    Photo,
    Video,
    Album,
}

impl LinkKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Photo => "photo",
            Self::Video => "video",
            Self::Album => "album",
        }
    }
}

/// Which file of the photo goes out.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LinkQuality {
    /// The preview: at most 1600 px on its longer side, usually a few hundred KB.
    #[default]
    Standard,
    /// The file as it was backed up, when a browser can show it and it fits.
    Original,
}

impl LinkQuality {
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "standard" => Some(Self::Standard),
            "original" => Some(Self::Original),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Standard => "standard",
            Self::Original => "original",
        }
    }
}

/// A link this device created, with what it needs to show and delete it. Kept only on this device.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PublicLink {
    pub id: String,
    /// The photo or video; for an album, its first item.
    pub asset_id: String,
    #[serde(default)]
    pub kind: LinkKind,
    /// Every item of an album, in order (empty for one photo or video).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub asset_ids: Vec<String>,
    /// The album the person shared, when the link came from one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub album_id: Option<String>,
    /// The name the recipient sees.
    pub filename: String,
    pub quality: LinkQuality,
    /// The full link, key included: whoever has it sees the photo.
    pub url: String,
    /// Proves to the server that this device may delete the link.
    pub delete_token: String,
    pub size_bytes: i64,
    pub created_at: DateTime<Utc>,
    pub expires_at: DateTime<Utc>,
}

impl PublicLink {
    pub fn is_live(&self, now: DateTime<Utc>) -> bool {
        self.expires_at > now
    }
}

/// What the recipient's page learns about the photo, inside the encryption.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LinkHeader {
    pub v: u8,
    pub name: String,
    #[serde(rename = "type")]
    pub mime_type: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub width: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub height: Option<i64>,
}

/// One item of a multi-part link's manifest (`docs/api/public-links-contract.md` § Multi-part links).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ManifestItem {
    pub name: String,
    #[serde(rename = "type")]
    pub mime_type: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub width: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub height: Option<i64>,
    pub size: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<i64>,
    /// The part holding a still of a video.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub poster: Option<usize>,
    /// The parts whose file bytes, in order, make the file.
    pub parts: Vec<usize>,
}

/// Part 0 of a multi-part link.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LinkManifest {
    pub v: u8,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    pub items: Vec<ManifestItem>,
}

/// What one item sends: its file and, for a video, a still.
#[derive(Debug, Clone, PartialEq)]
pub struct OutgoingItem {
    pub name: String,
    pub mime_type: String,
    pub width: Option<i64>,
    pub height: Option<i64>,
    pub duration_ms: Option<i64>,
    pub file: Vec<u8>,
    pub poster: Option<Vec<u8>>,
}

/// The payloads of a multi-part link, in part order: the manifest, then each item's poster and chunks.
pub fn multipart_payloads(title: Option<String>, items: Vec<OutgoingItem>) -> Result<Vec<Vec<u8>>, DomainError> {
    let mut parts: Vec<Vec<u8>> = vec![Vec::new()];
    let mut entries = Vec::with_capacity(items.len());
    for item in items {
        let poster = match item.poster {
            Some(poster) => {
                parts.push(frame_bytes(&serde_json::json!({}), &poster)?);
                Some(parts.len() - 1)
            }
            None => None,
        };
        let mut chunks = Vec::new();
        for chunk in item.file.chunks(CHUNK_BYTES) {
            parts.push(frame_bytes(&serde_json::json!({}), chunk)?);
            chunks.push(parts.len() - 1);
        }
        if chunks.is_empty() {
            parts.push(frame_bytes(&serde_json::json!({}), &[])?);
            chunks.push(parts.len() - 1);
        }
        entries.push(ManifestItem {
            name: item.name,
            mime_type: item.mime_type,
            width: item.width,
            height: item.height,
            size: item.file.len() as i64,
            duration_ms: item.duration_ms,
            poster,
            parts: chunks,
        });
    }
    let manifest = LinkManifest {
        v: 2,
        title,
        items: entries,
    };
    parts[0] = frame_bytes(&manifest, &[])?;
    let total: i64 = parts.iter().map(|part| part.len() as i64 + PART_OVERHEAD_BYTES).sum();
    if total > MAX_LINK_BYTES {
        return Err(too_large());
    }
    Ok(parts)
}

/// The video rate (bits per second) that keeps a clip of `duration_ms` under `max_bytes` at `audio_bitrate`, capped at
/// `preferred`; None when it would fall under [`MIN_VIDEO_BITRATE`] (the clip is too long for a link).
pub fn video_bitrate_for(duration_ms: i64, max_bytes: i64, preferred: i64, audio_bitrate: i64) -> Option<i64> {
    if duration_ms <= 0 {
        return Some(preferred);
    }
    let seconds = duration_ms as f64 / 1000.0;
    // 8 % headroom for the container and rate-control overshoot.
    let total = (max_bytes as f64 * 8.0 * 0.92 / seconds) as i64;
    if total < MIN_VIDEO_BITRATE {
        return None;
    }
    Some(
        (total - audio_bitrate)
            .min(preferred)
            .max(MIN_VIDEO_BITRATE - audio_bitrate),
    )
}

/// `u32 big-endian header length | header JSON | file`: what gets encrypted.
pub fn frame_payload(header: &LinkHeader, file: &[u8]) -> Result<Vec<u8>, DomainError> {
    frame_bytes(header, file)
}

fn frame_bytes<T: Serialize>(header: &T, file: &[u8]) -> Result<Vec<u8>, DomainError> {
    let json = serde_json::to_vec(header).map_err(|error| DomainError::simple("internal_error", error.to_string()))?;
    let length = u32::try_from(json.len()).map_err(|_| DomainError::simple("internal_error", "Header too long"))?;
    let mut payload = Vec::with_capacity(4 + json.len() + file.len());
    payload.extend_from_slice(&length.to_be_bytes());
    payload.extend_from_slice(&json);
    payload.extend_from_slice(file);
    if payload.len() > MAX_PAYLOAD_BYTES {
        return Err(too_large());
    }
    Ok(payload)
}

/// `https://<site>/s/<id>#<key>`, or the English page for an English interface.
pub fn link_url(site: &str, id: &str, key: &str, english: bool) -> String {
    let prefix = if english { "/en/s/" } else { "/s/" };
    format!("{}{prefix}{id}#{key}", site.trim_end_matches('/'))
}

pub fn parse_ttl_days(value: Option<i64>) -> Result<u32, DomainError> {
    match value {
        None => Ok(TTL_DAYS[0]),
        Some(days) if TTL_DAYS.iter().any(|allowed| i64::from(*allowed) == days) => Ok(days as u32),
        Some(days) => {
            let mut details = Map::new();
            details.insert("ttl_days".to_string(), Value::from(days));
            details.insert(
                "allowed".to_string(),
                Value::from(TTL_DAYS.iter().map(|day| i64::from(*day)).collect::<Vec<_>>()),
            );
            Err(DomainError::validation_failed(
                "A link lasts 1 or 7 days",
                Some(details),
            ))
        }
    }
}

/// The image type of these first bytes, when it is one a browser shows.
pub fn sniff_showable(head: &[u8]) -> Option<&'static str> {
    if head.starts_with(&[0xFF, 0xD8, 0xFF]) {
        return Some("image/jpeg");
    }
    if head.starts_with(b"\x89PNG\r\n\x1a\n") {
        return Some("image/png");
    }
    if head.len() >= 12 && &head[..4] == b"RIFF" && &head[8..12] == b"WEBP" {
        return Some("image/webp");
    }
    if head.starts_with(b"GIF87a") || head.starts_with(b"GIF89a") {
        return Some("image/gif");
    }
    if head.len() >= 12 && &head[4..8] == b"ftyp" && matches!(&head[8..12], b"avif" | b"avis") {
        return Some("image/avif");
    }
    None
}

/// The photo's name with the extension of what actually goes out (`IMG_1.HEIC` in standard size → `IMG_1.jpg`).
pub fn outgoing_name(filename: &str, mime_type: &str) -> String {
    let extension = match mime_type {
        "image/jpeg" => "jpg",
        "image/png" => "png",
        "image/webp" => "webp",
        "image/gif" => "gif",
        "image/avif" => "avif",
        _ => return filename.to_string(),
    };
    let stem = match filename.rfind('.') {
        Some(dot) if dot > 0 => &filename[..dot],
        _ => filename,
    };
    let current = filename.rsplit_once('.').map(|(_, ext)| ext.to_ascii_lowercase());
    let same = matches!(
        (current.as_deref(), extension),
        (Some("jpg" | "jpeg"), "jpg")
            | (Some("png"), "png")
            | (Some("webp"), "webp")
            | (Some("gif"), "gif")
            | (Some("avif"), "avif")
    );
    if same {
        filename.to_string()
    } else {
        format!("{stem}.{extension}")
    }
}

/// Dimensions of the standard size: the original's, scaled to fit [`STANDARD_MAX_SIDE`].
pub fn standard_size(width: Option<i64>, height: Option<i64>) -> (Option<i64>, Option<i64>) {
    match (width, height) {
        (Some(width), Some(height)) if width > 0 && height > 0 => {
            let longest = width.max(height);
            if longest <= STANDARD_MAX_SIDE {
                return (Some(width), Some(height));
            }
            let scale = STANDARD_MAX_SIDE as f64 / longest as f64;
            (
                Some(((width as f64 * scale).round() as i64).max(1)),
                Some(((height as f64 * scale).round() as i64).max(1)),
            )
        }
        _ => (None, None),
    }
}

/// Keeps live links, newest first, at most [`MAX_KEPT_LINKS`].
pub fn prune(mut links: Vec<PublicLink>, now: DateTime<Utc>) -> Vec<PublicLink> {
    links.retain(|link| link.is_live(now));
    links.sort_by_key(|link| std::cmp::Reverse(link.created_at));
    links.truncate(MAX_KEPT_LINKS);
    links
}

pub fn too_large() -> DomainError {
    let mut details = Map::new();
    details.insert("max_bytes".to_string(), Value::from(MAX_PAYLOAD_BYTES as i64));
    DomainError::new(
        "public_link_too_large",
        "This photo is too large for a public link",
        details,
    )
}

pub fn not_a_photo(asset_id: &str) -> DomainError {
    let mut details = Map::new();
    details.insert("asset_id".to_string(), Value::from(asset_id));
    DomainError::new(
        "public_link_photos_only",
        "Only photos and videos can have a public link",
        details,
    )
}

pub fn video_too_long(asset_id: &str) -> DomainError {
    let mut details = Map::new();
    details.insert("asset_id".to_string(), Value::from(asset_id));
    details.insert("max_bytes".to_string(), Value::from(MAX_VIDEO_BYTES));
    DomainError::new(
        "public_link_video_too_long",
        "This video is too long for a public link",
        details,
    )
}

pub fn video_unsupported(asset_id: &str) -> DomainError {
    let mut details = Map::new();
    details.insert("asset_id".to_string(), Value::from(asset_id));
    DomainError::new(
        "public_link_video_unsupported",
        "This device cannot prepare this video for a public link",
        details,
    )
}

pub fn too_many_items(count: usize) -> DomainError {
    let mut details = Map::new();
    details.insert("count".to_string(), Value::from(count as i64));
    details.insert("max_items".to_string(), Value::from(MAX_ALBUM_ITEMS as i64));
    DomainError::new(
        "public_link_too_many_items",
        "An album link holds at most 50 photos and videos",
        details,
    )
}

pub fn original_not_showable(mime_type: &str) -> DomainError {
    let mut details = Map::new();
    details.insert("mime_type".to_string(), Value::from(mime_type));
    DomainError::new(
        "public_link_original_unsupported",
        "Browsers cannot show this format; use the standard size",
        details,
    )
}

pub fn link_not_found(id: &str) -> DomainError {
    let mut details = Map::new();
    details.insert("link_id".to_string(), Value::from(id));
    DomainError::new("public_link_not_found", "This device has no such public link", details)
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{Duration, TimeZone};

    #[test]
    fn the_payload_is_the_header_length_the_header_and_the_file() {
        let header = LinkHeader {
            v: 1,
            name: "playa.jpg".into(),
            mime_type: "image/jpeg".into(),
            width: Some(1600),
            height: None,
        };
        let payload = frame_payload(&header, b"JPEG").unwrap();
        let length = u32::from_be_bytes(payload[..4].try_into().unwrap()) as usize;
        let json: Value = serde_json::from_slice(&payload[4..4 + length]).unwrap();
        assert_eq!(
            json,
            serde_json::json!({"v": 1, "name": "playa.jpg", "type": "image/jpeg", "width": 1600})
        );
        assert_eq!(&payload[4 + length..], b"JPEG");
        assert_eq!(
            frame_payload(&header, &vec![0; MAX_PAYLOAD_BYTES]).unwrap_err().code,
            "public_link_too_large"
        );
    }

    #[test]
    fn links_point_at_the_page_in_the_interface_language() {
        assert_eq!(
            link_url("https://bento.example/", "Ab12Cd34Ef56Gh78", "KEY", false),
            "https://bento.example/s/Ab12Cd34Ef56Gh78#KEY"
        );
        assert_eq!(
            link_url("https://bento.example", "Ab12Cd34Ef56Gh78", "KEY", true),
            "https://bento.example/en/s/Ab12Cd34Ef56Gh78#KEY"
        );
    }

    #[test]
    fn a_link_lasts_one_or_seven_days() {
        assert_eq!(parse_ttl_days(None).unwrap(), 7);
        assert_eq!(parse_ttl_days(Some(1)).unwrap(), 1);
        assert_eq!(parse_ttl_days(Some(30)).unwrap_err().code, "validation_failed");
    }

    #[test]
    fn showable_types_are_recognised_from_their_first_bytes() {
        assert_eq!(sniff_showable(&[0xFF, 0xD8, 0xFF, 0xE0]), Some("image/jpeg"));
        assert_eq!(sniff_showable(b"\x89PNG\r\n\x1a\n...."), Some("image/png"));
        assert_eq!(sniff_showable(b"RIFF....WEBPVP8 "), Some("image/webp"));
        assert_eq!(sniff_showable(b"\0\0\0\x1cftypavif"), Some("image/avif"));
        assert_eq!(sniff_showable(b"\0\0\0\x18ftypheic"), None);
    }

    #[test]
    fn the_name_follows_what_goes_out() {
        assert_eq!(outgoing_name("IMG_1.HEIC", "image/jpeg"), "IMG_1.jpg");
        assert_eq!(outgoing_name("IMG_1.JPEG", "image/jpeg"), "IMG_1.JPEG");
        assert_eq!(outgoing_name("playa.jpg", "image/webp"), "playa.webp");
        assert_eq!(outgoing_name("sin-extension", "image/png"), "sin-extension.png");
    }

    #[test]
    fn the_standard_size_fits_1600_pixels() {
        assert_eq!(standard_size(Some(4000), Some(3000)), (Some(1600), Some(1200)));
        assert_eq!(standard_size(Some(900), Some(1200)), (Some(900), Some(1200)));
        assert_eq!(standard_size(None, Some(10)), (None, None));
    }

    #[test]
    fn pruning_keeps_live_links_newest_first() {
        let now = Utc.with_ymd_and_hms(2027, 1, 1, 0, 0, 0).unwrap();
        let link = |id: &str, created: i64, expires: i64| PublicLink {
            id: id.into(),
            asset_id: "asset_1".into(),
            kind: LinkKind::Photo,
            asset_ids: Vec::new(),
            album_id: None,
            filename: "a.jpg".into(),
            quality: LinkQuality::Standard,
            url: String::new(),
            delete_token: String::new(),
            size_bytes: 1,
            created_at: now + Duration::hours(created),
            expires_at: now + Duration::hours(expires),
        };
        let kept = prune(
            vec![link("old", -5, 10), link("gone", -50, -1), link("new", -1, 20)],
            now,
        );
        assert_eq!(kept.iter().map(|l| l.id.as_str()).collect::<Vec<_>>(), ["new", "old"]);
    }

    fn header_and_file(payload: &[u8]) -> (Value, Vec<u8>) {
        let length = u32::from_be_bytes(payload[..4].try_into().unwrap()) as usize;
        (
            serde_json::from_slice(&payload[4..4 + length]).unwrap(),
            payload[4 + length..].to_vec(),
        )
    }

    #[test]
    fn a_multipart_link_is_a_manifest_then_posters_and_chunks() {
        let video = OutgoingItem {
            name: "clip.mp4".into(),
            mime_type: "video/mp4".into(),
            width: Some(1280),
            height: Some(720),
            duration_ms: Some(83_000),
            file: vec![7; CHUNK_BYTES + 10],
            poster: Some(b"JPEG".to_vec()),
        };
        let photo = OutgoingItem {
            name: "a.jpg".into(),
            mime_type: "image/jpeg".into(),
            width: None,
            height: None,
            duration_ms: None,
            file: b"PHOTO".to_vec(),
            poster: None,
        };
        let parts = multipart_payloads(Some("Viaje".into()), vec![photo, video]).unwrap();
        assert_eq!(parts.len(), 5);
        let (manifest, rest) = header_and_file(&parts[0]);
        assert!(rest.is_empty());
        assert_eq!(
            manifest,
            serde_json::json!({"v": 2, "title": "Viaje", "items": [
                {"name": "a.jpg", "type": "image/jpeg", "size": 5, "parts": [1]},
                {"name": "clip.mp4", "type": "video/mp4", "width": 1280, "height": 720, "size": CHUNK_BYTES + 10,
                 "duration_ms": 83_000, "poster": 2, "parts": [3, 4]}
            ]})
        );
        assert_eq!(header_and_file(&parts[1]), (serde_json::json!({}), b"PHOTO".to_vec()));
        assert_eq!(header_and_file(&parts[2]).1, b"JPEG");
        assert_eq!(header_and_file(&parts[3]).1.len(), CHUNK_BYTES);
        assert_eq!(header_and_file(&parts[4]).1.len(), 10);
    }

    #[test]
    fn a_multipart_link_stays_under_the_server_limit() {
        let big = |name: &str| OutgoingItem {
            name: name.into(),
            mime_type: "video/mp4".into(),
            width: None,
            height: None,
            duration_ms: None,
            file: vec![0; MAX_VIDEO_BYTES as usize],
            poster: None,
        };
        assert!(multipart_payloads(None, vec![big("a"), big("b")]).is_ok());
        assert_eq!(
            multipart_payloads(None, vec![big("a"), big("b"), big("c")])
                .unwrap_err()
                .code,
            "public_link_too_large"
        );
    }

    #[test]
    fn long_videos_get_a_lower_rate_until_they_no_longer_fit() {
        // A minute fits at the playback rate.
        assert_eq!(
            video_bitrate_for(60_000, MAX_VIDEO_BYTES, 2_500_000, 128_000),
            Some(2_500_000)
        );
        // Ten minutes: about 1.1 Mbps of video.
        let ten = video_bitrate_for(600_000, MAX_VIDEO_BYTES, 2_500_000, 128_000).unwrap();
        assert!((1_000_000..1_200_000).contains(&ten), "{ten}");
        // Half an hour no longer fits 90 MiB at a watchable rate.
        assert_eq!(video_bitrate_for(1_800_000, MAX_VIDEO_BYTES, 2_500_000, 128_000), None);
    }
}
