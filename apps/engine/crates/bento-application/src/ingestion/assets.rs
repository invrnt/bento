use std::path::{Path, PathBuf};
use std::sync::Arc;

use async_trait::async_trait;
use chrono::{DateTime, Utc};

use bento_domain::asset_sources::AssetSource;
use bento_domain::assets::{Asset, AssetMode, AssetOrigin, MediaSubtype};
use bento_domain::details;
use bento_domain::errors::DomainError;
use bento_domain::exif::external_gps_position;
use bento_domain::manifest::{ManifestEntityType, ManifestEventType};
use bento_domain::media_buckets::BucketKind;
use bento_domain::photo_layout::Placement;
use bento_domain::photo_time::{CaptureTime, resolve_capture_time};
use bento_domain::storage::{BlobKind, BlobRef};
use bento_ports::device::TimeZonePort;
use bento_ports::ingestion::{ExtractedUploadMetadata, MediaFacts};
use bento_ports::manifest::ManifestJournalPort;
use bento_ports::repositories::{AssetRepositoryPort, ClockPort};

pub use crate::media::service::BlobRefCatalogPort;
use crate::spaces::access::SpaceAccess;
use crate::upload::{UploadAssetCommand, UploadAssetResult, UploadAssetUseCase};

/// Drive-mode folder backup: chooses the folder from the inferred mode (`UploadAssetCommand.folder_resolver`).
pub use crate::upload::FolderResolver;

#[async_trait]
pub trait RemoteUploadSchedulerPort: Send + Sync {
    /// Enqueue the background encrypted upload of a locally stored blob when the vault is ready.
    async fn schedule(&self, blob_ref: &BlobRef) -> Result<bool, DomainError>;
}

pub use bento_ports::ingestion::UploadMetadataExtractorPort;

/// What `AssetIngestionService` needs from `UploadAssetUseCase` (a seam so tests can record the commands).
#[async_trait]
pub trait UploadExecutorPort: Send + Sync {
    async fn execute(&self, command: UploadAssetCommand) -> Result<UploadAssetResult, DomainError>;
}

#[async_trait]
impl UploadExecutorPort for UploadAssetUseCase {
    async fn execute(&self, command: UploadAssetCommand) -> Result<UploadAssetResult, DomainError> {
        UploadAssetUseCase::execute(self, command).await
    }
}

/// Which index jobs new uploads queue, decided by the configured providers.
///
/// Scheduling conditions (thumbnails first, OCR waiting for charging on Android) belong to the job scheduler;
/// files obtained from Telegram are never indexed whatever this says (`Asset.ai_indexing_allowed`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct IndexingPolicy {
    pub ocr: bool,
    pub embeddings: bool,
}

impl IndexingPolicy {
    pub fn from_providers(ocr_provider: &str, embeddings_provider: &str) -> Self {
        Self {
            ocr: ocr_provider != "disabled",
            embeddings: embeddings_provider != "disabled",
        }
    }
}

/// The policy as in effect at each upload (smart search can be turned on or off while the process runs).
pub trait IndexingPolicySourcePort: Send + Sync {
    fn current(&self) -> IndexingPolicy;
}

impl IndexingPolicySourcePort for IndexingPolicy {
    fn current(&self) -> IndexingPolicy {
        *self
    }
}

/// `IndexingPolicySourcePort` over provider readers, called once per upload (they must be cheap).
#[derive(Clone)]
pub struct LiveIndexingPolicy {
    pub ocr_provider: Arc<dyn Fn() -> String + Send + Sync>,
    pub embeddings_provider: Arc<dyn Fn() -> String + Send + Sync>,
}

impl IndexingPolicySourcePort for LiveIndexingPolicy {
    fn current(&self) -> IndexingPolicy {
        IndexingPolicy::from_providers(&(self.ocr_provider)(), &(self.embeddings_provider)())
    }
}

