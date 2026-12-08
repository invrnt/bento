//! Port of `bento/domain/thumbnail_pack.py`.
//!
//! Encrypted thumbnail pack (`BTP1`) container codec: pure domain logic, no IO.
//!
//! A pack bundles 1..512 micro-thumbnails (256 px WebP or JPEG) into one immutable binary blob that is then encrypted
//! with Bento's streaming AEAD v2 (`BNT2`) and uploaded as a single Telegram document. See
//! `docs/architecture/thumbnails.md` §3.1.
//!
//! Layout (big-endian): header `>4sBBHII` (magic, version, flags, entry count, index bytes, reserved), then per entry
//! `id_len u8 + id + >HHBBII` (width, height, format, reserved, offset, length), then the payloads.

use std::collections::HashSet;

use serde::{Deserialize, Serialize};

use crate::errors::DomainError;

pub const PACK_MAGIC: &[u8; 4] = b"BTP1";
pub const PACK_VERSION: u8 = 1;
/// `>4sBBHII`.
pub const HEADER_SIZE: i64 = 16;
/// `>HHBBII`: width u16, height u16, format u8, reserved u8, offset u32, length u32.
pub const ENTRY_FIXED_SIZE: i64 = 14;

pub const MAX_PACK_BYTES: i64 = 2 * 1024 * 1024;
pub const MAX_PACK_ENTRIES: i64 = 512;
pub const MAX_PACK_ENTRY_BYTES: i64 = 64 * 1024;
pub const MAX_ASSET_ID_BYTES: i64 = 64;

const INTEGRITY_WHAT: &str = "thumbnail_pack";

/// Python `IntEnum`: serialized as its integer value.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "u8", into = "u8")]
#[repr(u8)]
pub enum PackFormat {
    Webp = 1,
    Jpeg = 2,
}

impl PackFormat {
    pub const fn value(self) -> u8 {
        self as u8
    }

    pub fn from_value(value: u8) -> Option<Self> {
        match value {
            1 => Some(Self::Webp),
            2 => Some(Self::Jpeg),
            _ => None,
        }
    }

    pub const fn mime_type(self) -> &'static str {
        match self {
            Self::Webp => "image/webp",
            Self::Jpeg => "image/jpeg",
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Webp => "webp",
            Self::Jpeg => "jpeg",
        }
    }

    /// `webp` / `image/webp` (any case) is WebP; anything else, including nothing, is JPEG.
    pub fn from_label(value: Option<&str>) -> Self {
        match value.map(str::to_lowercase).as_deref() {
            Some("webp" | "image/webp") => Self::Webp,
            _ => Self::Jpeg,
        }
    }
}

impl From<PackFormat> for u8 {
    fn from(format: PackFormat) -> Self {
        format.value()
    }
}

impl TryFrom<u8> for PackFormat {
    type Error = String;

