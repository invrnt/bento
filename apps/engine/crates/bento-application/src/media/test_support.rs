//! In-memory fakes for the unit tests of `indexing`, `ingestion`, `media`, `storage_pipeline`,
//! `storage_maintenance` and `thumbnail_packs` (no SQLite, filesystem stores, Telegram or providers).

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use async_trait::async_trait;
use chrono::{DateTime, TimeZone, Utc};
use parking_lot::Mutex;
use serde_json::{Map, Value};

use bento_domain::assets::{Asset, AssetKind, AssetMetadata, AssetMode, AssetOrigin, ProcessingState};
use bento_domain::errors::DomainError;
use bento_domain::jobs::{Job, JobStatus, JobType};
use bento_domain::manifest::{ManifestEntityType, ManifestEvent, ManifestEventType};
use bento_domain::photo_layout::Placement;
use bento_domain::photos::{MemoryDay, TimelineFilterSpec, TimelineGroup, TimelineMonth};
use bento_domain::security::{EncryptionMetadata, EncryptionMode};
use bento_domain::spaces::{PERSONAL_SPACE_ID, SpaceScope};
use bento_domain::storage::{BlobKind, BlobPart, BlobRef, StorageBackend};
use bento_ports::blob_store::{BlobStorePort, RemoteBlobStorePort, RemoteBlobUpload, StoreOptions};
use bento_ports::jobs::{
    ActiveJobsPort, ClaimOptions, EnqueueOptions, JobBacklog, JobQueuePort, SelectiveJobQueuePort,
};
use bento_ports::manifest::ManifestJournalPort;
use bento_ports::repositories::{AssetRepositoryPort, ClockPort, EditReplacement};

use crate::storage_pipeline::plain_asset_metadata;

pub const SHA: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

pub fn now() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 11, 27, 0, 0, 0).unwrap()
}

pub fn metadata(filename: &str, mime_type: &str) -> AssetMetadata {
    plain_asset_metadata(filename, mime_type, 10, SHA)
}

/// A device-origin asset; the MIME type follows the kind.
pub fn make_asset(id: &str, kind: AssetKind, state: ProcessingState) -> Asset {
    let (filename, mime) = match kind {
        AssetKind::Image => ("photo.jpg", "image/jpeg"),
        AssetKind::Pdf => ("nota.pdf", "application/pdf"),
        AssetKind::Video => ("clip.mp4", "video/mp4"),
        _ => ("nota.txt", "text/plain"),
    };
    Asset {
        id: id.to_string(),
        kind,
        mode: if matches!(kind, AssetKind::Image | AssetKind::Video) {
            AssetMode::Photos
        } else {
            AssetMode::Drive
        },
        folder_id: None,
        filename: filename.to_string(),
        metadata: metadata(filename, mime),
        processing_state: state,
        favorite: false,
        created_at: now(),
        updated_at: now(),
        deleted_at: None,
        origin: Some(AssetOrigin::Device),
        placement: Placement::Auto,
        rotation: 0,
        replaced_by: None,
        space_id: PERSONAL_SPACE_ID.to_string(),
    }
}

pub fn make_ref(id: &str, asset_id: Option<&str>, kind: BlobKind, backend: StorageBackend) -> BlobRef {
    let parts = if backend == StorageBackend::Telegram {
        vec![BlobPart {
            index: 0,
            channel_id: "100".into(),
            message_id: "1".into(),
            size_bytes: 10,
        }]
    } else {
        Vec::new()
    };
    let mut blob_ref = BlobRef {
        id: id.to_string(),
        asset_id: asset_id.map(str::to_string),
        backend,
        kind,
        object_key: format!("{id}.bin"),
        size_bytes: 10,
        sha256: Some(SHA.to_string()),
        chat_id: None,
        message_id: None,
        file_id: None,
        file_unique_id: None,
        encryption: EncryptionMetadata {
            mode: EncryptionMode::None,
            key_id: None,
            nonce: None,
            tag: None,
            key_epoch: None,
            format_version: 1,
            cipher_header_sha256: None,
        },
        parts,
        space_id: PERSONAL_SPACE_ID.to_string(),
    };
    if backend == StorageBackend::Local {
        blob_ref.object_key = format!("{id}.jpg");
    }
    blob_ref
}

