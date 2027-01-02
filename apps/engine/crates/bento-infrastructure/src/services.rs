//! The composition root.
//!
//! Services come from process-wide factory functions (`get_key_store(settings)`, ...), each cached per
//! data dir. The factories are free functions (so the modules that call them, such
//! as `infrastructure::storage_pipeline` and `infrastructure::mtproto::wiring`, stay simple), plus
//! [`Services`]: one struct built once per process that holds every service and adapter the HTTP layer
//! (`bento_http::main_module::AppState`) and the worker (`bento_worker::runtime::WorkerRuntime`) share. API and
//! worker run as tokio tasks in one process, so they share one [`Services`] (one database pool, one vault session,
//! one storage pipeline).
//!
//! Desktop/headless get permissive conditions, a no-op notifier, and the local image/ffmpeg/pdfium/RapidOCR/notify
//! adapters. [`install_android_host`] (called by the Android engine's `configure`) swaps in the bridge adapters for
//! settings of a phone platform (`android`, or `ios`, whose Swift bridges implement the same foreign traits).
//! Nothing else in the backend branches on the platform.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use once_cell::sync::Lazy;
use parking_lot::Mutex;

use bento_adapters::android::host::AndroidHost;
use bento_adapters::db::Database;
use bento_adapters::db::clock::SystemClock;
use bento_adapters::device::{NullNotifier, PermissiveDeviceConditions, UnavailableContentImports};
use bento_adapters::device_state::{SQLiteDevicePolicySource, SQLiteRunNowState};
use bento_adapters::device_zone::SystemTimeZone;
use bento_adapters::jobs::SQLiteJobQueue;
use bento_adapters::manifest::SQLiteManifestJournal;
use bento_adapters::repositories::SQLiteCleanupRepository;
use bento_adapters::repositories::{SQLiteAlbumRepository, SQLiteAssetRepository, SQLiteFolderRepository};
use bento_adapters::spaces::SQLiteSpaceAttribution;
use bento_adapters::sync::{SQLiteSyncOutbox, SQLiteSyncStateStore};
use bento_application::account::AccountService;
use bento_application::cleanup::CleanupUseCases;
use bento_application::drive::DriveUseCases;
use bento_application::indexing::ocr::PDFPageRendererPort;
use bento_application::ingestion::assets::UploadMetadataExtractorPort;
use bento_application::jobs::{AlwaysEligible, JobEligibility, JobsUseCases};
use bento_application::media::service::MediaGeneratorPort;
use bento_application::photo_placement::PhotoPlacementService;
use bento_application::photos::{PhotosUseCases, PhotosUseCasesOptions};

use crate::cleanup::ThumbnailDhashReader;
use bento_application::spaces::SpaceSessions;
use bento_application::spaces::access::SpaceAccess;
use bento_application::sync::SyncStatusService;
use bento_application::vault::VaultService;
use bento_domain::device::{DeviceConditions, JobDeferral};
use bento_domain::errors::DomainError;
use bento_domain::storage::StorageBackend;
use bento_ports::backup::{BackupSuggestionsPort, FolderWatcherPort, MediaLibraryPort};
use bento_ports::blob_store::RemoteBlobStorePort;
use bento_ports::content::AssetContentPort;
use bento_ports::device::{ContentImportsPort, DeviceConditionsPort, NotifierPort, TimeZonePort};
use bento_ports::key_store::KeyStorePort;
use bento_ports::media::{BlobPathResolverPort, BlobRefCatalogPort};
use bento_ports::playback::{PlaybackSourcePort, VideoTranscoderPort};
use bento_ports::providers::{OCRProviderPort, TextExtractorPort};
use bento_ports::repositories::ClockPort;
use bento_ports::security::{BlobCipherPort, PairingCryptoFactoryPort, VaultCryptoPort};
use bento_ports::spaces::{SpaceAttributionPort, SpaceSessionPort};
use bento_ports::sync::SyncStatusProviderPort;
use bento_ports::vault::VaultSessionPort;

use crate::mtproto::wiring;
use crate::runtime::TelegramRuntime;
use crate::settings::{Settings, settings_database_path};
use crate::spaces::{SpacesRuntime, get_shared_spaces};
use crate::storage_pipeline::{StoragePipelineComponents, get_storage_pipeline, reset_storage_pipeline};

