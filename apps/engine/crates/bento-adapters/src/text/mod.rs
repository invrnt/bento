//! Port of `bento/adapters/text/`: text read from the file itself (plain text files, a PDF's text layer), never OCR.
pub mod composite;
pub mod pdf;
pub mod plain;

pub use composite::CompositeTextExtractor;
pub use pdf::Pypdfium2TextLayerExtractor;
pub use plain::PlainTextExtractor;
