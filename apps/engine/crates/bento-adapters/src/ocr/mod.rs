pub mod disabled;
pub mod image_input;
pub mod mock;
pub mod pdf;
pub mod rapid;
pub mod sqlite_pages;

pub use disabled::DisabledOCRAdapter;
pub use mock::MockOCRAdapter;
pub use pdf::PdfiumPageRenderer;
pub use rapid::RapidOCRAdapter;
pub use sqlite_pages::{SQLiteOCRCompletionStore, SQLitePDFPageTextCatalog};