pub fn make_job(id: &str, job_type: JobType, payload: Map<String, Value>, asset_id: Option<String>) -> Job {
    Job {
        id: id.to_string(),
        type_: job_type,
        status: JobStatus::Queued,
        priority: 0,
        payload,
        attempts: 0,
        max_attempts: 3,
        created_at: now(),
        updated_at: now(),
        asset_id,
        locked_by: None,
        locked_at: None,
        run_after: None,
        error: None,
        abandoned: 0,
    }
}

// Clock -----------------------------------------------------------------------------------------------------------

#[derive(Default)]
pub struct FakeClock {
    pub at: Mutex<Option<DateTime<Utc>>>,
}

impl ClockPort for FakeClock {
    fn now(&self) -> DateTime<Utc> {
        self.at.lock().unwrap_or_else(now)
    }
}

// Assets ----------------------------------------------------------------------------------------------------------

#[derive(Default)]
pub struct FakeAssets {
    pub assets: Mutex<HashMap<String, Asset>>,
    pub saves: Mutex<Vec<Asset>>,
}

impl FakeAssets {
    pub fn with(assets: Vec<Asset>) -> Self {
        Self {
            assets: Mutex::new(assets.into_iter().map(|asset| (asset.id.clone(), asset)).collect()),
            saves: Mutex::new(Vec::new()),
        }
    }

    pub fn saved(&self) -> Vec<Asset> {
        self.saves.lock().clone()
    }

    pub fn current(&self, asset_id: &str) -> Option<Asset> {
        self.assets.lock().get(asset_id).cloned()
    }

    /// What someone does to the asset while a job works on it: a favorite, a new name and a trip to the trash.
    pub fn edit_by_user(&self, asset_id: &str) {
        let mut assets = self.assets.lock();
        let asset = assets.get_mut(asset_id).expect("the edited asset exists");
        asset.favorite = true;
        asset.filename = "renamed.jpg".into();
        asset.deleted_at = Some(now());
    }

    pub fn assert_edit_survived(&self, asset_id: &str) {
        let asset = self.current(asset_id).expect("the edited asset exists");
        assert!(asset.favorite, "the favorite was undone");
        assert_eq!(asset.filename, "renamed.jpg", "the new name was undone");
        assert_eq!(asset.deleted_at, Some(now()), "the asset left the trash");
    }

    pub fn purge(&self, asset_id: &str) {
        self.assets.lock().remove(asset_id);
    }
}

/// Runs once in the middle of a fake's slow work, to change what the job read when it started.
#[derive(Default)]
pub struct Meanwhile(Mutex<Option<Box<dyn FnOnce() + Send>>>);

impl Meanwhile {
    pub fn set(&self, action: impl FnOnce() + Send + 'static) {
        *self.0.lock() = Some(Box::new(action));
    }

    pub fn run(&self) {
        let action = self.0.lock().take();
        if let Some(action) = action {
            action();
        }
    }
}

#[async_trait]
impl AssetRepositoryPort for FakeAssets {
    async fn next_id(&self) -> Result<String, DomainError> {
        Ok(format!("asset_{}", self.assets.lock().len() + 1))
    }

    async fn get(&self, asset_id: &str) -> Result<Option<Asset>, DomainError> {
        Ok(self.assets.lock().get(asset_id).cloned())
    }

    async fn get_by_sha256(&self, sha256: &str) -> Result<Option<Asset>, DomainError> {
        Ok(self
            .assets
            .lock()
            .values()
            .find(|asset| asset.metadata.sha256 == sha256 && !asset.is_deleted())
            .cloned())
    }

    async fn add(&self, asset: &Asset) -> Result<(), DomainError> {
        self.assets.lock().insert(asset.id.clone(), asset.clone());
        Ok(())
    }

