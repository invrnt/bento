//! The text layer of PDFs through PDFium (`pdfium-render`): page by page, capped, never
//! rendered (no OCR).

use std::path::{Path, PathBuf};

use async_trait::async_trait;
use pdfium_render::prelude::{PdfPageIndex, Pdfium, PdfiumError, PdfiumInternalError};

use bento_domain::errors::DomainError;
use bento_domain::indexing::{
    ExtractedPage, ExtractedText, MAX_DOCUMENT_TEXT_CHARS, MAX_TEXT_LAYER_PAGES, cap_extracted_pages,
    normalized_mime_type,
};
use bento_domain::search_terms::strip_ws;
use bento_ports::providers::{Checkpoint, TextExtractorPort};

use super::composite::mime_error;

pub const PDF_MIME_TYPE: &str = "application/pdf";

/// `pdfium-render` 0.9: `Pdfium::load_pdf_from_file(path, None)`, `document.pages().len()/get(i)`,
/// `page.text()?.all()` (the whole page), `PdfiumError` for unreadable files.
#[derive(Debug, Clone)]
pub struct PdfiumTextLayerExtractor {
    max_pages: i64,
    max_chars: usize,
}

impl Default for PdfiumTextLayerExtractor {
    fn default() -> Self {
        Self {
            max_pages: MAX_TEXT_LAYER_PAGES,
            max_chars: MAX_DOCUMENT_TEXT_CHARS,
        }
    }
}

impl PdfiumTextLayerExtractor {
    /// Defaults: `max_pages = MAX_TEXT_LAYER_PAGES`, `max_chars = MAX_DOCUMENT_TEXT_CHARS`.
    pub fn new(max_pages: i64, max_chars: usize) -> Result<Self, DomainError> {
        if max_pages < 1 || max_chars < 1 {
            return Err(DomainError::validation_failed("limits must be positive", None));
        }
        Ok(Self { max_pages, max_chars })
    }

    fn extract_sync(&self, source_path: &Path, checkpoint: Option<Checkpoint>) -> Result<ExtractedText, DomainError> {
        require_regular_file(source_path)?;
        let pdfium = pdfium()?;
        let document = match pdfium.load_pdf_from_file(source_path, None) {
            Ok(document) => document,
            Err(PdfiumError::PdfiumLibraryInternalError(PdfiumInternalError::PasswordError)) => {
                return Ok(ExtractedText::default()); // encrypted: no readable text layer, not a broken file
            }
            Err(_) => return Err(DomainError::validation_failed("The PDF could not be read", None)),
        };
        let mut pages: Vec<ExtractedPage> = Vec::new();
        let mut chars: usize = 0;
        let total = document.pages().len() as i64;
        let readable = total.min(self.max_pages);
        let mut truncated = total > readable;
        for index in 0..readable {
            if let Some(checkpoint) = &checkpoint {
                checkpoint()?;
            }
            let text = page_text(&document, index)?;
            chars += text.chars().count();
            pages.push(ExtractedPage {
                text,
                page_number: Some(index + 1),
            });
            if chars >= self.max_chars {
                truncated = truncated || index + 1 < total;
                break;
            }
        }
        drop(document);
        let pages_read = pages.len() as i64;
        let (kept, cut) = cap_extracted_pages(pages, self.max_chars);
        let visible: Vec<ExtractedPage> = kept
            .into_iter()
            .filter(|page| !strip_ws(&page.text).is_empty())
            .collect();
        Ok(ExtractedText {
            pages: visible,
            pages_read,
            truncated: truncated || cut,
        })
    }
}

#[async_trait]
impl TextExtractorPort for PdfiumTextLayerExtractor {
    fn supports(&self, mime_type: &str) -> bool {
        normalized_mime_type(mime_type) == PDF_MIME_TYPE
    }

    async fn extract(
        &self,
        source_path: &Path,
        mime_type: &str,
        checkpoint: Option<Checkpoint>,
    ) -> Result<ExtractedText, DomainError> {
        if !self.supports(mime_type) {
            return Err(mime_error("Not a PDF", mime_type));
        }
        let extractor = self.clone();
        let path: PathBuf = source_path.to_path_buf();
        tokio::task::spawn_blocking(move || extractor.extract_sync(&path, checkpoint))
            .await
            .map_err(|_| DomainError::validation_failed("The PDF could not be read", None))?
    }
}

/// The process-wide PDFium binding (`media::pdfium_library`). `None` (and an error for every PDF) when no library
/// binds; the build must ship `libpdfium`.
fn pdfium() -> Result<&'static Pdfium, DomainError> {
    crate::media::pdfium_library::pdfium().ok_or_else(|| DomainError {
        code: "internal_error".to_string(),
        message: "The PDF text reader is unavailable".to_string(),
        details: Default::default(),
    })
}

