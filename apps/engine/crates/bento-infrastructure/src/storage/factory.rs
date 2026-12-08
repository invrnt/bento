//! Port of `bento/infrastructure/storage/factory.py`. Owner: see docs/architecture/rust-migration.md.

use std::path::PathBuf;
use std::sync::Arc;

use bento_adapters::storage::local_blob_store::LocalBlobStoreAdapter;
use bento_ports::blob_store::BlobStorePort;

use crate::settings::Settings;

/// The local blob store, for every storage backend.
///
/// Ingestion is local-first; encrypted copies in the Telegram vault come from
/// `bento_infrastructure::services::get_remote_blob_store`.
pub fn create_blob_store(settings: &Settings) -> Arc<dyn BlobStorePort> {
    Arc::new(LocalBlobStoreAdapter::new(_local_blob_root(settings)))
}

fn _local_blob_root(settings: &Settings) -> PathBuf {
    PathBuf::from(&settings.data_dir).join("uploads")
}
