//! Text read from the file itself (plain text files, a PDF's text layer), never OCR.
pub mod composite;
pub mod pdf;
pub mod plain;

pub use composite::CompositeTextExtractor;
pub use pdf::PdfiumTextLayerExtractor;
pub use plain::PlainTextExtractor;