#[derive(Clone)]
pub struct UploadedAssetFile {
    pub source_path: PathBuf,
    pub original_filename: String,
    pub declared_mime_type: Option<String>,
    pub folder_id: Option<String>,
    pub mode: Option<AssetMode>,
    /// Default: `True`.
    pub allow_duplicate: bool,
    pub folder_resolver: Option<FolderResolver>,
    /// Default: `AssetOrigin.DEVICE`.
    pub origin: AssetOrigin,
    /// Evidence known to the source, not the file: MediaStore `DATE_TAKEN` (epoch ms) and the file's mtime.
    pub mediastore_taken_ms: Option<i64>,
    pub file_mtime: Option<DateTime<Utc>>,
    /// MediaStore/bridge facts; used only when the file itself has none.
    pub width: Option<i64>,
    pub height: Option<i64>,
    pub duration_ms: Option<i64>,
    /// Where the file came from; written after ingest with the resulting asset id.
    pub source: Option<AssetSource>,
    /// None: decided by rule (folder given -> MANUAL, photo mode without folder -> AUTO layout).
    pub placement: Option<Placement>,
    /// Capture instant (epoch ms, UTC) from a metadata file next to the media (Google Takeout); ranked after the
    /// file's own metadata and before MediaStore, file name and mtime evidence.
    pub sidecar_taken_ms: Option<i64>,
    /// `(latitude, longitude)` from that metadata file; used only when the file has no GPS of its own.
    pub sidecar_gps: Option<(f64, f64)>,
    /// The space the file is added to. Default: the space of `folder_id`, else the personal one.
    pub space_id: Option<String>,
}

impl UploadedAssetFile {
    /// Only the required fields; the rest take their defaults.
    pub fn new(source_path: impl Into<PathBuf>, original_filename: impl Into<String>) -> Self {
        Self {
            source_path: source_path.into(),
            original_filename: original_filename.into(),
            declared_mime_type: None,
            folder_id: None,
            mode: None,
            allow_duplicate: true,
            folder_resolver: None,
            origin: AssetOrigin::Device,
            mediastore_taken_ms: None,
            file_mtime: None,
            width: None,
            height: None,
            duration_ms: None,
            source: None,
            placement: None,
            sidecar_taken_ms: None,
            sidecar_gps: None,
            space_id: None,
        }
    }
}

impl std::fmt::Debug for UploadedAssetFile {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("UploadedAssetFile")
            .field("source_path", &self.source_path)
            .field("original_filename", &self.original_filename)
            .field("declared_mime_type", &self.declared_mime_type)
            .field("folder_id", &self.folder_id)
            .field("mode", &self.mode)
            .field("origin", &self.origin)
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct AssetFile {
    pub asset: Asset,
    pub blob_ref: BlobRef,
}

pub struct AssetIngestionService {
    upload: Arc<dyn UploadExecutorPort>,
    clock: Arc<dyn ClockPort>,
    time_zone: Option<Arc<dyn TimeZonePort>>,
    indexing: Arc<dyn IndexingPolicySourcePort>,
    blob_refs: Arc<dyn BlobRefCatalogPort>,
    metadata_extractor: Arc<dyn UploadMetadataExtractorPort>,
    remote_uploads: Option<Arc<dyn RemoteUploadSchedulerPort>>,
}

impl AssetIngestionService {
    /// `indexing`: None is `IndexingPolicy::default()` (no OCR, no embeddings).
    pub fn new(
        upload: Arc<dyn UploadExecutorPort>,
        blob_refs: Arc<dyn BlobRefCatalogPort>,
        metadata_extractor: Arc<dyn UploadMetadataExtractorPort>,
        clock: Arc<dyn ClockPort>,
        remote_uploads: Option<Arc<dyn RemoteUploadSchedulerPort>>,
        indexing: Option<Arc<dyn IndexingPolicySourcePort>>,
        time_zone: Option<Arc<dyn TimeZonePort>>,
    ) -> Self {
        Self {
            upload,
            clock,
            time_zone,
            indexing: indexing.unwrap_or_else(|| Arc::new(IndexingPolicy::default())),
            blob_refs,
            metadata_extractor,
            remote_uploads,
        }
    }

