//! Port of `bento/adapters/media/xmp.py`: XMP packet reading and Motion Photo / panorama detection.
//!
//! Motion Photos keep one file: a still image followed by an MP4. Google writes the layout in XMP
//! (`GCamera:MotionPhoto` + a `Container:Directory` whose last item carries the video `Item:Length`, or the older
//! `GCamera:MicroVideo` + `GCamera:MicroVideoOffset`, the video length counted from the end of the file); Samsung
//! appends a `MotionPhoto_Data` marker right before the MP4. Bento only measures the trailing video
//! (`motion_video_bytes`); the original stays untouched.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

use bento_domain::file_io::IO_CHUNK_BYTES;
use once_cell::sync::Lazy;
use regex::Regex;

pub const XMP_SCAN_BYTES: usize = 512 * 1024;
pub const SAMSUNG_MARKER: &[u8] = b"MotionPhoto_Data";
pub const SAMSUNG_SCAN_MAX_BYTES: i64 = 256 * 1024 * 1024;

const XMP_START: &[u8] = b"<x:xmpmeta";
const XMP_END: &[u8] = b"</x:xmpmeta>";
static ITEM: Lazy<Regex> = Lazy::new(|| Regex::new(r"(?s)<Container:Item\b([^>]*)>").expect("valid regex"));

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct XmpFacts {
    pub motion_photo: bool,
    pub motion_video_bytes: Option<i64>,
    pub panorama: bool,
}

/// Position of `needle` in `haystack` at or after `from`.
pub(crate) fn find_bytes(haystack: &[u8], needle: &[u8], from: usize) -> Option<usize> {
    if needle.is_empty() || from > haystack.len() || haystack.len() - from < needle.len() {
        return None;
    }
    haystack[from..]
        .windows(needle.len())
        .position(|window| window == needle)
        .map(|index| index + from)
}

/// The first `x:xmpmeta` packet found in `head` (JPEG APP1, HEIF `mime` item, PNG iTXt), as text.
pub fn read_xmp_packet(head: &[u8]) -> Option<String> {
    let start = find_bytes(head, XMP_START, 0)?;
    let end = find_bytes(head, XMP_END, start)?;
    Some(String::from_utf8_lossy(&head[start..end + XMP_END.len()]).into_owned())
}