    async fn save(&self, asset: &Asset) -> Result<(), DomainError> {
        self.assets.lock().insert(asset.id.clone(), asset.clone());
        self.saves.lock().push(asset.clone());
        Ok(())
    }

    async fn advance_processing_state(
        &self,
        asset_id: &str,
        state: ProcessingState,
        at: DateTime<Utc>,
    ) -> Result<bool, DomainError> {
        let mut assets = self.assets.lock();
        let Some(asset) = assets.get_mut(asset_id) else {
            return Ok(false);
        };
        if let Ok(advanced) = asset.transition_to(state, at) {
            *asset = advanced;
            self.saves.lock().push(asset.clone());
        }
        Ok(true)
    }

    async fn set_thumbhash(&self, asset_id: &str, thumbhash: &str, at: DateTime<Utc>) -> Result<bool, DomainError> {
        let mut assets = self.assets.lock();
        let Some(asset) = assets.get_mut(asset_id) else {
            return Ok(false);
        };
        asset.metadata.thumbhash = Some(thumbhash.to_string());
        asset.updated_at = at;
        self.saves.lock().push(asset.clone());
        Ok(true)
    }

    async fn replace_with_edit(
        &self,
        _old_id: &str,
        _new_id: &str,
        _filename: &str,
        _at: DateTime<Utc>,
    ) -> Result<Option<EditReplacement>, DomainError> {
        unimplemented!("photo_versions tests its own replacements")
    }

    async fn get_by_sha256_any(&self, sha256: &str, space_id: &str) -> Result<Option<Asset>, DomainError> {
        Ok(self
            .assets
            .lock()
            .values()
            .find(|asset| asset.metadata.sha256 == sha256 && asset.space_id == space_id)
            .cloned())
    }

    async fn names_in_folder(&self, folder_id: Option<&str>, space_id: &str) -> Result<HashSet<String>, DomainError> {
        Ok(self
            .assets
            .lock()
            .values()
            .filter(|asset| asset.folder_id.as_deref() == folder_id && asset.space_id == space_id)
            .map(|asset| asset.filename.clone())
            .collect())
    }

    async fn list_photos_timeline(
        &self,
        _filter: &TimelineFilterSpec,
        _cursor: Option<&str>,
        _limit: i64,
    ) -> Result<(Vec<TimelineGroup>, Option<String>), DomainError> {
        Ok((Vec::new(), None))
    }

    async fn photos_month_index(&self, _filter: &TimelineFilterSpec) -> Result<Vec<TimelineMonth>, DomainError> {
        Ok(Vec::new())
    }

    async fn photo_ids_in_range(
        &self,
        _filter: &TimelineFilterSpec,
        _local_from: Option<&str>,
        _local_to: Option<&str>,
        _limit: i64,
    ) -> Result<Vec<String>, DomainError> {
        Ok(Vec::new())
    }

    async fn on_this_day(
        &self,
        _month_day: &str,
        _before_year: i64,
        _limit_years: i64,
        _scope: &SpaceScope,
    ) -> Result<Vec<MemoryDay>, DomainError> {
        Ok(Vec::new())
    }
}

// Manifest --------------------------------------------------------------------------------------------------------

#[derive(Default)]
pub struct FakeManifest {
    pub events: Mutex<Vec<(ManifestEventType, ManifestEntityType, String, Map<String, Value>)>>,
}

impl FakeManifest {
    pub fn types(&self) -> Vec<ManifestEventType> {
        self.events.lock().iter().map(|event| event.0).collect()
    }
}

#[async_trait]
impl ManifestJournalPort for FakeManifest {
    async fn next_id(&self) -> Result<String, DomainError> {
        Ok(format!("evt_{}", self.events.lock().len() + 1))
    }