    pub async fn upload_file(&self, file: UploadedAssetFile) -> Result<UploadAssetResult, DomainError> {
        let metadata = self
            .metadata_extractor
            .extract(
                &file.source_path,
                &file.original_filename,
                file.declared_mime_type.as_deref(),
            )
            .await?;
        let indexing = self.indexing.current();
        let capture = self.capture(&metadata, &file);
        let facts = facts(&metadata, &file);
        let result = self
            .upload
            .execute(UploadAssetCommand {
                source_ref: file.source_path.to_string_lossy().into_owned(),
                original_filename: metadata.filename.clone(),
                mime_type: metadata.mime_type.clone(),
                size_bytes: metadata.size_bytes,
                sha256: metadata.sha256.clone(),
                folder_id: file.folder_id.clone(),
                mode: file.mode,
                capture,
                facts,
                exif: metadata.exif.clone(),
                allow_duplicate: file.allow_duplicate,
                ocr_enabled: indexing.ocr,
                embeddings_enabled: indexing.embeddings,
                max_size_bytes: None,
                folder_resolver: file.folder_resolver.clone(),
                origin: file.origin,
                source: file.source.clone(),
                placement: file.placement,
                space_id: file.space_id.clone(),
                copy: None,
            })
            .await?;
        self.catalog(&result).await?;
        Ok(result)
    }

    /// Stores a file that is already described: a copy of an item of another space (`UploadAssetCommand::copy`).
    pub async fn store_copy(&self, command: UploadAssetCommand) -> Result<UploadAssetResult, DomainError> {
        let indexing = self.indexing.current();
        let result = self
            .upload
            .execute(UploadAssetCommand {
                ocr_enabled: indexing.ocr,
                embeddings_enabled: indexing.embeddings,
                ..command
            })
            .await?;
        self.catalog(&result).await?;
        Ok(result)
    }

    /// The new original gets its row and its upload.
    async fn catalog(&self, result: &UploadAssetResult) -> Result<(), DomainError> {
        if let Some(blob_ref) = &result.blob_ref {
            self.blob_refs.add(blob_ref).await?;
            if let Some(remote_uploads) = &self.remote_uploads {
                remote_uploads.schedule(blob_ref).await?;
            }
        }
        Ok(())
    }

    fn capture(&self, metadata: &ExtractedUploadMetadata, file: &UploadedAssetFile) -> Option<CaptureTime> {
        if !is_media(&metadata.mime_type) {
            return None;
        }
        let mut evidence = metadata.evidence.clone();
        evidence.uploaded_at = self.clock.now();
        evidence.zone = self.time_zone.as_ref().and_then(|zone| zone.current_zone());
        evidence.sidecar_taken_ms = file.sidecar_taken_ms;
        evidence.mediastore_taken_ms = file.mediastore_taken_ms;
        evidence.file_mtime = file.file_mtime;
        Some(resolve_capture_time(&evidence))
    }
}

const MEDIA_PREFIXES: [&str; 2] = ["image/", "video/"];

fn is_media(mime_type: &str) -> bool {
    MEDIA_PREFIXES.iter().any(|prefix| mime_type.starts_with(prefix))
}

fn facts(metadata: &ExtractedUploadMetadata, file: &UploadedAssetFile) -> Option<MediaFacts> {
    if !is_media(&metadata.mime_type) {
        return None;
    }
    let mut facts = metadata.facts();
    if (facts.width.is_none() || facts.height.is_none())
        && let (Some(width), Some(height)) = (file.width, file.height)
        && width > 0
        && height > 0
    {
        facts.width = Some(width);
        facts.height = Some(height);
    }
    if facts.duration_ms.is_none()
        && let Some(duration_ms) = file.duration_ms
        && duration_ms > 0
    {
        facts.duration_ms = Some(duration_ms);
    }
    if facts.gps_lat.is_none()
        && facts.gps_lon.is_none()
        && let Some((lat, lon)) = file.sidecar_gps.and_then(|(lat, lon)| external_gps_position(lat, lon))
    {
        facts.gps_lat = Some(lat);
        facts.gps_lon = Some(lon);
    }
    let bucket_kind = file.source.as_ref().and_then(|source| source.bucket_kind);
    if bucket_kind == Some(BucketKind::Screenshots)
        && matches!(
            facts.media_subtype,
            Some(MediaSubtype::Photo) | Some(MediaSubtype::Burst)
        )
    {
        facts.media_subtype = Some(MediaSubtype::Screenshot);
    } else if bucket_kind == Some(BucketKind::ScreenRecordings) && facts.media_subtype == Some(MediaSubtype::Video) {
        facts.media_subtype = Some(MediaSubtype::ScreenRecording);
    }
    Some(facts)
}

pub struct AssetFileQueryService {
    assets: Arc<dyn AssetRepositoryPort>,
    blob_refs: Arc<dyn BlobRefCatalogPort>,
    manifest: Arc<dyn ManifestJournalPort>,
    clock: Arc<dyn ClockPort>,
    spaces: SpaceAccess,
}

impl AssetFileQueryService {
    pub fn new(
        assets: Arc<dyn AssetRepositoryPort>,
        blob_refs: Arc<dyn BlobRefCatalogPort>,
        manifest: Arc<dyn ManifestJournalPort>,
        clock: Arc<dyn ClockPort>,
    ) -> Self {
        Self {
            assets,
            blob_refs,
            manifest,
            clock,
            spaces: SpaceAccess::default(),
        }
    }

