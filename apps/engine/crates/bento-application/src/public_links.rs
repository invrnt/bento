//! Public links: show a photo, a video or an album to anyone, encrypted on this device
//! (`docs/api/public-links-contract.md`).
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
    self, LinkHeader, LinkKind, LinkQuality, MAX_ALBUM_ITEMS, MAX_LINK_BYTES, MAX_VIDEO_BYTES, OutgoingItem,
    PART_OVERHEAD_BYTES, PublicLink, SHOWABLE_TYPES, frame_payload, link_url, multipart_payloads, outgoing_name, prune,
    sniff_showable, standard_size,
};
use bento_ports::public_links::{PublicLinkHostPort, PublicLinkSourcePort};
use bento_ports::repositories::AssetRepositoryPort;
use bento_ports::sync::SyncStateStorePort;

/// Where this device keeps its links.
pub const STORE_KEY: &str = "public_links:v1";

pub type Now = Arc<dyn Fn() -> DateTime<Utc> + Send + Sync>;

/// An album or a selection of photos and videos to share as one link.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreateAlbumLink {
    /// In the order the recipient sees them.
    pub asset_ids: Vec<String>,
    /// Shown as the page's title.
    pub title: Option<String>,
    /// The album they come from, so its links can be listed.
    pub album_id: Option<String>,
    pub ttl_days: u32,
    pub english: bool,
}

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

    /// Live links, newest first; `asset_id` narrows them to one photo or video's own links, `album_id` to an album's.
    pub async fn list(&self, asset_id: Option<&str>) -> Result<Vec<PublicLink>, DomainError> {
        self.list_for(asset_id, None).await
    }

    pub async fn list_for(
        &self,
        asset_id: Option<&str>,
        album_id: Option<&str>,
    ) -> Result<Vec<PublicLink>, DomainError> {
        let links = prune(self.load().await?, (self.now)());
        Ok(links
            .into_iter()
            .filter(|link| asset_id.is_none_or(|id| link.kind != LinkKind::Album && link.asset_id == id))
            .filter(|link| album_id.is_none_or(|id| link.album_id.as_deref() == Some(id)))
            .collect())
    }

    /// A link to one photo or one video.
    pub async fn create(&self, asset_id: &str, request: CreateLink) -> Result<PublicLink, DomainError> {
        let asset = self.live_asset(asset_id).await?;
        match asset.kind {
            AssetKind::Image => {}
            AssetKind::Video => return self.create_video(asset, request).await,
            _ => return Err(public_links::not_a_photo(asset_id)),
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
            kind: LinkKind::Photo,
            asset_ids: Vec::new(),
            album_id: None,
            filename,
            quality: request.quality,
            delete_token: published.delete_token,
            size_bytes: published.size_bytes,
            created_at: (self.now)(),
            expires_at: published.expires_at,
        };
        self.remember(link).await
    }

    /// A video goes as a multi-part link of one item: re-encoded to 720p, in chunks, with its preview as the poster.
    async fn create_video(&self, asset: Asset, request: CreateLink) -> Result<PublicLink, DomainError> {
        let item = self.video_item(&asset, MAX_VIDEO_BYTES).await?;
        let filename = item.name.clone();
        let payloads = multipart_payloads(None, vec![item])?;
        let published = self.host.publish_parts(payloads, request.ttl_days).await?;
        let link = PublicLink {
            url: link_url(self.host.site(), &published.id, &published.key, request.english),
            id: published.id,
            asset_id: asset.id.clone(),
            kind: LinkKind::Video,
            asset_ids: Vec::new(),
            album_id: None,
            filename,
            quality: LinkQuality::Standard,
            delete_token: published.delete_token,
            size_bytes: published.size_bytes,
            created_at: (self.now)(),
            expires_at: published.expires_at,
        };
        self.remember(link).await
    }

    /// An album (or a selection): photos in their standard size and videos re-encoded to 720p, at most
    /// [`MAX_ALBUM_ITEMS`] and [`MAX_LINK_BYTES`] together. Videos share what the photos leave.
    pub async fn create_album(&self, request: CreateAlbumLink) -> Result<PublicLink, DomainError> {
        let mut ids: Vec<String> = Vec::with_capacity(request.asset_ids.len());
        for id in &request.asset_ids {
            if !ids.contains(id) {
                ids.push(id.clone());
            }
        }
        if ids.is_empty() {
            return Err(DomainError::validation_failed(
                "An album link needs at least one item",
                None,
            ));
        }
        if ids.len() > MAX_ALBUM_ITEMS {
            return Err(public_links::too_many_items(ids.len()));
        }
        let mut assets = Vec::with_capacity(ids.len());
        for id in &ids {
            let asset = self.live_asset(id).await?;
            if !matches!(asset.kind, AssetKind::Image | AssetKind::Video) {
                return Err(public_links::not_a_photo(id));
            }
            assets.push(asset);
        }

        // Photos first: their size is known, and what is left goes to the videos.
        let mut items: Vec<Option<OutgoingItem>> = vec![None; assets.len()];
        let mut used = 0_i64;
        for (index, asset) in assets.iter().enumerate() {
            if asset.kind == AssetKind::Image {
                let item = self.photo_item(asset).await?;
                used += item.file.len() as i64 + 2 * PART_OVERHEAD_BYTES;
                items[index] = Some(item);
            }
        }
        let mut videos_left = assets.iter().filter(|asset| asset.kind == AssetKind::Video).count() as i64;
        for (index, asset) in assets.iter().enumerate() {
            if asset.kind != AssetKind::Video {
                continue;
            }
            let room = (MAX_LINK_BYTES - used - 1024 * 1024) / videos_left.max(1);
            if room <= 0 {
                return Err(public_links::too_large());
            }
            let item = self.video_item(asset, room.min(MAX_VIDEO_BYTES)).await?;
            used += item.file.len() as i64
                + item.poster.as_ref().map_or(0, |poster| poster.len() as i64)
                + 8 * PART_OVERHEAD_BYTES;
            videos_left -= 1;
            items[index] = Some(item);
        }

        let title = request
            .title
            .map(|title| title.trim().to_string())
            .filter(|title| !title.is_empty());
        let items: Vec<OutgoingItem> = items.into_iter().flatten().collect();
        let filename = title.clone().unwrap_or_else(|| items[0].name.clone());
        let payloads = multipart_payloads(title, items)?;
        let published = self.host.publish_parts(payloads, request.ttl_days).await?;
        let link = PublicLink {
            url: link_url(self.host.site(), &published.id, &published.key, request.english),
            id: published.id,
            asset_id: ids[0].clone(),
            kind: LinkKind::Album,
            asset_ids: ids,
            album_id: request.album_id,
            filename,
            quality: LinkQuality::Standard,
            delete_token: published.delete_token,
            size_bytes: published.size_bytes,
            created_at: (self.now)(),
            expires_at: published.expires_at,
        };
        self.remember(link).await
    }

    async fn live_asset(&self, asset_id: &str) -> Result<Asset, DomainError> {
        match self.assets.get(asset_id).await? {
            Some(asset) if !asset.is_deleted() => Ok(asset),
            _ => Err(DomainError::asset_not_found(asset_id)),
        }
    }

    async fn remember(&self, link: PublicLink) -> Result<PublicLink, DomainError> {
        let _guard = store_lock().lock().await;
        let mut links = self.load().await?;
        links.push(link.clone());
        self.save(links).await?;
        Ok(link)
    }

    async fn photo_item(&self, asset: &Asset) -> Result<OutgoingItem, DomainError> {
        let (file, mime_type, width, height) = match self.photo_bytes(asset, LinkQuality::Standard).await {
            Ok((file, mime_type)) => {
                let (width, height) = standard_size(asset.metadata.width, asset.metadata.height);
                (file, mime_type, width, height)
            }
            // A photo uploaded a moment ago may have no preview yet: a small original a browser shows will do.
            Err(error)
                if error.code == "asset_not_found"
                    && asset.metadata.size_bytes <= public_links::CHUNK_BYTES as i64
                    && SHOWABLE_TYPES.contains(&asset.metadata.mime_type.as_str()) =>
            {
                let (file, mime_type) = self.photo_bytes(asset, LinkQuality::Original).await?;
                (file, mime_type, asset.metadata.width, asset.metadata.height)
            }
            Err(error) => return Err(error),
        };
        Ok(OutgoingItem {
            name: outgoing_name(&asset.filename, mime_type),
            mime_type: mime_type.to_string(),
            width,
            height,
            duration_ms: None,
            file,
            poster: None,
        })
    }

    async fn video_item(&self, asset: &Asset, max_bytes: i64) -> Result<OutgoingItem, DomainError> {
        let video = self.source.video(&asset.id, max_bytes).await?;
        let read = tokio::fs::read(&video.path).await;
        if video.temporary {
            let _ = tokio::fs::remove_file(&video.path).await;
        }
        let file = read.map_err(|_| DomainError::asset_not_found(&asset.id))?;
        if file.len() as i64 > max_bytes {
            return Err(public_links::video_too_long(&asset.id));
        }
        // The preview is the poster; a video without one still plays.
        let poster = match self.source.standard(&asset.id).await {
            Ok(source) => tokio::fs::read(&source.path)
                .await
                .ok()
                .filter(|bytes| sniff_showable(bytes).is_some()),
            Err(_) => None,
        };
        Ok(OutgoingItem {
            name: video_name(&asset.filename),
            mime_type: "video/mp4".to_string(),
            width: video.width,
            height: video.height,
            duration_ms: video.duration_ms.or(asset.metadata.duration_ms),
            file,
            poster,
        })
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

/// `IMG_1.MOV` → `IMG_1.mp4`: what goes out is always an MP4.
fn video_name(filename: &str) -> String {
    let stem = match filename.rfind('.') {
        Some(dot) if dot > 0 => &filename[..dot],
        _ => filename,
    };
    format!("{stem}.mp4")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::media::test_support::{FakeAssets, make_asset};
    use async_trait::async_trait;
    use bento_domain::assets::ProcessingState;
    use bento_ports::public_links::{LinkSource, LinkVideo, PublishedLink};
    use chrono::{Duration, TimeZone};
    use parking_lot::Mutex as SyncMutex;
    use std::collections::HashMap;
    use std::path::PathBuf;

    struct Files {
        standard: PathBuf,
        original: PathBuf,
        /// What a re-encoded video weighs; the bytes are `7`.
        video_bytes: usize,
        dir: PathBuf,
        asked: SyncMutex<Vec<i64>>,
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
        async fn video(&self, asset_id: &str, max_bytes: i64) -> Result<LinkVideo, DomainError> {
            self.asked.lock().push(max_bytes);
            let path = self.dir.join(format!("{asset_id}.link.mp4"));
            std::fs::write(&path, vec![7; self.video_bytes.min(max_bytes as usize)]).unwrap();
            Ok(LinkVideo {
                path,
                width: Some(1280),
                height: Some(720),
                duration_ms: Some(83_000),
                temporary: true,
            })
        }
    }

    #[derive(Default)]
    struct Host {
        published: SyncMutex<Vec<(Vec<u8>, u32)>>,
        parts: SyncMutex<Vec<(Vec<Vec<u8>>, u32)>>,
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
        async fn publish_parts(&self, payloads: Vec<Vec<u8>>, ttl_days: u32) -> Result<PublishedLink, DomainError> {
            let mut parts = self.parts.lock();
            let size = payloads.iter().map(Vec::len).sum::<usize>() as i64;
            parts.push((payloads, ttl_days));
            Ok(PublishedLink {
                id: format!("Many{:012}", parts.len()),
                key: "KEY".into(),
                delete_token: format!("parts{}", parts.len()),
                size_bytes: size,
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
        files: Arc<Files>,
        _dir: tempfile::TempDir,
    }

    fn setup(assets: Vec<Asset>) -> Setup {
        setup_with_video(assets, 1000)
    }

    fn setup_with_video(assets: Vec<Asset>, video_bytes: usize) -> Setup {
        let dir = tempfile::tempdir().unwrap();
        let standard = dir.path().join("preview");
        let original = dir.path().join("original");
        std::fs::write(&standard, b"RIFF\0\0\0\0WEBPVP8 preview").unwrap();
        std::fs::write(&original, [0xFF, 0xD8, 0xFF, 0xE0, 1, 2, 3]).unwrap();
        let host = Arc::new(Host::default());
        let files = Arc::new(Files {
            standard,
            original,
            video_bytes,
            dir: dir.path().to_path_buf(),
            asked: SyncMutex::new(Vec::new()),
        });
        let service = PublicLinksService::new(
            Arc::new(FakeAssets::with(assets)),
            files.clone(),
            host.clone(),
            Arc::new(Store::default()),
        )
        .with_clock(Arc::new(now));
        Setup {
            service,
            host,
            files,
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

    fn video(id: &str, filename: &str) -> Asset {
        let mut asset = photo(id, filename, "video/quicktime");
        asset.kind = AssetKind::Video;
        asset
    }

    #[tokio::test]
    async fn only_live_photos_and_videos_get_links() {
        let mut document = photo("doc_1", "notes.pdf", "application/pdf");
        document.kind = AssetKind::Pdf;
        let setup = setup(vec![document]);
        assert_eq!(
            setup.service.create("doc_1", STANDARD).await.unwrap_err().code,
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

    fn manifest_of(parts: &[Vec<u8>]) -> serde_json::Value {
        header_of(&parts[0])
    }

    #[tokio::test]
    async fn a_video_link_sends_the_re_encoded_copy_in_parts_with_its_poster() {
        let setup = setup(vec![video("video_1", "IMG_7.MOV")]);
        let link = setup.service.create("video_1", STANDARD).await.unwrap();
        assert_eq!(link.kind, LinkKind::Video);
        assert_eq!(link.filename, "IMG_7.mp4");
        assert_eq!(link.url, "https://bento.example/s/Many000000000001#KEY");
        assert_eq!(setup.files.asked.lock().clone(), vec![MAX_VIDEO_BYTES]);
        let (parts, days) = setup.host.parts.lock()[0].clone();
        assert_eq!(days, 7);
        assert_eq!(
            manifest_of(&parts),
            serde_json::json!({"v": 2, "items": [{"name": "IMG_7.mp4", "type": "video/mp4", "width": 1280,
                "height": 720, "size": 1000, "duration_ms": 83_000, "poster": 1, "parts": [2]}]})
        );
        // The temporary copy is gone once sent.
        assert!(!setup._dir.path().join("video_1.link.mp4").exists());
        assert_eq!(setup.service.list(Some("video_1")).await.unwrap(), vec![link]);
    }

    #[tokio::test]
    async fn an_album_link_sends_photos_then_shares_the_rest_among_videos() {
        let setup = setup_with_video(
            vec![
                photo("asset_1", "a.HEIC", "image/heic"),
                video("video_1", "b.mov"),
                photo("asset_2", "c.jpg", "image/jpeg"),
                video("video_2", "d.mp4"),
            ],
            usize::MAX,
        );
        let link = setup
            .service
            .create_album(CreateAlbumLink {
                asset_ids: vec![
                    "asset_1".into(),
                    "video_1".into(),
                    "asset_2".into(),
                    "video_2".into(),
                    "asset_1".into(),
                ],
                title: Some("  Viaje ".into()),
                album_id: Some("album_1".into()),
                ttl_days: 1,
                english: true,
            })
            .await
            .unwrap();
        assert_eq!(link.kind, LinkKind::Album);
        assert_eq!(link.filename, "Viaje");
        assert_eq!(link.asset_ids, ["asset_1", "video_1", "asset_2", "video_2"]);
        assert!(link.url.starts_with("https://bento.example/en/s/"));
        let manifest = manifest_of(&setup.host.parts.lock()[0].0);
        assert_eq!(manifest["title"], "Viaje");
        let names: Vec<&str> = manifest["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|item| item["name"].as_str().unwrap())
            .collect();
        assert_eq!(names, ["a.webp", "b.mp4", "c.webp", "d.mp4"]);
        // The first video got half of what was left, the second the rest, both at most 90 MiB.
        let asked = setup.files.asked.lock().clone();
        assert_eq!(asked.len(), 2);
        assert_eq!(asked[0], MAX_VIDEO_BYTES);
        assert!(asked[1] <= MAX_VIDEO_BYTES && asked[1] > 0);
        assert_eq!(
            setup.service.list_for(None, Some("album_1")).await.unwrap(),
            vec![link.clone()]
        );
        // An album link is not one of its photos' own links.
        assert!(setup.service.list(Some("asset_1")).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn an_album_link_holds_at_most_fifty_items() {
        let assets: Vec<Asset> = (0..51)
            .map(|index| photo(&format!("asset_{index}"), "a.jpg", "image/jpeg"))
            .collect();
        let ids = assets.iter().map(|asset| asset.id.clone()).collect();
        let setup = setup(assets);
        let refused = setup
            .service
            .create_album(CreateAlbumLink {
                asset_ids: ids,
                title: None,
                album_id: None,
                ttl_days: 7,
                english: false,
            })
            .await
            .unwrap_err();
        assert_eq!(refused.code, "public_link_too_many_items");
        assert!(setup.host.parts.lock().is_empty());
    }
}
