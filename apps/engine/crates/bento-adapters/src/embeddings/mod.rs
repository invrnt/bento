//! Port of `bento/adapters/embeddings/`.
pub mod disabled;
pub mod llama_cpp;
pub mod mock;
pub mod sqlite_text;

pub use disabled::DisabledEmbeddingProvider;
pub use llama_cpp::{LlamaCppEmbeddingProvider, LlamaCppEmbeddingProviderOptions, LlamaCppError};
pub use mock::MockEmbeddingProvider;
pub use sqlite_text::{SQLiteEmbeddingMetadataContext, SQLiteEmbeddingTextCatalog};
