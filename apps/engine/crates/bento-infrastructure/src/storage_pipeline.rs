//! Composition of the storage pipeline, content/cache, folder backup, trash, and activity services.
//!
//! One instance per data directory and process. Every service reads the remote store, vault, and sync status through
//! the factories in `infrastructure::services`, treating a missing implementation or a not-ready vault as "local
//! only".
//!
//! The orphan rule forbids
//! implementing an application-layer port for an adapter type here, so the small `*Port` adapters at the bottom of
//! this file wrap the concrete adapters (same method names) and implement the application ports.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::{Arc, OnceLock, Weak};

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use futures::future::BoxFuture;
use once_cell::sync::Lazy;
use parking_lot::Mutex;
use serde_json::{Map, Value};

use bento_adapters::backup::activity::SQLiteActivitySource;
use bento_adapters::backup::media::{LocalMediaStaging, SQLiteMediaBackupCatalog};
use bento_adapters::backup::pipeline::SQLitePipelineCatalog;
use bento_adapters::backup::repositories::{
    BANDWIDTH_SETTING, PAUSE_ON_BATTERY_SETTING, SQLiteBackupFileRepository, SQLiteBackupJobs,
    SQLiteBackupPolicyRepository, SQLiteBackupSeenBuckets, SQLiteBackupSourceLocator, SQLiteBackupSourceRepository,
    SQLiteFolderLookup, SQLiteMediaStoreCursor,
};
use bento_adapters::backup::scanner::LocalFolderScanner;
use bento_adapters::backup::staging::SQLiteStagedUploads;
use bento_adapters::backup::trash::SQLiteTrashRepository;
use bento_adapters::db::Database;
use bento_adapters::db::clock::SystemClock;
use bento_adapters::jobs::SQLiteJobQueue;
use bento_adapters::manifest::SQLiteManifestJournal;
use bento_adapters::media::generator::transcode_micro_webp;
use bento_adapters::media::playback_state::SQLitePlaybackStateRepository;
use bento_adapters::media::{LocalBlobPathResolver, SQLiteBlobRefCatalog};
use bento_adapters::repositories::ids::new_id;
use bento_adapters::repositories::takeout_imports::SQLiteTakeoutImportRepository;
use bento_adapters::repositories::thumbnail_packs::SQLiteThumbnailPackCatalog;
use bento_adapters::repositories::{
    SQLiteAlbumRepository, SQLiteAssetRepository, SQLiteFolderRepository, SQLiteSpaceTransferRepository,
    SqlAssetSourceRepository,
};
use bento_adapters::search::sqlite_fts::SQLiteFTSSearchIndex;
use bento_adapters::search::sqlite_vec::{SQLiteVecSearchIndex, SQLiteVecSearchIndexOptions};
use bento_adapters::storage::cache::{
    CachedBlobPathResolver, CachedBlobSourceMaterializer, FetchBlob, LocalPathResolverPort, SQLiteBlobCache,
    SyncSourceLocatorPort,
};
use bento_adapters::storage::local_blob_store::LocalBlobStoreAdapter;
use bento_adapters::storage::maintenance::{LocalEphemeralCache, SQLiteStorageInventory};
use bento_adapters::storage::orphan_sweep::LocalOrphanBlobSweeper;
use bento_adapters::storage::stream_chunks::FsStreamChunkCache;
use bento_adapters::sync::store::SQLiteSyncStateStore;
use bento_adapters::takeout::TakeoutArchiveReader;
use bento_application::activity::{
    ActivityService, ActivityServiceOptions, ActivitySourcePort, DownloadStatsPort, SpaceNoticesFn,
    SyncStateAnnouncedStore, SyncStatusFn, VaultStatusFn,
};
use bento_application::backup::{
    AssetRepositoryBackupAssets, BackupFileStorePort, BackupFolderLookupPort, BackupJobsPort, BackupService,
    BackupServiceOptions, FolderScannerPort, InvalidPathError, MediaBackupCatalogPort, MediaStagingPort,
};
use bento_application::content::{
    AssetContentOptions, AssetContentService, CacheGrowthCallback, ContentAssetsPort, ContentBlobCatalogPort,
    ContentCachePort, ContentLease, FULL_FETCH_THRESHOLD_BYTES, StreamChunkCachePort, TransferTracker,
};
use bento_application::drive::DriveUseCases;
use bento_application::ingestion::assets::{
    AssetFileQueryService, AssetIngestionService, IndexingPolicySourcePort, LiveIndexingPolicy,
    RemoteUploadSchedulerPort as IngestionUploadSchedulerPort, UploadExecutorPort,
};
use bento_application::media::playback::VideoPlaybackService;
use bento_application::media::service::{BlobRefCatalogPort, RemoteUploadSchedulerPort as MediaUploadSchedulerPort};
use bento_application::photo_placement::PhotoPlacementService;
use bento_application::photo_selection::{PhotoSelectionStore, PhotoSelectionStoreOptions};
use bento_application::photo_versions::PhotoVersionService;
use bento_application::photos::{PhotosUseCases, PhotosUseCasesOptions};
use bento_application::sharing::TelegramSendTracker;
use bento_application::spaces::access::SpaceAccess;
use bento_application::spaces::lifecycle::notices::SpaceNotice;
use bento_application::spaces::transfer::{SpaceTransferDeps, SpaceTransferService};
use bento_application::storage_maintenance::{
    BlobCacheMaintenancePort, MaintenanceStoreProvider, StorageMaintenanceService,
};
use bento_application::storage_pipeline::{
    LocalBlobFilesPort, PipelineCachePort, PipelineCatalogPort, RemoteStoreProvider, SourceFilesPort,
    StoragePipelineService,
};
use bento_application::takeout_import::TakeoutImportService;
use bento_application::thumbnail_packs::{PackContentPort, ThumbnailPackBuilder, ThumbnailPackReader};
use bento_application::trash::{AccountIdFn, TrashCachePort, TrashCatalogPort, TrashService};
use bento_application::upload::{DeviceIdResolver, UploadAssetOptions, UploadAssetUseCase};
use bento_domain::activity::TransferStats;
use bento_domain::assets::{Asset, AssetMetadata};
use bento_domain::backup::BackupFile;
use bento_domain::errors::DomainError;
use bento_domain::indexing::{EmbeddingRecord, OCRBlock};
use bento_domain::jobs::{Job, JobType};
use bento_domain::search::{SearchQuery, SearchResults};
use bento_domain::settings::SettingSource;
use bento_domain::space_transfer::TRANSFER_ID_PREFIX;
use bento_domain::spaces::SpaceScope;
use bento_domain::storage::{BlobKind, BlobRef, StorageBackend};
use bento_domain::sync::SyncStatus;
use bento_domain::takeout_import::TAKEOUT_IMPORT_ID_PREFIX;
use bento_domain::trash::{SharedTrashRow, TrashItem};
use bento_domain::vault::VaultStatus;
use bento_ports::activity::ActivitySnapshot;
use bento_ports::backup::{MediaRead, PathInfo, ScannedFile};
use bento_ports::blob_store::{BlobStorePort, RemoteBlobStorePort};
use bento_ports::device::DeviceConditionsPort;
use bento_ports::jobs::{EnqueueOptions, JobQueuePort};
use bento_ports::media::BlobPathResolverPort;
use bento_ports::playback::OrphanBlobSweeperPort;
use bento_ports::repositories::{AssetRepositoryPort, ClockPort};
use bento_ports::search::SearchIndexPort;
use bento_ports::storage_maintenance::{CacheReclaimResult, CacheUsage};
use bento_ports::sync::SyncStatusProviderPort;
use bento_ports::trash::{PurgeBlob, PurgeScope};
use bento_ports::vault::VaultSessionPort;

