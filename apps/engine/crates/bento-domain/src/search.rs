//! Port of `bento/domain/search.py`.
//!
//! Also home of `str_enum!`, the helper that declares a Python `StrEnum` mirror (serde renames, `as_str`,
//! `Display`, `FromStr`) for the domain modules.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::assets::ProcessingState;
use crate::search_terms::{casefold, py_split_whitespace, py_strip};

/// A string is not one of the values of a Python `StrEnum` mirror (Python raises `ValueError`).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{value:?} is not a valid {enum_name}")]
pub struct InvalidEnumValue {
    pub enum_name: &'static str,
    pub value: String,
}

/// Declares a Python `StrEnum` mirror: `#[serde(rename)]` per variant, `ALL` in declaration order, `as_str`,
/// `Display` and `FromStr` (error `InvalidEnumValue`).
macro_rules! str_enum {
    (
        $(#[$meta:meta])*
        $vis:vis enum $name:ident {
            $( $(#[$vmeta:meta])* $variant:ident = $value:literal ),+ $(,)?
        }
    ) => {
        $(#[$meta])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
        $vis enum $name {
            $( $(#[$vmeta])* #[serde(rename = $value)] $variant ),+
        }

        impl $name {
            /// Every member in declaration order (Python `tuple(Enum)`).
            pub const ALL: &'static [$name] = &[$($name::$variant),+];

            pub fn as_str(&self) -> &'static str {
                match self {
                    $($name::$variant => $value),+
                }
            }
        }

        impl ::std::fmt::Display for $name {
            fn fmt(&self, f: &mut ::std::fmt::Formatter<'_>) -> ::std::fmt::Result {
                f.write_str(self.as_str())
            }
        }

        impl ::std::str::FromStr for $name {
            type Err = $crate::search::InvalidEnumValue;

            fn from_str(value: &str) -> Result<Self, Self::Err> {
                match value {
                    $($value => Ok($name::$variant),)+
                    _ => Err($crate::search::InvalidEnumValue {
                        enum_name: stringify!($name),
                        value: value.to_string(),
                    }),
                }
            }
        }
    };
}
pub(crate) use str_enum;

str_enum! {
    pub enum SearchResultType {
        Asset = "asset",
        Folder = "folder",
        Photo = "photo",
        Video = "video",
        Document = "document",
        PdfPage = "pdf_page",
        OcrBlock = "ocr_block",
        Album = "album",
    }
}

str_enum! {
    /// `GET /search?origin=`: how this device obtained the asset (`assets.origin`, device-local).
    pub enum SearchOrigin {
        /// Picked on this device (upload, share, backup).
        Device = "device",
        /// Arrived through sync from another device of the account (which device is not recorded).
        Peer = "peer",
        /// Either Telegram origin below.
        Telegram = "telegram",
        TelegramInbox = "telegram_inbox",
        TelegramImport = "telegram_import",
    }
}

str_enum! {
    /// Machine-readable explanation codes of a hit (`SearchHit.match_reasons`), strongest first.
    pub enum MatchReason {
        OcrText = "ocr_text",
        Filename = "filename",
        FolderName = "folder_name",
        Album = "album",
        Semantic = "semantic",
        Metadata = "metadata",
        DocumentType = "document_type",
        /// Matched the capture date (EXIF `DateTimeOriginal` or the camera roll's date taken).
        ExifDate = "exif_date",
        /// Matched the date the file was added (no capture date known).
        Date = "date",
        IndexedText = "indexed_text",
        Recent = "recent",
    }
}

pub const MATCH_REASON_ORDER: &[MatchReason] = MatchReason::ALL;

/// A short excerpt of the matched text. `highlights` are `[start, end)` offsets into `text` in UTF-16 code units
/// (what Kotlin and JavaScript strings index by).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SearchSnippet {
    pub text: String,
    pub highlights: Vec<(i64, i64)>,
    pub source: MatchReason,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SearchQuery {
    pub text: String,
    pub result_type: Option<SearchResultType>,
    pub folder_id: Option<String>,
    pub date_from: Option<DateTime<Utc>>,
    pub date_to: Option<DateTime<Utc>>,
    pub limit: i64,
    pub cursor: Option<String>,
    pub origin: Option<SearchOrigin>,
    /// Assets added from that device (`asset_sources`); folders and albums are left out while it is set.
    pub device_id: Option<String>,
}

impl SearchQuery {
    pub fn new(text: impl Into<String>) -> Self {
        Self { text: text.into(), ..Self::default() }
    }
}

impl Default for SearchQuery {
    fn default() -> Self {
        Self {
            text: String::new(),
            result_type: None,
            folder_id: None,
            date_from: None,
            date_to: None,
            limit: 50,
            cursor: None,
            origin: None,
            device_id: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SearchFacet {
    #[serde(rename = "type")]
    pub type_: SearchResultType,
    pub count: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SearchHit {
    pub id: String,
    #[serde(rename = "type")]
    pub type_: SearchResultType,
    pub title: String,
    pub score: f64,
    pub reason: String,
    pub asset_id: Option<String>,
    pub subtitle: Option<String>,
    pub thumbnail_url: Option<String>,
    pub processing_state: Option<ProcessingState>,
    pub match_reasons: Vec<MatchReason>,
    pub snippet: Option<SearchSnippet>,
    pub folder_id: Option<String>,
    pub folder_name: Option<String>,
    pub mime_type: Option<String>,
    pub origin: Option<SearchOrigin>,
}

impl SearchHit {
    /// A hit with the required fields and every optional one empty.
    pub fn new(
        id: impl Into<String>,
        type_: SearchResultType,
        title: impl Into<String>,
        score: f64,
        reason: impl Into<String>,
    ) -> Self {
        Self {
            id: id.into(),
            type_,
            title: title.into(),
            score,
            reason: reason.into(),
            asset_id: None,
            subtitle: None,
            thumbnail_url: None,
            processing_state: None,
            match_reasons: Vec::new(),
            snippet: None,
            folder_id: None,
            folder_name: None,
            mime_type: None,
            origin: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SearchResults {
    pub items: Vec<SearchHit>,
    pub facets: Vec<SearchFacet>,
    pub next_cursor: Option<String>,
}

pub const SNIPPET_RADIUS: usize = 60;

fn find_chars(haystack: &[char], needle: &[char], from: usize) -> Option<usize> {
    if needle.is_empty() || from > haystack.len() || needle.len() > haystack.len() - from {
        return None;
    }
    (from..=haystack.len() - needle.len()).find(|&index| haystack[index..index + needle.len()] == *needle)
}

fn utf16_length(chars: &[char]) -> i64 {
    chars.iter().map(|c| c.len_utf16() as i64).sum()
}

/// `build_snippet_with_radius` with the default `SNIPPET_RADIUS`.
pub fn build_snippet<S: AsRef<str>>(text: &str, tokens: &[S], source: MatchReason) -> Option<SearchSnippet> {
    build_snippet_with_radius(text, tokens, source, SNIPPET_RADIUS)
}

/// The excerpt around the first token found (case-insensitive) with every token occurrence highlighted; `None`
/// when no token occurs.
pub fn build_snippet_with_radius<S: AsRef<str>>(
    text: &str,
    tokens: &[S],
    source: MatchReason,
    radius: usize,
) -> Option<SearchSnippet> {
    let flat_text = py_split_whitespace(text).join(" ");
    let flat: Vec<char> = flat_text.chars().collect();
    let mut lowered: Vec<char> = casefold(&flat_text).chars().collect();
    if lowered.len() != flat.len() {
        // casefold changed lengths (e.g. "ß"): fall back to lower(), length-stable
        lowered = flat_text.to_lowercase().chars().collect();
        if lowered.len() != flat.len() {
            return None;
        }
    }
    let mut needles: Vec<Vec<char>> = Vec::new();
    for token in tokens {
        let token = token.as_ref();
        if py_strip(token).is_empty() {
            continue;
        }
        let needle: Vec<char> = casefold(token).chars().collect();
        if !needles.contains(&needle) {
            needles.push(needle);
        }
    }
    needles.sort_by(|a, b| b.len().cmp(&a.len()));
    let first = needles.iter().filter_map(|needle| find_chars(&lowered, needle, 0)).min()?;
    let mut start = first.saturating_sub(radius);
    let mut end = (first + radius * 2).min(flat.len());
    if start > 0 {
        let space = flat[..=start].iter().rposition(|c| *c == ' ');
        if let Some(space) = space
            && first - space <= radius * 2
        {
            start = space + 1;
        }
    }
    if end < flat.len()
        && let Some(space) = find_chars(&flat, &[' '], end)
        && space - end <= 20
    {
        end = space;
    }
    let prefix: &[char] = if start > 0 { &['…'] } else { &[] };
    let suffix: &[char] = if end < flat.len() { &['…'] } else { &[] };
    let excerpt = &flat[start..end];
    let lowered_excerpt = &lowered[start..end];
    let mut spans: Vec<(usize, usize)> = Vec::new();
    for needle in &needles {
        let mut cursor = find_chars(lowered_excerpt, needle, 0);
        while let Some(found) = cursor {
            spans.push((found, found + needle.len()));
            cursor = find_chars(lowered_excerpt, needle, found + needle.len());
        }
    }
    spans.sort_unstable();
    let mut merged: Vec<(usize, usize)> = Vec::new();
    for (span_start, span_end) in spans {
        match merged.last_mut() {
            Some(last) if span_start <= last.1 => last.1 = last.1.max(span_end),
            _ => merged.push((span_start, span_end)),
        }
    }
    let shown: String = prefix.iter().chain(excerpt.iter()).chain(suffix.iter()).collect();
    let offset = utf16_length(prefix);
    let highlights = merged
        .into_iter()
        .map(|(span_start, span_end)| {
            (offset + utf16_length(&excerpt[..span_start]), offset + utf16_length(&excerpt[..span_end]))
        })
        .collect();
    Some(SearchSnippet { text: shown, highlights, source })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn marked(snippet: &SearchSnippet) -> Vec<String> {
        let utf16: Vec<u16> = snippet.text.encode_utf16().collect();
        snippet
            .highlights
            .iter()
            .map(|(start, end)| String::from_utf16(&utf16[*start as usize..*end as usize]).expect("valid utf-16"))
            .collect()
    }

    #[test]
    fn snippet_highlights_use_utf16_offsets_and_window_long_text() {
        let snippet = build_snippet("📄 Factura del CAFÉ y más café", &["café"], MatchReason::OcrText).expect("hit");
        assert_eq!(marked(&snippet), vec!["CAFÉ", "café"]);

        let long_text = format!("{}objetivo{}", "palabra ".repeat(50), " relleno".repeat(50));
        let windowed = build_snippet(&long_text, &["objetivo"], MatchReason::OcrText).expect("hit");
        assert!(windowed.text.starts_with('…') && windowed.text.ends_with('…'));
        assert!(windowed.text.chars().count() < 220);
        assert_eq!(marked(&windowed), vec!["objetivo"]);
        assert!(build_snippet("nada", &["otra"], MatchReason::Filename).is_none());
    }

    #[test]
    fn enums_round_trip_their_python_values() {
        assert_eq!("pdf_page".parse::<SearchResultType>(), Ok(SearchResultType::PdfPage));
        assert_eq!(MatchReason::ExifDate.as_str(), "exif_date");
        assert_eq!(serde_json::to_value(SearchOrigin::TelegramInbox).expect("json"), "telegram_inbox");
        assert!("nope".parse::<MatchReason>().is_err());
        assert_eq!(MATCH_REASON_ORDER.first(), Some(&MatchReason::OcrText));
    }
}