    pub fn with_spaces(mut self, spaces: SpaceAccess) -> Self {
        self.spaces = spaces;
        self
    }

    pub async fn get_asset(&self, asset_id: &str) -> Result<Asset, DomainError> {
        let asset = self
            .assets
            .get(asset_id)
            .await?
            .ok_or_else(|| DomainError::asset_not_found(asset_id))?;
        self.spaces.require_mounted(&asset.space_id).await?;
        Ok(asset)
    }

    pub async fn delete_asset(&self, asset_id: &str) -> Result<Asset, DomainError> {
        let asset = self.get_asset(asset_id).await?;
        self.spaces.require_writable(&asset.space_id).await?;
        let updated = asset.mark_deleted(self.clock.now());
        self.assets.save(&updated).await?;
        self.manifest
            .append(
                ManifestEventType::AssetDeleted,
                ManifestEntityType::Asset,
                &updated.id,
                details! {},
            )
            .await?;
        Ok(updated)
    }

    pub async fn original_file(&self, asset_id: &str) -> Result<AssetFile, DomainError> {
        let asset = self.get_asset(asset_id).await?;
        let blob_ref = self.require_blob(&asset.id, BlobKind::Original).await?;
        Ok(AssetFile { asset, blob_ref })
    }

    pub async fn thumbnail_file(&self, asset_id: &str) -> Result<AssetFile, DomainError> {
        let asset = self.get_asset(asset_id).await?;
        let blob_ref = self.require_blob(&asset.id, BlobKind::Thumbnail).await?;
        Ok(AssetFile { asset, blob_ref })
    }

    pub async fn preview_file(&self, asset_id: &str) -> Result<AssetFile, DomainError> {
        let asset = self.get_asset(asset_id).await?;
        if !matches!(asset.kind.as_str(), "image" | "pdf" | "video") {
            return Err(DomainError::unsupported_media_type(asset.metadata.mime_type.clone()));
        }
        let blob_ref = self.require_blob(&asset.id, BlobKind::Preview).await?;
        Ok(AssetFile { asset, blob_ref })
    }

    async fn require_blob(&self, asset_id: &str, kind: BlobKind) -> Result<BlobRef, DomainError> {
        self.blob_refs
            .latest_for_asset(asset_id, kind)
            .await?
            .ok_or_else(|| DomainError::asset_not_found(asset_id))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::media::test_support::{FakeClock, make_asset};
    use bento_domain::asset_sources::AssetSourceKind;
    use bento_domain::assets::{AssetKind, ProcessingState};
    use bento_domain::photo_time::{CaptureEvidence, CaptureSource};
    use bento_ports::ingestion::UNSET_UPLOADED_AT;
    use chrono::TimeZone;
    use parking_lot::Mutex;

    fn at() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2024, 6, 1, 12, 0, 0).unwrap()
    }