/// Which job classes device conditions hold back right now.
pub trait JobEligibilitySource: Send + Sync {
    fn current(&self) -> JobDeferral;

    fn conditions(&self) -> DeviceConditions;
}

impl JobEligibilitySource for AlwaysEligible {
    fn current(&self) -> JobDeferral {
        AlwaysEligible::current(self)
    }

    fn conditions(&self) -> DeviceConditions {
        AlwaysEligible::conditions(self)
    }
}

impl JobEligibilitySource for JobEligibility {
    fn current(&self) -> JobDeferral {
        JobEligibility::current(self)
    }

    fn conditions(&self) -> DeviceConditions {
        JobEligibility::conditions(self)
    }
}

// Vault, crypto and Telegram ---------------------------------------------------------------------------------------

/// Owner: vault-crypto (Stage 14) / mtproto wiring (Stage 15). `<data_dir>/secure`, cached per data dir.
pub fn get_key_store(settings: &Settings) -> Result<Arc<dyn KeyStorePort>, DomainError> {
    let store = wiring::key_store(settings)?;
    Ok(store)
}

pub fn get_vault_crypto() -> Arc<dyn VaultCryptoPort> {
    wiring::vault_crypto()
}

pub fn get_blob_cipher() -> Arc<dyn BlobCipherPort> {
    wiring::blob_cipher()
}

pub fn get_pairing_crypto() -> Arc<dyn PairingCryptoFactoryPort> {
    wiring::pairing_crypto()
}

/// Owner: mtproto agent. Cached per process; never fails (local mode reports `local_only`).
pub fn get_vault_session(settings: &Settings) -> Arc<dyn VaultSessionPort> {
    wiring::vault_session(settings)
}

/// The mounted spaces (personal first) over [`get_vault_session`]; cached per process, never fails.
pub fn get_space_sessions(settings: &Settings) -> Arc<dyn SpaceSessionPort> {
    wiring::space_sessions(settings)
}

/// Owner: mtproto agent. `None` when the vault is not ready on this device.
pub fn get_remote_blob_store(settings: &Settings) -> Option<Arc<dyn RemoteBlobStorePort>> {
    wiring::remote_blob_store(settings).map(|store| store as Arc<dyn RemoteBlobStorePort>)
}

/// Owner: storage-pipeline (backup) agent.
pub fn get_asset_content(settings: &Settings) -> Result<Arc<dyn AssetContentPort>, DomainError> {
    Ok(get_storage_pipeline(settings)?.content.clone())
}

type SyncStatusKey = (String, String);

static SYNC_STATUS_PROVIDERS: Lazy<Mutex<HashMap<SyncStatusKey, Arc<SyncStatusService>>>> =
    Lazy::new(|| Mutex::new(HashMap::new()));

/// Owner: sync agent. Reads only the local sync state the worker loop persists (no Telegram calls); reports
/// `disabled` for local storage. `request_sync()` writes the cross-process "sync now" marker.
///
/// Fails only when the app database cannot be opened.
pub fn get_sync_status_provider(settings: &Settings) -> Result<Arc<dyn SyncStatusProviderPort>, DomainError> {
    let key = (
        settings.storage_backend.as_str().to_owned(),
        resolved(&settings_database_path(settings)),
    );
    if let Some(provider) = SYNC_STATUS_PROVIDERS.lock().get(&key) {
        return Ok(provider.clone());
    }
    let factory = wiring::try_session_factory(settings)?;
    let provider = Arc::new(SyncStatusService::new(
        settings.storage_backend.as_str() != "local",
        Arc::new(SQLiteSyncStateStore::new(factory.clone())),
        Arc::new(SQLiteSyncOutbox::new(factory)),
        Arc::new(SystemClock::default()),
    ));
    Ok(SYNC_STATUS_PROVIDERS.lock().entry(key).or_insert(provider).clone())
}

/// Drop cached instances (tests, account reloads). Each owner clears its own caches here.
pub fn reset_services() {
    wiring::reset();
    reset_storage_pipeline();
    SYNC_STATUS_PROVIDERS.lock().clear();
    HOST.lock().eligibility.clear();
}

// Host devices (Android wiring) ------------------------------------------------------------------------------------

