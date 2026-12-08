//! Port of `bento/interfaces/worker/main.py` (declared as `main_module`): the worker's composition and entry points.
//!
//! In the single Rust process the worker is started by [`WorkerRuntime::start`] next to the HTTP server; `main` here
//! is the standalone `bento-sidecar worker` (and `python -m bento.interfaces.worker.main`) equivalent.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, LazyLock, Mutex, PoisonError};

use tokio_util::sync::CancellationToken;

use bento_adapters::db::clock::SystemClock;
use bento_adapters::db::Database;
use bento_adapters::embeddings::{SQLiteEmbeddingMetadataContext, SQLiteEmbeddingTextCatalog};
use bento_adapters::jobs::SQLiteJobQueue;
use bento_adapters::media::{SQLiteBlobRefCatalog, SQLiteThumbnailCatalog};
use bento_adapters::models::sqlite_status::SQLiteSmartSearchStatusRepository;
use bento_adapters::ocr::{SQLiteOCRCompletionStore, SQLitePDFPageTextCatalog};
use bento_adapters::repositories::{SQLiteAssetRepository, SqlAssetSourceRepository};
use bento_adapters::search::sqlite_fts::SQLiteFTSSearchIndex;
use bento_adapters::search::sqlite_vec::SQLiteVecSearchIndex;
use bento_application::indexing::embedding::{EmbeddingIndexingService, EmbeddingIndexingServiceDeps};
use bento_application::indexing::reindex::{ReindexService, ReindexServiceDeps};
use bento_application::indexing::text::{TextExtractionService, TextExtractionServiceDeps};
use bento_application::indexing::{OCRIndexingService, OCRIndexingServiceDeps};
use bento_application::media::{MediaProcessingService, MediaProcessingServiceDeps, ProcessingCompletionService};
use bento_application::smart_search::reembed::{ReembedService, ReembedServiceDeps};
use bento_domain::errors::DomainError;
use bento_domain::settings_registry::embeddings_provider_choices;
use bento_domain::smart_search::{follows_smart_search_status, legacy_space_id};
use bento_infrastructure::embedding_setup::{
    build_worker_embedding, default_model_ports, BuildWorkerEmbeddingOptions, WorkerEmbedding,
};
use bento_infrastructure::services::Services;
use bento_infrastructure::settings::{get_settings, live_embeddings_provider, live_index_peer_assets, setting_locked, Settings};
use bento_ports::repositories::ClockPort;

use crate::dispatch::WorkerDispatcher;
use crate::handlers_models::{build_model_download_handler, ModelDownloadHandlerOptions};
use crate::runtime::{WorkerHandle, WorkerMode, WorkerRuntime, WorkerRuntimeOptions};
use crate::smart_search::{
    ReembedStatusObserver, RuntimeHooksPort, RuntimeStatusRelay, RuntimeStatusRelayOptions, SmartSearchSpaceJanitor,
    StatusLoader, WorkerSmartSearchHooks,
};
use crate::storage_pipeline::StoragePipelineJobHandler;
use crate::sync_loop::{create_asset_index_recorder, SyncSnapshotJobHandler};
use crate::telegram::TelegramJobHandlers;

const LOGGER: &str = "bento.worker";

/// Start the worker as tokio tasks of the current runtime (the single-process daemon and `bento-sidecar api`).
pub fn spawn_worker(services: Arc<Services>) -> WorkerHandle {
    WorkerRuntime::start(services)
}

/// The worker: job loop plus Inbox, storage-pipeline housekeeping, and sync loops until `stop`.
///
/// The worker also owns the embedding server. Unless `embeddings_provider` is pinned elsewhere (`custom`, `mock`, or
/// `disabled` from the environment), the runtime supervisor runs from the start and follows the persisted smart
/// search status every tick: activation starts the server and removal stops it, with no restart.
pub async fn run_worker(services: Arc<Services>, stop: CancellationToken) -> anyhow::Result<()> {
    // The dispatcher is built first: it attaches the status relay before the supervisor's first tick.
    let runtime = Arc::new(WorkerRuntime::new(services, WorkerMode::Full, WorkerRuntimeOptions::default()));
    run_worker_with(runtime, stop).await
}

/// [`run_worker`] for an already built runtime (what [`WorkerRuntime::start`] spawns).
pub async fn run_worker_with(runtime: Arc<WorkerRuntime>, stop: CancellationToken) -> anyhow::Result<()> {
    let settings = runtime.settings.clone();
    let services = runtime.services.clone();
    let local = stop.child_token();
    let mut background = Vec::new();
    if let Some(embedding_runtime) = _worker_embedding(&settings).runtime.clone() {
        let embedding_stop = local.clone();
        background.push(tokio::spawn(async move { embedding_runtime.run(embedding_stop).await }));
    }
    // Cancel/remove may run without reaching the worker hooks: once the status is `off`, drop the removed spaces'
    // vectors here.
    let janitor = _space_janitor(&services);
    let janitor_stop = local.clone();
    background.push(tokio::spawn(async move { janitor.run(janitor_stop).await }));
    let result = runtime.run(local.clone()).await;
    local.cancel();
    for task in background {
        let _ = task.await;
    }
    result
}