    #[derive(Default)]
    struct RecordingUpload {
        commands: Mutex<Vec<UploadAssetCommand>>,
    }

    #[async_trait]
    impl UploadExecutorPort for RecordingUpload {
        async fn execute(&self, command: UploadAssetCommand) -> Result<UploadAssetResult, DomainError> {
            self.commands.lock().push(command);
            Ok(UploadAssetResult {
                asset: make_asset("asset_1", AssetKind::Image, ProcessingState::BlobStored),
                blob_ref: None,
                duplicate: false,
            })
        }
    }

    struct Extractor(ExtractedUploadMetadata);

    #[async_trait]
    impl UploadMetadataExtractorPort for Extractor {
        async fn extract(&self, _: &Path, _: &str, _: Option<&str>) -> Result<ExtractedUploadMetadata, DomainError> {
            Ok(self.0.clone())
        }
    }

    struct NoRefs;

    #[async_trait]
    impl BlobRefCatalogPort for NoRefs {
        async fn add(&self, _: &BlobRef) -> Result<(), DomainError> {
            Ok(())
        }

        async fn latest_for_asset(&self, _: &str, _: BlobKind) -> Result<Option<BlobRef>, DomainError> {
            Ok(None)
        }
    }

    struct Bogota;

    impl TimeZonePort for Bogota {
        fn current_zone(&self) -> Option<String> {
            Some("America/Bogota".into())
        }
    }

    fn evidence(filename: &str, exif_datetime_original: Option<&str>) -> CaptureEvidence {
        CaptureEvidence {
            filename: filename.into(),
            uploaded_at: UNSET_UPLOADED_AT,
            zone: None,
            exif_datetime_original: exif_datetime_original.map(str::to_string),
            exif_offset: None,
            exif_subsec: None,
            gps_datetime_utc: None,
            video_creation_utc: None,
            video_offset_min: None,
            sidecar_taken_ms: None,
            mediastore_taken_ms: None,
            file_mtime: None,
        }
    }

    fn extracted(mime_type: &str, evidence: CaptureEvidence) -> ExtractedUploadMetadata {
        ExtractedUploadMetadata {
            filename: "IMG_1.jpg".into(),
            mime_type: mime_type.into(),
            size_bytes: 10,
            sha256: "a".repeat(64),
            exif: None,
            evidence,
            width: None,
            height: None,
            duration_ms: None,
            orientation: None,
            gps_lat: None,
            gps_lon: None,
            camera_make: None,
            camera_model: None,
            media_subtype: None,
            motion_video_bytes: None,
        }
    }

    async fn ingest(
        metadata: ExtractedUploadMetadata,
        file: UploadedAssetFile,
        zone: bool,
        policy: Option<IndexingPolicy>,
    ) -> UploadAssetCommand {
        let upload = Arc::new(RecordingUpload::default());
        let clock = FakeClock::default();
        *clock.at.lock() = Some(at());
        let service = AssetIngestionService::new(
            upload.clone(),
            Arc::new(NoRefs),
            Arc::new(Extractor(metadata)),
            Arc::new(clock),
            None,
            policy.map(|policy| Arc::new(policy) as Arc<dyn IndexingPolicySourcePort>),
            if zone {
                Some(Arc::new(Bogota) as Arc<dyn TimeZonePort>)
            } else {
                None
            },
        );
        service.upload_file(file).await.unwrap();
        upload.commands.lock().remove(0)
    }

    fn file() -> UploadedAssetFile {
        UploadedAssetFile::new("x.jpg", "IMG_1.jpg")
    }

