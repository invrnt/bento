//! Stores a new original (or resolves a duplicate by SHA-256), decides its folder and placement, records the
//! manifest events and queues the processing jobs. File names, MIME types and paths reach this use case already
//! validated and sanitized by the ingestion layer (`domain::filenames`, `application::ingestion`).

use std::fmt;
use std::sync::Arc;

use chrono::{DateTime, TimeZone, Utc};
use futures::future::BoxFuture;
use serde_json::{Map, Value};

use bento_domain::asset_sources::{AssetSource, AssetSourceKind};
use bento_domain::assets::{
    Asset, AssetKind, AssetMetadata, AssetMode, AssetOrigin, ProcessingState, infer_asset_kind, infer_asset_mode,
    supports_ocr,
};
use bento_domain::drive::Folder;
use bento_domain::errors::DomainError;
use bento_domain::indexing::supports_text_extraction;
use bento_domain::jobs::{JobPriority, JobType, TEXT_EXTRACT_PRIORITY};
use bento_domain::manifest::{ManifestEntityType, ManifestEventType};
use bento_domain::media_buckets::BucketKind;
use bento_domain::photo_layout::{Placement, unique_filename};
use bento_domain::photo_time::CaptureTime;
use bento_domain::spaces::{PERSONAL_SPACE_ID, require_same_space};
use bento_domain::storage::{BlobKind, BlobRef};
use bento_ports::blob_store::{BlobStorePort, StoreOptions};
use bento_ports::ingestion::MediaFacts;
use bento_ports::jobs::{EnqueueOptions, JobQueuePort};
use bento_ports::manifest::ManifestJournalPort;
use bento_ports::repositories::{AssetRepositoryPort, AssetSourceRepositoryPort, ClockPort, FolderRepositoryPort};

use crate::photo_placement::PhotoPlacementService;
use crate::spaces::access::SpaceAccess;

/// Drive-mode folder backup (`Respaldo/<source>/...`): chooses the folder from the inferred mode; called only for
/// new assets. A folder it returns is Bento's choice (AUTO); `None` falls back to the photo layout rule.
pub type FolderResolver =
    Arc<dyn Fn(AssetMode) -> BoxFuture<'static, Result<Option<String>, DomainError>> + Send + Sync>;

/// A copy of an item of another space (`spaces::transfer`): it keeps what is known of the original.
#[derive(Debug, Clone, PartialEq)]
pub struct CopiedAsset {
    /// The id of the copy, chosen before: a second attempt completes what the first one left.
    pub asset_id: String,
    /// Names, capture time and its source, position, EXIF and dimensions, as they are in the original.
    pub metadata: AssetMetadata,
    pub rotation: i64,
    /// `None`: the original came from another device.
    pub origin: Option<AssetOrigin>,
}

/// The vault device id of this device, or `None` while it has none (local-only).
pub type DeviceIdResolver = Arc<dyn Fn() -> BoxFuture<'static, Result<Option<String>, DomainError>> + Send + Sync>;

#[derive(Clone)]
pub struct UploadAssetCommand {
    pub source_ref: String,
    pub original_filename: String,
    pub mime_type: String,
    pub size_bytes: i64,
    pub sha256: String,
    pub folder_id: Option<String>,
    pub mode: Option<AssetMode>,
    pub capture: Option<CaptureTime>,
    pub facts: Option<MediaFacts>,
    pub exif: Option<Map<String, Value>>,
    /// Default: `True`.
    pub allow_duplicate: bool,
    /// Default: `True`.
    pub ocr_enabled: bool,
    /// Default: `True`.
    pub embeddings_enabled: bool,
    pub max_size_bytes: Option<i64>,
    /// See [`FolderResolver`].
    pub folder_resolver: Option<FolderResolver>,
    /// Files obtained from Telegram are never sent to OCR or embeddings (Telegram API terms).
    pub origin: AssetOrigin,
    /// Where the file came from; recorded after ingest (also on duplicates). `asset_id` and `added_at` are filled
    /// here; an empty `device_id` means this device (see [`source_hint`]).
    pub source: Option<AssetSource>,
    /// `None` = by rule: `folder_id` given -> MANUAL there; photo mode without folder -> AUTO layout.
    pub placement: Option<Placement>,
    /// The space the file is added to. Default: the space of `folder_id`, else the personal one.
    pub space_id: Option<String>,
    /// The file comes from another space. `capture`, `facts`, `exif` and `origin` are then not read.
    pub copy: Option<CopiedAsset>,
}

impl UploadAssetCommand {
    /// A command with the defaults for every optional field.
    pub fn new(
        source_ref: impl Into<String>,
        original_filename: impl Into<String>,
        mime_type: impl Into<String>,
        size_bytes: i64,
        sha256: impl Into<String>,
    ) -> Self {
        Self {
            source_ref: source_ref.into(),
            original_filename: original_filename.into(),
            mime_type: mime_type.into(),
            size_bytes,
            sha256: sha256.into(),
            folder_id: None,
            mode: None,
            capture: None,
            facts: None,
            exif: None,
            allow_duplicate: true,
            ocr_enabled: true,
            embeddings_enabled: true,
            max_size_bytes: None,
            folder_resolver: None,
            origin: AssetOrigin::Device,
            source: None,
            placement: None,
            space_id: None,
            copy: None,
        }
    }
}

