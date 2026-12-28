//! The guided cleanup's thumbnail reader: the difference hash of an asset's 256 px thumbnail, from the local or
//! cached thumbnail file when there is one, else from its thumbnail pack (the same bytes the photo grid shows).

use std::sync::Arc;

use async_trait::async_trait;

use bento_adapters::media::SQLiteBlobRefCatalog;
use bento_adapters::media::perceptual_hash::dhash_of_bytes;
use bento_adapters::storage::cache::CachedBlobPathResolver;
use bento_application::thumbnail_packs::ThumbnailPackReader;
use bento_domain::errors::DomainError;
use bento_domain::storage::BlobKind;
use bento_ports::cleanup::ThumbnailHashPort;
use bento_ports::media::BlobRefCatalogPort;

pub struct ThumbnailDhashReader {
    blob_refs: Arc<SQLiteBlobRefCatalog>,
    resolver: Arc<CachedBlobPathResolver>,
    packs: Arc<ThumbnailPackReader>,
}

impl ThumbnailDhashReader {
    pub fn new(
        blob_refs: Arc<SQLiteBlobRefCatalog>,
        resolver: Arc<CachedBlobPathResolver>,
        packs: Arc<ThumbnailPackReader>,
    ) -> Self {
        Self {
            blob_refs,
            resolver,
            packs,
        }
    }
}

#[async_trait]
impl ThumbnailHashPort for ThumbnailDhashReader {
    async fn thumbnail_dhash(&self, asset_id: &str) -> Result<Option<u64>, DomainError> {
        let local =
            match BlobRefCatalogPort::latest_for_asset(self.blob_refs.as_ref(), asset_id, BlobKind::Thumbnail).await? {
                // Not local nor cached: try the pack.
                Some(blob_ref) => self.resolver.resolve(&blob_ref).ok().filter(|path| path.is_file()),
                None => None,
            };
        let bytes = match local {
            Some(path) => tokio::fs::read(path).await.ok(),
            None => self.packs.read_thumbnail(asset_id).await?.map(|packed| packed.data),
        };
        // No thumbnail yet (a photo still being processed): not unreadable, so it is hashed on a later review.
        let Some(bytes) = bytes else {
            return Err(DomainError::simple(
                "thumbnail_not_ready",
                "The thumbnail is not available yet",
            ));
        };
        tokio::task::spawn_blocking(move || dhash_of_bytes(&bytes))
            .await
            .map_err(|error| DomainError::invalid(format!("thumbnail hash task failed: {error}")))
    }
}