/// `prefix:Name` as an attribute (`Name="v"`) or a simple element (`<Name>v</Name>`).
pub fn xmp_value(xmp: &str, name: &str) -> Option<String> {
    let escaped = regex::escape(name);
    let attribute = Regex::new(&format!(r#"\b{escaped}\s*=\s*["']([^"']*)["']"#)).ok()?;
    if let Some(captures) = attribute.captures(xmp) {
        return Some(captures[1].trim().to_string());
    }
    let element = Regex::new(&format!(r"<{escaped}>([^<]*)</{escaped}>")).ok()?;
    element.captures(xmp).map(|captures| captures[1].trim().to_string())
}

/// Motion Photo layout and panorama flag from the XMP text; lengths are checked against `file_size`.
pub fn parse_xmp_facts(xmp: Option<&str>, file_size: i64) -> XmpFacts {
    let Some(xmp) = xmp.filter(|text| !text.is_empty()) else {
        return XmpFacts::default();
    };
    let lower = |name: &str| xmp_value(xmp, name).unwrap_or_default().to_lowercase();
    let panorama = lower("GPano:ProjectionType") == "equirectangular" || lower("GPano:UsePanoramaViewer") == "true";
    let motion_flag = truthy(xmp_value(xmp, "GCamera:MotionPhoto").as_deref())
        || truthy(xmp_value(xmp, "Camera:MotionPhoto").as_deref());
    let micro_flag = truthy(xmp_value(xmp, "GCamera:MicroVideo").as_deref());
    let mut length = None;
    if motion_flag {
        length = directory_video_length(xmp);
    }
    if length.is_none() && micro_flag {
        length = positive_int(xmp_value(xmp, "GCamera:MicroVideoOffset").as_deref());
    }
    if let Some(value) = length {
        if !(0 < value && value < file_size) {
            length = None;
        }
    }
    XmpFacts {
        motion_photo: motion_flag || micro_flag,
        motion_video_bytes: length,
        panorama,
    }
}

/// Length of the trailing MP4 of a Motion Photo, or `None` when the file is not one.
pub fn detect_motion_photo(path: &Path, file_size: i64, xmp: Option<&str>) -> Option<i64> {
    let facts = parse_xmp_facts(xmp, file_size);
    if let Some(length) = facts.motion_video_bytes {
        if starts_mp4(path, file_size - length) {
            return Some(length);
        }
    }
    samsung_motion_video_bytes(path, file_size)
}

/// Bytes after Samsung's `MotionPhoto_Data` marker when an MP4 follows it.
pub fn samsung_motion_video_bytes(path: &Path, file_size: i64) -> Option<i64> {
    if file_size > SAMSUNG_SCAN_MAX_BYTES {
        return None;
    }
    let overlap = SAMSUNG_MARKER.len() - 1;
    let mut offset: i64 = 0;
    let mut tail: Vec<u8> = Vec::new();
    let mut candidates: Vec<i64> = Vec::new();
    let mut handle = File::open(path).ok()?;
    let chunk_bytes = IO_CHUNK_BYTES as usize;
    while candidates.len() < 8 {
        let chunk = super::read_up_to(&mut handle, chunk_bytes).ok()?;
        if chunk.is_empty() {
            break;
        }
        let mut window = std::mem::take(&mut tail);
        window.extend_from_slice(&chunk);
        let tail_len = (window.len() - chunk.len()) as i64;
        let mut index = find_bytes(&window, SAMSUNG_MARKER, 0);
        while let Some(found) = index {
            if candidates.len() >= 8 {
                break;
            }
            candidates.push(offset - tail_len + found as i64);
            index = find_bytes(&window, SAMSUNG_MARKER, found + 1);
        }
        tail = window[window.len().saturating_sub(overlap)..].to_vec();
        offset += chunk.len() as i64;
    }
    for found in candidates {
        let video_start = found + SAMSUNG_MARKER.len() as i64;
        if file_size - video_start > 0 && starts_mp4(path, video_start) {
            return Some(file_size - video_start);
        }
    }
    None
}

fn directory_video_length(xmp: &str) -> Option<i64> {
    for captures in ITEM.captures_iter(xmp) {
        let attributes = &captures[1];
        let semantic = xmp_value(attributes, "Item:Semantic").unwrap_or_default();
        let mime = xmp_value(attributes, "Item:Mime").unwrap_or_default();
        if semantic == "MotionPhoto" || mime.starts_with("video/") {
            if let Some(length) = positive_int(xmp_value(attributes, "Item:Length").as_deref()) {
                return Some(length);
            }
        }
    }
    None
}

fn starts_mp4(path: &Path, start: i64) -> bool {
    if start <= 0 {
        return false;
    }
    let read = || -> std::io::Result<Vec<u8>> {
        let mut handle = File::open(path)?;
        handle.seek(SeekFrom::Start(start as u64))?;
        super::read_up_to(&mut handle, 8)
    };
    match read() {
        Ok(stored) => stored.len() == 8 && &stored[4..8] == b"ftyp",
        Err(_) => false,
    }
}

fn truthy(value: Option<&str>) -> bool {
    value.is_some_and(|text| matches!(text.trim().to_lowercase().as_str(), "1" | "true"))
}

fn positive_int(value: Option<&str>) -> Option<i64> {
    let number: i64 = value?.trim().parse().ok()?;
    (number > 0).then_some(number)
}

#[cfg(test)]
mod tests {
    use super::*;

    const FAKE_MP4: &[u8] = b"\x00\x00\x00\x18ftypmp42\x00\x00\x00\x00mp42isomfake-video-payload";

    fn temp_file(name: &str, content: &[u8]) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("bento-xmp-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(name);
        std::fs::write(&path, content).unwrap();
        path
    }

    fn google_motion_xmp(video_length: usize) -> String {
        format!(
            "<x:xmpmeta xmlns:x=\"adobe:ns:meta/\"><rdf:Description GCamera:MotionPhoto=\"1\">\
             <Container:Directory><rdf:Seq>\
             <rdf:li><Container:Item Item:Semantic=\"Primary\" Item:Mime=\"image/jpeg\"/></rdf:li>\
             <rdf:li><Container:Item Item:Semantic=\"MotionPhoto\" Item:Mime=\"video/mp4\" Item:Length=\"{video_length}\"/></rdf:li>\
             </rdf:Seq></Container:Directory></rdf:Description></x:xmpmeta>"
        )
    }

    #[test]
    fn xmp_value_reads_attributes_and_elements() {
        let xmp =
            "<x:xmpmeta GPano:ProjectionType='equirectangular'><GCamera:MicroVideo>1</GCamera:MicroVideo></x:xmpmeta>";
        assert_eq!(
            xmp_value(xmp, "GPano:ProjectionType").as_deref(),
            Some("equirectangular")
        );
        assert_eq!(xmp_value(xmp, "GCamera:MicroVideo").as_deref(), Some("1"));
        assert_eq!(xmp_value(xmp, "Missing:Name"), None);
        assert!(parse_xmp_facts(Some(xmp), 100).panorama);
    }

    #[test]
    fn read_xmp_packet_finds_the_first_packet() {
        let head = b"junk<x:xmpmeta a=\"1\">body</x:xmpmeta>tail";
        assert_eq!(
            read_xmp_packet(head).as_deref(),
            Some("<x:xmpmeta a=\"1\">body</x:xmpmeta>")
        );
        assert_eq!(read_xmp_packet(b"<x:xmpmeta unterminated"), None);
    }

    #[test]
    fn google_container_layout_is_measured() {
        let mut content = b"\xff\xd8\xff".to_vec();
        content.extend_from_slice(google_motion_xmp(FAKE_MP4.len()).as_bytes());
        content.extend_from_slice(b"\xff\xd9");
        content.extend_from_slice(FAKE_MP4);
        let path = temp_file("PXL.MP.jpg", &content);
        let xmp = read_xmp_packet(&content);
        let size = content.len() as i64;
        assert_eq!(
            detect_motion_photo(&path, size, xmp.as_deref()),
            Some(FAKE_MP4.len() as i64)
        );
    }

    #[test]
    fn xmp_motion_claim_without_a_trailing_mp4_is_ignored() {
        let mut content = b"\xff\xd8\xff".to_vec();
        content.extend_from_slice(google_motion_xmp(40).as_bytes());
        content.extend_from_slice(&[b'x'; 80]);
        let path = temp_file("fake.jpg", &content);
        let xmp = read_xmp_packet(&content);
        assert_eq!(detect_motion_photo(&path, content.len() as i64, xmp.as_deref()), None);
    }

    #[test]
    fn samsung_marker_layout_is_measured() {
        let mut content = b"\xff\xd8\xffstill-image\xff\xd9".to_vec();
        content.extend_from_slice(SAMSUNG_MARKER);
        let start = content.len();
        content.extend_from_slice(FAKE_MP4);
        let path = temp_file("samsung.jpg", &content);
        let size = content.len() as i64;
        assert_eq!(detect_motion_photo(&path, size, None), Some(size - start as i64));
    }
}