impl fmt::Debug for UploadAssetCommand {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("UploadAssetCommand")
            .field("source_ref", &self.source_ref)
            .field("original_filename", &self.original_filename)
            .field("mime_type", &self.mime_type)
            .field("size_bytes", &self.size_bytes)
            .field("sha256", &self.sha256)
            .field("folder_id", &self.folder_id)
            .field("mode", &self.mode)
            .field("allow_duplicate", &self.allow_duplicate)
            .field("origin", &self.origin)
            .field("source", &self.source)
            .field("placement", &self.placement)
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct UploadAssetResult {
    pub asset: Asset,
    pub blob_ref: Option<BlobRef>,
    pub duplicate: bool,
}

/// Device id recorded on sources while this device has no vault device id (local-only).
pub const LOCAL_DEVICE_ID: &str = "local";

/// Sources that bring files in bulk: they never bring back what the person deleted in Bento.
fn is_backup_source_kind(kind: &AssetSourceKind) -> bool {
    matches!(
        kind,
        AssetSourceKind::PhoneFolder | AssetSourceKind::FolderBackup | AssetSourceKind::Takeout
    )
}

fn placeholder_at() -> DateTime<Utc> {
    Utc.timestamp_opt(0, 0).single().unwrap_or(DateTime::<Utc>::UNIX_EPOCH)
}

/// An `AssetSource` for `UploadAssetCommand::source` before the asset exists (ids/time filled on ingest).
pub fn source_hint(
    kind: AssetSourceKind,
    label: Option<String>,
    bucket_kind: Option<BucketKind>,
    device_id: &str,
) -> AssetSource {
    AssetSource {
        asset_id: String::new(),
        device_id: device_id.to_string(),
        kind,
        label,
        bucket_kind,
        added_at: placeholder_at(),
    }
}

fn payload(value: Value) -> Map<String, Value> {
    match value {
        Value::Object(map) => map,
        _ => Map::new(),
    }
}

/// Optional collaborators of [`UploadAssetUseCase`].
#[derive(Clone, Default)]
pub struct UploadAssetOptions {
    pub placement: Option<Arc<PhotoPlacementService>>,
    pub sources: Option<Arc<dyn AssetSourceRepositoryPort>>,
    pub device_id: Option<DeviceIdResolver>,
    /// Default: only the personal space.
    pub spaces: SpaceAccess,
}

pub struct UploadAssetUseCase {
    assets: Arc<dyn AssetRepositoryPort>,
    folders: Arc<dyn FolderRepositoryPort>,
    blob_store: Arc<dyn BlobStorePort>,
    jobs: Arc<dyn JobQueuePort>,
    manifest: Arc<dyn ManifestJournalPort>,
    clock: Arc<dyn ClockPort>,
    placement: Option<Arc<PhotoPlacementService>>,
    sources: Option<Arc<dyn AssetSourceRepositoryPort>>,
    device_id: Option<DeviceIdResolver>,
    spaces: SpaceAccess,
}

impl UploadAssetUseCase {
    pub fn new(
        assets: Arc<dyn AssetRepositoryPort>,
        folders: Arc<dyn FolderRepositoryPort>,
        blob_store: Arc<dyn BlobStorePort>,
        jobs: Arc<dyn JobQueuePort>,
        manifest: Arc<dyn ManifestJournalPort>,
        clock: Arc<dyn ClockPort>,
        options: UploadAssetOptions,
    ) -> Self {
        Self {
            assets,
            folders,
            blob_store,
            jobs,
            manifest,
            clock,
            placement: options.placement,
            sources: options.sources,
            device_id: options.device_id,
            spaces: options.spaces,
        }
    }