    #[tokio::test]
    async fn uploads_queue_index_jobs_from_the_configured_providers() {
        let command = ingest(
            extracted("image/png", evidence("x.png", None)),
            file(),
            false,
            Some(IndexingPolicy::from_providers("mlkit", "disabled")),
        )
        .await;
        assert!(command.ocr_enabled);
        assert!(!command.embeddings_enabled);
    }

    #[tokio::test]
    async fn disabled_providers_queue_nothing() {
        let command = ingest(
            extracted("image/png", evidence("x.png", None)),
            file(),
            false,
            Some(IndexingPolicy::from_providers("disabled", "disabled")),
        )
        .await;
        assert_eq!((command.ocr_enabled, command.embeddings_enabled), (false, false));
        let default = ingest(extracted("image/png", evidence("x.png", None)), file(), false, None).await;
        assert!(!default.ocr_enabled);
    }

    #[tokio::test]
    async fn live_policy_reads_the_providers_at_each_upload() {
        let embeddings = Arc::new(Mutex::new("disabled".to_string()));
        let reader = embeddings.clone();
        let policy = LiveIndexingPolicy {
            ocr_provider: Arc::new(|| "disabled".to_string()),
            embeddings_provider: Arc::new(move || reader.lock().clone()),
        };
        assert!(!policy.current().embeddings);
        *embeddings.lock() = "managed".into();
        assert!(policy.current().embeddings);
    }

    #[tokio::test]
    #[cfg_attr(windows, ignore = "the engine finds no time zone database on Windows")]
    async fn exif_local_time_is_resolved_in_the_device_zone() {
        let mut metadata = extracted("image/jpeg", evidence("a.jpg", Some("2024:03:05 10:11:12")));
        metadata.media_subtype = Some(MediaSubtype::Photo);
        let command = ingest(metadata, file(), true, None).await;
        let capture = command.capture.unwrap();
        assert_eq!(capture.source, CaptureSource::ExifZone);
        assert_eq!(capture.offset_min, Some(-300));
        assert_eq!(capture.taken_at, Utc.with_ymd_and_hms(2024, 3, 5, 15, 11, 12).unwrap());
    }

    #[tokio::test]
    async fn mediastore_instant_and_upload_time_reach_the_resolver() {
        let taken_ms = Utc.with_ymd_and_hms(2024, 3, 5, 13, 11, 12).unwrap().timestamp_millis();
        let mut with_mediastore = file();
        with_mediastore.mediastore_taken_ms = Some(taken_ms);
        let command = ingest(
            extracted("image/jpeg", evidence("a.jpg", Some("2024:03:05 10:11:12"))),
            with_mediastore,
            true,
            None,
        )
        .await;
        let capture = command.capture.unwrap();
        assert_eq!(capture.source, CaptureSource::ExifMediastore);
        assert_eq!(capture.offset_min, Some(-180));

        let fallback = ingest(
            extracted("image/jpeg", evidence("IMG_1.jpg", None)),
            file(),
            false,
            None,
        )
        .await;
        assert!(matches!(
            fallback.capture.unwrap().source,
            CaptureSource::Filename | CaptureSource::Upload
        ));
        let no_name = ingest(
            extracted("image/jpeg", evidence("photo.jpg", None)),
            file(),
            false,
            None,
        )
        .await;
        let capture = no_name.capture.unwrap();
        assert_eq!(capture.source, CaptureSource::Upload);
        assert_eq!(capture.taken_at, at());
    }