use crate::services;
use crate::settings::{Settings, live_embeddings_provider};

pub const GIB: i64 = 1024 * 1024 * 1024;

pub struct StoragePipelineComponents {
    pub settings: Settings,
    pub data_dir: PathBuf,
    pub session_factory: Database,
    pub clock: Arc<SystemClock>,
    pub jobs: Arc<SQLiteJobQueue>,
    pub assets: Arc<SQLiteAssetRepository>,
    pub manifest: Arc<SQLiteManifestJournal>,
    pub blob_refs: Arc<SQLiteBlobRefCatalog>,
    pub local_store: Arc<LocalBlobStoreAdapter>,
    pub local_resolver: Arc<LocalBlobPathResolver>,
    pub cache: Arc<SQLiteBlobCache>,
    pub cache_max_bytes: i64,
    pub resolver: Arc<CachedBlobPathResolver>,
    pub materializer: Arc<CachedBlobSourceMaterializer>,
    pub remote: RemoteStoreProvider,
    pub pipeline: Arc<StoragePipelineService>,
    pub content: Arc<AssetContentService>,
    pub ingestion: Arc<AssetIngestionService>,
    pub files: Arc<AssetFileQueryService>,
    pub drive: Arc<DriveUseCases>,
    pub backup: Arc<BackupService>,
    pub backup_jobs: Arc<SQLiteBackupJobs>,
    pub trash: Arc<TrashService>,
    pub activity: Arc<ActivityService>,
    pub maintenance: Arc<StorageMaintenanceService>,
    pub thumbnail_packs: Arc<SQLiteThumbnailPackCatalog>,
    pub pack_reader: Arc<ThumbnailPackReader>,
    pub pack_builder: Arc<ThumbnailPackBuilder>,
    /// Video playback copies (`docs/architecture/video-playback-copies.md`).
    pub playback: Arc<VideoPlaybackService>,
    /// Deletes local blob files whose content is already in Telegram and that nothing points to.
    pub orphan_sweeper: Arc<dyn OrphanBlobSweeperPort>,
    /// Google Takeout imports (`docs/api/takeout-import-contract.md`).
    pub takeout: Arc<TakeoutImportService>,
    /// Copies and moves between spaces (`docs/api/shared-spaces-contract.md` § 7).
    pub transfers: Arc<SpaceTransferService>,
    /// Photo selections (`POST /photos/selection`), for bulk actions and transfers alike.
    pub selections: Arc<PhotoSelectionStore>,
}

impl StoragePipelineComponents {
    /// Enqueue `cache_evict` when cached originals exceed `cache_max_gb`, or when the device reports less than 10 %
    /// free space (then every evictable original goes; pinned and not-yet-uploaded ones never do).
    pub async fn request_cache_eviction(&self) -> Result<bool, DomainError> {
        let low_storage = services::get_device_conditions(&self.settings).snapshot().low_storage();
        if !low_storage && !self.cache.over_budget(self.cache_max_bytes).await? {
            return Ok(false);
        }
        if self.backup_jobs.has_waiting(JobType::CacheEvict, None).await? {
            return Ok(false);
        }
        let mut payload = Map::new();
        if low_storage {
            payload.insert("low_storage".into(), Value::Bool(true));
        }
        JobQueuePort::enqueue(
            self.jobs.as_ref(),
            JobType::CacheEvict,
            7,
            payload,
            EnqueueOptions::default(),
        )
        .await?;
        Ok(true)
    }
}

type ComponentsKey = (String, String);

static COMPONENTS: Lazy<Mutex<HashMap<ComponentsKey, Arc<StoragePipelineComponents>>>> =
    Lazy::new(|| Mutex::new(HashMap::new()));

/// Uploads follow smart search activation and removal while the process runs (`live_embeddings_provider`).
fn _indexing_policy(settings: &Settings) -> LiveIndexingPolicy {
    let ocr_provider = settings.ocr_provider.clone();
    LiveIndexingPolicy {
        ocr_provider: Arc::new(move || ocr_provider.clone()),
        embeddings_provider: live_embeddings_provider(settings),
    }
}

fn resolved(path: &Path) -> String {
    std::fs::canonicalize(path)
        .unwrap_or_else(|_| path.to_path_buf())
        .to_string_lossy()
        .into_owned()
}

fn is_local(settings: &Settings) -> bool {
    settings.storage_backend == StorageBackend::Local.as_str()
}

/// Fails only when the app database cannot be opened.
pub fn get_storage_pipeline(settings: &Settings) -> Result<Arc<StoragePipelineComponents>, DomainError> {
    let key = (
        resolved(Path::new(&settings.data_dir)),
        settings.storage_backend.clone(),
    );
    if let Some(cached) = COMPONENTS.lock().get(&key) {
        return Ok(cached.clone());
    }
    // Built outside the lock: the builder calls other process-wide factories.
    let built = build_storage_pipeline(settings, BuildStoragePipelineOptions::default())?;
    Ok(COMPONENTS.lock().entry(key).or_insert(built).clone())
}

pub fn reset_storage_pipeline() {
    COMPONENTS.lock().clear();
}

