use std::path::Path;
use std::sync::Arc;

use async_trait::async_trait;

use bento_domain::errors::DomainError;
use bento_domain::indexing::{ExtractedText, normalized_mime_type};
use bento_ports::providers::{Checkpoint, TextExtractorPort};

/// Routes each MIME type to the first extractor that supports it.
#[derive(Clone)]
pub struct CompositeTextExtractor {
    extractors: Vec<Arc<dyn TextExtractorPort>>,
}

impl CompositeTextExtractor {
    pub fn new(extractors: Vec<Arc<dyn TextExtractorPort>>) -> Self {
        Self { extractors }
    }
}

#[async_trait]
impl TextExtractorPort for CompositeTextExtractor {
    fn supports(&self, mime_type: &str) -> bool {
        self.extractors.iter().any(|extractor| extractor.supports(mime_type))
    }

    async fn extract(
        &self,
        source_path: &Path,
        mime_type: &str,
        checkpoint: Option<Checkpoint>,
    ) -> Result<ExtractedText, DomainError> {
        for extractor in &self.extractors {
            if extractor.supports(mime_type) {
                return extractor.extract(source_path, mime_type, checkpoint).await;
            }
        }
        Err(mime_error("No text extractor for this file type", mime_type))
    }
}

/// `ValidationFailedError(message, {"mime_type": normalized_mime_type(mime_type)})`.
pub(crate) fn mime_error(message: &str, mime_type: &str) -> DomainError {
    let mut details = serde_json::Map::new();
    details.insert(
        "mime_type".to_string(),
        serde_json::Value::String(normalized_mime_type(mime_type)),
    );
    DomainError::validation_failed(message, Some(details))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::text::plain::PlainTextExtractor;

    #[tokio::test]
    async fn the_composite_routes_by_mime_type() {
        let dir = tempfile::tempdir().unwrap();
        let txt = dir.path().join("a.txt");
        std::fs::write(&txt, b"lista de la compra").unwrap();
        let extractor = CompositeTextExtractor::new(vec![
            Arc::new(PlainTextExtractor::default()),
            Arc::new(crate::text::pdf::PdfiumTextLayerExtractor::default()),
        ]);

        assert_eq!(
            extractor.extract(&txt, "text/plain", None).await.unwrap().text(),
            "lista de la compra"
        );
        assert!(extractor.supports("application/pdf"));
        assert!(!extractor.supports("image/jpeg"));
        let error = extractor.extract(&txt, "image/jpeg", None).await.unwrap_err();
        assert_eq!(error.code, "validation_failed");
        assert_eq!(error.details.get("mime_type"), Some(&serde_json::json!("image/jpeg")));

        if crate::media::pdfium_library::pdfium().is_none() {
            return; // no libpdfium on this machine 
        }
        let pdf = dir.path().join("a.pdf");
        std::fs::write(
            &pdf,
            crate::text::pdf::tests::pdf_with_pages(&[&["contrato de arrendamiento"]]),
        )
        .unwrap();
        assert_eq!(
            extractor.extract(&pdf, "application/pdf", None).await.unwrap().text(),
            "contrato de arrendamiento"
        );
    }
}