fn page_text(document: &pdfium_render::prelude::PdfDocument<'_>, index: i64) -> Result<String, DomainError> {
    let page_error = || {
        let mut details = serde_json::Map::new();
        details.insert("page".to_string(), serde_json::Value::from(index + 1));
        DomainError::validation_failed("A PDF page could not be read", Some(details))
    };
    let page = document.pages().get(index as PdfPageIndex).map_err(|_| page_error())?;
    let raw = page.text().map_err(|_| page_error())?.all();
    Ok(raw.replace('\0', "").replace("\r\n", "\n").replace('\r', "\n"))
}

fn require_regular_file(path: &Path) -> Result<(), DomainError> {
    let info = std::fs::symlink_metadata(path)
        .map_err(|_| DomainError::validation_failed("The file could not be opened for text extraction", None))?;
    if !info.file_type().is_file() {
        return Err(DomainError::validation_failed(
            "Only regular files are read for text extraction",
            None,
        ));
    }
    Ok(())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn extractor() -> PdfiumTextLayerExtractor {
        PdfiumTextLayerExtractor::default()
    }

    /// Tiny, valid PDFs written by hand (no PDF library): each page shows its lines in Helvetica with WinAnsi
    /// encoding, so Latin-1 text such as "panadería" round-trips. A page without lines has no text, like a scan.
    pub(crate) fn pdf_with_pages(pages: &[&[&str]]) -> Vec<u8> {
        // 1: catalog, 2: pages, 3: font; then a (content, page) pair per page.
        let mut bodies: Vec<Vec<u8>> = vec![Vec::new(), Vec::new(), Vec::new()];
        let mut page_ids = Vec::new();
        for lines in pages {
            let stream = page_content(lines);
            let mut content = format!("<< /Length {} >>\nstream\n", stream.len()).into_bytes();
            content.extend_from_slice(&stream);
            content.extend_from_slice(b"\nendstream");
            bodies.push(content);
            let content_id = bodies.len();
            bodies.push(
                format!(
                    "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 3 0 R >> >> \
                     /Contents {content_id} 0 R >>"
                )
                .into_bytes(),
            );
            page_ids.push(bodies.len());
        }
        let kids: Vec<String> = page_ids.iter().map(|id| format!("{id} 0 R")).collect();
        bodies[0] = b"<< /Type /Catalog /Pages 2 0 R >>".to_vec();
        bodies[1] = format!(
            "<< /Type /Pages /Kids [{}] /Count {} >>",
            kids.join(" "),
            page_ids.len()
        )
        .into_bytes();
        bodies[2] = b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>".to_vec();

        let mut out = b"%PDF-1.4\n%\xe2\xe3\xcf\xd3\n".to_vec();
        let mut offsets = Vec::new();
        for (index, body) in bodies.iter().enumerate() {
            offsets.push(out.len());
            out.extend_from_slice(format!("{} 0 obj\n", index + 1).as_bytes());
            out.extend_from_slice(body);
            out.extend_from_slice(b"\nendobj\n");
        }
        let xref = out.len();
        let count = bodies.len() + 1;
        out.extend_from_slice(format!("xref\n0 {count}\n0000000000 65535 f \n").as_bytes());
        for offset in offsets {
            out.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
        }
        let trailer = format!("trailer\n<< /Size {count} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n");
        out.extend_from_slice(trailer.as_bytes());
        out
    }

    fn page_content(lines: &[&str]) -> Vec<u8> {
        if lines.is_empty() {
            return b"q Q".to_vec();
        }
        let mut parts: Vec<Vec<u8>> = vec![b"BT /F1 12 Tf 14 TL 72 740 Td".to_vec()];
        for line in lines {
            // WinAnsi agrees with Latin-1 outside 0x80..0x9F, which these tests never use.
            let mut escaped = Vec::new();
            for ch in line.chars() {
                let byte = u8::try_from(u32::from(ch)).expect("Latin-1 text only");
                if matches!(byte, b'\\' | b'(' | b')') {
                    escaped.push(b'\\');
                }
                escaped.push(byte);
            }
            let mut part = b"(".to_vec();
            part.extend_from_slice(&escaped);
            part.extend_from_slice(b") Tj T*");
            parts.push(part);
        }
        parts.push(b"ET".to_vec());
        parts.join(&b'\n')
    }

    fn write(dir: &Path, name: &str, data: &[u8]) -> PathBuf {
        let path = dir.join(name);
        std::fs::write(&path, data).unwrap();
        path
    }

    /// Skips without the library: the build loads `libpdfium` at run time.
    fn pdfium_missing() -> bool {
        pdfium().is_err()
    }

    #[test]
    fn supports_only_pdf_and_validates_limits() {
        assert!(extractor().supports("Application/PDF; x=1"));
        assert!(!extractor().supports("text/plain"));
        assert!(PdfiumTextLayerExtractor::new(0, 10).is_err());
        assert!(PdfiumTextLayerExtractor::new(1, 0).is_err());
    }

    #[tokio::test]
    async fn non_pdf_mime_types_are_refused() {
        let error = extractor()
            .extract(Path::new("/nonexistent"), "text/plain", None)
            .await
            .unwrap_err();
        assert_eq!(error.code, "validation_failed");
        assert_eq!(error.message, "Not a PDF");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_symlinked_pdf_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let target = write(dir.path(), "real.pdf", &pdf_with_pages(&[&["texto"]]));
        let link = dir.path().join("enlace.pdf");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        let error = extractor().extract(&link, PDF_MIME_TYPE, None).await.unwrap_err();
        assert_eq!(error.code, "validation_failed");
    }

    #[tokio::test]
    async fn pdf_text_layer_is_read_per_page_without_rendering() {
        if pdfium_missing() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let path = write(
            dir.path(),
            "factura.pdf",
            &pdf_with_pages(&[
                &["Factura de la luz", "Total 45,20 EUR (enero)"],
                &[],
                &["Panadería: página tres"],
            ]),
        );

        let result = extractor().extract(&path, PDF_MIME_TYPE, None).await.unwrap();

        assert_eq!(result.pages_read, 3);
        assert!(!result.truncated);
        // The blank page is counted, not kept.
        assert_eq!(
            result.pages.iter().map(|page| page.page_number).collect::<Vec<_>>(),
            vec![Some(1), Some(3)]
        );
        assert_eq!(result.pages[0].text, "Factura de la luz\nTotal 45,20 EUR (enero)");
        assert_eq!(result.pages[1].text, "Panadería: página tres");
        let rendered = std::fs::read_dir(dir.path())
            .unwrap()
            .filter(|entry| {
                entry
                    .as_ref()
                    .unwrap()
                    .path()
                    .extension()
                    .is_some_and(|ext| ext == "png")
            })
            .count();
        assert_eq!(rendered, 0);
    }

    #[tokio::test]
    async fn a_scanned_pdf_has_an_empty_text_layer() {
        if pdfium_missing() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let path = write(dir.path(), "escaneo.pdf", &pdf_with_pages(&[&[], &[]]));

        let result = extractor().extract(&path, PDF_MIME_TYPE, None).await.unwrap();

        assert!(result.empty());
        assert_eq!(result.pages_read, 2);
    }

    #[tokio::test]
    async fn pdf_page_and_character_caps() {
        if pdfium_missing() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let lines: Vec<String> = (1..=5).map(|n| format!("Página número {n}")).collect();
        let pages: Vec<Vec<&str>> = lines.iter().map(|line| vec![line.as_str()]).collect();
        let pages: Vec<&[&str]> = pages.iter().map(Vec::as_slice).collect();
        let path = write(dir.path(), "largo.pdf", &pdf_with_pages(&pages));

        let by_pages = PdfiumTextLayerExtractor::new(2, MAX_DOCUMENT_TEXT_CHARS)
            .unwrap()
            .extract(&path, PDF_MIME_TYPE, None)
            .await
            .unwrap();
        assert_eq!(
            by_pages.pages.iter().map(|page| page.page_number).collect::<Vec<_>>(),
            vec![Some(1), Some(2)]
        );
        assert!(by_pages.truncated);

        let by_chars = PdfiumTextLayerExtractor::new(MAX_TEXT_LAYER_PAGES, 20)
            .unwrap()
            .extract(&path, PDF_MIME_TYPE, None)
            .await
            .unwrap();
        assert_eq!(
            by_chars
                .pages
                .iter()
                .map(|page| page.text.chars().count())
                .sum::<usize>(),
            20
        );
        assert!(by_chars.truncated);
        assert!(by_chars.pages_read < 5); // stopped reading once the cap was reached
    }

    #[tokio::test]
    async fn malformed_pdfs_fail_cleanly() {
        if pdfium_missing() {
            return;
        }
        let random: Vec<u8> = (0..4096u32)
            .map(|index| (index.wrapping_mul(2_654_435_761) >> 11) as u8)
            .collect();
        let dir = tempfile::tempdir().unwrap();
        for data in [&b"%PDF-1.4\nthis is not really a pdf"[..], &b""[..], &random[..]] {
            let path = write(dir.path(), "roto.pdf", data);
            let error = extractor().extract(&path, PDF_MIME_TYPE, None).await.unwrap_err();
            assert_eq!(error.code, "validation_failed");
            let shown = format!("{error} {:?}", error.details);
            assert!(!shown.contains(dir.path().to_str().unwrap())); // no paths in job errors
        }
    }

    #[tokio::test]
    async fn checkpoints_run_between_pages() {
        if pdfium_missing() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let path = write(
            dir.path(),
            "tres.pdf",
            &pdf_with_pages(&[&["uno"], &["dos"], &["tres"]]),
        );
        let calls = Arc::new(AtomicUsize::new(0));
        let counted = calls.clone();
        let checkpoint: Checkpoint = Arc::new(move || {
            if counted.fetch_add(1, Ordering::SeqCst) + 1 == 2 {
                return Err(DomainError::validation_failed("deadline", None));
            }
            Ok(())
        });

        let error = extractor()
            .extract(&path, PDF_MIME_TYPE, Some(checkpoint))
            .await
            .unwrap_err();

        assert_eq!(error.message, "deadline");
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    }
}