pub fn remote_store_provider(settings: &Settings) -> RemoteStoreProvider {
    let settings = settings.clone();
    Arc::new(move || {
        if is_local(&settings) {
            return None;
        }
        services::get_remote_blob_store(&settings)
    })
}

/// Keyword arguments of `build_storage_pipeline`.
#[derive(Clone)]
pub struct BuildStoragePipelineOptions {
    /// Default: `remote_store_provider(settings)`.
    pub remote: Option<RemoteStoreProvider>,
    /// Default: `create_app_session_factory(settings)`.
    pub session_factory: Option<Database>,
    /// Default: [`FULL_FETCH_THRESHOLD_BYTES`].
    pub full_fetch_threshold: i64,
    /// Default: `600`.
    pub cache_grace_seconds: i64,
    /// Default: the spaces mounted for these settings.
    pub spaces: Option<SpaceAccess>,
}

impl Default for BuildStoragePipelineOptions {
    fn default() -> Self {
        Self {
            remote: None,
            session_factory: None,
            full_fetch_threshold: FULL_FETCH_THRESHOLD_BYTES,
            cache_grace_seconds: 600,
            spaces: None,
        }
    }
}

pub fn build_storage_pipeline(
    settings: &Settings,
    options: BuildStoragePipelineOptions,
) -> Result<Arc<StoragePipelineComponents>, DomainError> {
    let data_dir = PathBuf::from(&settings.data_dir);
    let factory = match options.session_factory {
        Some(factory) => factory,
        None => crate::mtproto::wiring::try_session_factory(settings)?,
    };
    let clock = Arc::new(SystemClock);
    let clock_port: Arc<dyn ClockPort> = clock.clone();
    let remote = options.remote.unwrap_or_else(|| remote_store_provider(settings));
    let spaces = options
        .spaces
        .unwrap_or_else(|| crate::mtproto::wiring::space_access(settings));
    let jobs = Arc::new(SQLiteJobQueue::new(factory.clone(), clock_port.clone()));
    let assets = Arc::new(SQLiteAssetRepository::new(factory.clone()));
    let folders = Arc::new(SQLiteFolderRepository::new(factory.clone()));
    let blob_refs = Arc::new(SQLiteBlobRefCatalog::new(factory.clone(), clock_port.clone()));
    let manifest = Arc::new(SQLiteManifestJournal::new(
        factory.clone(),
        clock_port.clone(),
        data_dir.join("journal"),
    ));
    let local_store = Arc::new(LocalBlobStoreAdapter::new(data_dir.join("uploads")));
    let local_resolver = Arc::new(LocalBlobPathResolver::new(data_dir.join("uploads")));
    let cache = Arc::new(SQLiteBlobCache::new(
        factory.clone(),
        clock_port.clone(),
        &data_dir,
        options.cache_grace_seconds,
    ));
    let sources = Arc::new(SQLiteBackupSourceLocator::new(factory.clone()));
    let backup_jobs = Arc::new(SQLiteBackupJobs::new(factory.clone()));
    let cache_max_bytes = (settings.cache_max_gb * GIB as f64) as i64;

    let local_files = Arc::new(LocalFilesPort(local_resolver.clone()));
    let stream_chunks = Arc::new(FsStreamChunkCache::new(&data_dir));
    let cache_port = Arc::new(BlobCachePort(cache.clone(), stream_chunks.clone()));
    let sources_port = Arc::new(SourceLocatorPort(sources.clone()));
    let blob_refs_port = Arc::new(BlobRefsPort(blob_refs.clone()));

    let pipeline = Arc::new(StoragePipelineService::new(
        Arc::new(PipelineCatalog(Arc::new(SQLitePipelineCatalog::new(factory.clone())))),
        jobs.clone(),
        remote.clone(),
        local_files.clone(),
        cache_port.clone(),
        clock_port.clone(),
        Some(sources_port.clone() as Arc<dyn SourceFilesPort>),
    ));

    let holder: Arc<OnceLock<Weak<StoragePipelineComponents>>> = Arc::new(OnceLock::new());
    let on_cache_growth: CacheGrowthCallback = {
        let holder = holder.clone();
        Arc::new(move || -> BoxFuture<'static, Result<(), DomainError>> {
            let components = holder.get().and_then(Weak::upgrade);
            Box::pin(async move {
                if let Some(components) = components {
                    components.request_cache_eviction().await?;
                }
                Ok(())
            })
        })
    };

    let content = AssetContentService::new(
        Arc::new(ContentAssets(assets.clone())),
        blob_refs_port.clone(),
        cache_port.clone(),
        local_files.clone(),
        remote.clone(),
        AssetContentOptions {
            sources: Some(sources_port.clone()),
            tracker: None,
            on_cache_growth: Some(on_cache_growth),
            full_fetch_threshold: options.full_fetch_threshold,
            stream_chunks: Some(Arc::new(StreamChunksPort(stream_chunks.clone()))),
        },
    );
    let content = Arc::new(content.with_spaces(spaces.clone()));
    let resolver = Arc::new(CachedBlobPathResolver::new(
        local_files.clone(),
        cache.clone(),
        Some(sources.clone() as Arc<dyn SyncSourceLocatorPort>),
    ));
    let asset_sources = Arc::new(SqlAssetSourceRepository::new(factory.clone()));
    let device_id = _device_id_resolver(settings);
    let placement = Arc::new(PhotoPlacementService::new(
        folders.clone(),
        assets.clone(),
        manifest.clone(),
        clock_port.clone(),
    ));
    let upload: Arc<dyn UploadExecutorPort> = Arc::new(UploadAssetUseCase::new(
        assets.clone(),
        folders.clone(),
        local_store.clone(),
        jobs.clone(),
        manifest.clone(),
        clock_port.clone(),
        UploadAssetOptions {
            placement: Some(placement),
            sources: Some(asset_sources.clone()),
            device_id: Some(device_id.clone()),
            spaces: spaces.clone(),
        },
    ));
    let indexing: Arc<dyn IndexingPolicySourcePort> = Arc::new(_indexing_policy(settings));
    let ingestion = Arc::new(AssetIngestionService::new(
        upload,
        blob_refs_port.clone(),
        services::get_upload_metadata_extractor(settings),
        clock_port.clone(),
        Some(pipeline.clone() as Arc<dyn IngestionUploadSchedulerPort>),
        Some(indexing),
        Some(services::get_time_zone(settings)),
    ));
    let drive = Arc::new(
        DriveUseCases::new(assets.clone(), folders.clone(), manifest.clone(), clock_port.clone())
            .with_spaces(spaces.clone()),
    );
    let policy = Arc::new(SQLiteBackupPolicyRepository::new(
        factory.clone(),
        clock_port.clone(),
        Some(_locked_backup_settings(settings)),
    ));
    let staging_settings = settings.clone();
    let backup = Arc::new(BackupService::new(
        Arc::new(SQLiteBackupSourceRepository::new(factory.clone())),
        Arc::new(BackupFiles(Arc::new(SQLiteBackupFileRepository::new(factory.clone())))),
        policy.clone(),
        services::get_backup_suggestions(settings),
        Arc::new(FolderScanner(LocalFolderScanner::new())),
        jobs.clone(),
        Arc::new(BackupJobs(backup_jobs.clone())),
        clock_port.clone(),
        data_dir.clone(),
        Arc::new(|| new_id("bsrc")),
        BackupServiceOptions {
            ingestion: Some(ingestion.clone()),
            folders: Some(Arc::new(FolderLookup(SQLiteFolderLookup::new(factory.clone())))),
            folder_creator: Some(drive.clone()),
            media: services::get_media_library(settings),
            media_staging: Some(Arc::new(MediaStaging(LocalMediaStaging::new(
                data_dir.join("uploads").join("phone"),
            )))),
            staged: if is_local(settings) {
                None
            } else {
                Some(Arc::new(SQLiteStagedUploads::new(factory.clone())))
            },
            staging_budget: Some(Arc::new(move || {
                staging_budget_bytes(
                    services::get_device_conditions(&staging_settings)
                        .snapshot()
                        .storage_free_bytes,
                )
            })),
            media_catalog: Some(Arc::new(MediaBackupCatalog(SQLiteMediaBackupCatalog::new(
                factory.clone(),
            )))),
            media_cursor: Some(Arc::new(SQLiteMediaStoreCursor::new(factory.clone()))),
            seen_buckets: Some(Arc::new(SQLiteBackupSeenBuckets::new(factory.clone()))),
            assets: Some(Arc::new(AssetRepositoryBackupAssets(assets.clone()))),
            asset_sources: Some(asset_sources.clone()),
            versions: Some(Arc::new(PhotoVersionService::new(
                assets.clone(),
                Arc::new(SQLiteAlbumRepository::new(factory.clone())),
                asset_sources.clone(),
                manifest.clone(),
                clock_port.clone(),
            ))),
            // TODO(application owner): BackupService takes a static id; the vault device id is only known async.
            device_id: Some(device_id),
            notifier: Some(services::get_notifier(settings)),
            spaces: spaces.clone(),
            ..BackupServiceOptions::default()
        },
    ));

    let mut search_indexes: Vec<Arc<dyn SearchIndexPort>> =
        vec![Arc::new(SQLiteFTSSearchIndex::new(factory.clone(), clock_port.clone()))];
    match SQLiteVecSearchIndex::new(
        factory.clone(),
        clock_port.clone(),
        SQLiteVecSearchIndexOptions {
            dimensions: Some(settings.embedding_dimensions),
            ..SQLiteVecSearchIndexOptions::default()
        },
    ) {
        Ok(index) => search_indexes.push(Arc::new(VectorIndexPurge(index))),
        Err(error) => tracing::warn!("Vector index unavailable for trash purges: {}", error.code),
    }
    let trash = Arc::new(
        TrashService::new(
            Arc::new(TrashCatalog(SQLiteTrashRepository::new(
                factory.clone(),
                clock_port.clone(),
                Some(settings.trash_retention_days),
            ))),
            cache_port.clone(),
            local_files.clone(),
            remote.clone(),
            jobs.clone(),
            clock_port.clone(),
            search_indexes,
        )
        .with_account_id(_account_id(settings))
        .with_shared_spaces(crate::spaces::shared_spaces_on(settings))
        .with_spaces(spaces.clone()),
    );
    let activity = ActivityService::new(
        Arc::new(ActivitySource(SQLiteActivitySource::new(factory.clone()))),
        policy,
        clock_port.clone(),
        ActivityServiceOptions {
            downloads: Some(Arc::new(DownloadStats(content.tracker()))),
            sync_status: Some(_sync_status(settings)),
            vault_status: Some(_vault_status(settings)),
            space_notices: crate::spaces::shared_spaces_on(settings).then(|| _space_notices(settings)),
            notifier: Some(services::get_notifier(settings)),
            announced: Some(Arc::new(SyncStateAnnouncedStore(Arc::new(SQLiteSyncStateStore::new(
                factory.clone(),
            ))))),
            telegram_sends: Some(TelegramSendTracker::shared()),
        },
    );
    let activity = Arc::new(activity.with_spaces(spaces.clone()));

    let maintenance_remote: MaintenanceStoreProvider = {
        let remote = remote.clone();
        Arc::new(move || remote().map(|store| store as Arc<dyn BlobStorePort>))
    };
    let maintenance = Arc::new(StorageMaintenanceService::new(
        StorageBackend::from_str(&settings.storage_backend).unwrap_or(StorageBackend::Local),
        maintenance_remote,
        Arc::new(SQLiteStorageInventory::new(factory.clone())),
        Arc::new(LocalEphemeralCache::new(
            &data_dir,
            LocalEphemeralCache::DEFAULT_RECENT_GRACE_SECONDS,
        )),
        Some(cache_port.clone() as Arc<dyn BlobCacheMaintenancePort>),
    ));
    let thumbnail_packs = Arc::new(SQLiteThumbnailPackCatalog::new(factory.clone()));
    let pack_reader = Arc::new(
        ThumbnailPackReader::new(
            thumbnail_packs.clone(),
            content.clone() as Arc<dyn PackContentPort>,
            cache_port.clone(),
        )
        .with_spaces(spaces.clone()),
    );
    let pack_builder = Arc::new(ThumbnailPackBuilder::new(
        thumbnail_packs.clone(),
        content.clone() as Arc<dyn PackContentPort>,
        cache_port.clone(),
        remote.clone(),
        clock_port.clone(),
        Some(Arc::new(|path: &Path| transcode_micro_webp(path))),
    ));
    let fetch: FetchBlob = {
        let content = content.clone();
        Arc::new(
            move |blob_ref: BlobRef| -> BoxFuture<'static, Result<PathBuf, DomainError>> {
                let content = content.clone();
                Box::pin(async move { content.blob_path(&blob_ref).await })
            },
        )
    };
    let materializer = Arc::new(CachedBlobSourceMaterializer::new(
        resolver.clone(),
        cache.clone(),
        fetch,
    ));
    let files = Arc::new(
        AssetFileQueryService::new(assets.clone(), blob_refs_port, manifest.clone(), clock_port.clone())
            .with_spaces(spaces.clone()),
    );

    let playback = Arc::new(VideoPlaybackService::new(
        assets.clone(),
        blob_refs.clone(),
        local_store.clone(),
        manifest.clone(),
        clock_port.clone(),
        services::get_playback_source(
            settings,
            &factory,
            blob_refs.clone() as Arc<dyn BlobRefCatalogPort>,
            resolver.clone() as Arc<dyn BlobPathResolverPort>,
        ),
        services::get_video_transcoder(settings),
        Arc::new(SQLitePlaybackStateRepository::new(factory.clone(), clock_port.clone())),
        jobs.clone(),
        Some(pipeline.clone() as Arc<dyn MediaUploadSchedulerPort>),
        data_dir.join("cache").join("media").join("playback"),
        settings.video_playback_copies,
    ));
    // The local blob store writes `<data_dir>/uploads/blobs/<kind>/…`; the Telegram store's scratch files go to
    // `<data_dir>/cache/remote-blobs` (`mtproto::wiring`), where a killed process leaves them behind.
    let orphan_sweeper: Arc<dyn OrphanBlobSweeperPort> = Arc::new(
        LocalOrphanBlobSweeper::new(factory.clone(), data_dir.join("uploads").join("blobs"))
            .with_temp_dir(data_dir.join("cache").join("remote-blobs")),
    );

    // Favorites and albums of Takeout imports go through the photo use cases (no manifest needed for either).
    let takeout_library = Arc::new(PhotosUseCases::new(
        assets.clone(),
        Arc::new(SQLiteAlbumRepository::new(factory.clone())),
        clock_port.clone(),
        PhotosUseCasesOptions::default(),
    ));
    // On Android the person picks the zips with the system picker: they are read as `content://` documents through
    // the `content_imports` bridge.
    let mut takeout_archive = TakeoutArchiveReader::new();
    if let Some(documents) = services::android_host(settings).and_then(|host| host.content_imports.clone()) {
        takeout_archive = takeout_archive.with_documents(documents);
    }
    let takeout = Arc::new(TakeoutImportService::new(
        Arc::new(takeout_archive),
        Arc::new(SQLiteTakeoutImportRepository::new(factory.clone())),
        ingestion.clone(),
        takeout_library,
        jobs.clone(),
        Arc::new(BackupJobs(backup_jobs.clone())),
        clock_port.clone(),
        data_dir.clone(),
        data_dir.join("cache").join("takeout"),
        Arc::new(|| new_id(TAKEOUT_IMPORT_ID_PREFIX)),
    ));

    let transfer_settings = settings.clone();
    let transfer_dir = data_dir.clone();
    let budget_settings = settings.clone();
    let uploads = pipeline.clone();
    let stays_here = is_local(settings);
    let selections = Arc::new(PhotoSelectionStore::new(
        clock_port.clone(),
        PhotoSelectionStoreOptions::default(),
    ));
    let transfers = Arc::new(SpaceTransferService::new(SpaceTransferDeps {
        transfers: Arc::new(SQLiteSpaceTransferRepository::new(factory.clone())),
        assets: assets.clone(),
        folders: folders.clone(),
        albums: Arc::new(SQLiteAlbumRepository::new(factory.clone())),
        selections: selections.clone(),
        content: content.clone(),
        ingestion: ingestion.clone(),
        drive: drive.clone(),
        trash: trash.clone(),
        jobs: jobs.clone(),
        clock: clock_port.clone(),
        spaces,
        temp_dir: data_dir.join("cache").join("transfers"),
        free_bytes: Arc::new(move || {
            services::get_device_conditions(&transfer_settings)
                .snapshot()
                .storage_free_bytes
                .or_else(|| bento_adapters::storage::free_bytes(&transfer_dir))
        }),
        staged: if is_local(settings) {
            None
        } else {
            Some(Arc::new(SQLiteStagedUploads::new(factory.clone())))
        },
        staging_budget: Arc::new(move || {
            staging_budget_bytes(
                services::get_device_conditions(&budget_settings)
                    .snapshot()
                    .storage_free_bytes,
            )
        }),
        remote_ready: Arc::new(move || stays_here || uploads.remote_available()),
        next_id: Arc::new(|| new_id(TRANSFER_ID_PREFIX)),
    }));

    let components = Arc::new(StoragePipelineComponents {
        settings: settings.clone(),
        data_dir,
        session_factory: factory,
        clock,
        jobs,
        assets,
        manifest,
        blob_refs,
        local_store,
        local_resolver,
        cache,
        cache_max_bytes,
        resolver,
        materializer,
        remote,
        pipeline,
        content,
        ingestion,
        files,
        drive,
        backup,
        backup_jobs,
        trash,
        activity,
        maintenance,
        thumbnail_packs,
        pack_reader,
        pack_builder,
        playback,
        orphan_sweeper,
        takeout,
        transfers,
        selections,
    });
    let _ = holder.set(Arc::downgrade(&components));
    Ok(components)
}

