//! WebDAV paths: request path → location in the library, names as WebDAV shows them, and `href` encoding.
//!
//! The tree is `/Files/...` (the Drive) and `/Photos/<year>/<month>/...` (the photo timeline by capture date).
//! Drive names are not unique among siblings and may contain `/`, which a WebDAV collection cannot show, so every
//! listing goes through [`unique_names`]: the same listing always gives the same names, and a request path is
//! resolved by matching its segments against those names (after NFC normalization of both sides).

use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, percent_decode_str, utf8_percent_encode};
use unicode_normalization::UnicodeNormalization;

pub const FILES: &str = "Files";
pub const PHOTOS: &str = "Photos";
pub const MAX_SEGMENTS: usize = 64;

/// Bytes kept as they are in an `href`: RFC 3986 unreserved characters. Everything else is percent-encoded.
const HREF: &AsciiSet = &NON_ALPHANUMERIC.remove(b'-').remove(b'.').remove(b'_').remove(b'~');

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PathError {
    /// Not valid UTF-8 once decoded, a `.`/`..` segment, a control character, or too deep.
    Invalid,
}

/// Where a request path points.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Location {
    Root,
    /// Segments below `/Files` (empty: the Drive root).
    Files(Vec<String>),
    PhotosRoot,
    PhotosYear(i32),
    PhotosMonth(i32, u32),
    PhotosItem(i32, u32, String),
    /// A path that cannot exist (for example `/Other`).
    Missing,
}

/// The decoded, NFC-normalized segments of a request path. Empty segments (`//`, trailing `/`) are skipped.
pub fn segments(raw_path: &str) -> Result<Vec<String>, PathError> {
    let mut out = Vec::new();
    for raw in raw_path.split('/') {
        if raw.is_empty() {
            continue;
        }
        let decoded = percent_decode_str(raw).decode_utf8().map_err(|_| PathError::Invalid)?;
        if decoded == "." || decoded == ".." || decoded.chars().any(char::is_control) {
            return Err(PathError::Invalid);
        }
        out.push(decoded.nfc().collect());
        if out.len() > MAX_SEGMENTS {
            return Err(PathError::Invalid);
        }
    }
    Ok(out)
}

/// The location of already decoded segments.
pub fn locate(segments: &[String]) -> Location {
    let Some((first, rest)) = segments.split_first() else {
        return Location::Root;
    };
    match first.as_str() {
        FILES => Location::Files(rest.to_vec()),
        PHOTOS => match rest {
            [] => Location::PhotosRoot,
            [year] => year_of(year).map_or(Location::Missing, Location::PhotosYear),
            [year, month] => match (year_of(year), month_of(month)) {
                (Some(year), Some(month)) => Location::PhotosMonth(year, month),
                _ => Location::Missing,
            },
            [year, month, name] => match (year_of(year), month_of(month)) {
                (Some(year), Some(month)) => Location::PhotosItem(year, month, name.clone()),
                _ => Location::Missing,
            },
            _ => Location::Missing,
        },
        _ => Location::Missing,
    }
}

fn year_of(text: &str) -> Option<i32> {
    (text.len() == 4 && text.chars().all(|c| c.is_ascii_digit()))
        .then(|| text.parse().ok())
        .flatten()
}

fn month_of(text: &str) -> Option<u32> {
    (text.len() == 2 && text.chars().all(|c| c.is_ascii_digit()))
        .then(|| text.parse().ok())
        .flatten()
        .filter(|month| (1..=12).contains(month))
}

/// `YYYY-MM` (the timeline index) → (year, month).
pub fn parse_month(text: &str) -> Option<(i32, u32)> {
    let (year, month) = text.split_once('-')?;
    Some((year_of(year)?, month_of(month)?))
}

/// A name a WebDAV client can show: no `/`, `\` or control characters, never empty, `.` or `..`.
pub fn safe_name(name: &str, fallback: &str) -> String {
    let cleaned: String = name
        .nfc()
        .map(|c| {
            if c == '/' || c == '\\' || c.is_control() {
                '_'
            } else {
                c
            }
        })
        .collect();
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        return fallback.to_owned();
    }
    if trimmed == "." || trimmed == ".." {
        return format!("_{trimmed}");
    }
    cleaned
}

/// The WebDAV names of one listing, in order: [`safe_name`], then ` (2)`, ` (3)`… before the extension for every
/// name already taken (compared without case, since Windows and macOS clients are case-insensitive).
/// `items` are `(name, fallback)` pairs, the fallback being used for empty names (an id).
pub fn unique_names(items: &[(String, String)]) -> Vec<String> {
    let mut taken = std::collections::HashSet::new();
    let mut out = Vec::with_capacity(items.len());
    for (name, fallback) in items {
        let base = safe_name(name, fallback);
        let mut candidate = base.clone();
        let mut counter = 2;
        while !taken.insert(candidate.to_lowercase()) {
            candidate = numbered(&base, counter);
            counter += 1;
        }
        out.push(candidate);
    }
    out
}

