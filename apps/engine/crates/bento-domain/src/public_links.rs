//! Public links: one photo anyone can open at `https://<site>/s/<id>#<key>`, with no Bento or Telegram account.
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
    pub asset_id: String,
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

/// `u32 big-endian header length | header JSON | file`: what gets encrypted.
pub fn frame_payload(header: &LinkHeader, file: &[u8]) -> Result<Vec<u8>, DomainError> {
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
    DomainError::new("public_link_photos_only", "Only photos can have a public link", details)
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
}