/// This device's vault id (`dev_…`) for asset provenance; None while local-only, signed out, or locked.
fn _device_id_resolver(settings: &Settings) -> DeviceIdResolver {
    let settings = settings.clone();
    Arc::new(move || -> BoxFuture<'static, Result<Option<String>, DomainError>> {
        let session = services::get_vault_session(&settings);
        Box::pin(async move { Ok(session.current().await?.map(|context| context.device.device_id)) })
    })
}

fn _locked_backup_settings(settings: &Settings) -> BTreeMap<String, Value> {
    let mut locked = BTreeMap::new();
    let Some(snapshot) = settings.effective_snapshot() else {
        return locked;
    };
    for key in [PAUSE_ON_BATTERY_SETTING, BANDWIDTH_SETTING] {
        if let Some(item) = snapshot.values.get(key)
            && matches!(item.source, SettingSource::Environment | SettingSource::Policy)
        {
            locked.insert(key.to_string(), item.value.clone().unwrap_or(Value::Null));
        }
    }
    locked
}

fn _sync_status(settings: &Settings) -> SyncStatusFn {
    let settings = settings.clone();
    Arc::new(move || -> BoxFuture<'static, Result<Option<SyncStatus>, DomainError>> {
        let provider = (!is_local(&settings)).then(|| services::get_sync_status_provider(&settings));
        Box::pin(async move {
            match provider {
                Some(provider) => Ok(Some(provider?.status().await?)),
                None => Ok(None),
            }
        })
    })
}

