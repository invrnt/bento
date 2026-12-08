//! Port of `bento/domain/drive_paths.py`: drive paths, pure parsing, normalization, and canonical formatting
//! (`api/cli-endpoints.md`).
//!
//! Folder and asset names are not unique among siblings and are stored as typed, so names are compared
//! after NFC normalization of both sides. A name containing `/` is rendered as `\/` (display only;
//! such items are addressed by `id:` references).

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use unicode_normalization::UnicodeNormalization;

use crate::errors::DomainError;

pub const MAX_PATH_LENGTH: usize = 4096;
pub const MAX_PATH_SEGMENTS: usize = 64;
pub const MAX_AMBIGUOUS_CANDIDATES: usize = 20;
pub const ID_REF_PREFIX: &str = "id:";
pub const ROOT_PATH: &str = "/";

pub const PATH_NOT_FOUND: &str = "path_not_found";
pub const PATH_AMBIGUOUS: &str = "path_ambiguous";

crate::str_enum! {
    pub enum DriveNodeKind {
        Root = "root",
        Folder = "folder",
        Asset = "asset",
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct DrivePath {
    pub segments: Vec<String>,
    pub must_be_folder: bool,
}

impl DrivePath {
    pub fn new(segments: Vec<String>) -> Self {
        Self {
            segments,
            must_be_folder: false,
        }
    }

    pub fn is_root(&self) -> bool {
        self.segments.is_empty()
    }

    pub fn canonical(&self) -> String {
        format_drive_path(&self.segments)
    }

    pub fn prefix(&self, length: usize) -> String {
        format_drive_path(&self.segments[..length.min(self.segments.len())])
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct DriveIdRef {
    pub id: String,
}

/// Python `DriveRef = DrivePath | DriveIdRef`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum DriveRef {
    Path(DrivePath),
    Id(DriveIdRef),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PathCandidate {
    pub id: String,
    pub kind: DriveNodeKind,
    pub path: String,
    pub created_at: DateTime<Utc>,
}

impl PathCandidate {
    pub fn as_details(&self) -> Map<String, Value> {
        crate::details! {
            "id" => self.id,
            "kind" => self.kind.as_str(),
            "path" => self.path,
            "created_at" => isoformat(&self.created_at),
        }
    }
}

impl DomainError {
    /// Python `PathNotFoundError(path, missing_from)`.
    pub fn path_not_found(path: impl Into<String>, missing_from: i64) -> Self {
        DomainError::new(
            PATH_NOT_FOUND,
            "Path not found",
            crate::details! {"path" => path.into(), "missing_from" => missing_from},
        )
    }

    /// Python `PathAmbiguousError(path, candidates)`: the oldest [`MAX_AMBIGUOUS_CANDIDATES`] candidates.
    pub fn path_ambiguous(path: impl Into<String>, candidates: impl IntoIterator<Item = PathCandidate>) -> Self {
        let mut ordered: Vec<PathCandidate> = candidates.into_iter().collect();
        ordered.sort_by(|a, b| (a.created_at, &a.id).cmp(&(b.created_at, &b.id)));
        ordered.truncate(MAX_AMBIGUOUS_CANDIDATES);
        let listed: Vec<Value> = ordered
            .iter()
            .map(|candidate| Value::Object(candidate.as_details()))
            .collect();
        DomainError::new(
            PATH_AMBIGUOUS,
            "Path matches more than one item",
            crate::details! {"path" => path.into(), "candidates" => listed},
        )
    }
}

/// Python `datetime.isoformat()` of an aware UTC datetime: `2026-01-01T00:00:00+00:00`, with microseconds only
/// when they are not zero.
pub(crate) fn isoformat(value: &DateTime<Utc>) -> String {
    let micros = value.timestamp_subsec_micros();
    let base = value.format("%Y-%m-%dT%H:%M:%S").to_string();
    if micros == 0 {
        format!("{base}+00:00")
    } else {
        format!("{base}.{micros:06}+00:00")
    }
}

pub fn normalize_name(name: &str) -> String {
    name.nfc().collect()
}

pub fn escape_segment(name: &str) -> String {
    normalize_name(name).replace('/', "\\/")
}

pub fn format_drive_path<I, S>(names: I) -> String
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let escaped: Vec<String> = names.into_iter().map(|name| escape_segment(name.as_ref())).collect();
    format!("{ROOT_PATH}{}", escaped.join("/"))
}

pub fn parse_drive_path(text: &str) -> Result<DrivePath, DomainError> {
    if text.chars().count() > MAX_PATH_LENGTH {
        return Err(invalid("too_long"));
    }
    let mut body = text.strip_prefix('/').unwrap_or(text);
    if body.is_empty() {
        return Ok(DrivePath::default());
    }
    let must_be_folder = body.ends_with('/');
    if must_be_folder {
        body = &body[..body.len() - 1];
    }
    let raw_segments: Vec<&str> = body.split('/').collect();
    if raw_segments.len() > MAX_PATH_SEGMENTS {
        return Err(invalid("too_long"));
    }
    let mut segments = Vec::with_capacity(raw_segments.len());
    for raw in raw_segments {
        if raw.is_empty() {
            return Err(invalid("empty_segment"));
        }
        if raw == "." || raw == ".." {
            return Err(invalid("dot_segment"));
        }
        segments.push(normalize_name(raw));
    }
    Ok(DrivePath {
        segments,
        must_be_folder,
    })
}

pub fn parse_drive_ref(text: &str) -> Result<DriveRef, DomainError> {
    if let Some(rest) = text.strip_prefix(ID_REF_PREFIX) {
        let item_id = rest.trim();
        if item_id.is_empty() {
            return Err(invalid("empty_segment"));
        }
        if item_id.chars().count() > MAX_PATH_LENGTH {
            return Err(invalid("too_long"));
        }
        return Ok(DriveRef::Id(DriveIdRef {
            id: item_id.to_string(),
        }));
    }
    parse_drive_path(text).map(DriveRef::Path)
}

/// `segment` is already NFC (from `parse_drive_path`).
pub fn name_matches(stored_name: &str, segment: &str) -> bool {
    normalize_name(stored_name) == segment
}

pub fn sort_key(name: &str, item_id: &str) -> (String, String) {
    (casefold(&normalize_name(name)), item_id.to_string())
}

fn invalid(reason: &str) -> DomainError {
    DomainError::validation_failed("Invalid drive path", crate::details! {"reason" => reason})
}

/// Python `str.casefold()`: lowercase plus the full case foldings that differ from lowercasing
/// (`ß` → `ss`, final sigma, ligatures, Greek symbol variants).
pub fn casefold(text: &str) -> String {
    let mut folded = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            'ß' | 'ẞ' => folded.push_str("ss"),
            'ς' => folded.push('σ'),
            'ſ' => folded.push('s'),
            'ϐ' => folded.push('β'),
            'ϑ' => folded.push('θ'),
            'ϕ' => folded.push('φ'),
            'ϖ' => folded.push('π'),
            'ϰ' => folded.push('κ'),
            'ϱ' => folded.push('ρ'),
            'ϵ' => folded.push('ε'),
            'ẛ' => folded.push('ṡ'),
            '\u{0345}' | 'ι' => folded.push('ι'),
            'ŉ' => folded.push_str("ʼn"),
            'ﬀ' => folded.push_str("ff"),
            'ﬁ' => folded.push_str("fi"),
            'ﬂ' => folded.push_str("fl"),
            'ﬃ' => folded.push_str("ffi"),
            'ﬄ' => folded.push_str("ffl"),
            'ﬅ' | 'ﬆ' => folded.push_str("st"),
            'և' => folded.push_str("եւ"),
            'ẚ' => folded.push_str("aʾ"),
            _ => folded.extend(c.to_lowercase()),
        }
    }
    folded
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{Duration, TimeZone};
    use serde_json::json;

    fn nfd_e() -> String {
        "é".nfd().collect()
    }

    fn segs(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn root() {
        for text in ["", "/"] {
            let path = parse_drive_path(text).unwrap();
            assert_eq!(path, DrivePath::default());
            assert!(path.is_root() && !path.must_be_folder && path.canonical() == "/");
        }
    }

    #[test]
    fn segments_leading_and_trailing_slash() {
        assert_eq!(
            parse_drive_path("/A/B/file.pdf").unwrap(),
            DrivePath::new(segs(&["A", "B", "file.pdf"]))
        );
        assert_eq!(parse_drive_path("A/B").unwrap(), DrivePath::new(segs(&["A", "B"])));
        let folder = parse_drive_path("/A/B/").unwrap();
        assert_eq!(
            folder,
            DrivePath {
                segments: segs(&["A", "B"]),
                must_be_folder: true
            }
        );
        assert_eq!(folder.canonical(), "/A/B");
        assert_eq!(folder.prefix(1), "/A");
    }

    #[test]
    fn segments_are_nfc_normalized() {
        let path = parse_drive_path(&format!("/Caf{}", nfd_e())).unwrap();
        assert_eq!(path.segments, segs(&["Café"]));
        assert!(name_matches(&format!("Caf{}", nfd_e()), &path.segments[0]));
        assert!(name_matches("Café", &path.segments[0]));
        assert!(!name_matches("cafe", &path.segments[0]));
        assert!(!name_matches(&"café".to_uppercase(), &path.segments[0]));
    }

    #[test]
    fn invalid_paths() {
        let long = format!("/{}", "a".repeat(MAX_PATH_LENGTH));
        let many = vec!["a"; MAX_PATH_SEGMENTS + 1].join("/");
        let cases = [
            ("//", "empty_segment"),
            ("/A//B", "empty_segment"),
            ("//A", "empty_segment"),
            ("/A//", "empty_segment"),
            ("/A/./B", "dot_segment"),
            ("/A/..", "dot_segment"),
            ("..", "dot_segment"),
            (long.as_str(), "too_long"),
            (many.as_str(), "too_long"),
        ];
        for (text, reason) in cases {
            let error = parse_drive_path(text).unwrap_err();
            assert_eq!(error.code, "validation_failed");
            assert_eq!(Value::Object(error.details), json!({"reason": reason}), "{text}");
        }
    }

    #[test]
    fn limits_are_inclusive() {
        let many = vec!["a"; MAX_PATH_SEGMENTS].join("/");
        assert_eq!(parse_drive_path(&many).unwrap().segments.len(), MAX_PATH_SEGMENTS);
        let long = "a".repeat(MAX_PATH_LENGTH);
        assert_eq!(parse_drive_path(&long).unwrap().segments, vec![long.clone()]);
    }

    #[test]
    fn id_refs() {
        assert_eq!(
            parse_drive_ref("id:folder_1").unwrap(),
            DriveRef::Id(DriveIdRef { id: "folder_1".into() })
        );
        assert_eq!(
            parse_drive_ref("/id:folder_1").unwrap(),
            DriveRef::Path(DrivePath::new(segs(&["id:folder_1"])))
        );
        assert_eq!(
            parse_drive_ref("/A").unwrap(),
            DriveRef::Path(DrivePath::new(segs(&["A"])))
        );
        assert!(parse_drive_ref("id:").is_err());
    }

    #[test]
    fn canonical_format_escapes_slashes_and_normalizes() {
        assert_eq!(format_drive_path(Vec::<String>::new()), "/");
        assert_eq!(
            format_drive_path(["A".to_string(), "a/b".into(), format!("Caf{}", nfd_e())]),
            "/A/a\\/b/Café"
        );
    }

    #[test]
    fn errors_carry_contract_details() {
        let missing = DomainError::path_not_found("/A/B", 1);
        assert_eq!(missing.code, "path_not_found");
        assert_eq!(
            Value::Object(missing.details),
            json!({"path": "/A/B", "missing_from": 1})
        );

        let base = Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).unwrap();
        let candidates: Vec<PathCandidate> = (0..MAX_AMBIGUOUS_CANDIDATES + 5)
            .map(|index| PathCandidate {
                id: format!("folder_{index:02}"),
                kind: DriveNodeKind::Folder,
                path: "/A".into(),
                created_at: base - Duration::minutes(index as i64),
            })
            .collect();
        let ambiguous = DomainError::path_ambiguous("/A/x", candidates);
        assert_eq!(ambiguous.code, "path_ambiguous");
        let listed = ambiguous.details["candidates"].as_array().unwrap();
        assert_eq!(listed.len(), MAX_AMBIGUOUS_CANDIDATES);
        assert_eq!(listed[0]["id"], format!("folder_{:02}", MAX_AMBIGUOUS_CANDIDATES + 4));
        assert_eq!(listed[0]["kind"], "folder");
        assert_eq!(listed[0]["path"], "/A");
        assert!(listed[0]["created_at"].as_str().unwrap().starts_with("2025-12-31"));
    }

    #[test]
    fn isoformat_matches_python() {
        let at = Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).unwrap();
        assert_eq!(isoformat(&at), "2026-01-01T00:00:00+00:00");
        let at = at + Duration::microseconds(5);
        assert_eq!(isoformat(&at), "2026-01-01T00:00:00.000005+00:00");
    }

    #[test]
    fn casefold_handles_special_cases() {
        assert_eq!(casefold("Straße"), "strasse");
        assert_eq!(casefold("ΣΑΣ"), casefold("σας"));
        assert_eq!(sort_key("B", "x"), ("b".to_string(), "x".to_string()));
    }
}