    pub async fn execute(&self, command: UploadAssetCommand) -> Result<UploadAssetResult, DomainError> {
        if let Some(max_size_bytes) = command.max_size_bytes {
            if command.size_bytes > max_size_bytes {
                return Err(DomainError::upload_too_large(command.size_bytes, max_size_bytes));
            }
        }

        let folder = match &command.folder_id {
            Some(folder_id) => self.live_folder(folder_id).await?,
            None => None,
        };
        let space_id = self
            .spaces
            .target(
                command.space_id.as_deref(),
                folder.as_ref().map(|folder| folder.space_id.as_str()),
            )
            .await?;

        // Spaces are separate libraries: a copy in another space is not a duplicate.
        if let Some(existing) = self.assets.get_by_sha256_any(&command.sha256, &space_id).await? {
            if let Some(copy) = &command.copy
                && copy.asset_id == existing.id
                && !existing.is_deleted()
            {
                return self.complete_copy(existing, &command.source_ref).await;
            }
            return self.duplicate(existing, &command).await;
        }

        let kind = infer_asset_kind(&command.mime_type);
        let mode = command.mode.clone().unwrap_or_else(|| infer_asset_mode(kind.clone()));
        let (folder_id, placement) = self.target(&command, mode.clone(), &space_id).await?;

        let now = self.clock.now();
        let asset_id = match &command.copy {
            Some(copy) => copy.asset_id.clone(),
            None => self.assets.next_id().await?,
        };
        let metadata = metadata(&command);
        let blob_ref = self
            .blob_store
            .store(
                &command.source_ref,
                Some(&asset_id),
                BlobKind::Original,
                &metadata,
                StoreOptions {
                    space_id: space_id.clone(),
                    ..StoreOptions::default()
                },
            )
            .await?;
        let initial_state = if can_generate_media(&kind) {
            ProcessingState::ThumbnailPending
        } else {
            ProcessingState::BlobStored
        };
        let asset = Asset {
            id: asset_id.clone(),
            kind: kind.clone(),
            mode,
            folder_id: folder_id.clone(),
            filename: command.original_filename.clone(),
            metadata: metadata.clone(),
            processing_state: ProcessingState::BlobStored,
            favorite: false,
            created_at: now,
            updated_at: now,
            deleted_at: None,
            origin: match &command.copy {
                Some(copy) => copy.origin,
                None => Some(command.origin),
            },
            placement,
            rotation: command.copy.as_ref().map_or(0, |copy| copy.rotation),
            replaced_by: None,
            space_id: space_id.clone(),
        };
        let mut placed = asset.clone();
        if folder_id.is_none() {
            if let Some(placement_service) = &self.placement {
                placed = placement_service.place_new(asset.clone()).await?;
            }
        }
        if placed == asset {
            let taken = self.assets.names_in_folder(folder_id.as_deref(), &space_id).await?;
            placed = asset.rename(&unique_filename(&asset.filename, &taken), now)?;
        }
        let mut asset = placed;
        if initial_state != asset.processing_state {
            asset = asset.transition_to(initial_state, now)?;
        }
        let ai_allowed = asset.ai_indexing_allowed();
        let index_text = command.ocr_enabled && ai_allowed && supports_ocr(kind.clone());
        let embed = command.embeddings_enabled && ai_allowed;
        // Text the file already contains is read whatever OCR says (cheap, no rendering, no model).
        let extract_text = ai_allowed && supports_text_extraction(&metadata.mime_type);
        if !(can_generate_media(&kind) || index_text || embed || extract_text) {
            // Nothing else will touch it: it is as ready as it gets, like the copies peers receive.
            asset = asset.finish_processing(now, false);
        }
        self.assets.add(&asset).await?;
        self.manifest
            .append(
                ManifestEventType::AssetCreated,
                ManifestEntityType::Asset,
                &asset.id,
                payload(serde_json::json!({"filename": asset.filename, "kind": asset.kind.as_str()})),
            )
            .await?;
        self.manifest
            .append(
                ManifestEventType::BlobStored,
                ManifestEntityType::Blob,
                &blob_ref.id,
                payload(serde_json::json!({"asset_id": asset.id, "kind": blob_ref.kind.as_str()})),
            )
            .await?;
        if can_generate_media(&kind) {
            self.enqueue(JobType::Thumbnail, JobPriority::Thumbnail.value(), &asset.id)
                .await?;
        }
        if extract_text {
            self.enqueue(JobType::TextExtract, TEXT_EXTRACT_PRIORITY, &asset.id)
                .await?;
        }
        if index_text {
            self.enqueue(JobType::Ocr, JobPriority::Ocr.value(), &asset.id).await?;
        }
        if embed {
            self.enqueue(JobType::Embedding, JobPriority::Embedding.value(), &asset.id)
                .await?;
        }
        self.record_source(&asset, command.source.as_ref()).await?;
        Ok(UploadAssetResult {
            asset,
            blob_ref: Some(blob_ref),
            duplicate: false,
        })
    }

    async fn enqueue(&self, job_type: JobType, priority: i64, asset_id: &str) -> Result<(), DomainError> {
        self.jobs
            .enqueue(
                job_type,
                priority,
                payload(serde_json::json!({"asset_id": asset_id})),
                EnqueueOptions {
                    asset_id: Some(asset_id.to_string()),
                    ..EnqueueOptions::default()
                },
            )
            .await?;
        Ok(())
    }

    /// Folder and placement of a new asset; `None` folder with AUTO in photo mode means the date layout.
    async fn target(
        &self,
        command: &UploadAssetCommand,
        mode: AssetMode,
        space_id: &str,
    ) -> Result<(Option<String>, Placement), DomainError> {
        if let Some(folder_id) = &command.folder_id {
            self.require_folder(folder_id, space_id).await?;
            return Ok((
                Some(folder_id.clone()),
                command.placement.clone().unwrap_or(Placement::Manual),
            ));
        }
        if let Some(resolver) = &command.folder_resolver {
            if let Some(resolved) = resolver(mode).await? {
                self.require_folder(&resolved, space_id).await?;
                return Ok((Some(resolved), command.placement.clone().unwrap_or(Placement::Auto)));
            }
        }
        Ok((None, command.placement.clone().unwrap_or(Placement::Auto)))
    }