/// This person's Telegram account; `None` while the vault is closed.
fn _account_id(settings: &Settings) -> AccountIdFn {
    let settings = settings.clone();
    Arc::new(move || -> BoxFuture<'static, Result<Option<i64>, DomainError>> {
        let session = services::get_vault_session(&settings);
        Box::pin(async move { Ok(session.current().await?.map(|context| context.account.user_id)) })
    })
}

fn _space_notices(settings: &Settings) -> SpaceNoticesFn {
    let settings = settings.clone();
    Arc::new(
        move || -> BoxFuture<'static, Result<Option<Vec<SpaceNotice>>, DomainError>> {
            let runtime = crate::spaces::get_shared_spaces(&settings);
            Box::pin(async move {
                match runtime? {
                    Some(runtime) => Ok(Some(runtime.spaces.notices().await?)),
                    None => Ok(None),
                }
            })
        },
    )
}

fn _vault_status(settings: &Settings) -> VaultStatusFn {
    let settings = settings.clone();
    Arc::new(
        move || -> BoxFuture<'static, Result<Option<VaultStatus>, DomainError>> {
            let session = (!is_local(&settings)).then(|| services::get_vault_session(&settings));
            Box::pin(async move {
                match session {
                    Some(session) => Ok(Some(session.status().await?)),
                    None => Ok(None),
                }
            })
        },
    )
}

