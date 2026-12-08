//! Port of `bento/adapters/text/plain.py`. Owner: see docs/architecture/rust-migration.md.
//!
//! Plain text files (`text/plain`, `text/markdown`, `text/csv`): decode safely, read at most `MAX_TEXT_FILE_BYTES`.

use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};

use async_trait::async_trait;

use bento_domain::errors::DomainError;
use bento_domain::indexing::{
    ExtractedPage, ExtractedText, MAX_DOCUMENT_TEXT_CHARS, MAX_TEXT_FILE_BYTES, cap_extracted_pages,
    normalized_mime_type,
};
use bento_domain::search_terms::py_strip;
use bento_ports::providers::{Checkpoint, TextExtractorPort};

use super::composite::mime_error;

pub const PLAIN_TEXT_MIME_TYPES: [&str; 3] = ["text/plain", "text/markdown", "text/csv"];
/// Above this share of control bytes (NUL included) the content is binary or garbage, not text.
const MAX_CONTROL_RATIO: f64 = 0.05;
const ALLOWED_CONTROLS: [u8; 6] = [b'\t', b'\n', b'\r', 0x0c, 0x0b, 0x1b];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Bom {
    Utf32Le,
    Utf32Be,
    Utf8,
    Utf16Le,
    Utf16Be,
}

/// Checked in this order (UTF-32 LE starts with the UTF-16 LE BOM).
const BOMS: [(&[u8], Bom); 5] = [
    (&[0xFF, 0xFE, 0x00, 0x00], Bom::Utf32Le),
    (&[0x00, 0x00, 0xFE, 0xFF], Bom::Utf32Be),
    (&[0xEF, 0xBB, 0xBF], Bom::Utf8),
    (&[0xFF, 0xFE], Bom::Utf16Le),
    (&[0xFE, 0xFF], Bom::Utf16Be),
];

#[derive(Debug, Clone)]
pub struct PlainTextExtractor {
    max_bytes: i64,
    max_chars: usize,
}

impl Default for PlainTextExtractor {
    fn default() -> Self {
        Self {
            max_bytes: MAX_TEXT_FILE_BYTES,
            max_chars: MAX_DOCUMENT_TEXT_CHARS,
        }
    }
}

impl PlainTextExtractor {
    /// Python defaults: `max_bytes = MAX_TEXT_FILE_BYTES`, `max_chars = MAX_DOCUMENT_TEXT_CHARS`.
    pub fn new(max_bytes: i64, max_chars: usize) -> Result<Self, DomainError> {
        if max_bytes < 1 || max_chars < 1 {
            return Err(DomainError::validation_failed("limits must be positive", None));
        }
        Ok(Self { max_bytes, max_chars })
    }
}

#[async_trait]
impl TextExtractorPort for PlainTextExtractor {
    fn supports(&self, mime_type: &str) -> bool {
        PLAIN_TEXT_MIME_TYPES.contains(&normalized_mime_type(mime_type).as_str())
    }

    async fn extract(
        &self,
        source_path: &Path,
        mime_type: &str,
        _checkpoint: Option<Checkpoint>,
    ) -> Result<ExtractedText, DomainError> {
        if !self.supports(mime_type) {
            return Err(mime_error("Not a plain text file", mime_type));
        }
        let path: PathBuf = source_path.to_path_buf();
        let max_bytes = self.max_bytes;
        let (data, truncated) = tokio::task::spawn_blocking(move || read_capped(&path, max_bytes))
            .await
            .map_err(|_| DomainError::validation_failed("The file could not be opened for text extraction", None))??;
        let text = decode_text(&data, truncated);
        let Some(text) = text.filter(|text| !py_strip(text).is_empty()) else {
            return Ok(ExtractedText {
                pages: Vec::new(),
                pages_read: 1,
                truncated,
            });
        };
        let (pages, cut) = cap_extracted_pages(
            vec![ExtractedPage {
                text,
                page_number: None,
            }],
            self.max_chars,
        );
        Ok(ExtractedText {
            pages,
            pages_read: 1,
            truncated: truncated || cut,
        })
    }
}

fn open_error() -> DomainError {
    DomainError::validation_failed("The file could not be opened for text extraction", None)
}

