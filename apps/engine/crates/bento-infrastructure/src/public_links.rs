//! Wires public links (`docs/api/public-links-contract.md`) over the storage pipeline.

use std::sync::Arc;

use async_trait::async_trait;

use bento_adapters::public_links::HttpPublicLinkHost;
use bento_adapters::sync::SQLiteSyncStateStore;
use bento_application::public_links::PublicLinksService;
use bento_domain::errors::DomainError;
use bento_ports::content::AssetContentPort;
use bento_ports::public_links::{LinkSource, PublicLinkSourcePort};

use crate::storage_pipeline::StoragePipelineComponents;

/// Points links at a local Pages dev server (`wrangler pages dev`) or a test double.
pub const ENDPOINT_VARIABLE: &str = "BENTO_PUBLIC_LINKS_ENDPOINT";

/// Links reach the real service only from the real Telegram backend, or when an endpoint is named: the fake cloud
/// (development, tests, screenshots) never uploads anywhere by itself.
pub fn available(components: &StoragePipelineComponents) -> bool {
    let settings = &components.settings;
    settings.storage_backend == "telegram"
        || endpoint().is_some()
        // Tests and local development point the fake backend at a stand-in site.
        || (settings.storage_backend == "fake" && !settings.public_site_url.trim().is_empty())
}

fn endpoint() -> Option<String> {
    std::env::var(ENDPOINT_VARIABLE)
        .ok()
        .filter(|value| !value.trim().is_empty())
}

pub fn public_links_service(components: &Arc<StoragePipelineComponents>) -> Result<PublicLinksService, DomainError> {
    if !available(components) {
        return Err(DomainError::simple(
            "public_link_unavailable",
            "Public links need the Telegram backend",
        ));
    }
    let site = Some(components.settings.public_site_url.clone());
    Ok(PublicLinksService::new(
        components.assets.clone(),
        Arc::new(PipelineSource(components.clone())),
        Arc::new(HttpPublicLinkHost::new(site, endpoint())?),
        Arc::new(SQLiteSyncStateStore::new(components.session_factory.clone())),
    ))
}

/// The preview and the original, from the local cache or downloaded from Telegram on demand.
struct PipelineSource(Arc<StoragePipelineComponents>);

#[async_trait]
impl PublicLinkSourcePort for PipelineSource {
    async fn standard(&self, asset_id: &str) -> Result<LinkSource, DomainError> {
        let file = self.0.files.preview_file(asset_id).await?;
        Ok(LinkSource {
            path: self.0.content.blob_path(&file.blob_ref).await?,
        })
    }

    async fn original(&self, asset_id: &str) -> Result<LinkSource, DomainError> {
        Ok(LinkSource {
            path: self.0.content.materialize_original(asset_id).await?,
        })
    }
}
