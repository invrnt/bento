//! Port of `bento/application/indexing/`.
use std::sync::Arc;

pub mod embedding;
pub mod ocr;
pub mod peer_sync;
pub mod reindex;
pub mod text;

pub use ocr::{OCRIndexingService, PDFPageRender};

/// A live boolean setting read at each call (Python `Callable[[], bool] | bool`).
pub type Flag = Arc<dyn Fn() -> bool + Send + Sync>;

/// A `Flag` that always answers `value` (Python passing a plain `bool`).
pub fn flag(value: bool) -> Flag {
    Arc::new(move || value)
}
