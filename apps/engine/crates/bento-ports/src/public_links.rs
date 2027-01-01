//! Public links: where the photo comes from and the service that holds the encrypted copies.

use std::path::PathBuf;

use async_trait::async_trait;
use chrono::{DateTime, Utc};

use bento_domain::errors::DomainError;

/// A local plaintext file of the photo (cached; callers must not delete it).
#[derive(Debug, Clone, PartialEq)]
pub struct LinkSource {
    pub path: PathBuf,
}

/// The files a public link can send.
#[async_trait]
pub trait PublicLinkSourcePort: Send + Sync {
    /// The preview (at most 1600 px), downloaded into the cache if needed.
    async fn standard(&self, asset_id: &str) -> Result<LinkSource, DomainError>;
    /// The original as it was backed up.
    async fn original(&self, asset_id: &str) -> Result<LinkSource, DomainError>;
}

/// What the service answered for one stored link. `key` is the base64url AES-256 key the host generated and used;
/// it never left the device.
#[derive(Debug, Clone, PartialEq)]
pub struct PublishedLink {
    pub id: String,
    pub key: String,
    pub delete_token: String,
    pub size_bytes: i64,
    pub expires_at: DateTime<Utc>,
}

/// The public links service (`docs/api/public-links-contract.md`): encrypts on the device, stores only ciphertext.
#[async_trait]
pub trait PublicLinkHostPort: Send + Sync {
    /// The site links point at, such as `https://bentocloud.app`.
    fn site(&self) -> &str;
    /// Encrypts `payload` with a fresh key and stores it for `ttl_days`.
    async fn publish(&self, payload: Vec<u8>, ttl_days: u32) -> Result<PublishedLink, DomainError>;
    /// Deletes a link; a link already gone is not an error.
    async fn revoke(&self, id: &str, delete_token: &str) -> Result<(), DomainError>;
}