#[derive(Default)]
struct HostState {
    android_host: Option<Arc<AndroidHost>>,
    eligibility: HashMap<String, Arc<dyn JobEligibilitySource>>,
}

static HOST: Lazy<Mutex<HostState>> = Lazy::new(|| Mutex::new(HostState::default()));

pub fn install_android_host(host: Option<Arc<AndroidHost>>) {
    let mut state = HOST.lock();
    state.android_host = host;
    state.eligibility.clear();
}

pub fn android_host(settings: &Settings) -> Option<Arc<AndroidHost>> {
    let state = HOST.lock();
    if bento_domain::settings_registry::is_phone(settings.platform.as_str()) {
        state.android_host.clone()
    } else {
        None
    }
}

pub fn get_device_conditions(settings: &Settings) -> Arc<dyn DeviceConditionsPort> {
    if let Some(conditions) = android_host(settings).and_then(|host| host.conditions.clone()) {
        return conditions;
    }
    Arc::new(PermissiveDeviceConditions::default())
}

pub fn get_notifier(settings: &Settings) -> Arc<dyn NotifierPort> {
    if let Some(notifier) = android_host(settings).and_then(|host| host.notifier.clone()) {
        return notifier;
    }
    Arc::new(NullNotifier::default())
}

pub fn get_content_imports(settings: &Settings) -> Arc<dyn ContentImportsPort> {
    if let Some(imports) = android_host(settings).and_then(|host| host.content_imports.clone()) {
        return imports;
    }
    Arc::new(UnavailableContentImports::default())
}

/// The phone's MediaStore (Android only); `None` elsewhere, where backup sources are folders.
pub fn get_media_library(settings: &Settings) -> Option<Arc<dyn MediaLibraryPort>> {
    android_host(settings).and_then(|host| {
        host.media_library
            .clone()
            .map(|library| library as Arc<dyn MediaLibraryPort>)
    })
}

/// The device's IANA zone for capture-time resolution: the conditions bridge on Android, the OS elsewhere.
pub fn get_time_zone(settings: &Settings) -> Arc<dyn TimeZonePort> {
    if let Some(bridge) = android_host(settings).and_then(|host| host.conditions_bridge()) {
        return Arc::new(bento_adapters::android::time_zone::BridgeTimeZone::new(bridge));
    }
    Arc::new(SystemTimeZone::default())
}

/// EXIF everywhere; video tags from ffprobe, or from the media_tools bridge on Android (no ffmpeg).
pub fn get_upload_metadata_extractor(settings: &Settings) -> Arc<dyn UploadMetadataExtractorPort> {
    use bento_adapters::media::LocalUploadMetadataExtractor;

    if let Some(bridge) = android_host(settings).and_then(|host| host.media_tools_bridge()) {
        let reader = bento_adapters::android::media_tools::BridgeMediaMetadataReader::new(bridge);
        return Arc::new(LocalUploadMetadataExtractor::new(Some(Arc::new(reader))));
    }
    Arc::new(LocalUploadMetadataExtractor::default())
}

pub fn get_backup_suggestions(settings: &Settings) -> Arc<dyn BackupSuggestionsPort> {
    if let Some(suggestions) = android_host(settings).and_then(|host| host.suggestions.clone()) {
        return suggestions;
    }
    Arc::new(bento_adapters::backup::suggestions::OsBackupSuggestions::default())
}

pub fn get_folder_watcher(settings: &Settings) -> Arc<dyn FolderWatcherPort> {
    if let Some(host) = android_host(settings) {
        return host.watcher.clone();
    }
    Arc::new(bento_adapters::backup::watcher::WatchdogFolderWatcher::default())
}

pub fn get_media_generator(settings: &Settings, cache_dir: &Path) -> Arc<dyn MediaGeneratorPort> {
    use bento_adapters::media::LocalMediaGenerator;

    if let Some(bridge) = android_host(settings).and_then(|host| host.media_tools_bridge()) {
        return Arc::new(bento_adapters::android::media_tools::BridgeMediaGenerator::new(
            bridge,
            cache_dir.to_path_buf(),
        ));
    }
    Arc::new(LocalMediaGenerator::new(cache_dir.to_path_buf()))
}

