//! Public links: show one photo to anyone, encrypted on this device (`docs/api/public-links-contract.md`).
//!
//! The links this device created are kept in its local sync state (`public_links:v1`), key included, so the person
//! can copy a link again or delete it. They are not synced to the other devices.

use std::sync::{Arc, OnceLock};

use chrono::{DateTime, Utc};
use tokio::sync::Mutex;
use tracing::info;

use bento_domain::assets::{Asset, AssetKind};
use bento_domain::errors::DomainError;
use bento_domain::public_links::{
    self, LinkHeader, LinkQuality, PublicLink, SHOWABLE_TYPES, frame_payload, link_url, outgoing_name, prune,
    sniff_showable, standard_size,
};
use bento_ports::public_links::{PublicLinkHostPort, PublicLinkSourcePort};
use bento_ports::repositories::AssetRepositoryPort;
use bento_ports::sync::SyncStateStorePort;

/// Where this device keeps its links.
pub const STORE_KEY: &str = "public_links:v1";

pub type Now = Arc<dyn Fn() -> DateTime<Utc> + Send + Sync>;

/// What the person asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CreateLink {
    pub quality: LinkQuality,
    pub ttl_days: u32,
    /// Point the link at the English page.
    pub english: bool,
}

#[derive(Clone)]
pub struct PublicLinksService {
    assets: Arc<dyn AssetRepositoryPort>,
    source: Arc<dyn PublicLinkSourcePort>,
    host: Arc<dyn PublicLinkHostPort>,
    store: Arc<dyn SyncStateStorePort>,
    now: Now,
}

/// One writer at a time for the stored list (the service is built per request).
fn store_lock() -> &'static Mutex<()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
}

impl PublicLinksService {
    pub fn new(
        assets: Arc<dyn AssetRepositoryPort>,
        source: Arc<dyn PublicLinkSourcePort>,
        host: Arc<dyn PublicLinkHostPort>,
        store: Arc<dyn SyncStateStorePort>,
    ) -> Self {
        Self {
            assets,
            source,
            host,
            store,
            now: Arc::new(Utc::now),
        }
    }

    pub fn with_clock(mut self, now: Now) -> Self {
        self.now = now;
        self
    }

    /// Live links, newest first; `asset_id` narrows them to one photo.
    pub async fn list(&self, asset_id: Option<&str>) -> Result<Vec<PublicLink>, DomainError> {
        let links = prune(self.load().await?, (self.now)());
        Ok(match asset_id {
            Some(asset_id) => links.into_iter().filter(|link| link.asset_id == asset_id).collect(),
            None => links,
        })
    }

    pub async fn create(&self, asset_id: &str, request: CreateLink) -> Result<PublicLink, DomainError> {
        let asset = match self.assets.get(asset_id).await? {
            Some(asset) if !asset.is_deleted() => asset,
            _ => return Err(DomainError::asset_not_found(asset_id)),
        };
        if asset.kind != AssetKind::Image {
            return Err(public_links::not_a_photo(asset_id));
        }
        let (bytes, mime_type) = self.photo_bytes(&asset, request.quality).await?;
        let (width, height) = match request.quality {
            LinkQuality::Standard => standard_size(asset.metadata.width, asset.metadata.height),
            LinkQuality::Original => (asset.metadata.width, asset.metadata.height),
        };
        let filename = outgoing_name(&asset.filename, mime_type);
        let header = LinkHeader {
            v: 1,
            name: filename.clone(),
            mime_type: mime_type.to_string(),
            width,
            height,
        };
        let payload = frame_payload(&header, &bytes)?;
        drop(bytes);
        let published = self.host.publish(payload, request.ttl_days).await?;
        let link = PublicLink {
            url: link_url(self.host.site(), &published.id, &published.key, request.english),
            id: published.id,
            asset_id: asset.id.clone(),
            filename,
            quality: request.quality,
            delete_token: published.delete_token,
            size_bytes: published.size_bytes,
            created_at: (self.now)(),
            expires_at: published.expires_at,
        };
        let _guard = store_lock().lock().await;
        let mut links = self.load().await?;
        links.push(link.clone());
        self.save(links).await?;
        Ok(link)
    }

    /// Deletes the link on the service, then forgets it here.
    pub async fn delete(&self, link_id: &str) -> Result<(), DomainError> {
        let _guard = store_lock().lock().await;
        let links = self.load().await?;
        let Some(link) = links.iter().find(|link| link.id == link_id).cloned() else {
            return Err(public_links::link_not_found(link_id));
        };
        self.host.revoke(&link.id, &link.delete_token).await?;
        self.save(links.into_iter().filter(|kept| kept.id != link_id).collect())
            .await
    }

