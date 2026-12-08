//! Port of `bento/adapters/ocr/pdf.py`: renders PDF pages to PNG files for OCR (pdfium).

use std::path::{Path, PathBuf};

use bento_domain::errors::DomainError;
use image::DynamicImage;
use pdfium_render::prelude::PdfRenderConfig;

use crate::media::image_formats::pdfium;
use crate::media::runtime_error;

pub use bento_ports::indexing::PDFPageRender;

#[derive(Debug, Clone)]
pub struct Pypdfium2PDFPageRenderer {
    output_dir: PathBuf,
    scale: f64,
    max_pages: Option<i64>,
}

impl Pypdfium2PDFPageRenderer {
    /// Python defaults: `scale = 2.0`, `max_pages = None`.
    pub fn new(output_dir: impl Into<PathBuf>, scale: f64, max_pages: Option<i64>) -> Self {
        Self {
            output_dir: output_dir.into(),
            scale,
            max_pages,
        }
    }

    pub async fn render_pages(&self, asset_id: &str, source_path: &Path) -> Result<Vec<PDFPageRender>, DomainError> {
        let this = self.clone();
        let asset_id = asset_id.to_string();
        let source_path = source_path.to_path_buf();
        tokio::task::spawn_blocking(move || this.render_pages_sync(&asset_id, &source_path))
            .await
            .map_err(|error| runtime_error(error.to_string()))?
    }

    fn render_pages_sync(&self, asset_id: &str, source_path: &Path) -> Result<Vec<PDFPageRender>, DomainError> {
        let pdfium = pdfium().ok_or_else(|| runtime_error("pypdfium2 is required to render PDF pages"))?;
        let io = |error: std::io::Error| runtime_error(error.to_string());
        let target_dir = self.output_dir.join(asset_id);
        if target_dir.exists() {
            std::fs::remove_dir_all(&target_dir).map_err(io)?;
        }
        std::fs::create_dir_all(&target_dir).map_err(io)?;

        let document = pdfium
            .load_pdf_from_file(source_path, None)
            .map_err(|error| runtime_error(error.to_string()))?;
        let config = PdfRenderConfig::new().scale_page_by_factor(self.scale as f32);
        let mut renders = Vec::new();
        for (page_index, page) in document.pages().iter().enumerate() {
            if self.max_pages.is_some_and(|max_pages| page_index as i64 >= max_pages) {
                break;
            }
            let page_number = page_index as i64 + 1;
            let image_path = target_dir.join(format!("page-{page_number:04}.png"));
            let bitmap = page
                .render_with_config(&config)
                .map_err(|error| runtime_error(error.to_string()))?;
            let image = to_ocr_mode(bitmap.as_image().map_err(|error| runtime_error(error.to_string()))?);
            image
                .save_with_format(&image_path, image::ImageFormat::Png)
                .map_err(|error| runtime_error(error.to_string()))?;
            renders.push(PDFPageRender {
                page_number,
                image_path,
            });
        }
        Ok(renders)
    }
}

/// `_to_pil`: RGB, RGBA and L stay; anything else becomes RGB.
fn to_ocr_mode(image: DynamicImage) -> DynamicImage {
    match image {
        DynamicImage::ImageRgb8(_) | DynamicImage::ImageRgba8(_) | DynamicImage::ImageLuma8(_) => image,
        other => DynamicImage::ImageRgb8(other.to_rgb8()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn other_modes_become_rgb() {
        let la = DynamicImage::ImageLumaA8(image::GrayAlphaImage::new(2, 2));
        assert!(matches!(to_ocr_mode(la), DynamicImage::ImageRgb8(_)));
        let rgba = DynamicImage::ImageRgba8(image::RgbaImage::new(2, 2));
        assert!(matches!(to_ocr_mode(rgba), DynamicImage::ImageRgba8(_)));
    }
}

#[async_trait::async_trait]
impl bento_ports::indexing::PDFPageRendererPort for Pypdfium2PDFPageRenderer {
    async fn render_pages(&self, asset_id: &str, source_path: &Path) -> Result<Vec<PDFPageRender>, DomainError> {
        Pypdfium2PDFPageRenderer::render_pages(self, asset_id, source_path).await
    }
}
