//! Port of `bento/adapters/text/pdf.py`. Owner: see docs/architecture/rust-migration.md.
//!
//! The text layer of PDFs through PDFium (`pdfium-render`, the library pypdfium2 wraps): page by page, capped, never
//! rendered (no OCR).

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use async_trait::async_trait;
use pdfium_render::prelude::{PdfPageIndex, Pdfium, PdfiumError, PdfiumInternalError};

use bento_domain::errors::DomainError;
use bento_domain::indexing::{
    ExtractedPage, ExtractedText, MAX_DOCUMENT_TEXT_CHARS, MAX_TEXT_LAYER_PAGES, cap_extracted_pages,
    normalized_mime_type,
};
use bento_domain::search_terms::py_strip;
use bento_ports::providers::{Checkpoint, TextExtractorPort};

use super::composite::mime_error;

pub const PDF_MIME_TYPE: &str = "application/pdf";

/// `pdfium-render` 0.9: `Pdfium::load_pdf_from_file(path, None)`, `document.pages().len()/get(i)`,
/// `page.text()?.all()` (the whole page, like pypdfium2's `get_text_bounded()`), `PdfiumError` for unreadable files.
#[derive(Debug, Clone)]
pub struct Pypdfium2TextLayerExtractor {
    max_pages: i64,
    max_chars: usize,
}

impl Default for Pypdfium2TextLayerExtractor {
    fn default() -> Self {
        Self {
            max_pages: MAX_TEXT_LAYER_PAGES,
            max_chars: MAX_DOCUMENT_TEXT_CHARS,
        }
    }
}

impl Pypdfium2TextLayerExtractor {
    /// Python defaults: `max_pages = MAX_TEXT_LAYER_PAGES`, `max_chars = MAX_DOCUMENT_TEXT_CHARS`.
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
            .filter(|page| !py_strip(&page.text).is_empty())
            .collect();
        Ok(ExtractedText {
            pages: visible,
            pages_read,
            truncated: truncated || cut,
        })
    }
}

#[async_trait]
impl TextExtractorPort for Pypdfium2TextLayerExtractor {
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

/// The process-wide PDFium binding: the library next to the executable, else the system one. `None` (and an
/// error for every PDF) when neither loads; pypdfium2 shipped its own copy, the Rust build must ship `libpdfium`.
fn pdfium() -> Result<&'static Pdfium, DomainError> {
    static PDFIUM: OnceLock<Option<Pdfium>> = OnceLock::new();
    PDFIUM
        .get_or_init(|| {
            let beside_executable = std::env::current_exe()
                .ok()
                .and_then(|exe| {
                    exe.parent()
                        .map(|dir| Pdfium::pdfium_platform_library_name_at_path(dir))
                })
                .and_then(|path| Pdfium::bind_to_library(path).ok());
            let bindings = beside_executable.or_else(|| Pdfium::bind_to_system_library().ok());
            if bindings.is_none() {
                tracing::warn!("The PDFium library is unavailable: PDF text layers are not read");
            }
            bindings.map(Pdfium::new)
        })
        .as_ref()
        .ok_or_else(|| DomainError {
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
mod tests {
    use super::*;

    fn extractor() -> Pypdfium2TextLayerExtractor {
        Pypdfium2TextLayerExtractor::default()
    }

    #[test]
    fn supports_only_pdf_and_validates_limits() {
        assert!(extractor().supports("Application/PDF; x=1"));
        assert!(!extractor().supports("text/plain"));
        assert!(Pypdfium2TextLayerExtractor::new(0, 10).is_err());
        assert!(Pypdfium2TextLayerExtractor::new(1, 0).is_err());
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
        let target = dir.path().join("real.pdf");
        std::fs::write(&target, b"%PDF-1.4\n").unwrap();
        let link = dir.path().join("enlace.pdf");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        let error = extractor().extract(&link, PDF_MIME_TYPE, None).await.unwrap_err();
        assert_eq!(error.code, "validation_failed");
    }

    #[tokio::test]
    async fn malformed_pdfs_fail_cleanly() {
        if pdfium().is_err() {
            return; // no libpdfium on this machine (pypdfium2's tests skip the same way)
        }
        let dir = tempfile::tempdir().unwrap();
        for data in [&b"%PDF-1.4\nthis is not really a pdf"[..], &b""[..]] {
            let path = dir.path().join("roto.pdf");
            std::fs::write(&path, data).unwrap();
            let error = extractor().extract(&path, PDF_MIME_TYPE, None).await.unwrap_err();
            assert_eq!(error.code, "validation_failed");
            assert!(!error.message.contains(dir.path().to_str().unwrap())); // no paths in job errors
        }
    }
}