/// At most `max_bytes` of a regular file (symlinks, devices and FIFOs are refused), and whether it is longer.
///
/// Python opened with `O_NOFOLLOW`; here the path is `lstat`ed first and, on Unix, the opened file must be the
/// same inode, so a symlink swapped in between is refused too.
pub fn read_capped(path: &Path, max_bytes: i64) -> Result<(Vec<u8>, bool), DomainError> {
    let link = std::fs::symlink_metadata(path).map_err(|_| open_error())?;
    if link.file_type().is_symlink() {
        return Err(open_error());
    }
    let file = File::open(path).map_err(|_| open_error())?;
    let opened = file.metadata().map_err(|_| open_error())?;
    if !opened.file_type().is_file() || !link.file_type().is_file() {
        return Err(DomainError::validation_failed(
            "Only regular files are read for text extraction",
            None,
        ));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if opened.dev() != link.dev() || opened.ino() != link.ino() {
            return Err(open_error());
        }
    }
    let limit = max_bytes.max(0) as u64;
    let mut data = Vec::new();
    file.take(limit + 1).read_to_end(&mut data).map_err(|_| open_error())?;
    let truncated = data.len() as u64 > limit;
    data.truncate(limit as usize);
    Ok((data, truncated))
}

/// Text from bytes of unknown encoding, or None when they are not text.
///
/// A BOM wins (UTF-8/16/32). Otherwise UTF-8 strict (a sequence cut by the read cap is dropped), then
/// Windows-1252, then Latin-1, which decodes anything. NULs are removed and newlines normalised to `\n`.
pub fn decode_text(data: &[u8], truncated: bool) -> Option<String> {
    if data.is_empty() {
        return Some(String::new());
    }
    for (bom, encoding) in BOMS {
        if let Some(body) = data.strip_prefix(bom) {
            let body = if truncated { trim_partial(body, encoding) } else { body };
            return Some(clean(&decode_with_replacement(body, encoding)));
        }
    }
    if looks_binary(data) {
        return None;
    }
    match std::str::from_utf8(data) {
        Ok(text) => return Some(clean(text)),
        Err(error) => {
            // Only a multi-byte sequence cut at the end by the cap is forgiven; anything else is not UTF-8.
            let start = error.valid_up_to();
            if truncated && error.error_len().is_none() && start + 3 >= data.len() {
                return std::str::from_utf8(&data[..start]).ok().map(clean);
            }
        }
    }
    if let Some(text) = decode_cp1252(data) {
        return Some(clean(&text));
    }
    Some(clean(&data.iter().map(|byte| *byte as char).collect::<String>()))
}

fn looks_binary(data: &[u8]) -> bool {
    let sample = &data[..data.len().min(64 * 1024)];
    let controls = sample
        .iter()
        .filter(|byte| (**byte < 0x20 || **byte == 0x7F) && !ALLOWED_CONTROLS.contains(byte))
        .count();
    controls as f64 > sample.len() as f64 * MAX_CONTROL_RATIO
}

fn trim_partial(body: &[u8], encoding: Bom) -> &[u8] {
    let unit = match encoding {
        Bom::Utf32Le | Bom::Utf32Be => 4,
        Bom::Utf16Le | Bom::Utf16Be => 2,
        Bom::Utf8 => 1,
    };
    if unit > 1 {
        return &body[..body.len() - body.len() % unit];
    }
    if let Err(error) = std::str::from_utf8(body) {
        if error.valid_up_to() + 3 >= body.len() {
            return &body[..error.valid_up_to()];
        }
    }
    body
}

