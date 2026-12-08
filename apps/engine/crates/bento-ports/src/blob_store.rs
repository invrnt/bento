//! Port of `bento/ports/blob_store.py`. Owner: see docs/architecture/rust-migration.md.
//!
//! Python's `RemoteBlobStorePort.store` widens `BlobStorePort.store` with `space_id`. Rust cannot overload a
//! supertrait method, so both share one `store` whose keyword arguments with defaults live in [`StoreOptions`]
//! (`encryption`, `space_id`). Local stores ignore `space_id`; remote stores ignore `encryption` (always v2 AEAD).

use std::path::{Path, PathBuf};

use async_trait::async_trait;

use bento_domain::assets::AssetMetadata;
use bento_domain::errors::DomainError;
use bento_domain::security::EncryptionMetadata;
use bento_domain::spaces::PERSONAL_SPACE_ID;
use bento_domain::storage::{BlobKind, BlobRef};

/// Keyword arguments of `store` that have defaults in Python.
#[derive(Debug, Clone, PartialEq)]
pub struct StoreOptions {
    /// Python default: `None`.
    pub encryption: Option<EncryptionMetadata>,
    /// The space whose Files channel and keyring receive the blob (remote stores only). Default `personal`.
    pub space_id: String,
}

impl Default for StoreOptions {
    fn default() -> Self {
        Self {
            encryption: None,
            space_id: PERSONAL_SPACE_ID.to_string(),
        }
    }
}

#[async_trait]
pub trait BlobStorePort: Send + Sync {
    async fn probe(&self) -> Result<bool, DomainError>;

    async fn store(
        &self,
        source_ref: &str,
        asset_id: Option<&str>,
        kind: BlobKind,
        metadata: &AssetMetadata,
        options: StoreOptions,
    ) -> Result<BlobRef, DomainError>;

    async fn get(&self, blob_id: &str) -> Result<Option<BlobRef>, DomainError>;

    async fn download(&self, blob_ref: &BlobRef, destination_path: &Path) -> Result<PathBuf, DomainError>;

    async fn delete(&self, blob_id: &str) -> Result<(), DomainError>;
}

#[derive(Debug, Clone, PartialEq)]
pub struct RemoteBlobUpload {
    pub source_ref: String,
    pub asset_id: Option<String>,
    pub kind: BlobKind,
    pub metadata: AssetMetadata,
    /// The space whose Files channel and keyring receive the blob. Python default: `PERSONAL_SPACE_ID`.
    pub space_id: String,
}

/// Blob stores whose refs are self-describing (Telegram parts). Deletion and range reads take the ref itself.
///
/// Every ref names its space (`BlobRef.space_id`): reads and deletes use that space's channel and keyring.
/// `store` (inherited from [`BlobStorePort`]) honours `StoreOptions::space_id`.
#[async_trait]
pub trait RemoteBlobStorePort: BlobStorePort {
    /// Like `store` for each upload (same order), sending small blobs together in albums of up to 10.
    async fn store_many(&self, uploads: &[RemoteBlobUpload]) -> Result<Vec<BlobRef>, DomainError>;

    async fn delete_ref(&self, blob_ref: &BlobRef) -> Result<(), DomainError>;

    /// Decrypted plaintext bytes `[start, start+length)`.
    async fn read_range(&self, blob_ref: &BlobRef, start: i64, length: i64) -> Result<Vec<u8>, DomainError>;
}
