//! Port of `bento/application/media/`.
pub mod completion;
pub mod service;

pub use completion::{PROCESSING_JOB_TYPES, ProcessingCompletionService, processing_job_types};
pub use service::MediaProcessingService;

/// In-memory fakes shared by the unit tests of the indexing, ingestion, media and storage modules.
#[cfg(test)]
pub(crate) mod test_support;
