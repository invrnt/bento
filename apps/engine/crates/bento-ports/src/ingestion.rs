//! Port of `bento/ports/ingestion.py`. Owner: see docs/architecture/rust-migration.md.
//!
//! What the media metadata extractor returns to the ingestion service.

use std::path::Path;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use serde_json::{Map, Value};

use bento_domain::assets::MediaSubtype;
use bento_domain::errors::DomainError;
use bento_domain::photo_time::CaptureEvidence;

/// Placeholder of `CaptureEvidence.uploaded_at` in extracted evidence; the ingestion service sets the real one.
pub const UNSET_UPLOADED_AT: DateTime<Utc> = DateTime::<Utc>::UNIX_EPOCH;

/// What the file says about the media itself, stored on `AssetMetadata` (`UploadAssetCommand.facts`).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct MediaFacts {
    /// Original, orientation applied.
    pub width: Option<i64>,
    pub height: Option<i64>,
    pub duration_ms: Option<i64>,
    /// 6 decimals; never sent to any service.
    pub gps_lat: Option<f64>,
    pub gps_lon: Option<f64>,
    pub camera_make: Option<String>,
    pub camera_model: Option<String>,
    pub media_subtype: Option<MediaSubtype>,
    pub motion_video_bytes: Option<i64>,
    /// EXIF 1-8.
    pub orientation: Option<i64>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ExtractedUploadMetadata {
    pub filename: String,
    pub mime_type: String,
    pub size_bytes: i64,
    pub sha256: String,
    pub exif: Option<Map<String, Value>>,
    /// `uploaded_at`/`zone` are filled by the ingestion service.
    pub evidence: CaptureEvidence,
    pub width: Option<i64>,
    pub height: Option<i64>,
    pub duration_ms: Option<i64>,
    pub orientation: Option<i64>,
    pub gps_lat: Option<f64>,
    pub gps_lon: Option<f64>,
    pub camera_make: Option<String>,
    pub camera_model: Option<String>,
    pub media_subtype: Option<MediaSubtype>,
    pub motion_video_bytes: Option<i64>,
}

impl ExtractedUploadMetadata {
    pub fn facts(&self) -> MediaFacts {
        MediaFacts {
            width: self.width,
            height: self.height,
            duration_ms: self.duration_ms,
            gps_lat: self.gps_lat,
            gps_lon: self.gps_lon,
            camera_make: self.camera_make.clone(),
            camera_model: self.camera_model.clone(),
            media_subtype: self.media_subtype.clone(),
            motion_video_bytes: self.motion_video_bytes,
            orientation: self.orientation,
        }
    }
}

#[async_trait]
pub trait UploadMetadataExtractorPort: Send + Sync {
    async fn extract(
        &self,
        source_path: &Path,
        original_filename: &str,
        declared_mime_type: Option<&str>,
    ) -> Result<ExtractedUploadMetadata, DomainError>;
}