/// Build the dispatcher with every handler (Python `_create_dispatcher(worker_id, settings)`).
pub fn _create_dispatcher(worker_id: &str, services: &Services) -> WorkerDispatcher {
    let settings = services.settings.clone();
    let data_dir = PathBuf::from(&settings.data_dir);
    let clock: Arc<dyn ClockPort> = Arc::new(SystemClock::default());
    let session_factory = services.database.clone();
    let jobs = Arc::new(SQLiteJobQueue::new(session_factory.clone(), clock.clone()));
    let assets = Arc::new(SQLiteAssetRepository::new(session_factory.clone()));
    let blob_refs = Arc::new(SQLiteBlobRefCatalog::new(session_factory.clone(), clock.clone()));
    let thumbnails = Arc::new(SQLiteThumbnailCatalog::new(session_factory.clone(), clock.clone(), blob_refs.clone()));
    let manifest = services.manifest.clone();
    let pipeline = services.storage_pipeline.clone();
    let resolver = pipeline.resolver.clone();
    let media = MediaProcessingService::new(MediaProcessingServiceDeps {
        assets: assets.clone(),
        blob_refs: blob_refs.clone(),
        thumbnails,
        blob_store: pipeline.local_store.clone(),
        materializer: pipeline.materializer.clone(),
        generator: services.media_generator(&data_dir.join("cache").join("media")),
        manifest: manifest.clone(),
        clock: clock.clone(),
        remote_uploads: Some(pipeline.pipeline.clone()),
    });
    let provider = services.ocr_provider.clone();
    let text_index = Arc::new(SQLiteFTSSearchIndex::new(session_factory.clone(), clock.clone()));
    let pdf_pages = Arc::new(SQLitePDFPageTextCatalog::new(session_factory.clone(), clock.clone()));
    let source_kinds = Arc::new(SqlAssetSourceRepository::new(session_factory.clone()));
    let ocr_status = Arc::new(SQLiteOCRCompletionStore::new(session_factory.clone()));
    let metadata_context = Arc::new(SQLiteEmbeddingMetadataContext::new(session_factory.clone()));
    let allow_peer_assets = live_index_peer_assets(&settings);
    let ocr_on = settings.ocr_provider.as_str() != "disabled";
    let embeddings_provider = live_embeddings_provider(&settings);
    let embeddings_on: Arc<dyn Fn() -> bool + Send + Sync> = {
        let provider = embeddings_provider.clone();
        Arc::new(move || provider() != "disabled")
    };
    let ocr_enabled: Arc<dyn Fn() -> bool + Send + Sync> = Arc::new(move || ocr_on);

    let ocr = OCRIndexingService::new(OCRIndexingServiceDeps {
        assets: assets.clone(),
        blob_refs: blob_refs.clone(),
        resolver: resolver.clone(),
        provider,
        index: text_index.clone(),
        manifest: manifest.clone(),
        clock: clock.clone(),
        pdf_renderer: Some(
            services.pdf_page_renderer(&data_dir.join("cache").join("ocr").join("pdf-pages")),
        ),
        pdf_pages: Some(pdf_pages.clone()),
        index_recorder: create_asset_index_recorder(&settings, &session_factory),
        document_text: Some(text_index.clone()),
        materializer: Some(pipeline.materializer.clone()),
        source_kinds: Some(source_kinds.clone()),
        ocr_status: Some(ocr_status.clone()),
        allow_peer_assets: allow_peer_assets.clone(),
        embeddings_enabled: embeddings_on.clone(),
        jobs: Some(jobs.clone()),
        active: Some(jobs.clone()),
    });
    let text = TextExtractionService::new(TextExtractionServiceDeps {
        assets: assets.clone(),
        blob_refs: blob_refs.clone(),
        resolver: resolver.clone(),
        extractor: services.text_extractor.clone(),
        store: text_index,
        ocr_enabled: ocr_enabled.clone(),
        embeddings_enabled: embeddings_on.clone(),
        jobs: jobs.clone(),
        active: jobs.clone(),
        pdf_pages: Some(pdf_pages),
        index_recorder: create_asset_index_recorder(&settings, &session_factory),
    });
    let worker_embedding = _worker_embedding(&settings);
    let vec_index = Arc::new(SQLiteVecSearchIndex::new(
        session_factory.clone(),
        clock.clone(),
        Some(worker_embedding.dimensions),
    ));
    let embedding = EmbeddingIndexingService::new(EmbeddingIndexingServiceDeps {
        assets: assets.clone(),
        blob_refs: blob_refs.clone(),
        resolver,
        provider: worker_embedding.provider.clone(),
        index: vec_index.clone(),
        manifest,
        clock: clock.clone(),
        text_catalog: Some(Arc::new(SQLiteEmbeddingTextCatalog::new(session_factory.clone()))),
        index_recorder: create_asset_index_recorder(&settings, &session_factory),
        chunk_tokens: worker_embedding.chunk_tokens,
        source_kinds: Some(source_kinds.clone()),
        allow_peer_assets: allow_peer_assets.clone(),
        metadata_context: Some(metadata_context),
    });
    let runtime_hooks: Option<Arc<dyn RuntimeHooksPort>> =
        worker_embedding.hooks().map(|hooks| Arc::new(hooks) as Arc<dyn RuntimeHooksPort>);
    let model_download = Arc::new(build_model_download_handler(ModelDownloadHandlerOptions {
        data_dir: &data_dir,
        session_factory: session_factory.clone(),
        clock: clock.clone(),
        jobs: jobs.clone(),
        app_version: &settings.app_version,
        hooks: Some(Arc::new(WorkerSmartSearchHooks::new(runtime_hooks, vec_index.clone()))),
    }));
    let activation = model_download.activation.clone();
    let (catalog, store) = default_model_ports(&settings);
    let reembed = Arc::new(ReembedService::new(ReembedServiceDeps {
        assets: assets.clone(),
        spaces: vec_index.clone(),
        vectors: vec_index.clone(),
        jobs: jobs.clone(),
        active: jobs.clone(),
        clock: clock.clone(),
        catalog,
        store,
        observer: Some(Arc::new(ReembedStatusObserver::new(activation.clone()))),
        source_kinds: Some(source_kinds.clone()),
        allow_peer_assets: allow_peer_assets.clone(),
    }));
    if let Some(runtime) = worker_embedding.runtime.clone() {
        let served = runtime.clone();
        let status_activation = activation.clone();
        let load_status: StatusLoader = Arc::new(move || {
            let activation = status_activation.clone();
            Box::pin(async move { activation.repository.load().await })
        });
        runtime.attach_status(Arc::new(RuntimeStatusRelay::new(RuntimeStatusRelayOptions {
            activation: activation.clone(),
            spaces: vec_index.clone(),
            reembed: reembed.clone(),
            load_status,
            served_model: Some(Arc::new(move || served.current_model())),
            jobs: Some(jobs.clone()),
        })));
    }

    let mut dispatcher = WorkerDispatcher::new(jobs.clone(), Arc::new(media), clock.clone(), worker_id);
    dispatcher.ocr = Some(Arc::new(ocr));
    dispatcher.embedding = Some(Arc::new(embedding));
    dispatcher.model_download = Some(model_download);
    dispatcher.telegram = Some(Arc::new(TelegramJobHandlers::new(settings.clone())));
    dispatcher.storage_pipeline = Some(Arc::new(StoragePipelineJobHandler::new(pipeline)));
    dispatcher.sync_snapshot = Some(Arc::new(SyncSnapshotJobHandler::new(session_factory)));
    dispatcher.processing = Some(Arc::new(ProcessingCompletionService::new(assets.clone(), jobs.clone(), clock)));
    dispatcher.reindex = Some(Arc::new(ReindexService::new(ReindexServiceDeps {
        assets,
        jobs: jobs.clone(),
        active: jobs,
        ocr_enabled,
        embeddings_enabled: embeddings_on,
        spaces: Some(vec_index.clone()),
        vectors: Some(vec_index),
        source_kinds: Some(source_kinds),
        ocr_status: Some(ocr_status),
        blob_refs: Some(blob_refs),
        allow_peer_assets,
    })));
    dispatcher.reembed = Some(reembed);
    dispatcher.text = Some(Arc::new(text));
    dispatcher
}

