//! Port of `bento/domain/assets.py`.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::errors::DomainError;
use crate::photo_layout::Placement;
use crate::photo_time::{CaptureSource, CaptureTime};
use crate::spaces::PERSONAL_SPACE_ID;

crate::str_enum! {
    pub enum AssetKind {
        Image = "image",
        Video = "video",
        Document = "document",
        Pdf = "pdf",
        Audio = "audio",
        Other = "other",
    }
}

crate::str_enum! {
    /// Refines `AssetKind` for photo-mode media.
    pub enum MediaSubtype {
        Photo = "photo",
        Video = "video",
        MotionPhoto = "motion_photo",
        Screenshot = "screenshot",
        ScreenRecording = "screen_recording",
        Panorama = "panorama",
        Burst = "burst",
    }
}

pub const ROTATIONS: [i64; 4] = [0, 90, 180, 270];
pub const ROTATE_STEPS: [i64; 3] = [90, -90, 180];

crate::str_enum! {
    pub enum AssetMode {
        Drive = "drive",
        Photos = "photos",
    }
}

crate::str_enum! {
    /// How this device obtained an asset. Device-local: never synced.
    pub enum AssetOrigin {
        /// Picked by the person on this device (upload, Send-to, folder backup).
        Device = "device",
        TelegramInbox = "telegram_inbox",
        TelegramImport = "telegram_import",
    }
}

impl AssetOrigin {
    pub fn from_telegram(self) -> bool {
        matches!(self, AssetOrigin::TelegramInbox | AssetOrigin::TelegramImport)
    }
}

crate::str_enum! {
    pub enum ProcessingState {
        Created = "created",
        BlobStored = "blob_stored",
        MetadataExtracted = "metadata_extracted",
        ThumbnailPending = "thumbnail_pending",
        ThumbnailReady = "thumbnail_ready",
        OcrPending = "ocr_pending",
        OcrReady = "ocr_ready",
        EmbeddingPending = "embedding_pending",
        EmbeddingReady = "embedding_ready",
        Indexed = "indexed",
        FailedPartial = "failed_partial",
        Failed = "failed",
    }
}