/// `bytes.decode(encoding, errors="replace")` for the BOM encodings.
fn decode_with_replacement(body: &[u8], encoding: Bom) -> String {
    match encoding {
        Bom::Utf8 => String::from_utf8_lossy(body).into_owned(),
        Bom::Utf16Le | Bom::Utf16Be => {
            let units = body.chunks_exact(2).map(|pair| match encoding {
                Bom::Utf16Le => u16::from_le_bytes([pair[0], pair[1]]),
                _ => u16::from_be_bytes([pair[0], pair[1]]),
            });
            let mut text: String = char::decode_utf16(units)
                .map(|unit| unit.unwrap_or(char::REPLACEMENT_CHARACTER))
                .collect();
            if body.len() % 2 != 0 {
                text.push(char::REPLACEMENT_CHARACTER);
            }
            text
        }
        Bom::Utf32Le | Bom::Utf32Be => {
            let mut text: String = body
                .chunks_exact(4)
                .map(|quad| {
                    let value = match encoding {
                        Bom::Utf32Le => u32::from_le_bytes([quad[0], quad[1], quad[2], quad[3]]),
                        _ => u32::from_be_bytes([quad[0], quad[1], quad[2], quad[3]]),
                    };
                    char::from_u32(value).unwrap_or(char::REPLACEMENT_CHARACTER)
                })
                .collect();
            if body.len() % 4 != 0 {
                text.push(char::REPLACEMENT_CHARACTER);
            }
            text
        }
    }
}

/// Windows-1252 as Python's `cp1252` codec: strict, five bytes (0x81, 0x8D, 0x8F, 0x90, 0x9D) are undefined.
fn decode_cp1252(data: &[u8]) -> Option<String> {
    const HIGH: [Option<char>; 32] = [
        Some('\u{20AC}'),
        None,
        Some('\u{201A}'),
        Some('\u{0192}'),
        Some('\u{201E}'),
        Some('\u{2026}'),
        Some('\u{2020}'),
        Some('\u{2021}'),
        Some('\u{02C6}'),
        Some('\u{2030}'),
        Some('\u{0160}'),
        Some('\u{2039}'),
        Some('\u{0152}'),
        None,
        Some('\u{017D}'),
        None,
        None,
        Some('\u{2018}'),
        Some('\u{2019}'),
        Some('\u{201C}'),
        Some('\u{201D}'),
        Some('\u{2022}'),
        Some('\u{2013}'),
        Some('\u{2014}'),
        Some('\u{02DC}'),
        Some('\u{2122}'),
        Some('\u{0161}'),
        Some('\u{203A}'),
        Some('\u{0153}'),
        None,
        Some('\u{017E}'),
        Some('\u{0178}'),
    ];
    data.iter()
        .map(|byte| match *byte {
            0x80..=0x9F => HIGH[(*byte - 0x80) as usize],
            other => Some(other as char),
        })
        .collect()
}