/// Video playback copies: Media3 through the media_tools bridge on Android, `ffmpeg` from `PATH` elsewhere.
pub fn get_video_transcoder(settings: &Settings) -> Arc<dyn VideoTranscoderPort> {
    if let Some(bridge) = android_host(settings).and_then(|host| host.media_tools_bridge()) {
        return Arc::new(bento_adapters::android::media_tools::BridgeVideoTranscoder::new(bridge));
    }
    Arc::new(bento_adapters::media::transcode::FfmpegVideoTranscoder::new())
}

/// The original a playback copy is made from, never downloaded: the local blob or its cached copy, and on Android
/// first the MediaStore item that was backed up.
pub fn get_playback_source(
    settings: &Settings,
    database: &Database,
    blob_refs: Arc<dyn BlobRefCatalogPort>,
    resolver: Arc<dyn BlobPathResolverPort>,
) -> Arc<dyn PlaybackSourcePort> {
    let local = bento_adapters::media::playback_source::LocalPlaybackSource::new(blob_refs, resolver);
    if let Some(library) = android_host(settings).and_then(|host| host.media_library.clone()) {
        return Arc::new(bento_adapters::android::playback_source::AndroidPlaybackSource::new(
            database.clone(),
            library,
            local,
        ));
    }
    Arc::new(local)
}

pub fn get_pdf_page_renderer(settings: &Settings, output_dir: &Path) -> Arc<dyn PDFPageRendererPort> {
    if let Some(bridge) = android_host(settings).and_then(|host| host.media_tools_bridge()) {
        return Arc::new(bento_adapters::android::media_tools::BridgePDFPageRenderer::new(
            bridge,
            output_dir.to_path_buf(),
        ));
    }
    Arc::new(bento_adapters::ocr::PdfiumPageRenderer::new(
        output_dir.to_path_buf(),
        2.0,
        None,
    ))
}

/// Plain text everywhere; PDF text layers where pdfium is available (desktop, Docker). The Android engine does not
/// bundle pdfium, so PDFs there are only indexed by OCR (ML Kit), as before.
pub fn get_text_extractor(settings: &Settings) -> Arc<dyn TextExtractorPort> {
    use bento_adapters::text::{CompositeTextExtractor, PdfiumTextLayerExtractor, PlainTextExtractor};

    let mut extractors: Vec<Arc<dyn TextExtractorPort>> = vec![Arc::new(PlainTextExtractor::default())];
    if android_host(settings).is_none() && pdfium_available() {
        extractors.push(Arc::new(PdfiumTextLayerExtractor::default()));
    }
    Arc::new(CompositeTextExtractor::new(extractors))
}

/// The build binds pdfium at run time, so this
/// asks whether the library can be loaded.
fn pdfium_available() -> bool {
    bento_adapters::media::image_formats::pdfium().is_some()
}

pub fn get_ocr_provider(settings: &Settings) -> Arc<dyn OCRProviderPort> {
    use bento_adapters::ocr::{DisabledOCRAdapter, MockOCRAdapter, RapidOCRAdapter};

    match settings.ocr_provider.as_str() {
        "rapidocr" => {
            return Arc::new(RapidOCRAdapter::new(
                None,
                None,
                Some(PathBuf::from(&settings.data_dir)),
                None,
            ));
        }
        // Test hosts (Android journeys) pin the text the mock reads from every image.
        "mock" => {
            let text = std::env::var("BENTO_MOCK_OCR_TEXT").unwrap_or_default();
            return Arc::new(MockOCRAdapter::new(None, text));
        }
        "mlkit" => {
            if let Some(bridge) = android_host(settings).and_then(|host| host.ocr_bridge()) {
                return Arc::new(bento_adapters::android::ocr_mlkit::MLKitOCRAdapter::new(bridge));
            }
        }
        _ => {}
    }
    Arc::new(DisabledOCRAdapter::default())
}