fn _space_janitor(services: &Services) -> SmartSearchSpaceJanitor {
    let clock: Arc<dyn ClockPort> = Arc::new(SystemClock::default());
    SmartSearchSpaceJanitor::new(
        _status_loader(services.database.clone()),
        Arc::new(SQLiteVecSearchIndex::new(services.database.clone(), clock, None)),
    )
}

/// The embedding space this worker writes: the served (or configured) smart search space, the legacy space of
/// pre-space providers (`mock`), or `None` when embeddings are off. Used for peer vectors in sync.
pub fn worker_space_id(settings: &Settings) -> Option<String> {
    if let Some(space) = _worker_embedding(settings).provider_space() {
        return Some(space.id);
    }
    if settings.embeddings_provider.as_str() == "mock" {
        return Some(legacy_space_id("mock", settings.embedding_dimensions));
    }
    None
}

type EmbeddingKey = (String, String, String, String, String, String);

static _WORKER_EMBEDDINGS: LazyLock<Mutex<HashMap<EmbeddingKey, Arc<WorkerEmbedding>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// One provider + runtime per profile, shared by the dispatcher and the runtime supervisor.
///
/// When the worker follows the smart search status (`follows_smart_search_status`), it is wired as `managed` even
/// if it started with `disabled`: the supervisor and the provider then read the status, which is `off` until the
/// person activates the feature (no server, embedding jobs are no-ops).
pub fn _worker_embedding(settings: &Settings) -> Arc<WorkerEmbedding> {
    let data_dir = PathBuf::from(&settings.data_dir);
    let resolved = std::fs::canonicalize(&data_dir).unwrap_or(data_dir);
    let key: EmbeddingKey = (
        resolved.to_string_lossy().into_owned(),
        settings.embeddings_provider.clone(),
        settings.smart_search_model.clone(),
        settings.embedding_dimensions.to_string(),
        settings.custom_model_path.clone(),
        settings.embedding_server_url.clone(),
    );
    let mut cache = _WORKER_EMBEDDINGS.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(cached) = cache.get(&key) {
        return cached.clone();
    }
    let mut provider = settings.embeddings_provider.clone();
    let (mut catalog, mut store) = (None, None);
    if follows_smart_search_status(
        &provider,
        setting_locked(settings, "embeddings_provider"),
        &embeddings_provider_choices(settings.platform.as_str()),
    ) {
        let (default_catalog, default_store) = default_model_ports(settings);
        if default_catalog.is_some() && default_store.is_some() {
            provider = "managed".to_owned();
        }
        catalog = default_catalog;
        store = default_store;
    }
    let database = bento_infrastructure::db::engine::create_app_session_factory(settings);
    let built = Arc::new(build_worker_embedding(
        settings,
        BuildWorkerEmbeddingOptions {
            catalog,
            store,
            load_status: Some(_status_loader(database)),
            provider: Some(provider),
            ..Default::default()
        },
    ));
    cache.insert(key, built.clone());
    built
}