impl ProcessingState {
    /// States reachable from this one (Python `_TRANSITIONS[state]`).
    pub fn allowed_transitions(self) -> &'static [ProcessingState] {
        use ProcessingState::*;
        match self {
            Created => &[BlobStored, Failed],
            // Files without thumbnails (text, office documents) stay in `blob_stored` until their first indexing
            // step, so OCR and embeddings must be able to start from here.
            BlobStored => &[
                MetadataExtracted,
                ThumbnailPending,
                OcrPending,
                EmbeddingPending,
                Indexed,
                FailedPartial,
            ],
            MetadataExtracted => &[ThumbnailPending, OcrPending, EmbeddingPending, Indexed, FailedPartial],
            // A thumbnail job waiting for a retry must not block the asset's embedding job.
            ThumbnailPending => &[ThumbnailReady, OcrPending, EmbeddingPending, Indexed, FailedPartial],
            // `failed_partial` from the "ready" states: a step that keeps no state of its own (`text_extract`)
            // failed for good after the previous one finished.
            ThumbnailReady => &[OcrPending, EmbeddingPending, Indexed, FailedPartial],
            OcrPending => &[OcrReady, EmbeddingPending, FailedPartial],
            OcrReady => &[EmbeddingPending, Indexed, FailedPartial],
            EmbeddingPending => &[EmbeddingReady, Indexed, FailedPartial],
            EmbeddingReady => &[Indexed],
            Indexed => &[FailedPartial],
            FailedPartial => &[ThumbnailPending, OcrPending, EmbeddingPending, Indexed],
            Failed => &[Created],
        }
    }

    pub fn can_transition_to(self, target: ProcessingState) -> bool {
        self.allowed_transitions().contains(&target)
    }

    /// `indexed`, `failed_partial` or `failed`.
    pub fn settled(self) -> bool {
        matches!(
            self,
            ProcessingState::Indexed | ProcessingState::FailedPartial | ProcessingState::Failed
        )
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AssetMetadata {
    pub original_filename: String,
    pub mime_type: String,
    pub size_bytes: i64,
    pub sha256: String,
    #[serde(default)]
    pub taken_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub exif: Option<Map<String, Value>>,
    #[serde(default)]
    pub taken_offset_min: Option<i64>,
    /// `CaptureTime.taken_local`: naive local wall time, fixed width; the timeline sort key.
    #[serde(default)]
    pub taken_local: Option<String>,
    #[serde(default)]
    pub taken_source: Option<CaptureSource>,
    /// Original dimensions, orientation applied.
    #[serde(default)]
    pub width: Option<i64>,
    #[serde(default)]
    pub height: Option<i64>,
    #[serde(default)]
    pub duration_ms: Option<i64>,
    #[serde(default)]
    pub gps_lat: Option<f64>,
    #[serde(default)]
    pub gps_lon: Option<f64>,
    #[serde(default)]
    pub camera_make: Option<String>,
    #[serde(default)]
    pub camera_model: Option<String>,
    #[serde(default)]
    pub media_subtype: Option<MediaSubtype>,
    /// Motion Photo: length of the trailing MP4 inside the original.
    #[serde(default)]
    pub motion_video_bytes: Option<i64>,
    /// Base64 ThumbHash of the 256 px thumbnail.
    #[serde(default)]
    pub thumbhash: Option<String>,
}

impl AssetMetadata {
    /// Validated metadata with every optional field `None`.
    pub fn new(
        original_filename: impl Into<String>,
        mime_type: impl Into<String>,
        size_bytes: i64,
        sha256: impl Into<String>,
    ) -> Result<Self, DomainError> {
        Self::unchecked(original_filename, mime_type, size_bytes, sha256).checked()
    }

    /// Like [`AssetMetadata::new`] without validation; call [`AssetMetadata::checked`] after filling fields.
    pub fn unchecked(
        original_filename: impl Into<String>,
        mime_type: impl Into<String>,
        size_bytes: i64,
        sha256: impl Into<String>,
    ) -> Self {
        Self {
            original_filename: original_filename.into(),
            mime_type: mime_type.into(),
            size_bytes,
            sha256: sha256.into(),
            taken_at: None,
            exif: None,
            taken_offset_min: None,
            taken_local: None,
            taken_source: None,
            width: None,
            height: None,
            duration_ms: None,
            gps_lat: None,
            gps_lon: None,
            camera_make: None,
            camera_model: None,
            media_subtype: None,
            motion_video_bytes: None,
            thumbhash: None,
        }
    }

    /// Python `__post_init__` checks.
    pub fn validate(&self) -> Result<(), DomainError> {
        if self.original_filename.trim().is_empty() {
            return Err(DomainError::invalid("Asset filename is required"));
        }
        if self.mime_type.trim().is_empty() {
            return Err(DomainError::invalid("Asset MIME type is required"));
        }
        if self.size_bytes < 0 {
            return Err(DomainError::validation_failed(
                "Asset size cannot be negative",
                crate::details! {"size_bytes" => self.size_bytes},
            ));
        }
        if self.sha256.chars().count() != 64 {
            return Err(DomainError::validation_failed(
                "Asset sha256 must be 64 hexadecimal characters",
                crate::details! {"sha256" => self.sha256},
            ));
        }
        if !is_python_hex(&self.sha256) {
            return Err(DomainError::validation_failed(
                "Asset sha256 must be hexadecimal",
                crate::details! {"sha256" => self.sha256},
            ));
        }
        for (name, value) in [
            ("width", self.width),
            ("height", self.height),
            ("duration_ms", self.duration_ms),
            ("motion_video_bytes", self.motion_video_bytes),
        ] {
            if let Some(value) = value {
                if value < 0 {
                    return Err(DomainError::validation_failed(
                        format!("Asset {name} cannot be negative"),
                        crate::details! {name => value},
                    ));
                }
            }
        }
        Ok(())
    }

    /// `self` after [`AssetMetadata::validate`].
    pub fn checked(self) -> Result<Self, DomainError> {
        self.validate()?;
        Ok(self)
    }

    pub fn with_capture(&self, capture: &CaptureTime) -> AssetMetadata {
        AssetMetadata {
            taken_at: Some(capture.taken_at),
            taken_offset_min: capture.offset_min,
            taken_local: Some(capture.taken_local.clone()),
            taken_source: Some(capture.source),
            ..self.clone()
        }
    }
}

/// Python `int(text, 16)` acceptance: optional sign, optional `0x`, underscores between digits, surrounding
/// whitespace.
fn is_python_hex(text: &str) -> bool {
    let trimmed = text.trim();
    let unsigned = trimmed.strip_prefix(['+', '-']).unwrap_or(trimmed);
    let digits = unsigned
        .strip_prefix("0x")
        .or_else(|| unsigned.strip_prefix("0X"))
        .unwrap_or(unsigned);
    let digits = digits
        .strip_prefix('_')
        .filter(|_| digits.len() != unsigned.len())
        .unwrap_or(digits);
    !digits.is_empty()
        && !digits.starts_with('_')
        && !digits.ends_with('_')
        && !digits.contains("__")
        && digits.chars().all(|c| c.is_ascii_hexdigit() || c == '_')
}

fn personal_space() -> String {
    PERSONAL_SPACE_ID.to_string()
}

fn device_origin() -> Option<AssetOrigin> {
    Some(AssetOrigin::Device)
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Asset {
    pub id: String,
    pub kind: AssetKind,
    pub mode: AssetMode,
    pub folder_id: Option<String>,
    pub filename: String,
    pub metadata: AssetMetadata,
    pub processing_state: ProcessingState,
    pub favorite: bool,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    #[serde(default)]
    pub deleted_at: Option<DateTime<Utc>>,
    /// Device-local provenance; None when the asset arrived from another device (unknown here).
    #[serde(default = "device_origin")]
    pub origin: Option<AssetOrigin>,
    #[serde(default)]
    pub placement: Placement,
    /// User rotation override in degrees (display only, the original is never re-encoded).
    #[serde(default)]
    pub rotation: i64,
    /// Set on an old asset (in trash) replaced by its edited version (D4): id of the new asset.
    #[serde(default)]
    pub replaced_by: Option<String>,
    /// Library space of the item (`domain/spaces.py`); local, never synced.
    #[serde(default = "personal_space")]
    pub space_id: String,
}

impl Asset {
    /// A validated asset with the optional fields at their Python defaults (origin `device`, placement `auto`,
    /// rotation 0, personal space).
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        id: impl Into<String>,
        kind: AssetKind,
        mode: AssetMode,
        folder_id: Option<String>,
        filename: impl Into<String>,
        metadata: AssetMetadata,
        processing_state: ProcessingState,
        favorite: bool,
        created_at: DateTime<Utc>,
        updated_at: DateTime<Utc>,
    ) -> Result<Self, DomainError> {
        Asset {
            id: id.into(),
            kind,
            mode,
            folder_id,
            filename: filename.into(),
            metadata,
            processing_state,
            favorite,
            created_at,
            updated_at,
            deleted_at: None,
            origin: Some(AssetOrigin::Device),
            placement: Placement::Auto,
            rotation: 0,
            replaced_by: None,
            space_id: personal_space(),
        }
        .checked()
    }

    /// Python `__post_init__` checks.
    pub fn validate(&self) -> Result<(), DomainError> {
        if self.id.trim().is_empty() {
            return Err(DomainError::invalid("Asset id is required"));
        }
        if self.filename.trim().is_empty() {
            return Err(DomainError::invalid("Asset filename is required"));
        }
        if !ROTATIONS.contains(&self.rotation) {
            return Err(DomainError::validation_failed(
                "Asset rotation must be 0, 90, 180 or 270",
                crate::details! {"rotation" => self.rotation},
            ));
        }
        Ok(())
    }

    /// `self` after [`Asset::validate`].
    pub fn checked(self) -> Result<Self, DomainError> {
        self.validate()?;
        Ok(self)
    }

    pub fn is_deleted(&self) -> bool {
        self.deleted_at.is_some()
    }

    /// OCR and embeddings run only on the person's own files from this device.
    ///
    /// Telegram's API terms forbid feeding data obtained from Telegram (Inbox, imports) to ML models. Assets that
    /// arrived from another device are never indexed here either: that device publishes its own index.
    pub fn ai_indexing_allowed(&self) -> bool {
        self.origin == Some(AssetOrigin::Device)
    }

    /// The terminal state once no processing is pending: ready (`indexed`), or `failed_partial` after a step
    /// failed for good. Settled assets stay as they are.
    pub fn finish_processing(&self, at: DateTime<Utc>, failed: bool) -> Asset {
        if self.processing_state.settled() {
            return self.clone();
        }
        let target = if failed {
            ProcessingState::FailedPartial
        } else {
            ProcessingState::Indexed
        };
        if !self.processing_state.can_transition_to(target) {
            return self.clone();
        }
        Asset {
            processing_state: target,
            updated_at: at,
            ..self.clone()
        }
    }

    pub fn transition_to(&self, state: ProcessingState, at: DateTime<Utc>) -> Result<Asset, DomainError> {
        if state == self.processing_state {
            return Ok(Asset {
                updated_at: at,
                ..self.clone()
            });
        }
        if !self.processing_state.can_transition_to(state) {
            return Err(DomainError::validation_failed(
                "Invalid asset processing state transition",
                crate::details! {"from" => self.processing_state.as_str(), "to" => state.as_str()},
            ));
        }
        Ok(Asset {
            processing_state: state,
            updated_at: at,
            ..self.clone()
        })
    }

    pub fn rename(&self, filename: &str, at: DateTime<Utc>) -> Result<Asset, DomainError> {
        if filename.trim().is_empty() {
            return Err(DomainError::invalid("Asset filename is required"));
        }
        Ok(Asset {
            filename: filename.to_string(),
            updated_at: at,
            ..self.clone()
        })
    }

    /// Python default `placement=Placement.MANUAL`.
    pub fn move_to(&self, folder_id: Option<String>, at: DateTime<Utc>, placement: Placement) -> Asset {
        Asset {
            folder_id,
            placement,
            updated_at: at,
            ..self.clone()
        }
    }

    pub fn edit_capture(&self, capture: &CaptureTime, at: DateTime<Utc>) -> Asset {
        Asset {
            metadata: self.metadata.with_capture(capture),
            updated_at: at,
            ..self.clone()
        }
    }

    pub fn rotate(&self, degrees: i64, at: DateTime<Utc>) -> Result<Asset, DomainError> {
        if !ROTATE_STEPS.contains(&degrees) {
            return Err(DomainError::validation_failed(
                "Rotation must be 90, -90 or 180 degrees",
                crate::details! {"degrees" => degrees},
            ));
        }
        Ok(Asset {
            rotation: (self.rotation + degrees).rem_euclid(360),
            updated_at: at,
            ..self.clone()
        })
    }

    pub fn toggle_favorite(&self, at: DateTime<Utc>) -> Asset {
        Asset {
            favorite: !self.favorite,
            updated_at: at,
            ..self.clone()
        }
    }

    pub fn mark_deleted(&self, at: DateTime<Utc>) -> Asset {
        Asset {
            deleted_at: Some(at),
            updated_at: at,
            ..self.clone()
        }
    }
}

pub fn infer_asset_kind(mime_type: &str) -> AssetKind {
    let normalized = mime_type.to_lowercase();
    if normalized.starts_with("image/") {
        return AssetKind::Image;
    }
    if normalized.starts_with("video/") {
        return AssetKind::Video;
    }
    if normalized == "application/pdf" {
        return AssetKind::Pdf;
    }
    if normalized.starts_with("audio/") {
        return AssetKind::Audio;
    }
    if normalized.starts_with("text/")
        || normalized == "application/msword"
        || normalized == "application/vnd.openxmlformats-officedocument.wordprocessingml.document"
    {
        return AssetKind::Document;
    }
    AssetKind::Other
}

pub fn supports_ocr(kind: AssetKind) -> bool {
    matches!(kind, AssetKind::Image | AssetKind::Pdf | AssetKind::Document)
}

pub fn infer_asset_mode(kind: AssetKind) -> AssetMode {
    if matches!(kind, AssetKind::Image | AssetKind::Video) {
        AssetMode::Photos
    } else {
        AssetMode::Drive
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;
    use serde_json::json;

    fn now() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 11, 29, 12, 0, 0).unwrap()
    }

    fn later() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 11, 29, 13, 0, 0).unwrap()
    }

    fn capture() -> CaptureTime {
        CaptureTime {
            taken_at: Utc.with_ymd_and_hms(2026, 11, 29, 2, 30, 0).unwrap(),
            offset_min: Some(-300),
            taken_local: "2026-11-28T21:30:00.000000".into(),
            source: CaptureSource::ExifOffset,
        }
    }

    fn asset_with(state: ProcessingState) -> Asset {
        Asset::new(
            "asset-1",
            AssetKind::Image,
            AssetMode::Photos,
            None,
            "photo.jpg",
            AssetMetadata::new("photo.jpg", "image/jpeg", 100, "a".repeat(64)).unwrap(),
            state,
            false,
            now(),
            now(),
        )
        .unwrap()
    }

    fn asset() -> Asset {
        asset_with(ProcessingState::Created)
    }

    #[test]
    fn logical_delete_sets_deleted_at_without_changing_identity() {
        let asset = asset();
        let deleted = asset.mark_deleted(now());
        assert_eq!(deleted.id, asset.id);
        assert!(deleted.is_deleted());
        assert_eq!(deleted.deleted_at, Some(now()));
    }

    #[test]
    fn processing_state_transition_rejects_out_of_order_jump() {
        let error = asset().transition_to(ProcessingState::Indexed, now()).unwrap_err();
        assert_eq!(error.code, "validation_failed");
        assert_eq!(
            Value::Object(error.details),
            json!({"from": "created", "to": "indexed"})
        );
    }

    #[test]
    fn processing_state_transition_allows_progressive_pipeline() {
        let stored = asset().transition_to(ProcessingState::BlobStored, now()).unwrap();
        let pending = stored.transition_to(ProcessingState::ThumbnailPending, now()).unwrap();
        assert_eq!(pending.processing_state, ProcessingState::ThumbnailPending);
    }

    #[test]
    fn only_files_from_this_device_may_feed_ai_indexing() {
        let asset = asset();
        assert!(asset.origin == Some(AssetOrigin::Device) && asset.ai_indexing_allowed());
        for origin in [AssetOrigin::TelegramInbox, AssetOrigin::TelegramImport] {
            assert!(origin.from_telegram());
            assert!(
                !Asset {
                    origin: Some(origin),
                    ..asset.clone()
                }
                .ai_indexing_allowed()
            );
        }
        assert!(!AssetOrigin::Device.from_telegram());
        assert!(
            !Asset {
                origin: None,
                ..asset.clone()
            }
            .ai_indexing_allowed()
        );
    }

    #[test]
    fn finish_processing_reaches_a_terminal_state() {
        let stored = asset().transition_to(ProcessingState::BlobStored, now()).unwrap();
        let pending = stored.transition_to(ProcessingState::ThumbnailPending, now()).unwrap();
        let ready = pending.transition_to(ProcessingState::ThumbnailReady, now()).unwrap();
        assert_eq!(
            stored.finish_processing(now(), false).processing_state,
            ProcessingState::Indexed
        );
        assert_eq!(
            pending.finish_processing(now(), false).processing_state,
            ProcessingState::Indexed
        );
        assert_eq!(
            ready.finish_processing(now(), false).processing_state,
            ProcessingState::Indexed
        );
        assert_eq!(
            pending.finish_processing(now(), true).processing_state,
            ProcessingState::FailedPartial
        );
        let partial = pending.transition_to(ProcessingState::FailedPartial, now()).unwrap();
        assert_eq!(partial.finish_processing(now(), false), partial);
        let indexed = ready.transition_to(ProcessingState::Indexed, now()).unwrap();
        assert_eq!(indexed.finish_processing(now(), true), indexed);
        assert_eq!(asset().finish_processing(now(), false), asset());
    }

    #[test]
    fn new_fields_default_to_unknown_and_auto_placement() {
        let asset = asset_with(ProcessingState::Indexed);
        assert_eq!(asset.placement, Placement::Auto);
        assert_eq!(asset.rotation, 0);
        assert_eq!(asset.replaced_by, None);
        let metadata = &asset.metadata;
        assert_eq!(metadata.taken_local, None);
        assert_eq!(metadata.taken_offset_min, None);
        assert_eq!(metadata.taken_source, None);
        assert_eq!(metadata.media_subtype, None);
        assert_eq!(asset.space_id, PERSONAL_SPACE_ID);
    }

    #[test]
    fn with_capture_sets_every_capture_field_and_keeps_the_rest() {
        let mut metadata = AssetMetadata::unchecked("x.jpg", "image/jpeg", 1, "b".repeat(64));
        metadata.width = Some(4000);
        metadata.height = Some(3000);
        let metadata = metadata.checked().unwrap();
        let updated = metadata.with_capture(&capture());
        assert_eq!(updated.taken_at, Some(capture().taken_at));
        assert_eq!(updated.taken_offset_min, Some(-300));
        assert_eq!(updated.taken_local.as_deref(), Some("2026-11-28T21:30:00.000000"));
        assert_eq!(updated.taken_source, Some(CaptureSource::ExifOffset));
        assert_eq!((updated.width, updated.height), (Some(4000), Some(3000)));
    }

    #[test]
    fn edit_capture_updates_metadata_and_timestamp() {
        let edited = asset_with(ProcessingState::Indexed).edit_capture(&capture(), later());
        assert_eq!(edited.metadata.taken_local, Some(capture().taken_local));
        assert_eq!(edited.updated_at, later());
    }

    #[test]
    fn rotate_accumulates_modulo_360() {
        let asset = asset();
        assert_eq!(asset.rotate(90, later()).unwrap().rotation, 90);
        assert_eq!(asset.rotate(-90, later()).unwrap().rotation, 270);
        assert_eq!(
            asset
                .rotate(180, later())
                .unwrap()
                .rotate(180, later())
                .unwrap()
                .rotation,
            0
        );
        assert_eq!(asset.rotate(90, later()).unwrap().updated_at, later());
        for degrees in [0, 45, 270, 360, -180] {
            assert!(asset.rotate(degrees, later()).is_err(), "{degrees}");
        }
    }

    #[test]
    fn rotation_must_be_a_right_angle() {
        assert!(
            Asset {
                rotation: 45,
                ..asset()
            }
            .checked()
            .is_err()
        );
    }

    #[test]
    fn move_to_sets_placement() {
        let moved = asset().move_to(Some("folder_x".into()), later(), Placement::Manual);
        assert_eq!(
            (moved.folder_id.as_deref(), moved.placement, moved.updated_at),
            (Some("folder_x"), Placement::Manual, later())
        );
        let placed = Asset {
            placement: Placement::Manual,
            ..asset()
        }
        .move_to(Some("folder_y".into()), later(), Placement::Auto);
        assert_eq!(placed.placement, Placement::Auto);
    }

    #[test]
    fn metadata_validation() {
        let mut metadata = AssetMetadata::unchecked("x", "video/mp4", 1, "c".repeat(64));
        metadata.duration_ms = Some(-1);
        assert!(metadata.checked().is_err());
        assert!(AssetMetadata::new("x", "image/png", -1, "c".repeat(64)).is_err());
        assert!(AssetMetadata::new("x", "image/png", 1, "c".repeat(63)).is_err());
        assert!(AssetMetadata::new("x", "image/png", 1, "g".repeat(64)).is_err());
        assert!(AssetMetadata::new(" ", "image/png", 1, "c".repeat(64)).is_err());
        assert!(AssetMetadata::new("x", " ", 1, "c".repeat(64)).is_err());
    }

    #[test]
    fn media_subtype_values() {
        assert_eq!(
            "motion_photo".parse::<MediaSubtype>().unwrap(),
            MediaSubtype::MotionPhoto
        );
        let values: Vec<&str> = MediaSubtype::ALL.iter().map(|subtype| subtype.as_str()).collect();
        assert_eq!(
            values,
            vec![
                "photo",
                "video",
                "motion_photo",
                "screenshot",
                "screen_recording",
                "panorama",
                "burst"
            ]
        );
    }

    #[test]
    fn infer_kind_and_mode() {
        assert_eq!(infer_asset_kind("IMAGE/JPEG"), AssetKind::Image);
        assert_eq!(infer_asset_kind("application/pdf"), AssetKind::Pdf);
        assert_eq!(infer_asset_kind("text/plain"), AssetKind::Document);
        assert_eq!(infer_asset_kind("application/zip"), AssetKind::Other);
        assert_eq!(infer_asset_mode(AssetKind::Video), AssetMode::Photos);
        assert_eq!(infer_asset_mode(AssetKind::Pdf), AssetMode::Drive);
        assert!(supports_ocr(AssetKind::Document) && !supports_ocr(AssetKind::Video));
    }
}