    /// A missing personal folder is reported once the file turns out to be new. One that was in a shared space is
    /// reported here: the file would otherwise be looked for, and even brought back, in the personal library.
    async fn live_folder(&self, folder_id: &str) -> Result<Option<Folder>, DomainError> {
        let folder = self.folders.get(folder_id).await?;
        if folder.is_none() {
            let gone_from = self.folders.space_of(folder_id).await?;
            if gone_from.is_some_and(|space_id| space_id != PERSONAL_SPACE_ID) {
                return Err(DomainError::folder_not_found(folder_id));
            }
        }
        Ok(folder)
    }

    async fn require_folder(&self, folder_id: &str, space_id: &str) -> Result<(), DomainError> {
        let Some(folder) = self.folders.get(folder_id).await? else {
            return Err(DomainError::folder_not_found(folder_id));
        };
        require_same_space(space_id, &folder.space_id)
    }

    async fn duplicate(&self, existing: Asset, command: &UploadAssetCommand) -> Result<UploadAssetResult, DomainError> {
        if !existing.is_deleted() {
            if !command.allow_duplicate {
                return Err(DomainError::duplicate_asset(command.sha256.clone()));
            }
            self.record_source(&existing, command.source.as_ref()).await?;
            return Ok(UploadAssetResult {
                asset: existing,
                blob_ref: None,
                duplicate: true,
            });
        }
        if command
            .source
            .as_ref()
            .is_some_and(|source| is_backup_source_kind(&source.kind))
        {
            // Backups never bring back what the person deleted, and never store it twice.
            self.record_source(&existing, command.source.as_ref()).await?;
            return Ok(UploadAssetResult {
                asset: existing,
                blob_ref: None,
                duplicate: true,
            });
        }
        let restored = self.restore(existing).await?;
        self.record_source(&restored, command.source.as_ref()).await?;
        Ok(UploadAssetResult {
            asset: restored,
            blob_ref: None,
            duplicate: true,
        })
    }

    /// The process stopped after the copy got its row: its file may not be known yet.
    async fn complete_copy(&self, asset: Asset, source_ref: &str) -> Result<UploadAssetResult, DomainError> {
        let options = StoreOptions {
            space_id: asset.space_id.clone(),
            ..StoreOptions::default()
        };
        let blob_ref = self
            .blob_store
            .store(
                source_ref,
                Some(&asset.id),
                BlobKind::Original,
                &asset.metadata,
                options,
            )
            .await?;
        Ok(UploadAssetResult {
            asset,
            blob_ref: Some(blob_ref),
            duplicate: false,
        })
    }

    /// Bring a trashed asset back (as the trash restore does): its folder if still there, else re-placed.
    async fn restore(&self, asset: Asset) -> Result<Asset, DomainError> {
        let now = self.clock.now();
        let mut restored = Asset {
            deleted_at: None,
            updated_at: now,
            ..asset
        };
        if let Some(folder_id) = restored.folder_id.clone() {
            if self.folders.get(&folder_id).await?.is_none() {
                restored = Asset {
                    folder_id: None,
                    ..restored
                };
            }
        }
        if restored.folder_id.is_none() {
            if let Some(placement_service) = &self.placement {
                restored = placement_service.place_new(restored).await?;
            }
        }
        self.assets.save(&restored).await?;
        self.manifest
            .append(
                ManifestEventType::AssetUpdated,
                ManifestEntityType::Asset,
                &restored.id,
                payload(serde_json::json!({
                    "restored": true,
                    "folder_id": restored.folder_id,
                    "filename": restored.filename,
                })),
            )
            .await?;
        Ok(restored)
    }

    async fn record_source(&self, asset: &Asset, source: Option<&AssetSource>) -> Result<(), DomainError> {
        let (Some(source), Some(sources)) = (source, &self.sources) else {
            return Ok(());
        };
        let mut device_id = source.device_id.clone();
        if device_id.is_empty() {
            let resolved = match &self.device_id {
                Some(resolver) => resolver().await?,
                None => None,
            };
            device_id = resolved
                .filter(|value| !value.is_empty())
                .unwrap_or_else(|| LOCAL_DEVICE_ID.to_string());
        }
        let recorded = AssetSource {
            asset_id: asset.id.clone(),
            device_id,
            added_at: self.clock.now(),
            ..source.clone()
        };
        sources.add(&recorded).await
    }
}

fn metadata(command: &UploadAssetCommand) -> AssetMetadata {
    if let Some(copy) = &command.copy {
        // Its thumbnails are made again.
        return AssetMetadata {
            thumbhash: None,
            ..copy.metadata.clone()
        };
    }
    let facts = command.facts.clone().unwrap_or_default();
    let metadata = AssetMetadata {
        original_filename: command.original_filename.clone(),
        mime_type: command.mime_type.clone(),
        size_bytes: command.size_bytes,
        sha256: command.sha256.clone(),
        taken_at: None,
        exif: command.exif.clone(),
        taken_offset_min: None,
        taken_local: None,
        taken_source: None,
        width: facts.width,
        height: facts.height,
        duration_ms: facts.duration_ms,
        gps_lat: facts.gps_lat,
        gps_lon: facts.gps_lon,
        camera_make: facts.camera_make,
        camera_model: facts.camera_model,
        media_subtype: facts.media_subtype,
        motion_video_bytes: facts.motion_video_bytes,
        thumbhash: None,
    };
    match &command.capture {
        Some(capture) => metadata.with_capture(capture),
        None => metadata,
    }
}

fn can_generate_media(kind: &AssetKind) -> bool {
    matches!(kind, AssetKind::Image | AssetKind::Pdf | AssetKind::Video)
}

#[cfg(test)]
mod tests {
    use super::*;
    use async_trait::async_trait;
    use chrono::Duration;
    use parking_lot::Mutex;
    use std::path::{Path, PathBuf};

