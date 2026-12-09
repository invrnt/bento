use std::sync::Arc;

pub mod embedding;
pub mod ocr;
pub mod peer_sync;
pub mod reindex;
pub mod text;

pub use ocr::{OCRIndexingService, PDFPageRender};

/// A live boolean setting read at each call.
pub type Flag = Arc<dyn Fn() -> bool + Send + Sync>;

/// A `Flag` that always answers `value`.
pub fn flag(value: bool) -> Flag {
    Arc::new(move || value)
}