    async fn append(
        &self,
        r#type: ManifestEventType,
        entity_type: ManifestEntityType,
        entity_id: &str,
        payload: Map<String, Value>,
    ) -> Result<ManifestEvent, DomainError> {
        let mut events = self.events.lock();
        events.push((r#type, entity_type, entity_id.to_string(), payload.clone()));
        Ok(ManifestEvent {
            id: format!("evt_{}", events.len()),
            type_: r#type,
            entity_type,
            entity_id: entity_id.to_string(),
            payload,
            created_at: now(),
        })
    }

    async fn export_jsonl(&self) -> Result<(), DomainError> {
        Ok(())
    }
}

// Jobs ------------------------------------------------------------------------------------------------------------

/// A job queue that records what was enqueued; `busy` types count as active for every asset.
#[derive(Default)]
pub struct FakeJobs {
    pub queued: Mutex<Vec<Job>>,
    pub saved: Mutex<Vec<Job>>,
    pub busy: Mutex<HashSet<JobType>>,
    /// `(asset_id, type)` pairs active for one asset only.
    pub busy_assets: Mutex<HashSet<(String, JobType)>>,
}

impl FakeJobs {
    /// `(type, payload, asset_id)` of every enqueued job, in order.
    pub fn calls(&self) -> Vec<(JobType, Map<String, Value>, Option<String>)> {
        self.queued
            .lock()
            .iter()
            .map(|job| (job.type_, job.payload.clone(), job.asset_id.clone()))
            .collect()
    }
}

#[async_trait]
impl JobQueuePort for FakeJobs {
    async fn enqueue(
        &self,
        r#type: JobType,
        priority: i64,
        payload: Map<String, Value>,
        options: EnqueueOptions,
    ) -> Result<Job, DomainError> {
        let mut queued = self.queued.lock();
        let mut job = make_job(&format!("job_{}", queued.len() + 1), r#type, payload, options.asset_id);
        job.priority = priority;
        job.max_attempts = options.max_attempts;
        queued.push(job.clone());
        Ok(job)
    }

    async fn get(&self, job_id: &str) -> Result<Option<Job>, DomainError> {
        Ok(self.queued.lock().iter().find(|job| job.id == job_id).cloned())
    }

    async fn save(&self, job: &Job) -> Result<(), DomainError> {
        self.saved.lock().push(job.clone());
        Ok(())
    }

    async fn list(&self, _cursor: Option<&str>, _limit: i64) -> Result<(Vec<Job>, Option<String>), DomainError> {
        Ok((self.queued.lock().clone(), None))
    }

    async fn claim_next(&self, _worker_id: &str, _options: ClaimOptions) -> Result<Option<Job>, DomainError> {
        Ok(None)
    }

    async fn release_abandoned(&self, _worker_id: &str) -> Result<Vec<Job>, DomainError> {
        Ok(Vec::new())
    }
}

#[async_trait]
impl SelectiveJobQueuePort for FakeJobs {
    async fn backlog(&self, options: ClaimOptions) -> Result<JobBacklog, DomainError> {
        let runnable = self
            .queued
            .lock()
            .iter()
            .filter(|job| options.types.as_ref().is_none_or(|types| types.contains(&job.type_)))
            .count();
        Ok(JobBacklog {
            runnable: runnable as i64,
            ..JobBacklog::default()
        })
    }
}

#[async_trait]
impl ActiveJobsPort for FakeJobs {
    async fn has_active(
        &self,
        asset_id: &str,
        types: &HashSet<JobType>,
        _exclude_job_id: Option<&str>,
    ) -> Result<bool, DomainError> {
        let per_asset = self
            .busy_assets
            .lock()
            .iter()
            .any(|(id, busy)| id == asset_id && types.contains(busy));
        Ok(per_asset || self.busy.lock().iter().any(|busy| types.contains(busy)))
    }
}

// Blob stores -----------------------------------------------------------------------------------------------------

/// A blob store that answers `store` with Telegram refs and records every call.
#[derive(Default)]
pub struct FakeBlobStore {
    pub stored: Mutex<Vec<(String, Option<String>, BlobKind, AssetMetadata, String)>>,
    pub albums: Mutex<Vec<usize>>,
    pub deleted: Mutex<Vec<String>>,
    pub probe_error: Mutex<bool>,
    /// Returned (once each, in order) by `store` instead of a ref.
    pub store_errors: Mutex<Vec<DomainError>>,
    /// Returned once by `store_many` instead of refs.
    pub album_error: Mutex<Option<DomainError>>,
    /// Store local refs (no remote parts) instead of Telegram ones.
    pub local_refs: Mutex<bool>,
}

impl FakeBlobStore {
    fn next_ref(&self, asset_id: Option<&str>, kind: BlobKind, space_id: &str) -> BlobRef {
        let count = self.stored.lock().len();
        let backend = if *self.local_refs.lock() {
            StorageBackend::Local
        } else {
            StorageBackend::Telegram
        };
        let mut blob_ref = make_ref(&format!("remote_{count}"), asset_id, kind, backend);
        blob_ref.space_id = space_id.to_string();
        blob_ref
    }
}

#[async_trait]
impl BlobStorePort for FakeBlobStore {
    async fn probe(&self) -> Result<bool, DomainError> {
        if *self.probe_error.lock() {
            return Err(DomainError::storage_unavailable("telegram"));
        }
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
        {
            let mut errors = self.store_errors.lock();
            if !errors.is_empty() {
                return Err(errors.remove(0));
            }
        }
        self.stored.lock().push((
            source_ref.to_string(),
            asset_id.map(str::to_string),
            kind,
            metadata.clone(),
            options.space_id.clone(),
        ));
        Ok(self.next_ref(asset_id, kind, &options.space_id))
    }

    async fn get(&self, _blob_id: &str) -> Result<Option<BlobRef>, DomainError> {
        Ok(None)
    }

    async fn download(&self, _blob_ref: &BlobRef, destination_path: &Path) -> Result<PathBuf, DomainError> {
        Ok(destination_path.to_path_buf())
    }

    async fn delete(&self, blob_id: &str) -> Result<(), DomainError> {
        self.deleted.lock().push(blob_id.to_string());
        Ok(())
    }
}

#[async_trait]
impl RemoteBlobStorePort for FakeBlobStore {
    async fn store_many(&self, uploads: &[RemoteBlobUpload]) -> Result<Vec<BlobRef>, DomainError> {
        if let Some(error) = self.album_error.lock().take() {
            return Err(error);
        }
        self.albums.lock().push(uploads.len());
        let mut refs = Vec::new();
        for upload in uploads {
            refs.push(
                self.store(
                    &upload.source_ref,
                    upload.asset_id.as_deref(),
                    upload.kind,
                    &upload.metadata,
                    StoreOptions {
                        encryption: None,
                        space_id: upload.space_id.clone(),
                    },
                )
                .await?,
            );
        }
        Ok(refs)
    }

    async fn delete_ref(&self, blob_ref: &BlobRef) -> Result<(), DomainError> {
        self.deleted.lock().push(blob_ref.id.clone());
        Ok(())
    }

    async fn read_range(&self, _blob_ref: &BlobRef, _start: i64, _length: i64) -> Result<Vec<u8>, DomainError> {
        Ok(Vec::new())
    }
}

pub fn shared<T>(value: T) -> Arc<T> {
    Arc::new(value)
}

// Blob refs, paths, sync recorder -----------------------------------------------------------------------------------

/// Answers `latest_for_asset` with the ref registered for that kind, whatever the asset.
#[derive(Default)]
pub struct FakeBlobRefs {
    pub by_kind: Mutex<HashMap<BlobKind, BlobRef>>,
    pub added: Mutex<Vec<BlobRef>>,
    pub lookups: Mutex<Vec<(String, BlobKind)>>,
}

impl FakeBlobRefs {
    pub fn with(refs: Vec<BlobRef>) -> Self {
        let fake = Self::default();
        for blob_ref in refs {
            fake.by_kind.lock().insert(blob_ref.kind, blob_ref);
        }
        fake
    }
}

#[async_trait]
impl crate::media::service::BlobRefCatalogPort for FakeBlobRefs {
    async fn add(&self, blob_ref: &BlobRef) -> Result<(), DomainError> {
        self.added.lock().push(blob_ref.clone());
        Ok(())
    }

    async fn latest_for_asset(&self, asset_id: &str, kind: BlobKind) -> Result<Option<BlobRef>, DomainError> {
        self.lookups.lock().push((asset_id.to_string(), kind));
        Ok(self.by_kind.lock().get(&kind).cloned())
    }
}

/// Resolves a ref to `root/<object_key>`.
pub struct FakeResolver {
    pub root: PathBuf,
}

impl crate::media::service::BlobPathResolverPort for FakeResolver {
    fn resolve(&self, blob_ref: &BlobRef) -> Result<PathBuf, DomainError> {
        Ok(self.root.join(&blob_ref.object_key))
    }
}

/// Records the `asset_index` ops the indexing services publish.
#[derive(Default)]
pub struct FakeRecorder {
    pub ocr: Mutex<Vec<(String, String, Vec<(i64, String)>)>>,
    pub embeddings: Mutex<Vec<(String, crate::sync::ports::EmbeddingIndexRecord)>>,
    pub fail: Mutex<bool>,
}

#[async_trait]
impl crate::sync::ports::AssetIndexRecorderPort for FakeRecorder {
    async fn record_ocr(
        &self,
        asset_id: &str,
        ocr_text: &str,
        pdf_pages: &[(i64, String)],
        _language: Option<&str>,
    ) -> Result<(), DomainError> {
        if *self.fail.lock() {
            return Err(DomainError::storage_unavailable("telegram"));
        }
        self.ocr
            .lock()
            .push((asset_id.to_string(), ocr_text.to_string(), pdf_pages.to_vec()));
        Ok(())
    }

    async fn record_embedding(
        &self,
        asset_id: &str,
        record: &crate::sync::ports::EmbeddingIndexRecord,
    ) -> Result<(), DomainError> {
        if *self.fail.lock() {
            return Err(DomainError::storage_unavailable("telegram"));
        }
        self.embeddings.lock().push((asset_id.to_string(), record.clone()));
        Ok(())
    }
}

/// `OCRCompletionPort` over a set of asset ids.
#[derive(Default)]
pub struct FakeOcrStatus {
    pub done: Mutex<HashSet<String>>,
    pub checked: Mutex<Vec<String>>,
}

#[async_trait]
impl bento_ports::indexing::OCRCompletionPort for FakeOcrStatus {
    async fn has_ocr_completed(&self, asset_id: &str) -> Result<bool, DomainError> {
        Ok(self.done.lock().contains(asset_id))
    }

    async fn assets_with_ocr_completed(&self, asset_ids: &[String]) -> Result<HashSet<String>, DomainError> {
        let done = self.done.lock();
        Ok(asset_ids.iter().filter(|id| done.contains(*id)).cloned().collect())
    }

    async fn mark_ocr_checked(&self, asset_id: &str, _at: DateTime<Utc>) -> Result<(), DomainError> {
        self.checked.lock().push(asset_id.to_string());
        Ok(())
    }
}

/// `AssetSourceKindsPort` over a fixed map.
#[derive(Default)]
pub struct FakeSourceKinds {
    pub kinds: Mutex<HashMap<String, HashSet<bento_domain::asset_sources::AssetSourceKind>>>,
}

#[async_trait]
impl bento_ports::indexing::AssetSourceKindsPort for FakeSourceKinds {
    async fn kinds_for_assets(
        &self,
        asset_ids: &[String],
    ) -> Result<HashMap<String, HashSet<bento_domain::asset_sources::AssetSourceKind>>, DomainError> {
        let kinds = self.kinds.lock();
        Ok(asset_ids
            .iter()
            .filter_map(|id| kinds.get(id).map(|found| (id.clone(), found.clone())))
            .collect())
    }
}

/// A peer asset (`origin = None`) of the given kind.
pub fn make_peer_asset(id: &str, kind: AssetKind, state: ProcessingState) -> Asset {
    let mut asset = make_asset(id, kind, state);
    asset.origin = None;
    asset
}