    use bento_domain::jobs::{Job, JobStatus};
    use bento_domain::photo_time::CaptureSource;
    use bento_domain::storage::StorageBackend;

    use crate::photo_placement::test_fakes::{Assets, Clock, Folders, Manifest, Sources, at};
    use crate::spaces::access::test_support::open_spaces;

    const SHA: &str = "cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc";

    fn now() -> DateTime<Utc> {
        at(2026, 11, 29, 12, 0)
    }

    struct BlobStore;

    #[async_trait]
    impl BlobStorePort for BlobStore {
        async fn probe(&self) -> Result<bool, DomainError> {
            Ok(true)
        }

        async fn store(
            &self,
            source_ref: &str,
            asset_id: Option<&str>,
            kind: BlobKind,
            metadata: &AssetMetadata,
            options: StoreOptions,
        ) -> Result<BlobRef, DomainError> {
            Ok(BlobRef {
                id: format!("blob-{}", asset_id.unwrap_or_default()),
                asset_id: asset_id.map(str::to_string),
                backend: StorageBackend::Local,
                kind,
                object_key: source_ref.to_string(),
                size_bytes: metadata.size_bytes,
                sha256: Some(metadata.sha256.clone()),
                chat_id: None,
                message_id: None,
                file_id: None,
                file_unique_id: None,
                encryption: Default::default(),
                parts: Vec::new(),
                space_id: options.space_id,
            })
        }

        async fn get(&self, _blob_id: &str) -> Result<Option<BlobRef>, DomainError> {
            Ok(None)
        }

        async fn download(&self, _blob_ref: &BlobRef, destination_path: &Path) -> Result<PathBuf, DomainError> {
            Ok(destination_path.to_path_buf())
        }

        async fn delete(&self, _blob_id: &str) -> Result<(), DomainError> {
            Ok(())
        }
    }

    #[derive(Default)]
    struct Jobs {
        enqueued: Mutex<Vec<(JobType, i64)>>,
    }

