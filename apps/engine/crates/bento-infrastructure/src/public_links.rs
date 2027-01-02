//! Wires public links (`docs/api/public-links-contract.md`) over the storage pipeline.

use std::sync::Arc;

use async_trait::async_trait;

use bento_adapters::public_links::HttpPublicLinkHost;
use bento_adapters::sync::SQLiteSyncStateStore;
use bento_application::public_links::PublicLinksService;
use bento_domain::errors::DomainError;
use bento_domain::playback::{PLAYBACK_SPEC, PlaybackSpec, TRANSCODE_UNSUPPORTED, transcode_timeout};
use bento_domain::public_links::{self, video_bitrate_for};
use bento_domain::storage::BlobKind;
use bento_ports::content::AssetContentPort;
use bento_ports::media::BlobRefCatalogPort;
use bento_ports::playback::{PlaybackSource, PlaybackSourcePort, TranscodeOutcome};
use bento_ports::public_links::{LinkSource, LinkVideo, PublicLinkSourcePort};
use bento_ports::repositories::AssetRepositoryPort;

use crate::services;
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

/// The preview, the original and link-sized videos, from the local cache or downloaded from Telegram on demand.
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

    async fn video(&self, asset_id: &str, max_bytes: i64) -> Result<LinkVideo, DomainError> {
        let components = &self.0;
        let asset = components
            .assets
            .get(asset_id)
            .await?
            .filter(|asset| !asset.is_deleted())
            .ok_or_else(|| DomainError::asset_not_found(asset_id))?;
        let (width, height) = playback_size(asset.metadata.width, asset.metadata.height);

        // The playback copy is already a 720p H.264 MP4: send it when it fits.
        if let Some(copy) = components
            .blob_refs
            .latest_for_asset(asset_id, BlobKind::Playback)
            .await?
            && copy.size_bytes > 0
            && copy.size_bytes <= max_bytes
            && let Ok(path) = components.content.blob_path(&copy).await
        {
            return Ok(LinkVideo {
                path,
                width,
                height,
                duration_ms: asset.metadata.duration_ms,
                temporary: false,
            });
        }

        let Some(video_bitrate) = video_bitrate_for(
            asset.metadata.duration_ms.unwrap_or(0),
            max_bytes,
            PLAYBACK_SPEC.video_bitrate,
            PLAYBACK_SPEC.audio_bitrate,
        ) else {
            return Err(public_links::video_too_long(asset_id));
        };
        // A local original (or, on Android, the phone's own file) first; else download it.
        let source = match services::get_playback_source(
            &components.settings,
            &components.session_factory,
            components.blob_refs.clone() as Arc<dyn BlobRefCatalogPort>,
            components.resolver.clone() as Arc<dyn bento_ports::media::BlobPathResolverPort>,
        )
        .resolve(&asset)
        .await?
        {
            Some(source) => source,
            None => PlaybackSource::Path(components.content.materialize_original(asset_id).await?),
        };
        let directory = components.data_dir.join("cache").join("media").join("public-links");
        tokio::fs::create_dir_all(&directory)
            .await
            .map_err(|_| DomainError::simple("internal_error", "No room for the link's video"))?;
        let output = directory.join(format!("{}.mp4", uuid::Uuid::new_v4().simple()));
        let transcoder = services::get_video_transcoder(&components.settings);
        // A light source (a screencast, an old phone video) must not come out heavier than it went in.
        let video_bitrate = match (asset.metadata.duration_ms, asset.metadata.size_bytes) {
            (Some(duration_ms), size) if duration_ms > 0 && size > 0 => {
                let source = (size as f64 * 8.0 / (duration_ms as f64 / 1000.0)) as i64;
                video_bitrate.min((source - PLAYBACK_SPEC.audio_bitrate).max(300_000))
            }
            _ => video_bitrate,
        };
        let mut spec = PlaybackSpec {
            video_bitrate,
            // Passing a heavy AAC track through could break the budget.
            max_audio_passthrough: PLAYBACK_SPEC.audio_bitrate,
            ..PLAYBACK_SPEC
        };
        let mut outcome = transcode(transcoder.as_ref(), &source, &output, &spec, asset.metadata.duration_ms).await;
        // Encoders overshoot on busy scenes: one more try, scaled down to what is missing.
        if let Ok(done) = &outcome
            && done.size_bytes > max_bytes
        {
            let scale = max_bytes as f64 / done.size_bytes as f64 * 0.9;
            spec.video_bitrate = ((spec.video_bitrate as f64 * scale) as i64).max(1);
            outcome = transcode(transcoder.as_ref(), &source, &output, &spec, asset.metadata.duration_ms).await;
        }
        match outcome {
            Ok(done) if done.size_bytes <= max_bytes => Ok(LinkVideo {
                path: output,
                width: Some(done.width),
                height: Some(done.height),
                duration_ms: done.duration_ms.or(asset.metadata.duration_ms),
                temporary: true,
            }),
            Ok(_) => {
                let _ = tokio::fs::remove_file(&output).await;
                Err(public_links::video_too_long(asset_id))
            }
            Err(error) => {
                let _ = tokio::fs::remove_file(&output).await;
                if error.code == TRANSCODE_UNSUPPORTED {
                    Err(public_links::video_unsupported(asset_id))
                } else {
                    Err(error)
                }
            }
        }
    }
}

async fn transcode(
    transcoder: &dyn bento_ports::playback::VideoTranscoderPort,
    source: &PlaybackSource,
    output: &std::path::Path,
    spec: &PlaybackSpec,
    duration_ms: Option<i64>,
) -> Result<TranscodeOutcome, DomainError> {
    tokio::time::timeout(
        transcode_timeout(duration_ms),
        transcoder.transcode(source, output, spec),
    )
    .await
    .unwrap_or_else(|_| Err(DomainError::simple("transcode_failed", "The video took too long")))
}

/// The original's size scaled so its shorter side is at most 720 px, as the playback copy does.
fn playback_size(width: Option<i64>, height: Option<i64>) -> (Option<i64>, Option<i64>) {
    match (width, height) {
        (Some(width), Some(height)) if width > 0 && height > 0 => {
            let short = width.min(height);
            if short <= PLAYBACK_SPEC.short_side {
                return (Some(width), Some(height));
            }
            let scale = PLAYBACK_SPEC.short_side as f64 / short as f64;
            let even = |value: f64| ((value / 2.0).round() as i64 * 2).max(2);
            (Some(even(width as f64 * scale)), Some(even(height as f64 * scale)))
        }
        _ => (None, None),
    }
}