fn numbered(name: &str, counter: usize) -> String {
    match name.rfind('.').filter(|&dot| dot > 0) {
        Some(dot) => format!("{} ({counter}){}", &name[..dot], &name[dot..]),
        None => format!("{name} ({counter})"),
    }
}

/// Whether a request segment names this listing entry.
pub fn same_name(listed: &str, segment: &str) -> bool {
    listed.nfc().eq(segment.nfc())
}

/// The percent-encoded absolute `href` of `segments`; collections end with `/`.
pub fn href(segments: &[&str], collection: bool) -> String {
    let mut text = String::from("/");
    let encoded: Vec<String> = segments
        .iter()
        .map(|segment| utf8_percent_encode(segment, HREF).to_string())
        .collect();
    text.push_str(&encoded.join("/"));
    if collection && !segments.is_empty() {
        text.push('/');
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    fn owned(items: &[&str]) -> Vec<String> {
        items.iter().map(|item| item.to_string()).collect()
    }

    #[test]
    fn request_paths_are_decoded_and_normalized() {
        assert_eq!(segments("/").unwrap(), Vec::<String>::new());
        assert_eq!(segments("").unwrap(), Vec::<String>::new());
        assert_eq!(
            segments("/Files/Viaje%202024//notas%2Bfinal.md/").unwrap(),
            owned(&["Files", "Viaje 2024", "notas+final.md"])
        );
        // NFD "é" from macOS becomes NFC.
        assert_eq!(segments("/Files/cafe%CC%81").unwrap(), owned(&["Files", "café"]));
        // An encoded slash stays inside its segment (and can never match a listed name).
        assert_eq!(segments("/Files/a%2Fb").unwrap(), owned(&["Files", "a/b"]));
    }

    #[test]
    fn traversal_and_garbage_are_refused() {
        for path in [
            "/Files/..",
            "/Files/%2e%2e/secret",
            "/Files/./x",
            "/Files/%2E",
            "/Files/a%00b",
            "/Files/%0d%0a",
            "/Files/%ff",
        ] {
            assert_eq!(segments(path), Err(PathError::Invalid), "{path}");
        }
        let deep = "/a".repeat(MAX_SEGMENTS + 1);
        assert_eq!(segments(&deep), Err(PathError::Invalid));
    }

    #[test]
    fn locations() {
        let at = |path: &str| locate(&segments(path).unwrap());
        assert_eq!(at("/"), Location::Root);
        assert_eq!(at("/Files"), Location::Files(vec![]));
        assert_eq!(at("/Files/a/b.txt"), Location::Files(owned(&["a", "b.txt"])));
        assert_eq!(at("/Photos/"), Location::PhotosRoot);
        assert_eq!(at("/Photos/2024"), Location::PhotosYear(2024));
        assert_eq!(at("/Photos/2024/05/"), Location::PhotosMonth(2024, 5));
        assert_eq!(
            at("/Photos/2024/05/IMG 1.jpg"),
            Location::PhotosItem(2024, 5, "IMG 1.jpg".into())
        );
        for missing in [
            "/files",
            "/Other",
            "/Photos/24",
            "/Photos/2024/5",
            "/Photos/2024/13",
            "/Photos/2024/00",
            "/Photos/2024/05/a/b",
        ] {
            assert_eq!(at(missing), Location::Missing, "{missing}");
        }
        assert_eq!(parse_month("2024-05"), Some((2024, 5)));
        assert_eq!(parse_month("2024-5"), None);
    }

    #[test]
    fn names_are_safe_and_unique() {
        assert_eq!(safe_name("a/b\\c\u{7}", "id"), "a_b_c_");
        assert_eq!(safe_name("  ", "asset_1"), "asset_1");
        assert_eq!(safe_name("..", "x"), "_..");
        let names = unique_names(&[
            ("foto.jpg".into(), "a1".into()),
            ("Foto.JPG".into(), "a2".into()),
            ("foto.jpg".into(), "a3".into()),
            ("README".into(), "a4".into()),
            ("README".into(), "a5".into()),
            (".bashrc".into(), "a6".into()),
            (".bashrc".into(), "a7".into()),
            ("".into(), "a8".into()),
        ]);
        assert_eq!(
            names,
            [
                "foto.jpg",
                "Foto (2).JPG",
                "foto (3).jpg",
                "README",
                "README (2)",
                ".bashrc",
                ".bashrc (2)",
                "a8"
            ]
        );
        assert!(same_name("café", "cafe\u{301}"));
        assert!(!same_name("cafe", "café"));
    }

    #[test]
    fn hrefs_are_percent_encoded() {
        assert_eq!(href(&[], true), "/");
        assert_eq!(href(&["Files"], true), "/Files/");
        assert_eq!(
            href(&["Files", "Viaje 2024", "niño & co #1?.txt"], false),
            "/Files/Viaje%202024/ni%C3%B1o%20%26%20co%20%231%3F.txt"
        );
        assert_eq!(href(&["Files", "100%"], true), "/Files/100%25/");
        // Round trip.
        let name = "日本 語 % + ü.png";
        let encoded = href(&["Files", name], false);
        assert_eq!(segments(&encoded).unwrap(), owned(&["Files", name]));
    }
}