pub const STAGING_SHARE_OF_FREE: f64 = 0.10;
pub const STAGING_MIN_BYTES: i64 = 200 * 1024 * 1024;
pub const STAGING_MAX_BYTES: i64 = 2 * 1024 * 1024 * 1024;

/// Local copies waiting to upload may take 10 % of free space, between 200 MiB and 2 GiB (2 GiB when the platform
/// does not report free space).
pub fn staging_budget_bytes(free_bytes: Option<i64>) -> i64 {
    let Some(free_bytes) = free_bytes else {
        return STAGING_MAX_BYTES;
    };
    STAGING_MIN_BYTES.max(STAGING_MAX_BYTES.min((free_bytes as f64 * STAGING_SHARE_OF_FREE) as i64))
}

// Application-port bridges over the concrete adapters -------------------------------------------------------------

struct PipelineCatalog(Arc<SQLitePipelineCatalog>);

#[async_trait]
impl PipelineCatalogPort for PipelineCatalog {
    async fn get(&self, blob_id: &str) -> Result<Option<BlobRef>, DomainError> {
        self.0.get(blob_id).await
    }

    async fn asset_metadata(&self, asset_id: &str) -> Result<Option<(AssetMetadata, bool)>, DomainError> {
        self.0.asset_metadata(asset_id).await
    }

    async fn replace_with_remote(&self, local_blob_id: &str, remote: &BlobRef) -> Result<bool, DomainError> {
        self.0.replace_with_remote(local_blob_id, remote).await
    }

    async fn has_active_upload(&self, blob_id: &str) -> Result<bool, DomainError> {
        self.0.has_active_upload(blob_id).await
    }

    async fn is_being_undone(&self, asset_id: &str) -> Result<bool, DomainError> {
        self.0.is_being_undone(asset_id).await
    }

    async fn unscheduled_local_blobs(&self, limit: i64) -> Result<Vec<BlobRef>, DomainError> {
        self.0.unscheduled_local_blobs(limit).await
    }

    async fn claim_pending_uploads(
        &self,
        kinds: &HashSet<BlobKind>,
        worker_id: &str,
        exclude_job_id: &str,
        limit: i64,
        now: DateTime<Utc>,
    ) -> Result<Vec<Job>, DomainError> {
        let mut kinds: Vec<BlobKind> = kinds.iter().copied().collect();
        kinds.sort_by_key(|kind| kind.as_str());
        self.0
            .claim_pending_uploads(&kinds, worker_id, exclude_job_id, limit, now)
            .await
    }
}

/// `LocalBlobPathResolver` as both the application's and the cache resolver's local-files port.
struct LocalFilesPort(Arc<LocalBlobPathResolver>);

impl LocalBlobFilesPort for LocalFilesPort {
    fn resolve(&self, blob_ref: &BlobRef) -> Result<PathBuf, DomainError> {
        self.0.resolve(blob_ref)
    }
}

impl LocalPathResolverPort for LocalFilesPort {
    fn resolve(&self, blob_ref: &BlobRef) -> Result<PathBuf, DomainError> {
        self.0.resolve(blob_ref)
    }
}

struct SourceLocatorPort(Arc<SQLiteBackupSourceLocator>);

#[async_trait]
impl SourceFilesPort for SourceLocatorPort {
    async fn find_source(&self, asset_id: &str, size_bytes: i64) -> Result<Option<PathBuf>, DomainError> {
        self.0.find_source(asset_id, size_bytes).await
    }
}

/// `SQLiteBlobCache` as the content, pipeline, trash and maintenance cache ports. Trash purges also drop the
/// purged blobs' streamed chunks.
struct BlobCachePort(Arc<SQLiteBlobCache>, Arc<FsStreamChunkCache>);

#[async_trait]
impl ContentCachePort for BlobCachePort {
    async fn lookup(&self, blob_id: &str) -> Result<Option<PathBuf>, DomainError> {
        self.0.lookup(blob_id).await
    }

    async fn touch(&self, blob_id: &str) -> Result<(), DomainError> {
        self.0.touch(blob_id).await
    }

    async fn register(&self, blob_id: &str, path: &Path, size_bytes: i64) -> Result<(), DomainError> {
        self.0.register(blob_id, path, size_bytes).await
    }

    fn path_for(&self, blob_id: &str) -> PathBuf {
        self.0.path_for(blob_id)
    }

    fn lease(&self, blob_id: &str) -> ContentLease {
        Box::new(self.0.lease(blob_id))
    }
}