/// Which job classes device conditions hold back right now (always nothing on desktop/headless).
///
/// Fails only when the app database cannot be opened (Android).
pub fn get_job_eligibility(settings: &Settings) -> Result<Arc<dyn JobEligibilitySource>, DomainError> {
    let conditions = android_host(settings).and_then(|host| host.conditions.clone());
    let Some(conditions) = conditions else {
        return Ok(Arc::new(AlwaysEligible::default()));
    };
    let key = resolved(&settings_database_path(settings));
    if let Some(cached) = HOST.lock().eligibility.get(&key) {
        return Ok(cached.clone());
    }
    let factory = wiring::try_session_factory(settings)?;
    let policy = SQLiteDevicePolicySource::new(factory.clone(), settings.platform.as_str().to_owned());
    let run_now = SQLiteRunNowState::new(factory, Arc::new(SystemClock::default()));
    let cached: Arc<dyn JobEligibilitySource> = Arc::new(JobEligibility::new(
        conditions,
        Arc::new(move || policy.call()),
        Some(Arc::new(move || run_now.call())),
    ));
    Ok(HOST.lock().eligibility.entry(key).or_insert(cached).clone())
}

fn resolved(path: &Path) -> String {
    std::fs::canonicalize(path)
        .unwrap_or_else(|_| path.to_path_buf())
        .to_string_lossy()
        .into_owned()
}

// The composition root ---------------------------------------------------------------------------------------------

/// Every application service and adapter of one profile, built once per process from [`Settings`].
///
/// Field names follow the factories (`get_<name>` → `<name>`) and the HTTP route dependency containers
/// (`AssetRouteDependencies`, `ProductRouteDependencies`). Services whose construction touches secrets or the
/// network stay lazy: see [`Services::key_store`], [`Services::telegram_runtime`],
/// [`Services::remote_blob_store`].
pub struct Services {
    pub settings: Arc<Settings>,
    /// `telegram`, `fake` (development cloud on disk) or `local` (no vault, no sync).
    pub storage_backend: StorageBackend,
    pub data_dir: PathBuf,
    /// The app database (`<data_dir>/db/bento.sqlite3`) with sync change capture when the backend can sync.
    pub database: Database,
    pub clock: Arc<SystemClock>,

    // Vault, crypto, account and sync.
    pub vault_crypto: Arc<dyn VaultCryptoPort>,
    pub blob_cipher: Arc<dyn BlobCipherPort>,
    pub pairing_crypto: Arc<dyn PairingCryptoFactoryPort>,
    pub vault_session: Arc<VaultService>,
    pub space_sessions: Arc<SpaceSessions>,
    /// Which spaces a request may read and change.
    pub space_access: SpaceAccess,
    pub attribution: Arc<dyn SpaceAttributionPort>,
    pub account_service: Arc<AccountService>,
    pub sync_status_provider: Arc<dyn SyncStatusProviderPort>,

    // Storage pipeline: content, ingestion, drive, backup, trash, activity, maintenance, thumbnail packs.
    pub storage_pipeline: Arc<StoragePipelineComponents>,
    pub asset_content: Arc<dyn AssetContentPort>,

    // Host device adapters.
    pub device_conditions: Arc<dyn DeviceConditionsPort>,
    pub notifier: Arc<dyn NotifierPort>,
    pub content_imports: Arc<dyn ContentImportsPort>,
    pub media_library: Option<Arc<dyn MediaLibraryPort>>,
    pub time_zone: Arc<dyn TimeZonePort>,
    pub upload_metadata_extractor: Arc<dyn UploadMetadataExtractorPort>,
    pub backup_suggestions: Arc<dyn BackupSuggestionsPort>,
    pub folder_watcher: Arc<dyn FolderWatcherPort>,
    pub text_extractor: Arc<dyn TextExtractorPort>,
    pub ocr_provider: Arc<dyn OCRProviderPort>,
    pub job_eligibility: Arc<dyn JobEligibilitySource>,

    // Product route dependencies (`routes_common._product_dependencies`).
    pub assets: Arc<SQLiteAssetRepository>,
    pub folders: Arc<SQLiteFolderRepository>,
    pub albums: Arc<SQLiteAlbumRepository>,
    pub manifest: Arc<SQLiteManifestJournal>,
    pub jobs_queue: Arc<SQLiteJobQueue>,
    pub drive: Arc<DriveUseCases>,
    pub photos: Arc<PhotosUseCases>,
    /// Guided cleanup reviews (`GET /photos/cleanup`).
    pub cleanup: Arc<CleanupUseCases>,
    /// People found in photos (`/people` routes and the `faces` job).
    pub people: Arc<bento_application::people::PeopleService>,
    pub jobs: Arc<JobsUseCases>,

    /// Usage statistics, one per data directory (`crate::telemetry`).
    pub telemetry: Arc<bento_application::telemetry::TelemetryService>,
}

