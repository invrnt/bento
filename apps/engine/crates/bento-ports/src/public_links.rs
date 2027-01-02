//! Public links: where the photos and videos come from and the service that holds the encrypted copies.

use std::path::PathBuf;

use async_trait::async_trait;
use chrono::{DateTime, Utc};

use bento_domain::errors::DomainError;

/// A local plaintext file of the photo (cached; callers must not delete it).
#[derive(Debug, Clone, PartialEq)]
pub struct LinkSource {
    pub path: PathBuf,
}

/// A video ready for a link: H.264/AAC MP4, at most 720p. `temporary` files were made for this link and the caller
/// deletes them; others are cached copies and must be left alone.
#[derive(Debug, Clone, PartialEq)]
pub struct LinkVideo {
    pub path: PathBuf,
    pub width: Option<i64>,
    pub height: Option<i64>,
    pub duration_ms: Option<i64>,
    pub temporary: bool,
}

/// The files a public link can send.
#[async_trait]
pub trait PublicLinkSourcePort: Send + Sync {
    /// The preview (at most 1600 px), downloaded into the cache if needed.
    async fn standard(&self, asset_id: &str) -> Result<LinkSource, DomainError>;
    /// The original as it was backed up.
    async fn original(&self, asset_id: &str) -> Result<LinkSource, DomainError>;
    /// A copy of a video browsers play, at most `max_bytes`: the playback copy when there is one that fits, else made
    /// on this device. Fails with `public_link_video_too_long` or `public_link_video_unsupported`.
    async fn video(&self, asset_id: &str, max_bytes: i64) -> Result<LinkVideo, DomainError>;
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
    /// Encrypts each payload with one fresh key (a nonce each) and stores them as one multi-part link; part 0 is the
    /// manifest. A link whose parts did not all arrive is deleted before the error returns.
    async fn publish_parts(&self, payloads: Vec<Vec<u8>>, ttl_days: u32) -> Result<PublishedLink, DomainError>;
    /// Deletes a link; a link already gone is not an error.
    async fn revoke(&self, id: &str, delete_token: &str) -> Result<(), DomainError>;
}