    #[async_trait]
    impl JobQueuePort for Jobs {
        async fn enqueue(
            &self,
            r#type: JobType,
            priority: i64,
            payload: Map<String, Value>,
            options: EnqueueOptions,
        ) -> Result<Job, DomainError> {
            self.enqueued.lock().push((r#type, priority));
            Ok(Job {
                id: format!("job_{}", self.enqueued.lock().len()),
                type_: r#type,
                status: JobStatus::Queued,
                priority,
                payload,
                attempts: 0,
                max_attempts: options.max_attempts,
                created_at: now(),
                updated_at: now(),
                asset_id: options.asset_id,
                locked_by: None,
                locked_at: None,
                run_after: None,
                error: None,
                abandoned: 0,
            })
        }

        async fn get(&self, _job_id: &str) -> Result<Option<Job>, DomainError> {
            Ok(None)
        }

        async fn save(&self, _job: &Job) -> Result<(), DomainError> {
            Ok(())
        }

        async fn list(&self, _cursor: Option<&str>, _limit: i64) -> Result<(Vec<Job>, Option<String>), DomainError> {
            Ok((Vec::new(), None))
        }

        async fn claim_next(
            &self,
            _worker_id: &str,
            _options: bento_ports::jobs::ClaimOptions,
        ) -> Result<Option<Job>, DomainError> {
            Ok(None)
        }

        async fn release_abandoned(&self, _worker_id: &str) -> Result<Vec<Job>, DomainError> {
            Ok(Vec::new())
        }
    }

    struct World {
        assets: Arc<Assets>,
        folders: Arc<Folders>,
        manifest: Arc<Manifest>,
        sources: Arc<Sources>,
        jobs: Arc<Jobs>,
    }

    impl World {
        fn new() -> Self {
            Self {
                assets: Assets::with(Vec::new()),
                folders: Folders::with(Vec::new()),
                manifest: Manifest::new(),
                sources: Sources::new(),
                jobs: Arc::new(Jobs::default()),
            }
        }

        fn use_case(&self, device: Option<&'static str>) -> UploadAssetUseCase {
            let clock = Clock::at(now());
            let placement = PhotoPlacementService::new(
                self.folders.clone(),
                self.assets.clone(),
                self.manifest.clone(),
                clock.clone(),
            );
            let device_id: DeviceIdResolver = Arc::new(move || Box::pin(async move { Ok(device.map(str::to_string)) }));
            UploadAssetUseCase::new(
                self.assets.clone(),
                self.folders.clone(),
                Arc::new(BlobStore),
                self.jobs.clone(),
                self.manifest.clone(),
                clock,
                UploadAssetOptions {
                    placement: Some(Arc::new(placement)),
                    sources: Some(self.sources.clone()),
                    device_id: Some(device_id),
                    spaces: open_spaces(&["spc_family"]),
                },
            )
        }
    }

    fn capture() -> CaptureTime {
        CaptureTime {
            taken_at: at(2026, 3, 2, 3, 0),
            offset_min: Some(-300),
            taken_local: "2026-03-01T22:00:00.000000".to_string(),
            source: CaptureSource::ExifOffset,
        }
    }

    fn command() -> UploadAssetCommand {
        UploadAssetCommand {
            capture: Some(capture()),
            ..UploadAssetCommand::new("/tmp/x", "IMG_1.jpg", "image/jpeg", 10, SHA)
        }
    }

    fn folder(id: &str, name: &str) -> Folder {
        Folder {
            id: id.to_string(),
            name: name.to_string(),
            parent_id: None,
            created_at: now(),
            updated_at: now(),
            deleted_at: None,
            space_id: PERSONAL_SPACE_ID.to_string(),
            pin_position: None,
        }
    }

    #[tokio::test]
    async fn photo_without_folder_goes_to_layout_with_capture_and_facts() {
        let world = World::new();
        let facts = MediaFacts {
            width: Some(4000),
            height: Some(3000),
            gps_lat: Some(4.6),
            gps_lon: Some(-74.1),
            camera_make: Some("Google".to_string()),
            camera_model: Some("Pixel 8".to_string()),
            orientation: Some(1),
            ..MediaFacts::default()
        };
        let result = world
            .use_case(Some("dev-1"))
            .execute(UploadAssetCommand {
                facts: Some(facts),
                source: Some(source_hint(AssetSourceKind::Upload, None, None, "")),
                ..command()
            })
            .await
            .unwrap();

        let asset = &result.asset;
        assert!(!result.duplicate);
        assert!(asset.folder_id.is_some());
        assert_eq!(asset.placement, Placement::Auto);
        assert_eq!(
            asset.metadata.taken_local.as_deref(),
            Some("2026-03-01T22:00:00.000000")
        );
        assert_eq!(asset.metadata.taken_source, Some(CaptureSource::ExifOffset));
        assert_eq!(
            (asset.metadata.width, asset.metadata.camera_model.as_deref()),
            (Some(4000), Some("Pixel 8"))
        );
        assert_eq!(
            world.sources.rows.lock().clone(),
            vec![AssetSource {
                asset_id: asset.id.clone(),
                device_id: "dev-1".to_string(),
                kind: AssetSourceKind::Upload,
                label: None,
                bucket_kind: None,
                added_at: now(),
            }]
        );
    }

    #[tokio::test]
    async fn folder_given_is_manual_with_unique_name() {
        let world = World::new();
        world
            .folders
            .by_id
            .lock()
            .insert("folder_mine".to_string(), folder("folder_mine", "Mías"));
        let in_folder = |sha: &str| UploadAssetCommand {
            folder_id: Some("folder_mine".to_string()),
            sha256: sha.to_string(),
            ..command()
        };
        world
            .use_case(Some("dev-1"))
            .execute(in_folder(&"d".repeat(64)))
            .await
            .unwrap();
        let result = world.use_case(Some("dev-1")).execute(in_folder(SHA)).await.unwrap();
        assert_eq!(result.asset.folder_id.as_deref(), Some("folder_mine"));
        assert_eq!(result.asset.placement, Placement::Manual);
        assert_eq!(result.asset.filename, "IMG_1 (2).jpg");
    }

    #[tokio::test]
    async fn drive_file_without_folder_stays_at_root() {
        let world = World::new();
        let result = world
            .use_case(Some("dev-1"))
            .execute(UploadAssetCommand {
                original_filename: "a.pdf".to_string(),
                mime_type: "application/pdf".to_string(),
                capture: None,
                ..command()
            })
            .await
            .unwrap();
        assert_eq!(result.asset.folder_id, None);
    }

    #[tokio::test]
    async fn too_large_uploads_are_rejected() {
        let world = World::new();
        let error = world
            .use_case(None)
            .execute(UploadAssetCommand {
                max_size_bytes: Some(5),
                ..command()
            })
            .await
            .unwrap_err();
        assert_eq!(error.code, "upload_too_large");
    }

    #[tokio::test]
    async fn live_duplicate_returns_existing_and_links_source() {
        let world = World::new();
        let first = world.use_case(Some("dev-1")).execute(command()).await.unwrap();
        let again = world
            .use_case(None)
            .execute(UploadAssetCommand {
                source: Some(source_hint(AssetSourceKind::Share, None, None, "")),
                ..command()
            })
            .await
            .unwrap();
        assert!(again.duplicate);
        assert_eq!(again.asset, first.asset);
        assert_eq!(again.blob_ref, None);
        assert_eq!(world.sources.rows.lock().last().unwrap().device_id, LOCAL_DEVICE_ID);
        let error = world
            .use_case(Some("dev-1"))
            .execute(UploadAssetCommand {
                allow_duplicate: false,
                ..command()
            })
            .await
            .unwrap_err();
        assert_eq!(error.code, "duplicate_asset");
    }

    #[tokio::test]
    async fn trashed_duplicate_is_restored_for_uploads() {
        for kind in [AssetSourceKind::Upload, AssetSourceKind::Share] {
            let world = World::new();
            let first = world.use_case(Some("dev-1")).execute(command()).await.unwrap();
            world.assets.by_id.lock().insert(
                first.asset.id.clone(),
                first.asset.mark_deleted(now() - Duration::days(1)),
            );

            let result = world
                .use_case(Some("dev-1"))
                .execute(UploadAssetCommand {
                    source: Some(source_hint(kind, None, None, "")),
                    ..command()
                })
                .await
                .unwrap();

            assert!(result.duplicate);
            assert_eq!(result.asset.id, first.asset.id);
            assert_eq!(result.asset.deleted_at, None);
            assert_eq!(world.assets.get_now(&first.asset.id).unwrap().deleted_at, None);
            assert_eq!(
                world.manifest.events.lock().last().unwrap().0,
                ManifestEventType::AssetUpdated
            );
            assert_eq!(world.sources.rows.lock().last().unwrap().kind, kind);
        }
    }

    #[tokio::test]
    async fn trashed_duplicate_is_only_linked_for_backups() {
        for kind in [AssetSourceKind::PhoneFolder, AssetSourceKind::FolderBackup] {
            let world = World::new();
            let first = world.use_case(Some("dev-1")).execute(command()).await.unwrap();
            let trashed = first.asset.mark_deleted(now());
            world
                .assets
                .by_id
                .lock()
                .insert(first.asset.id.clone(), trashed.clone());

            let result = world
                .use_case(Some("dev-1"))
                .execute(UploadAssetCommand {
                    source: Some(source_hint(kind, Some("Cámara".to_string()), None, "")),
                    ..command()
                })
                .await
                .unwrap();

            assert!(result.duplicate && result.asset.is_deleted());
            assert_eq!(world.assets.get_now(&first.asset.id).unwrap(), trashed);
            assert_eq!(world.assets.by_id.lock().len(), 1);
            assert_eq!(
                world.sources.rows.lock().last().unwrap().label.as_deref(),
                Some("Cámara")
            );
        }
    }

    #[tokio::test]
    async fn restored_asset_whose_folder_is_gone_is_placed_again() {
        let world = World::new();
        let first = world.use_case(Some("dev-1")).execute(command()).await.unwrap();
        let placed_folder = first.asset.folder_id.clone();
        let gone = Asset {
            folder_id: Some("folder_gone".to_string()),
            ..first.asset.mark_deleted(now())
        };
        world.assets.by_id.lock().insert(first.asset.id.clone(), gone);
        let result = world.use_case(Some("dev-1")).execute(command()).await.unwrap();
        assert_eq!(result.asset.folder_id, placed_folder);
    }

    #[tokio::test]
    async fn a_copy_in_another_space_is_not_a_duplicate() {
        let world = World::new();
        let personal = world.use_case(Some("dev-1")).execute(command()).await.unwrap();
        let shared = || UploadAssetCommand {
            space_id: Some("spc_family".to_string()),
            ..command()
        };

        let first = world.use_case(Some("dev-1")).execute(shared()).await.unwrap();

        assert!(!first.duplicate);
        assert_ne!(first.asset.id, personal.asset.id);
        assert_eq!(first.asset.space_id, "spc_family");
        assert_eq!(first.blob_ref.unwrap().space_id, "spc_family");
        // Each space has a date layout of its own.
        assert!(first.asset.folder_id.is_some());
        assert_ne!(first.asset.folder_id, personal.asset.folder_id);
        assert_eq!(first.asset.filename, "IMG_1.jpg");
        assert_eq!(personal.asset.space_id, PERSONAL_SPACE_ID);
        assert!(personal.asset.folder_id.is_some());

        // In each space, the second time it is a duplicate of that space's own copy.
        let again = world.use_case(Some("dev-1")).execute(shared()).await.unwrap();
        assert!(again.duplicate);
        assert_eq!(again.asset.id, first.asset.id);
        let again = world.use_case(Some("dev-1")).execute(command()).await.unwrap();
        assert!(again.duplicate);
        assert_eq!(again.asset.id, personal.asset.id);
    }

    #[tokio::test]
    async fn the_folder_decides_the_space_of_an_upload() {
        let world = World::new();
        let family = Folder {
            space_id: "spc_family".to_string(),
            ..folder("folder_family", "Viajes")
        };
        world.folders.by_id.lock().insert(family.id.clone(), family);
        let into_family = |space_id: Option<&str>| UploadAssetCommand {
            folder_id: Some("folder_family".to_string()),
            space_id: space_id.map(str::to_string),
            ..command()
        };

        let error = world
            .use_case(None)
            .execute(into_family(Some("personal")))
            .await
            .unwrap_err();
        assert_eq!(error.code, "space_mismatch");
        let stored = world.use_case(None).execute(into_family(None)).await.unwrap();
        assert_eq!(stored.asset.space_id, "spc_family");
        assert_eq!(stored.asset.folder_id.as_deref(), Some("folder_family"));

        let error = world
            .use_case(None)
            .execute(UploadAssetCommand {
                space_id: Some("spc_other".to_string()),
                ..command()
            })
            .await
            .unwrap_err();
        assert_eq!(error.code, "space_not_found");
    }

    #[tokio::test]
    async fn a_missing_shared_folder_never_falls_back_to_the_personal_library() {
        let world = World::new();
        let personal = world.use_case(None).execute(command()).await.unwrap().asset;
        let trashed = personal.mark_deleted(now());
        world.assets.by_id.lock().insert(trashed.id.clone(), trashed.clone());
        for (id, space_id) in [("folder_family", "spc_family"), ("folder_mine", PERSONAL_SPACE_ID)] {
            let gone = Folder {
                space_id: space_id.to_string(),
                ..folder(id, "Viajes").mark_deleted(now())
            };
            world.folders.by_id.lock().insert(gone.id.clone(), gone);
        }
        let into = |folder_id: &str| UploadAssetCommand {
            folder_id: Some(folder_id.to_string()),
            ..command()
        };

        let error = world.use_case(None).execute(into("folder_family")).await.unwrap_err();
        assert_eq!(error.code, "folder_not_found");
        assert!(world.assets.by_id.lock()[&trashed.id].is_deleted());

        // In the personal library the duplicate is still found before the folder is missed.
        let restored = world.use_case(None).execute(into("folder_mine")).await.unwrap();
        assert!(restored.duplicate);
        assert_eq!(restored.asset.id, trashed.id);
    }

    #[test]
    fn source_hint_leaves_ids_and_time_for_ingest() {
        let hint = source_hint(AssetSourceKind::Share, None, None, "");
        assert_eq!(hint.asset_id, "");
        assert_eq!(hint.device_id, "");
        assert_eq!(hint.added_at.timestamp(), 0);
    }

    // Upload use case scenarios.
    #[tokio::test]
    async fn upload_orchestration_creates_asset_blob_manifest_and_jobs() {
        let world = World::new();
        let result = world
            .use_case(None)
            .execute(UploadAssetCommand::new(
                "tmp-upload-1",
                "scan.pdf",
                "application/pdf",
                100,
                SHA,
            ))
            .await
            .unwrap();

        assert!(!result.duplicate);
        assert_eq!(result.asset.kind, AssetKind::Pdf);
        assert_eq!(result.asset.mode, AssetMode::Drive);
        assert_eq!(result.asset.processing_state, ProcessingState::ThumbnailPending);
        assert!(result.blob_ref.is_some());
        let types: Vec<JobType> = world
            .jobs
            .enqueued
            .lock()
            .iter()
            .map(|(job_type, _)| *job_type)
            .collect();
        assert_eq!(
            types,
            [
                JobType::Thumbnail,
                JobType::TextExtract,
                JobType::Ocr,
                JobType::Embedding
            ]
        );
        let events: Vec<ManifestEventType> = world.manifest.events.lock().iter().map(|event| event.0).collect();
        assert_eq!(events, [ManifestEventType::AssetCreated, ManifestEventType::BlobStored]);
    }

    #[tokio::test]
    async fn upload_from_telegram_never_queues_ocr_or_embeddings() {
        let world = World::new();
        let result = world
            .use_case(None)
            .execute(UploadAssetCommand {
                origin: AssetOrigin::TelegramImport,
                ..UploadAssetCommand::new("tmp-upload-1", "scan.pdf", "application/pdf", 100, SHA)
            })
            .await
            .unwrap();
        let note = world
            .use_case(None)
            .execute(UploadAssetCommand {
                origin: AssetOrigin::TelegramInbox,
                ..UploadAssetCommand::new("tmp-upload-2", "nota.txt", "text/plain", 10, "e".repeat(64))
            })
            .await
            .unwrap();

        assert_eq!(result.asset.origin, Some(AssetOrigin::TelegramImport));
        let types: Vec<JobType> = world
            .jobs
            .enqueued
            .lock()
            .iter()
            .map(|(job_type, _)| *job_type)
            .collect();
        assert_eq!(types, [JobType::Thumbnail]);
        // Nothing at all is left for the text file, so it is ready immediately.
        assert_eq!(note.asset.processing_state, ProcessingState::Indexed);
    }
}