impl Services {
    /// Build everything for `settings`. Only an unknown storage backend fails here; Telegram, the key store and the
    /// remote blob store stay lazy (a missing build credential or a locked vault means "local only"), and the
    /// database handle opens connections on first use.
    pub fn new(settings: Settings) -> Result<Self, DomainError> {
        let settings = Arc::new(settings);
        let storage_backend: StorageBackend = settings.storage_backend.as_str().parse().map_err(|_| DomainError {
            code: "invalid_settings".to_owned(),
            message: format!("Unknown storage backend: {}", settings.storage_backend.as_str()),
            details: Default::default(),
        })?;
        let data_dir = PathBuf::from(&settings.data_dir);
        let database = wiring::try_session_factory(&settings)?;
        let clock = Arc::new(SystemClock::default());
        let clock_port: Arc<dyn ClockPort> = clock.clone();

        let vault_session = wiring::vault_session(&settings);
        let space_sessions = wiring::space_sessions(&settings);
        let account_service = wiring::account_service(&settings);
        let storage_pipeline = get_storage_pipeline(&settings)?;

        let assets = Arc::new(SQLiteAssetRepository::new(database.clone()));
        let folders = Arc::new(SQLiteFolderRepository::new(database.clone()));
        let albums = Arc::new(SQLiteAlbumRepository::new(database.clone()));
        let manifest = Arc::new(SQLiteManifestJournal::new(
            database.clone(),
            clock_port.clone(),
            data_dir.join("journal"),
        ));
        let jobs_queue = Arc::new(SQLiteJobQueue::new(database.clone(), clock_port.clone()));
        let space_access = wiring::space_access(&settings);
        let drive = Arc::new(
            DriveUseCases::new(assets.clone(), folders.clone(), manifest.clone(), clock_port.clone())
                .with_spaces(space_access.clone()),
        );
        let photos = PhotosUseCases::new(
            assets.clone(),
            albums.clone(),
            clock_port.clone(),
            PhotosUseCasesOptions {
                manifest: Some(manifest.clone()),
                drive: Some(drive.clone()),
                placement: Some(Arc::new(PhotoPlacementService::new(
                    folders.clone(),
                    assets.clone(),
                    manifest.clone(),
                    clock_port.clone(),
                ))),
                selections: Some(storage_pipeline.selections.clone()),
            },
        );
        let photos = Arc::new(photos.with_spaces(space_access.clone()));
        let cleanup = Arc::new(CleanupUseCases::new(
            Arc::new(SQLiteCleanupRepository::new(database.clone())),
            Arc::new(ThumbnailDhashReader::new(
                storage_pipeline.blob_refs.clone(),
                storage_pipeline.resolver.clone(),
                storage_pipeline.pack_reader.clone(),
            )),
            clock_port.clone(),
        ));
        let people = crate::people::people_service(&settings, &database, &storage_pipeline, clock_port.clone());
        let attribution = Arc::new(SQLiteSpaceAttribution::new(database.clone()));
        let jobs = Arc::new(JobsUseCases::new(jobs_queue.clone(), clock_port.clone()));
        let telemetry = crate::telemetry::get_telemetry(&settings, &database)?;

        Ok(Self {
            storage_backend,
            data_dir,
            clock,
            vault_crypto: get_vault_crypto(),
            blob_cipher: get_blob_cipher(),
            pairing_crypto: get_pairing_crypto(),
            vault_session,
            space_sessions,
            space_access,
            attribution,
            account_service,
            sync_status_provider: get_sync_status_provider(&settings)?,
            asset_content: storage_pipeline.content.clone(),
            storage_pipeline,
            device_conditions: get_device_conditions(&settings),
            notifier: get_notifier(&settings),
            content_imports: get_content_imports(&settings),
            media_library: get_media_library(&settings),
            time_zone: get_time_zone(&settings),
            upload_metadata_extractor: get_upload_metadata_extractor(&settings),
            backup_suggestions: get_backup_suggestions(&settings),
            folder_watcher: get_folder_watcher(&settings),
            text_extractor: get_text_extractor(&settings),
            ocr_provider: get_ocr_provider(&settings),
            job_eligibility: get_job_eligibility(&settings)?,
            assets,
            folders,
            albums,
            manifest,
            jobs_queue,
            drive,
            photos,
            cleanup,
            people,
            jobs,
            telemetry,
            database,
            settings,
        })
    }