    fn try_from(value: u8) -> Result<Self, Self::Error> {
        Self::from_value(value).ok_or_else(|| format!("{value} is not a valid PackFormat"))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackEntryInput {
    pub asset_id: String,
    pub width: i64,
    pub height: i64,
    pub fmt: PackFormat,
    pub data: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PackIndexEntry {
    pub asset_id: String,
    pub width: i64,
    pub height: i64,
    pub fmt: PackFormat,
    pub offset: i64,
    pub length: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedPackIndex {
    pub entries: Vec<PackIndexEntry>,
    pub payload_offset: i64,
    pub total_bytes: i64,
}

pub fn sniff_pack_format(data: &[u8]) -> PackFormat {
    if data.len() >= 12 && &data[..4] == b"RIFF" && &data[8..12] == b"WEBP" {
        PackFormat::Webp
    } else {
        PackFormat::Jpeg
    }
}

/// Encode `entries` into a deterministic `BTP1` pack sorted ascending by `asset_id` UTF-8.
pub fn encode_pack(entries: &[PackEntryInput]) -> Result<Vec<u8>, DomainError> {
    if entries.is_empty() {
        return Err(DomainError::validation_failed(
            "Thumbnail pack requires at least one entry",
            None,
        ));
    }
    if entries.len() as i64 > MAX_PACK_ENTRIES {
        return Err(DomainError::validation_failed(
            "Too many thumbnail pack entries",
            crate::details! {"count" => entries.len(), "max" => MAX_PACK_ENTRIES},
        ));
    }

    // Rust `str` ordering is UTF-8 byte ordering; the sort is stable like Python's.
    let mut ordered: Vec<&PackEntryInput> = entries.iter().collect();
    ordered.sort_by(|a, b| a.asset_id.as_bytes().cmp(b.asset_id.as_bytes()));
    let mut seen: HashSet<&str> = HashSet::new();
    let mut index = Vec::new();
    let mut payload_size: usize = 0;

    for item in &ordered {
        let raw_id = item.asset_id.as_bytes();
        if raw_id.is_empty() || raw_id.len() as i64 > MAX_ASSET_ID_BYTES {
            return Err(DomainError::validation_failed(
                "Invalid asset_id in thumbnail pack",
                crate::details! {"asset_id" => item.asset_id.as_str()},
            ));
        }
        if !seen.insert(item.asset_id.as_str()) {
            return Err(DomainError::validation_failed(
                "Duplicate asset_id in thumbnail pack",
                crate::details! {"asset_id" => item.asset_id.as_str()},
            ));
        }
        let length = item.data.len();
        if length == 0 || length as i64 > MAX_PACK_ENTRY_BYTES {
            return Err(DomainError::validation_failed(
                "Invalid thumbnail entry size",
                crate::details! {"asset_id" => item.asset_id.as_str(), "size_bytes" => length},
            ));
        }
        let width = item.width.clamp(0, 65535) as u16;
        let height = item.height.clamp(0, 65535) as u16;
        index.push(raw_id.len() as u8);
        index.extend_from_slice(raw_id);
        index.extend_from_slice(&width.to_be_bytes());
        index.extend_from_slice(&height.to_be_bytes());
        index.push(item.fmt.value());
        index.push(0);
        // Offsets stay far below u32::MAX: at most 512 entries of 64 KiB.
        index.extend_from_slice(&(payload_size as u32).to_be_bytes());
        index.extend_from_slice(&(length as u32).to_be_bytes());
        payload_size += length;
    }

    let total_size = HEADER_SIZE + index.len() as i64 + payload_size as i64;
    if total_size > MAX_PACK_BYTES {
        return Err(DomainError::validation_failed(
            "Thumbnail pack exceeds size limit",
            crate::details! {"size_bytes" => total_size},
        ));
    }

    let mut pack = Vec::with_capacity(total_size as usize);
    pack.extend_from_slice(PACK_MAGIC);
    pack.push(PACK_VERSION);
    pack.push(0);
    pack.extend_from_slice(&(ordered.len() as u16).to_be_bytes());
    pack.extend_from_slice(&(index.len() as u32).to_be_bytes());
    pack.extend_from_slice(&0u32.to_be_bytes());
    pack.extend_from_slice(&index);
    for item in &ordered {
        pack.extend_from_slice(&item.data);
    }
    Ok(pack)
}

fn integrity() -> DomainError {
    DomainError::integrity(INTEGRITY_WHAT)
}

fn be_u16(data: &[u8], at: usize) -> u16 {
    u16::from_be_bytes([data[at], data[at + 1]])
}

fn be_u32(data: &[u8], at: usize) -> u32 {
    u32::from_be_bytes([data[at], data[at + 1], data[at + 2], data[at + 3]])
}

/// Parse and strictly validate a `BTP1` pack header and index (fail-closed with an integrity error).
pub fn decode_pack_index(data: &[u8]) -> Result<ParsedPackIndex, DomainError> {
    let total_bytes = data.len() as i64;
    if total_bytes < HEADER_SIZE || total_bytes > MAX_PACK_BYTES {
        return Err(integrity());
    }
    let (magic, version, flags) = (&data[..4], data[4], data[5]);
    let entry_count = i64::from(be_u16(data, 6));
    let index_bytes = i64::from(be_u32(data, 8));
    let reserved = be_u32(data, 12);
    if magic != PACK_MAGIC || version != PACK_VERSION || flags != 0 || reserved != 0 {
        return Err(integrity());
    }
    if !(1..=MAX_PACK_ENTRIES).contains(&entry_count) {
        return Err(integrity());
    }

    let payload_offset = HEADER_SIZE + index_bytes;
    if payload_offset > total_bytes {
        return Err(integrity());
    }
    let payload_size = total_bytes - payload_offset;

    let mut cursor = HEADER_SIZE;
    let mut seen_ids: HashSet<String> = HashSet::new();
    let mut ranges: Vec<(i64, i64)> = Vec::new();
    let mut entries: Vec<PackIndexEntry> = Vec::new();

    for _ in 0..entry_count {
        if cursor + 1 > payload_offset {
            return Err(integrity());
        }
        let id_len = i64::from(data[cursor as usize]);
        cursor += 1;
        if !(1..=MAX_ASSET_ID_BYTES).contains(&id_len) {
            return Err(integrity());
        }
        if cursor + id_len + ENTRY_FIXED_SIZE > payload_offset {
            return Err(integrity());
        }
        let start = cursor as usize;
        let asset_id = std::str::from_utf8(&data[start..start + id_len as usize])
            .map_err(|_| integrity())?
            .to_string();
        cursor += id_len;
        if !seen_ids.insert(asset_id.clone()) {
            return Err(integrity());
        }

        let at = cursor as usize;
        let width = i64::from(be_u16(data, at));
        let height = i64::from(be_u16(data, at + 2));
        let fmt_raw = data[at + 4];
        let entry_reserved = data[at + 5];
        let offset = i64::from(be_u32(data, at + 6));
        let length = i64::from(be_u32(data, at + 10));
        cursor += ENTRY_FIXED_SIZE;
        if entry_reserved != 0 || !(1..=MAX_PACK_ENTRY_BYTES).contains(&length) {
            return Err(integrity());
        }
        let fmt = PackFormat::from_value(fmt_raw).ok_or_else(integrity)?;
        if offset + length > payload_size {
            return Err(integrity());
        }
        ranges.push((offset, offset + length));
        entries.push(PackIndexEntry {
            asset_id,
            width,
            height,
            fmt,
            offset,
            length,
        });
    }

    if cursor != payload_offset {
        return Err(integrity());
    }

    // Verify byte ranges are non-overlapping.
    ranges.sort_unstable();
    let mut prev_end = 0;
    for (start, end) in ranges {
        if start < prev_end {
            return Err(integrity());
        }
        prev_end = end;
    }

    Ok(ParsedPackIndex {
        entries,
        payload_offset,
        total_bytes,
    })
}

pub fn extract_entry(pack_bytes: &[u8], entry: &PackIndexEntry, payload_offset: i64) -> Result<Vec<u8>, DomainError> {
    let start = payload_offset + entry.offset;
    let end = start + entry.length;
    if start < payload_offset || start < 0 || end < start || end > pack_bytes.len() as i64 {
        return Err(integrity());
    }
    Ok(pack_bytes[start as usize..end as usize].to_vec())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::errors::{INTEGRITY_FAILED, VALIDATION_FAILED};

    fn input(asset_id: &str, width: i64, height: i64, fmt: PackFormat, data: &[u8]) -> PackEntryInput {
        PackEntryInput {
            asset_id: asset_id.into(),
            width,
            height,
            fmt,
            data: data.to_vec(),
        }
    }

    fn record(width: u16, height: u16, fmt: u8, reserved: u8, offset: u32, length: u32) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(&width.to_be_bytes());
        out.extend_from_slice(&height.to_be_bytes());
        out.push(fmt);
        out.push(reserved);
        out.extend_from_slice(&offset.to_be_bytes());
        out.extend_from_slice(&length.to_be_bytes());
        out
    }

    fn header(magic: &[u8; 4], version: u8, flags: u8, count: u16, index_bytes: u32, reserved: u32) -> Vec<u8> {
        let mut out = magic.to_vec();
        out.push(version);
        out.push(flags);
        out.extend_from_slice(&count.to_be_bytes());
        out.extend_from_slice(&index_bytes.to_be_bytes());
        out.extend_from_slice(&reserved.to_be_bytes());
        out
    }

    #[test]
    fn pack_round_trip_sorts_entries_and_extracts_exact_bytes() {
        let webp_bytes: &[u8] = b"RIFF\x10\x00\x00\x00WEBPVP8 fake-webp-payload";
        let jpeg_bytes: &[u8] = b"\xff\xd8\xff\xe0fake-jpeg-payload";
        let raw = encode_pack(&[
            input("asset_b", 256, 192, sniff_pack_format(jpeg_bytes), jpeg_bytes),
            input("asset_a", 192, 256, sniff_pack_format(webp_bytes), webp_bytes),
        ])
        .unwrap();

        let parsed = decode_pack_index(&raw).unwrap();
        assert_eq!(parsed.total_bytes, raw.len() as i64);
        let shape: Vec<(&str, i64, i64, PackFormat)> = parsed
            .entries
            .iter()
            .map(|e| (e.asset_id.as_str(), e.width, e.height, e.fmt))
            .collect();
        assert_eq!(
            shape,
            vec![
                ("asset_a", 192, 256, PackFormat::Webp),
                ("asset_b", 256, 192, PackFormat::Jpeg)
            ]
        );
        assert_eq!(
            extract_entry(&raw, &parsed.entries[0], parsed.payload_offset).unwrap(),
            webp_bytes
        );
        assert_eq!(
            extract_entry(&raw, &parsed.entries[1], parsed.payload_offset).unwrap(),
            jpeg_bytes
        );
    }

    #[test]
    fn encoding_is_byte_exact() {
        let raw = encode_pack(&[input("a", 70_000, -3, PackFormat::Jpeg, b"xyz")]).unwrap();
        let mut expected = header(b"BTP1", 1, 0, 1, 16, 0);
        expected.push(1);
        expected.push(b'a');
        expected.extend(record(65535, 0, 2, 0, 0, 3));
        expected.extend_from_slice(b"xyz");
        assert_eq!(raw, expected);
    }

    #[test]
    fn encode_pack_rejects_empty_duplicates_and_bounds() {
        assert_eq!(encode_pack(&[]).unwrap_err().code, VALIDATION_FAILED);
        let duplicates = [
            input("asset_1", 10, 10, PackFormat::Webp, b"a"),
            input("asset_1", 10, 10, PackFormat::Webp, b"b"),
        ];
        assert_eq!(encode_pack(&duplicates).unwrap_err().code, VALIDATION_FAILED);
        let big = vec![b'x'; MAX_PACK_ENTRY_BYTES as usize + 1];
        assert_eq!(
            encode_pack(&[input("asset_1", 10, 10, PackFormat::Webp, &big)])
                .unwrap_err()
                .code,
            VALIDATION_FAILED
        );
        let many: Vec<PackEntryInput> = (0..=MAX_PACK_ENTRIES)
            .map(|i| input(&format!("asset_{i}"), 10, 10, PackFormat::Webp, b"x"))
            .collect();
        assert_eq!(encode_pack(&many).unwrap_err().code, VALIDATION_FAILED);
        let long_id = "a".repeat(MAX_ASSET_ID_BYTES as usize + 1);
        assert_eq!(
            encode_pack(&[input(&long_id, 1, 1, PackFormat::Webp, b"x")])
                .unwrap_err()
                .code,
            VALIDATION_FAILED
        );
    }

    #[test]
    fn decode_pack_rejects_corrupt_header_truncation_and_overlapping_slices() {
        let valid = encode_pack(&[input("asset_1", 256, 144, PackFormat::Webp, b"RIFF1234WEBP")]).unwrap();

        // Bad magic
        let mut bad_magic = b"NOPE".to_vec();
        bad_magic.extend_from_slice(&valid[4..]);
        assert_eq!(decode_pack_index(&bad_magic).unwrap_err().code, INTEGRITY_FAILED);
        // Truncated payload
        assert_eq!(
            decode_pack_index(&valid[..valid.len() - 1]).unwrap_err().code,
            INTEGRITY_FAILED
        );
        // Overlapping slices in crafted pack
        let mut idx = vec![1, b'a'];
        idx.extend(record(10, 10, 1, 0, 0, 5));
        idx.extend([1, b'b']);
        idx.extend(record(10, 10, 1, 0, 3, 5));
        let mut crafted = header(b"BTP1", 1, 0, 2, idx.len() as u32, 0);
        crafted.extend(&idx);
        crafted.extend_from_slice(b"01234567");
        assert_eq!(decode_pack_index(&crafted).unwrap_err().code, INTEGRITY_FAILED);
    }

    #[test]
    fn decode_rejects_unknown_format_and_bad_utf8() {
        let mut idx = vec![1, b'a'];
        idx.extend(record(1, 1, 9, 0, 0, 1));
        let mut crafted = header(b"BTP1", 1, 0, 1, idx.len() as u32, 0);
        crafted.extend(&idx);
        crafted.push(b'x');
        assert_eq!(decode_pack_index(&crafted).unwrap_err().code, INTEGRITY_FAILED);

        let mut idx = vec![1, 0xff];
        idx.extend(record(1, 1, 1, 0, 0, 1));
        let mut crafted = header(b"BTP1", 1, 0, 1, idx.len() as u32, 0);
        crafted.extend(&idx);
        crafted.push(b'x');
        assert_eq!(decode_pack_index(&crafted).unwrap_err().code, INTEGRITY_FAILED);
    }

    #[test]
    fn extract_rejects_out_of_range_entries() {
        let raw = encode_pack(&[input("a", 1, 1, PackFormat::Webp, b"xyz")]).unwrap();
        let parsed = decode_pack_index(&raw).unwrap();
        let entry = PackIndexEntry {
            length: 10,
            ..parsed.entries[0].clone()
        };
        assert_eq!(
            extract_entry(&raw, &entry, parsed.payload_offset).unwrap_err().code,
            INTEGRITY_FAILED
        );
    }

    #[test]
    fn format_labels() {
        assert_eq!(PackFormat::from_label(Some("WEBP")), PackFormat::Webp);
        assert_eq!(PackFormat::from_label(Some("image/webp")), PackFormat::Webp);
        assert_eq!(PackFormat::from_label(Some("png")), PackFormat::Jpeg);
        assert_eq!(PackFormat::from_label(None), PackFormat::Jpeg);
        assert_eq!(PackFormat::Webp.mime_type(), "image/webp");
        assert_eq!(PackFormat::Jpeg.label(), "jpeg");
        assert_eq!(serde_json::to_string(&PackFormat::Jpeg).unwrap(), "2");
    }
}
