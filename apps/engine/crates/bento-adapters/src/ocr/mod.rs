//! Port of `bento/adapters/ocr/`. Python resolves these exports lazily so `image_input` imports without
//! SQLAlchemy (the `bento-ocr` bundle); Rust has no import cost, so they are plain re-exports.
pub mod disabled;
pub mod image_input;
pub mod mock;
pub mod pdf;
pub mod rapid;
pub mod sqlite_pages;

pub use disabled::DisabledOCRAdapter;
pub use mock::MockOCRAdapter;
pub use pdf::Pypdfium2PDFPageRenderer;
pub use rapid::RapidOCRAdapter;
pub use sqlite_pages::{SQLiteOCRCompletionStore, SQLitePDFPageTextCatalog};