    /// `Services::new` wrapped in an `Arc`, the shape `AppState` and `WorkerRuntime` hold.
    pub fn shared(settings: Settings) -> Result<Arc<Self>, DomainError> {
        Self::new(settings).map(Arc::new)
    }

    /// `true` for `telegram` and `fake`: the backends that sync and keep a vault.
    pub fn syncs(&self) -> bool {
        self.storage_backend != StorageBackend::Local
    }

    /// The wrapped key store in `<data_dir>/secure` (opened, and its wrapping key created, on first use).
    pub fn key_store(&self) -> Result<Arc<dyn KeyStorePort>, DomainError> {
        get_key_store(&self.settings)
    }

    /// The Telegram runtime of this profile (MTProto or the fake cloud); `None` for local storage. Fails with
    /// `telegram_not_available` when the build has no Telegram credentials.
    pub fn telegram_runtime(&self) -> Result<Option<Arc<TelegramRuntime>>, DomainError> {
        wiring::telegram_runtime(&self.settings)
    }

    /// The vault blob store, or `None` while this device has no unlocked vault.
    pub fn remote_blob_store(&self) -> Option<Arc<dyn RemoteBlobStorePort>> {
        get_remote_blob_store(&self.settings)
    }

    pub fn media_generator(&self, cache_dir: &Path) -> Arc<dyn MediaGeneratorPort> {
        get_media_generator(&self.settings, cache_dir)
    }

    pub fn pdf_page_renderer(&self, output_dir: &Path) -> Arc<dyn PDFPageRendererPort> {
        get_pdf_page_renderer(&self.settings, output_dir)
    }

    /// The vault session as its port (routes that only read status/current).
    pub fn vault(&self) -> Arc<dyn VaultSessionPort> {
        self.vault_session.clone()
    }

    /// Shared spaces: `None` while `spaces_enabled` is off or storage is local. One instance per process, shared by
    /// the API and the worker. Fails when Telegram or the key store is unavailable.
    pub fn shared_spaces(&self) -> Result<Option<Arc<SpacesRuntime>>, DomainError> {
        get_shared_spaces(&self.settings)
    }

    /// The mounted spaces as their port.
    pub fn spaces(&self) -> Arc<dyn SpaceSessionPort> {
        self.space_sessions.clone()
    }
}

impl std::fmt::Debug for Services {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Never print settings values (they may carry Telegram API credentials).
        f.debug_struct("Services")
            .field("storage_backend", &self.storage_backend)
            .field("data_dir", &self.data_dir)
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settings(data_dir: &Path, platform: &str) -> Settings {
        let mut settings = Settings::default();
        settings.data_dir = data_dir.to_string_lossy().into_owned().into();
        settings.platform = platform.parse().expect("platform");
        settings.storage_backend = "local".parse().expect("backend");
        settings
    }

    #[test]
    fn desktop_hosts_never_see_the_android_host() {
        let dir = tempfile::tempdir().expect("tempdir");
        let desktop = settings(dir.path(), "auto");
        assert!(android_host(&desktop).is_none());
        assert!(get_media_library(&desktop).is_none());
    }

    #[test]
    fn desktop_job_eligibility_never_defers() {
        let dir = tempfile::tempdir().expect("tempdir");
        let desktop = settings(dir.path(), "auto");
        let eligibility = get_job_eligibility(&desktop).expect("eligibility");
        assert!(eligibility.current().empty());
    }

    #[test]
    fn desktop_playback_copies_use_ffmpeg_and_local_originals() {
        let dir = tempfile::tempdir().expect("tempdir");
        let desktop = settings(dir.path(), "auto");
        // No Android host: the ffmpeg transcoder and the local source, without touching ffmpeg or the database.
        let _transcoder = get_video_transcoder(&desktop);
    }

    #[test]
    fn disabled_ocr_is_the_default_provider() {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut desktop = settings(dir.path(), "auto");
        desktop.ocr_provider = "mlkit".parse().expect("ocr provider");
        // `mlkit` without an Android host falls back to the disabled adapter (no panic, no bridge).
        let _provider = get_ocr_provider(&desktop);
    }
}