    #[tokio::test]
    async fn phone_facts_fill_gaps_and_source_and_placement_pass_through() {
        let source = AssetSource {
            asset_id: String::new(),
            device_id: "dev_1".into(),
            kind: AssetSourceKind::PhoneFolder,
            label: Some("Screenshots".into()),
            bucket_kind: Some(BucketKind::Screenshots),
            added_at: at(),
        };
        let mut metadata = extracted("image/jpeg", evidence("IMG_1.jpg", None));
        metadata.media_subtype = Some(MediaSubtype::Photo);
        metadata.camera_make = Some("Google".into());
        let mut phone = file();
        phone.width = Some(1080);
        phone.height = Some(2400);
        phone.source = Some(source.clone());
        phone.placement = Some(Placement::Auto);
        let command = ingest(metadata, phone, true, None).await;
        let facts = command.facts.clone().unwrap();
        assert_eq!(
            (facts.width, facts.height, facts.camera_make.as_deref()),
            (Some(1080), Some(2400), Some("Google"))
        );
        assert_eq!(facts.media_subtype, Some(MediaSubtype::Screenshot));
        assert_eq!(command.source, Some(source));
        assert_eq!(command.placement, Some(Placement::Auto));

        let mut own_metadata = extracted("image/jpeg", evidence("IMG_1.jpg", None));
        own_metadata.width = Some(40);
        own_metadata.height = Some(30);
        let mut own_file = file();
        own_file.width = Some(1080);
        own_file.height = Some(2400);
        let own = ingest(own_metadata, own_file, true, None).await;
        let facts = own.facts.unwrap();
        assert_eq!((facts.width, facts.height), (Some(40), Some(30)));
    }

    #[tokio::test]
    #[cfg_attr(windows, ignore = "the engine finds no time zone database on Windows")]
    async fn sidecar_time_and_position_fill_a_file_without_metadata() {
        let taken = Utc.with_ymd_and_hms(2019, 7, 5, 3, 22, 22).unwrap();
        let mut takeout = file();
        takeout.sidecar_taken_ms = Some(taken.timestamp_millis());
        takeout.sidecar_gps = Some((4.60971234567, -74.08175987654));
        takeout.file_mtime = Some(Utc.with_ymd_and_hms(2024, 1, 1, 0, 0, 0).unwrap());
        let command = ingest(
            extracted("image/jpeg", evidence("IMG_20240615_103045.jpg", None)),
            takeout,
            true,
            None,
        )
        .await;
        let capture = command.capture.unwrap();
        assert_eq!(capture.source, CaptureSource::Sidecar);
        assert_eq!(capture.taken_at, taken);
        assert_eq!(capture.offset_min, Some(-300));
        assert_eq!(capture.taken_local, "2019-07-04T22:22:22.000000");
        let facts = command.facts.unwrap();
        assert_eq!((facts.gps_lat, facts.gps_lon), (Some(4.609712), Some(-74.08176)));

        let mut placeholder = file();
        placeholder.sidecar_gps = Some((0.0, 0.0));
        let command = ingest(
            extracted("image/jpeg", evidence("a.jpg", None)),
            placeholder,
            true,
            None,
        )
        .await;
        let facts = command.facts.unwrap();
        assert_eq!((facts.gps_lat, facts.gps_lon), (None, None));
    }

    #[tokio::test]
    async fn the_file_own_metadata_wins_over_the_sidecar() {
        let mut metadata = extracted("image/jpeg", evidence("a.jpg", Some("2024:03:05 10:11:12")));
        metadata.evidence.exif_offset = Some("+01:00".into());
        metadata.gps_lat = Some(40.416775);
        metadata.gps_lon = Some(-3.70379);
        let mut takeout = file();
        takeout.sidecar_taken_ms = Some(Utc.with_ymd_and_hms(2019, 7, 5, 3, 22, 22).unwrap().timestamp_millis());
        takeout.sidecar_gps = Some((4.609712, -74.08176));
        let command = ingest(metadata, takeout, true, None).await;
        let capture = command.capture.unwrap();
        assert_eq!(capture.source, CaptureSource::ExifOffset);
        assert_eq!(capture.taken_at, Utc.with_ymd_and_hms(2024, 3, 5, 9, 11, 12).unwrap());
        let facts = command.facts.unwrap();
        assert_eq!((facts.gps_lat, facts.gps_lon), (Some(40.416775), Some(-3.70379)));
    }

    #[tokio::test]
    async fn documents_carry_no_capture_or_facts() {
        let command = ingest(
            extracted("application/pdf", evidence("IMG_1.jpg", None)),
            file(),
            true,
            None,
        )
        .await;
        assert!(command.capture.is_none());
        assert!(command.facts.is_none());
    }
}