#[async_trait]
impl PipelineCachePort for BlobCachePort {
    async fn register(&self, blob_id: &str, path: &Path, size_bytes: i64) -> Result<(), DomainError> {
        self.0.register(blob_id, path, size_bytes).await
    }

    async fn release_local_copy(&self, path: &Path, exclude_blob_ids: &[String]) -> Result<bool, DomainError> {
        self.0.release_local_copy(path, exclude_blob_ids).await
    }
}

#[async_trait]
impl TrashCachePort for BlobCachePort {
    async fn remove(&self, blob_ids: &[String]) -> Result<i64, DomainError> {
        for blob_id in blob_ids {
            if let Err(error) = self.1.remove_blob(blob_id).await {
                tracing::warn!("Stream chunks of a purged blob could not be removed: {}", error.code);
            }
        }
        self.0.remove(blob_ids).await
    }

    async fn release_local_copy(&self, path: &Path, exclude_blob_ids: &[String]) -> Result<bool, DomainError> {
        self.0.release_local_copy(path, exclude_blob_ids).await
    }
}

#[async_trait]
impl BlobCacheMaintenancePort for BlobCachePort {
    async fn reclaimable_usage(&self) -> Result<CacheUsage, DomainError> {
        self.0.reclaimable_usage().await
    }

    async fn evict(&self, max_bytes: Option<i64>) -> Result<CacheReclaimResult, DomainError> {
        self.0.evict(max_bytes).await
    }
}

/// `FsStreamChunkCache` as the content service's stream chunk cache.
struct StreamChunksPort(Arc<FsStreamChunkCache>);

#[async_trait]
impl StreamChunkCachePort for StreamChunksPort {
    async fn get(&self, blob_id: &str, index: u64) -> Result<Option<Vec<u8>>, DomainError> {
        self.0.get(blob_id, index).await
    }

    async fn put(&self, blob_id: &str, index: u64, bytes: &[u8]) -> Result<(), DomainError> {
        self.0.put(blob_id, index, bytes).await
    }

    async fn remove_blob(&self, blob_id: &str) -> Result<(), DomainError> {
        self.0.remove_blob(blob_id).await
    }
}

/// `SQLiteBlobRefCatalog` as the media/ingestion and content blob catalogs.
struct BlobRefsPort(Arc<SQLiteBlobRefCatalog>);

#[async_trait]
impl BlobRefCatalogPort for BlobRefsPort {
    async fn add(&self, blob_ref: &BlobRef) -> Result<(), DomainError> {
        self.0.add(blob_ref).await
    }

    async fn latest_for_asset(&self, asset_id: &str, kind: BlobKind) -> Result<Option<BlobRef>, DomainError> {
        self.0.latest_for_asset(asset_id, kind).await
    }
}

#[async_trait]
impl ContentBlobCatalogPort for BlobRefsPort {
    async fn latest_for_asset(&self, asset_id: &str, kind: BlobKind) -> Result<Option<BlobRef>, DomainError> {
        self.0.latest_for_asset(asset_id, kind).await
    }
}

struct ContentAssets(Arc<SQLiteAssetRepository>);

#[async_trait]
impl ContentAssetsPort for ContentAssets {
    async fn get(&self, asset_id: &str) -> Result<Option<Asset>, DomainError> {
        AssetRepositoryPort::get(self.0.as_ref(), asset_id).await
    }
}

struct BackupFiles(Arc<SQLiteBackupFileRepository>);

#[async_trait]
impl BackupFileStorePort for BackupFiles {
    async fn pending(&self, limit: i64, open: &[String]) -> Result<Vec<BackupFile>, DomainError> {
        self.0.pending(limit, open).await
    }

    async fn counts(&self, source_id: &str) -> Result<HashMap<String, i64>, DomainError> {
        self.0.counts(source_id).await
    }

    async fn snapshot(&self, source_id: &str) -> Result<HashMap<String, BackupFile>, DomainError> {
        self.0.snapshot(source_id).await
    }

    async fn save_many(&self, files: &[BackupFile]) -> Result<(), DomainError> {
        self.0.save_many(files).await
    }

    async fn delete_paths(
        &self,
        source_id: &str,
        relative_paths: &[String],
        prefixes: &[String],
    ) -> Result<i64, DomainError> {
        self.0.delete_paths(source_id, relative_paths, prefixes).await
    }

    async fn by_source_keys(&self, source_ids: &[String], keys: &[String]) -> Result<Vec<BackupFile>, DomainError> {
        self.0.by_source_keys(source_ids, keys).await
    }

    async fn delete_source_keys(&self, source_ids: &[String], keys: &[String]) -> Result<i64, DomainError> {
        self.0.delete_source_keys(source_ids, keys).await
    }

    async fn requeue_failed(&self, source_id: &str, at: DateTime<Utc>) -> Result<i64, DomainError> {
        self.0.requeue_failed(source_id, at).await
    }

    async fn lost(&self, source_id: &str, mounted: &[String]) -> Result<i64, DomainError> {
        self.0.lost(source_id, mounted).await
    }

    async fn resume_ended(&self, source_id: &str, mounted: &[String], at: DateTime<Utc>) -> Result<i64, DomainError> {
        self.0.resume_ended(source_id, mounted, at).await
    }
}

struct FolderScanner(LocalFolderScanner);

impl FolderScannerPort for FolderScanner {
    fn inspect(&self, raw_path: &str) -> Result<PathInfo, InvalidPathError> {
        self.0
            .inspect(raw_path)
            .map_err(|error| InvalidPathError(error.to_string()))
    }

    fn scan(&self, root: &Path, start: Option<&str>, exclude: &[PathBuf]) -> Vec<ScannedFile> {
        self.0.scan(root, start, exclude)
    }

    fn stat(&self, root: &Path, relative_path: &str) -> Option<ScannedFile> {
        self.0.stat(root, relative_path)
    }

    fn sha256(&self, root: &Path, relative_path: &str) -> std::io::Result<String> {
        self.0.sha256(root, relative_path)
    }

    fn is_directory(&self, root: &Path, relative_path: &str) -> bool {
        self.0.is_directory(root, relative_path)
    }

    fn relative(&self, root: &Path, absolute_path: &str) -> Option<String> {
        self.0.relative(root, absolute_path)
    }
}

struct BackupJobs(Arc<SQLiteBackupJobs>);

#[async_trait]
impl BackupJobsPort for BackupJobs {
    async fn has_waiting(&self, type_: JobType, source_id: Option<&str>) -> Result<bool, DomainError> {
        self.0.has_waiting(type_, source_id).await
    }