fn clean(text: &str) -> String {
    text.replace('\0', "").replace("\r\n", "\n").replace('\r', "\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(dir: &Path, name: &str, data: &[u8]) -> PathBuf {
        let path = dir.join(name);
        std::fs::write(&path, data).unwrap();
        path
    }

    fn utf16(text: &str, little: bool) -> Vec<u8> {
        text.encode_utf16()
            .flat_map(|unit| if little { unit.to_le_bytes() } else { unit.to_be_bytes() })
            .collect()
    }

    fn latin1(text: &str) -> Vec<u8> {
        text.chars().map(|ch| ch as u32 as u8).collect()
    }

    async fn extract(extractor: &PlainTextExtractor, path: &Path, mime: &str) -> Result<ExtractedText, DomainError> {
        extractor.extract(path, mime, None).await
    }

    #[tokio::test]
    async fn plain_text_encodings() {
        let cases: Vec<(Vec<u8>, &str)> = vec![
            (
                "Factura de la luz: 45,20 € — añadido".as_bytes().to_vec(),
                "Factura de la luz: 45,20 € — añadido",
            ),
            (b"\xef\xbb\xbfcon BOM \xc3\xb1".to_vec(), "con BOM ñ"),
            (utf16("\u{feff}UTF-16 «niño»", true), "UTF-16 «niño»"),
            (utf16("\u{feff}big endian ü", false), "big endian ü"),
            (latin1("Año pequeño, canción"), "Año pequeño, canción"),
            (b"Precio: 10 \x80 \x93oferta\x94".to_vec(), "Precio: 10 € “oferta”"),
            (
                b"linea 1\r\nlinea 2\rlinea 3\x00\n".to_vec(),
                "linea 1\nlinea 2\nlinea 3\n",
            ),
        ];
        let dir = tempfile::tempdir().unwrap();
        for (data, expected) in cases {
            assert_eq!(decode_text(&data, false).as_deref(), Some(expected));
            let path = write(dir.path(), "nota.txt", &data);
            let result = extract(&PlainTextExtractor::default(), &path, "text/plain; charset=utf-8")
                .await
                .unwrap();
            assert_eq!(result.pages[0].text, expected);
            assert!(result.pages_read == 1 && !result.truncated);
        }
    }

    #[tokio::test]
    async fn binary_or_garbage_content_yields_no_text() {
        let garbage: Vec<u8> = (0..32 * 1024u32)
            .map(|index| (index.wrapping_mul(2_654_435_761) >> 13) as u8)
            .collect();
        let mut png_like = b"\x89PNG\r\n\x1a\n".to_vec();
        for _ in 0..200 {
            png_like.extend_from_slice(b"\x00\x00\x00\rIHDR");
        }
        assert_eq!(decode_text(&garbage, false), None);
        assert_eq!(decode_text(&png_like, false), None);
        let dir = tempfile::tempdir().unwrap();
        let result = extract(
            &PlainTextExtractor::default(),
            &write(dir.path(), "falso.txt", &garbage),
            "text/plain",
        )
        .await
        .unwrap();
        assert!(result.empty() && result.pages.is_empty());
    }

    #[tokio::test]
    async fn markdown_and_csv_are_plain_text() {
        let dir = tempfile::tempdir().unwrap();
        let extractor = PlainTextExtractor::default();
        let md = extract(
            &extractor,
            &write(dir.path(), "notas.md", b"# Receta\n\n- pasta\n"),
            "text/markdown",
        )
        .await
        .unwrap();
        let csv = extract(
            &extractor,
            &write(dir.path(), "gastos.csv", b"concepto;importe\nluz;45,20\n"),
            "text/csv",
        )
        .await
        .unwrap();
        assert_eq!(md.pages[0].text, "# Receta\n\n- pasta\n");
        assert!(csv.text().contains("luz;45,20"));
        assert!(!extractor.supports("text/html") && !extractor.supports("application/pdf"));
    }

    #[tokio::test]
    async fn oversize_files_are_read_up_to_the_cap_without_a_broken_character() {
        // "ñ" is two bytes in UTF-8: a cap of 7 bytes cuts the fourth one in half.
        let dir = tempfile::tempdir().unwrap();
        let path = write(dir.path(), "grande.txt", "ññññññññ".as_bytes());
        let result = extract(
            &PlainTextExtractor::new(7, MAX_DOCUMENT_TEXT_CHARS).unwrap(),
            &path,
            "text/plain",
        )
        .await
        .unwrap();
        assert_eq!(result.text(), "ñññ");
        assert!(result.truncated);
    }

    #[tokio::test]
    async fn the_character_cap_applies_after_decoding() {
        let dir = tempfile::tempdir().unwrap();
        let path = write(dir.path(), "largo.txt", b"abcdefghij");
        let result = extract(
            &PlainTextExtractor::new(MAX_TEXT_FILE_BYTES, 5).unwrap(),
            &path,
            "text/plain",
        )
        .await
        .unwrap();
        assert_eq!(result.text(), "abcde");
        assert!(result.truncated);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn symlinks_and_non_regular_files_are_refused() {
        let dir = tempfile::tempdir().unwrap();
        let secret = write(dir.path(), "secret.txt", b"no");
        let link = dir.path().join("enlace.txt");
        std::os::unix::fs::symlink(&secret, &link).unwrap();
        let extractor = PlainTextExtractor::default();
        assert_eq!(
            extract(&extractor, &link, "text/plain").await.unwrap_err().code,
            "validation_failed"
        );
        assert_eq!(
            extract(&extractor, dir.path(), "text/plain").await.unwrap_err().code,
            "validation_failed"
        );
    }

    #[tokio::test]
    async fn an_empty_text_file_has_no_text() {
        let dir = tempfile::tempdir().unwrap();
        let path = write(dir.path(), "vacio.txt", b"");
        assert!(
            extract(&PlainTextExtractor::default(), &path, "text/plain")
                .await
                .unwrap()
                .empty()
        );
    }

    #[test]
    fn cp1252_undefined_bytes_fall_back_to_latin1() {
        assert_eq!(decode_text(b"caf\xe9 \x81", false).as_deref(), Some("café \u{81}"));
        assert!(PlainTextExtractor::new(0, 1).is_err());
    }
}