    async fn photo_bytes(&self, asset: &Asset, quality: LinkQuality) -> Result<(Vec<u8>, &'static str), DomainError> {
        if quality == LinkQuality::Original && !SHOWABLE_TYPES.contains(&asset.metadata.mime_type.as_str()) {
            return Err(public_links::original_not_showable(&asset.metadata.mime_type));
        }
        if quality == LinkQuality::Original && asset.metadata.size_bytes > public_links::MAX_PAYLOAD_BYTES as i64 {
            return Err(public_links::too_large());
        }
        let source = match quality {
            LinkQuality::Standard => self.source.standard(&asset.id).await?,
            LinkQuality::Original => self.source.original(&asset.id).await?,
        };
        let bytes = tokio::fs::read(&source.path)
            .await
            .map_err(|_| DomainError::asset_not_found(&asset.id))?;
        // What goes out is what the bytes are, whatever the catalog says.
        match sniff_showable(&bytes) {
            Some(mime_type) => Ok((bytes, mime_type)),
            None => Err(public_links::original_not_showable(&asset.metadata.mime_type)),
        }
    }

    async fn load(&self) -> Result<Vec<PublicLink>, DomainError> {
        let Some(raw) = self.store.get_value(STORE_KEY).await? else {
            return Ok(Vec::new());
        };
        Ok(serde_json::from_str(&raw).unwrap_or_else(|_| {
            info!("The stored public links could not be read; starting a new list");
            Vec::new()
        }))
    }