/// The persisted smart search status decides which space the worker serves (`StatusRuntimeTargets`).
fn _status_loader(database: Database) -> StatusLoader {
    let repository = Arc::new(SQLiteSmartSearchStatusRepository::new(database, Arc::new(SystemClock::default())));
    Arc::new(move || {
        let repository = repository.clone();
        Box::pin(async move { repository.load().await })
    })
}

/// Standalone worker (`bento-sidecar worker`): its own tokio runtime, stopped by SIGINT/SIGTERM. The caller
/// (`bento-cli`) installs the `tracing` subscriber, as Python's `logging.basicConfig(level=INFO)` did here.
pub fn main() -> anyhow::Result<()> {
    let runtime = tokio::runtime::Builder::new_multi_thread().enable_all().build()?;
    runtime.block_on(async {
        let settings = get_settings().map_err(|error| anyhow::anyhow!("Invalid settings: {error}"))?;
        let services = Services::shared((*settings).clone()).map_err(|error: DomainError| anyhow::anyhow!(error))?;
        let stop = CancellationToken::new();
        let signals = tokio::spawn(stop_on_signals(stop.clone()));
        let result = run_worker(services, stop.clone()).await;
        signals.abort();
        result
    })
}

async fn stop_on_signals(stop: CancellationToken) {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{signal, SignalKind};
        let Ok(mut terminate) = signal(SignalKind::terminate()) else {
            let _ = tokio::signal::ctrl_c().await;
            stop.cancel();
            return;
        };
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            _ = terminate.recv() => {}
        }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
    tracing::info!(target: LOGGER, "Stopping the worker");
    stop.cancel();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn worker_space_is_legacy_for_mock_and_none_when_off() {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut settings = Settings::default();
        settings.data_dir = dir.path().to_string_lossy().into_owned();
        settings.storage_backend = "local".to_owned();
        settings.embeddings_provider = "mock".to_owned();
        settings.embedding_dimensions = 8;
        assert_eq!(worker_space_id(&settings), Some(legacy_space_id("mock", 8)));
    }

    #[test]
    fn worker_embeddings_are_cached_per_profile() {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut settings = Settings::default();
        settings.data_dir = dir.path().to_string_lossy().into_owned();
        settings.storage_backend = "local".to_owned();
        settings.embeddings_provider = "mock".to_owned();
        let first = _worker_embedding(&settings);
        let second = _worker_embedding(&settings);
        assert!(Arc::ptr_eq(&first, &second));
        settings.embedding_dimensions += 1;
        assert!(!Arc::ptr_eq(&first, &_worker_embedding(&settings)));
    }
}