    async fn has_running(&self, type_: JobType) -> Result<bool, DomainError> {
        self.0.has_running(type_).await
    }

    async fn has_parked_retry(&self, source_id: &str) -> Result<bool, DomainError> {
        self.0.has_parked_retry(source_id).await
    }

    async fn scanning_source_ids(&self) -> Result<HashSet<String>, DomainError> {
        self.0.scanning_source_ids().await
    }
}

struct FolderLookup(SQLiteFolderLookup);

#[async_trait]
impl BackupFolderLookupPort for FolderLookup {
    async fn find_child(
        &self,
        space_id: &str,
        parent_id: Option<&str>,
        name: &str,
    ) -> Result<Option<String>, DomainError> {
        self.0.find_child(space_id, parent_id, name).await
    }
}

struct MediaStaging(LocalMediaStaging);

impl MediaStagingPort for MediaStaging {
    fn stage_hashing(&self, stream: &mut dyn MediaRead, filename: &str) -> std::io::Result<(PathBuf, String)> {
        let stream: &mut dyn Read = stream;
        self.0.stage_hashing(stream, filename)
    }
}

struct MediaBackupCatalog(SQLiteMediaBackupCatalog);

#[async_trait]
impl MediaBackupCatalogPort for MediaBackupCatalog {
    async fn done_media_files(&self, source_ids: &[String]) -> Result<Vec<BackupFile>, DomainError> {
        self.0.done_media_files(source_ids).await
    }

    async fn verified_originals(
        &self,
        asset_ids: &[String],
        scope: &SpaceScope,
    ) -> Result<HashMap<String, String>, DomainError> {
        self.0.verified_originals(asset_ids, scope).await
    }

    async fn mark_freed(&self, source_ids: &[String], media_ids: &[String]) -> Result<i64, DomainError> {
        self.0.mark_freed(source_ids, media_ids).await
    }

    async fn summary(&self, since: DateTime<Utc>) -> Result<(i64, Option<DateTime<Utc>>), DomainError> {
        self.0.summary(since).await
    }
}

struct TrashCatalog(SQLiteTrashRepository);

#[async_trait]
impl TrashCatalogPort for TrashCatalog {
    async fn shared_rows(&self, scope: &PurgeScope) -> Result<Vec<SharedTrashRow>, DomainError> {
        self.0.shared_rows(scope).await
    }

    async fn list(
        &self,
        cursor: Option<&str>,
        limit: i64,
        scope: &SpaceScope,
    ) -> Result<(Vec<TrashItem>, Option<String>), DomainError> {
        self.0.list(cursor, limit, scope).await
    }

    async fn spaces_of(&self, ids: &[String]) -> Result<BTreeSet<String>, DomainError> {
        self.0.spaces_of(ids).await
    }

    async fn restore(&self, ids: &[String]) -> Result<i64, DomainError> {
        self.0.restore(ids).await
    }

    async fn expired(&self, now: DateTime<Utc>, limit: i64) -> Result<Vec<TrashItem>, DomainError> {
        self.0.expired(now, limit).await
    }

    async fn purge(&self, ids: &[String]) -> Result<i64, DomainError> {
        self.0.purge(ids).await
    }

    async fn trashed_ids(&self, limit: i64, scope: &SpaceScope) -> Result<Vec<String>, DomainError> {
        self.0.trashed_ids(limit, scope).await
    }

    async fn expand(&self, ids: &[String]) -> Result<PurgeScope, DomainError> {
        self.0.expand(ids).await
    }

    async fn purge_blobs(&self, asset_ids: &[String]) -> Result<Vec<PurgeBlob>, DomainError> {
        self.0.purge_blobs(asset_ids).await
    }

    async fn mark_remote_deleted(&self, blob_ids: &[String]) -> Result<(), DomainError> {
        self.0.mark_remote_deleted(blob_ids).await
    }

    async fn thumbnail_asset_ids(&self, asset_ids: &[String]) -> Result<HashSet<String>, DomainError> {
        self.0.thumbnail_asset_ids(asset_ids).await
    }
}

/// `SQLiteVecSearchIndex` in `TrashService.search_indexes`: the vector index goes there and
/// the trash service only calls `remove_asset` (every space). The vector index has no asset/OCR indexing or
/// keyword search, so those are no-ops here.
struct VectorIndexPurge(SQLiteVecSearchIndex);

#[async_trait]
impl SearchIndexPort for VectorIndexPurge {
    async fn index_asset(&self, _asset: &Asset) -> Result<(), DomainError> {
        Ok(())
    }

    async fn index_ocr(&self, _block: &OCRBlock) -> Result<(), DomainError> {
        Ok(())
    }

    async fn index_embedding(&self, record: &EmbeddingRecord) -> Result<(), DomainError> {
        self.0.index_embedding(record, None).await
    }

    async fn remove_asset(&self, asset_id: &str) -> Result<(), DomainError> {
        self.0.remove_asset(asset_id, None).await
    }

    async fn search(&self, _query: &SearchQuery) -> Result<SearchResults, DomainError> {
        Ok(SearchResults {
            items: Vec::new(),
            facets: Vec::new(),
            next_cursor: None,
        })
    }
}

struct ActivitySource(SQLiteActivitySource);

#[async_trait]
impl ActivitySourcePort for ActivitySource {
    async fn snapshot(&self, now: DateTime<Utc>, space: Option<&str>) -> Result<ActivitySnapshot, DomainError> {
        self.0.snapshot_of(now, space).await
    }
}

struct DownloadStats(Arc<TransferTracker>);

impl DownloadStatsPort for DownloadStats {
    fn snapshot(&self) -> TransferStats {
        self.0.snapshot()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MIB: i64 = 1024 * 1024;

    #[test]
    fn staging_budget_is_a_tenth_of_free_space_between_the_bounds() {
        assert_eq!(staging_budget_bytes(None), STAGING_MAX_BYTES);
        assert_eq!(staging_budget_bytes(Some(0)), STAGING_MIN_BYTES);
        assert_eq!(staging_budget_bytes(Some(1000 * MIB)), STAGING_MIN_BYTES);
        assert_eq!(staging_budget_bytes(Some(5000 * MIB)), 500 * MIB);
        assert_eq!(staging_budget_bytes(Some(100 * GIB)), STAGING_MAX_BYTES);
    }
}