    async fn save(&self, links: Vec<PublicLink>) -> Result<(), DomainError> {
        let links = prune(links, (self.now)());
        let raw =
            serde_json::to_string(&links).map_err(|error| DomainError::simple("internal_error", error.to_string()))?;
        self.store.set_value(STORE_KEY, &raw).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::media::test_support::{FakeAssets, make_asset};
    use async_trait::async_trait;
    use bento_domain::assets::ProcessingState;
    use bento_ports::public_links::{LinkSource, PublishedLink};
    use chrono::{Duration, TimeZone};
    use parking_lot::Mutex as SyncMutex;
    use std::collections::HashMap;
    use std::path::PathBuf;

    struct Files {
        standard: PathBuf,
        original: PathBuf,
    }

    #[async_trait]
    impl PublicLinkSourcePort for Files {
        async fn standard(&self, _: &str) -> Result<LinkSource, DomainError> {
            Ok(LinkSource {
                path: self.standard.clone(),
            })
        }
        async fn original(&self, _: &str) -> Result<LinkSource, DomainError> {
            Ok(LinkSource {
                path: self.original.clone(),
            })
        }
    }

    #[derive(Default)]
    struct Host {
        published: SyncMutex<Vec<(Vec<u8>, u32)>>,
        revoked: SyncMutex<Vec<(String, String)>>,
    }

    #[async_trait]
    impl PublicLinkHostPort for Host {
        fn site(&self) -> &str {
            "https://bento.example"
        }
        async fn publish(&self, payload: Vec<u8>, ttl_days: u32) -> Result<PublishedLink, DomainError> {
            let mut published = self.published.lock();
            published.push((payload, ttl_days));
            Ok(PublishedLink {
                id: format!("Link{:012}", published.len()),
                key: "KEY".into(),
                delete_token: format!("token{}", published.len()),
                size_bytes: 100,
                expires_at: now() + Duration::days(i64::from(ttl_days)),
            })
        }
        async fn revoke(&self, id: &str, token: &str) -> Result<(), DomainError> {
            self.revoked.lock().push((id.into(), token.into()));
            Ok(())
        }
    }

    #[derive(Default)]
    struct Store(SyncMutex<HashMap<String, String>>);

    #[async_trait]
    impl bento_ports::sync::SyncStateRepositoryPort for Store {
        async fn get_value(&self, key: &str) -> Result<Option<String>, DomainError> {
            Ok(self.0.lock().get(key).cloned())
        }
        async fn set_value(&self, key: &str, value: &str) -> Result<(), DomainError> {
            self.0.lock().insert(key.into(), value.into());
            Ok(())
        }
        async fn is_batch_applied(&self, _: &str) -> Result<bool, DomainError> {
            Ok(false)
        }
    }

    #[async_trait]
    impl SyncStateStorePort for Store {
        async fn delete_value(&self, key: &str) -> Result<(), DomainError> {
            self.0.lock().remove(key);
            Ok(())
        }
    }

    fn now() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2027, 1, 1, 12, 0, 0).unwrap()
    }

    fn photo(id: &str, filename: &str, mime: &str) -> Asset {
        let mut asset = make_asset(id, AssetKind::Image, ProcessingState::Indexed);
        asset.filename = filename.into();
        asset.metadata.mime_type = mime.into();
        asset.metadata.width = Some(4000);
        asset.metadata.height = Some(3000);
        asset.metadata.size_bytes = 5_000_000;
        asset
    }

    struct Setup {
        service: PublicLinksService,
        host: Arc<Host>,
        _dir: tempfile::TempDir,
    }

    fn setup(assets: Vec<Asset>) -> Setup {
        let dir = tempfile::tempdir().unwrap();
        let standard = dir.path().join("preview");
        let original = dir.path().join("original");
        std::fs::write(&standard, b"RIFF\0\0\0\0WEBPVP8 preview").unwrap();
        std::fs::write(&original, [0xFF, 0xD8, 0xFF, 0xE0, 1, 2, 3]).unwrap();
        let host = Arc::new(Host::default());
        let service = PublicLinksService::new(
            Arc::new(FakeAssets::with(assets)),
            Arc::new(Files { standard, original }),
            host.clone(),
            Arc::new(Store::default()),
        )
        .with_clock(Arc::new(now));
        Setup {
            service,
            host,
            _dir: dir,
        }
    }

    const STANDARD: CreateLink = CreateLink {
        quality: LinkQuality::Standard,
        ttl_days: 7,
        english: false,
    };

    fn header_of(payload: &[u8]) -> serde_json::Value {
        let length = u32::from_be_bytes(payload[..4].try_into().unwrap()) as usize;
        serde_json::from_slice(&payload[4..4 + length]).unwrap()
    }

    #[tokio::test]
    async fn a_standard_link_sends_the_preview_under_its_real_type_and_is_kept() {
        let setup = setup(vec![photo("asset_1", "IMG_1.HEIC", "image/heic")]);
        let link = setup.service.create("asset_1", STANDARD).await.unwrap();
        assert_eq!(link.url, "https://bento.example/s/Link000000000001#KEY");
        assert_eq!(link.filename, "IMG_1.webp");
        assert_eq!(link.expires_at, now() + Duration::days(7));
        let published = setup.host.published.lock().clone();
        assert_eq!(published[0].1, 7);
        assert_eq!(
            header_of(&published[0].0),
            serde_json::json!({"v": 1, "name": "IMG_1.webp", "type": "image/webp", "width": 1600, "height": 1200})
        );
        assert_eq!(setup.service.list(None).await.unwrap(), vec![link.clone()]);
        assert_eq!(setup.service.list(Some("asset_1")).await.unwrap().len(), 1);
        assert!(setup.service.list(Some("asset_2")).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn an_original_link_sends_the_file_when_a_browser_can_show_it() {
        let setup = setup(vec![
            photo("asset_1", "playa.jpg", "image/jpeg"),
            photo("asset_2", "IMG_2.HEIC", "image/heic"),
        ]);
        let request = CreateLink {
            quality: LinkQuality::Original,
            ttl_days: 1,
            english: true,
        };
        let link = setup.service.create("asset_1", request).await.unwrap();
        assert_eq!(link.url, "https://bento.example/en/s/Link000000000001#KEY");
        assert_eq!(link.quality, LinkQuality::Original);
        let (payload, days) = setup.host.published.lock()[0].clone();
        assert_eq!(days, 1);
        assert_eq!(header_of(&payload)["width"], 4000);
        assert!(payload.ends_with(&[0xFF, 0xD8, 0xFF, 0xE0, 1, 2, 3]));
        let refused = setup.service.create("asset_2", request).await.unwrap_err();
        assert_eq!(refused.code, "public_link_original_unsupported");
    }

    #[tokio::test]
    async fn only_live_photos_get_links() {
        let mut video = photo("video_1", "clip.mp4", "video/mp4");
        video.kind = AssetKind::Video;
        let setup = setup(vec![video]);
        assert_eq!(
            setup.service.create("video_1", STANDARD).await.unwrap_err().code,
            "public_link_photos_only"
        );
        assert_eq!(
            setup.service.create("missing", STANDARD).await.unwrap_err().code,
            "asset_not_found"
        );
    }

    #[tokio::test]
    async fn deleting_revokes_on_the_service_and_forgets_the_link() {
        let setup = setup(vec![photo("asset_1", "playa.jpg", "image/jpeg")]);
        let first = setup.service.create("asset_1", STANDARD).await.unwrap();
        let second = setup.service.create("asset_1", STANDARD).await.unwrap();
        setup.service.delete(&first.id).await.unwrap();
        assert_eq!(
            setup.host.revoked.lock().clone(),
            vec![(first.id.clone(), first.delete_token.clone())]
        );
        assert_eq!(setup.service.list(None).await.unwrap(), vec![second]);
        assert_eq!(
            setup.service.delete(&first.id).await.unwrap_err().code,
            "public_link_not_found"
        );
    }

    #[tokio::test]
    async fn expired_links_drop_out_of_the_list() {
        let setup = setup(vec![photo("asset_1", "playa.jpg", "image/jpeg")]);
        setup
            .service
            .create(
                "asset_1",
                CreateLink {
                    ttl_days: 1,
                    ..STANDARD
                },
            )
            .await
            .unwrap();
        let later = setup.service.clone().with_clock(Arc::new(|| now() + Duration::days(2)));
        assert!(later.list(None).await.unwrap().is_empty());
    }
}
