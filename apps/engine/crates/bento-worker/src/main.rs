//! The worker's composition and entry points (declared as `main_module`).
//!
//! In the single Rust process the worker is started by [`WorkerRuntime::start`] next to the HTTP server; `main` here
//! is the standalone `bento-sidecar worker` equivalent.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, LazyLock, Mutex, PoisonError};
use std::time::Duration;

use tokio_util::sync::CancellationToken;

use bento_adapters::db::Database;
use bento_adapters::db::clock::SystemClock;
use bento_adapters::embeddings::disabled::DisabledEmbeddingProvider;
use bento_adapters::embeddings::{SQLiteEmbeddingMetadataContext, SQLiteEmbeddingTextCatalog};
use bento_adapters::jobs::SQLiteJobQueue;
use bento_adapters::media::{SQLiteBlobRefCatalog, SQLiteThumbnailCatalog};
use bento_adapters::models::sqlite_status::SQLiteSmartSearchStatusRepository;
use bento_adapters::ocr::{SQLiteOCRCompletionStore, SQLitePDFPageTextCatalog};
use bento_adapters::repositories::{SQLiteAssetRepository, SqlAssetSourceRepository};
use bento_adapters::search::sqlite_fts::SQLiteFTSSearchIndex;
use bento_adapters::search::sqlite_vec::{SQLiteVecSearchIndex, SQLiteVecSearchIndexOptions};
use bento_adapters::storage::cache::CachedBlobSourceMaterializer;
use bento_application::indexing::embedding::{
    EmbeddingIndex, EmbeddingIndexingOptions, EmbeddingIndexingService, EmbeddingProvider as IndexingEmbeddingProvider,
};
use bento_application::indexing::ocr::OCRIndexingOptions;
use bento_application::indexing::reindex::{ReindexOptions, ReindexService};
use bento_application::indexing::text::{TextExtractionOptions, TextExtractionService};
use bento_application::indexing::{Flag, OCRIndexingService};
use bento_application::media::service::{BlobSourceMaterializerPort, MaterializedPath};
use bento_application::media::{MediaProcessingService, ProcessingCompletionService};
use bento_application::smart_search::reembed::{ReembedService, ReembedServiceOptions};
use bento_domain::errors::DomainError;
use bento_domain::settings_registry::embeddings_provider_choices;
use bento_domain::smart_search::{EmbeddingSpace, embeds_documents, follows_smart_search_status, legacy_space_id};
use bento_domain::storage::BlobRef;
use bento_infrastructure::embedding_setup::{
    BuildWorkerEmbeddingOptions, EmbeddingProvider, WorkerEmbedding, build_worker_embedding, default_model_ports,
};
use bento_infrastructure::mtproto::wiring::try_session_factory;
use bento_infrastructure::services::Services;
use bento_infrastructure::settings::{
    Settings, get_settings, live_embeddings_provider, live_index_peer_assets, setting_locked,
};
use bento_ports::providers::EmbeddingProviderPort;
use bento_ports::repositories::ClockPort;
use bento_ports::sync::AssetIndexRecorderPort;

use crate::dispatch::{PlaybackJobHandler, WorkerDispatcher};
use crate::handlers_models::{ModelDownloadHandlerOptions, build_model_download_handler};
use crate::runtime::{SHUTDOWN_GRACE_SECONDS, WorkerHandle, WorkerMode, WorkerRuntime, WorkerRuntimeOptions};
use crate::smart_search::{
    ReembedStatusObserver, RuntimeHooksPort, RuntimeStatusRelay, RuntimeStatusRelayOptions, SmartSearchSpaceJanitor,
    StatusLoader, WorkerSmartSearchHooks,
};
use crate::storage_pipeline::StoragePipelineJobHandler;
use crate::sync_loop::{SyncSnapshotJobHandler, create_asset_index_recorder};
use crate::telegram::TelegramJobHandlers;

const LOGGER: &str = "bento.worker";

/// Start the worker as tokio tasks of the current runtime (the single-process daemon and `bento-sidecar api`).
pub fn spawn_worker(services: Arc<Services>) -> Result<WorkerHandle, DomainError> {
    WorkerRuntime::start(services)
}

/// The worker: job loop plus Inbox, storage-pipeline housekeeping, and sync loops until `stop`.
///
/// The worker also owns the embedding server. Unless `embeddings_provider` is pinned elsewhere (`custom`, `mock`, or
/// `disabled` from the environment), the runtime supervisor runs from the start and follows the persisted smart
/// search status every tick: activation starts the server and removal stops it, with no restart.
pub async fn run_worker(services: Arc<Services>, stop: CancellationToken) -> anyhow::Result<()> {
    // The dispatcher is built first: it attaches the status relay before the supervisor's first tick.
    let runtime = Arc::new(WorkerRuntime::new(
        services,
        WorkerMode::Full,
        WorkerRuntimeOptions::default(),
    )?);
    run_worker_with(runtime, stop).await
}

/// [`run_worker`] for an already built runtime (what [`WorkerRuntime::start`] spawns).
pub async fn run_worker_with(runtime: Arc<WorkerRuntime>, stop: CancellationToken) -> anyhow::Result<()> {
    let settings = runtime.settings.clone();
    let services = runtime.services.clone();
    let local = stop.child_token();
    let mut background = Vec::new();
    {
        let settings = settings.clone();
        let embedding_stop = local.clone();
        background.push(tokio::spawn(async move {
            run_embedding_runtime(&settings, embedding_stop).await
        }));
    }
    // Cancel/remove may run without reaching the worker hooks: once the status is `off`, drop the removed spaces'
    // vectors here. Not on a phone: its vectors come from a desktop and it could not rebuild them.
    if embeds_documents(settings.platform.as_str()) {
        let janitor = _space_janitor(&services)?;
        let janitor_stop = local.clone();
        background.push(tokio::spawn(async move { janitor.run(janitor_stop).await }));
    }
    // A stopping host (the desktop sends SIGTERM and kills after 5 s) lets the running job finish for
    // `SHUTDOWN_GRACE_SECONDS`, then the job is handed back to the queue so the next start runs it again.
    let release = {
        let runtime = runtime.clone();
        _release_after_grace(
            stop.clone(),
            Duration::from_secs_f64(SHUTDOWN_GRACE_SECONDS),
            move || {
                runtime.cancel_running_jobs();
            },
        )
    };
    let result = runtime.run(local.clone()).await;
    release.abort();
    local.cancel();
    for task in background {
        let _ = task.await;
    }
    result
}

/// Supervise this profile's smart search runtime until `stop` (no-op without one). Android runs it beside the worker
/// while the app is on screen; the desktop worker runs it in [`run_worker_with`].
pub async fn run_embedding_runtime(settings: &Settings, stop: CancellationToken) {
    let Some(embedding_runtime) = _worker_embedding(settings).runtime.clone() else {
        return;
    };
    if let Err(error) = embedding_runtime.run(stop).await {
        tracing::warn!(target: LOGGER, "The embedding runtime stopped: {error}");
    }
}

/// Once `stop` fires, wait `grace` and then `release` (the running jobs go back to the queue). Abort the returned
/// task when the worker ended on its own first.
fn _release_after_grace(
    stop: CancellationToken,
    grace: Duration,
    release: impl FnOnce() + Send + 'static,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        stop.cancelled().await;
        tokio::time::sleep(grace).await;
        tracing::info!(target: LOGGER, "Worker still busy at shutdown: releasing the running jobs");
        release();
    })
}

/// Build the dispatcher with every handler.
///
/// Fails only when a vector index or the model download handler cannot be built.
pub fn _create_dispatcher(worker_id: &str, services: &Services) -> Result<WorkerDispatcher, DomainError> {
    let settings = services.settings.clone();
    let data_dir = PathBuf::from(&settings.data_dir);
    let clock: Arc<dyn ClockPort> = Arc::new(SystemClock::default());
    let session_factory = services.database.clone();
    let jobs = Arc::new(SQLiteJobQueue::new(session_factory.clone(), clock.clone()));
    let assets = Arc::new(SQLiteAssetRepository::new(session_factory.clone()));
    let blob_refs = SQLiteBlobRefCatalog::new(session_factory.clone(), clock.clone());
    let thumbnails = Arc::new(SQLiteThumbnailCatalog::new(
        session_factory.clone(),
        clock.clone(),
        blob_refs.clone(),
    ));
    let blob_refs = Arc::new(blob_refs);
    let manifest = services.manifest.clone();
    let pipeline = services.storage_pipeline.clone();
    let resolver = pipeline.resolver.clone();
    let materializer: Arc<dyn BlobSourceMaterializerPort> =
        Arc::new(WorkerBlobMaterializer(pipeline.materializer.clone()));
    let media = MediaProcessingService::new(
        assets.clone(),
        blob_refs.clone(),
        thumbnails,
        pipeline.local_store.clone(),
        materializer.clone(),
        services.media_generator(&data_dir.join("cache").join("media")),
        manifest.clone(),
        clock.clone(),
        Some(pipeline.pipeline.clone()),
    );
    let provider = services.ocr_provider.clone();
    let text_index = Arc::new(SQLiteFTSSearchIndex::new(session_factory.clone(), clock.clone()));
    let pdf_pages = Arc::new(SQLitePDFPageTextCatalog::new(session_factory.clone(), clock.clone()));
    let source_kinds = Arc::new(SqlAssetSourceRepository::new(session_factory.clone()));
    let ocr_status = Arc::new(SQLiteOCRCompletionStore::new(session_factory.clone()));
    let metadata_context = Arc::new(SQLiteEmbeddingMetadataContext::new(session_factory.clone()));
    let allow_peer_assets = live_index_peer_assets(&settings);
    let ocr_on = settings.ocr_provider.as_str() != "disabled";
    let embeddings_provider = live_embeddings_provider(&settings);
    // A phone embeds only search queries (§Android): OCR and text extraction queue no embedding jobs there.
    let embeds_documents = embeds_documents(settings.platform.as_str());
    let embeddings_on: Flag = {
        let provider = embeddings_provider.clone();
        Arc::new(move || embeds_documents && provider() != "disabled")
    };
    let ocr_enabled: Flag = Arc::new(move || ocr_on);

    let ocr = OCRIndexingService::new(
        assets.clone(),
        blob_refs.clone(),
        resolver.clone(),
        provider,
        text_index.clone(),
        manifest.clone(),
        clock.clone(),
        OCRIndexingOptions {
            pdf_renderer: Some(services.pdf_page_renderer(&data_dir.join("cache").join("ocr").join("pdf-pages"))),
            pdf_pages: Some(pdf_pages.clone()),
            index_recorder: index_recorder(&settings, &session_factory),
            document_text: Some(text_index.clone()),
            materializer: Some(materializer.clone()),
            source_kinds: Some(source_kinds.clone()),
            ocr_status: Some(ocr_status.clone()),
            allow_peer_assets: allow_peer_assets.clone(),
            embeddings_enabled: embeddings_on.clone(),
            jobs: Some(jobs.clone()),
            active: Some(jobs.clone()),
        },
    );
    let text = TextExtractionService::new(
        assets.clone(),
        blob_refs.clone(),
        resolver.clone(),
        services.text_extractor.clone(),
        text_index,
        TextExtractionOptions {
            ocr_enabled: ocr_enabled.clone(),
            embeddings_enabled: embeddings_on.clone(),
            jobs: Some(jobs.clone()),
            active: Some(jobs.clone()),
            pdf_pages: Some(pdf_pages),
            index_recorder: index_recorder(&settings, &session_factory),
        },
    );
    let worker_embedding = _worker_embedding(&settings);
    let vec_index = Arc::new(SQLiteVecSearchIndex::new(
        session_factory.clone(),
        clock.clone(),
        SQLiteVecSearchIndexOptions {
            dimensions: Some(worker_embedding.dimensions),
            ..Default::default()
        },
    )?);
    let embedding = EmbeddingIndexingService::new(
        assets.clone(),
        blob_refs.clone(),
        resolver,
        if embeds_documents {
            indexing_provider(&worker_embedding.provider)
        } else {
            IndexingEmbeddingProvider::Legacy(Arc::new(DisabledEmbeddingProvider))
        },
        EmbeddingIndex {
            chunks: Some(vec_index.clone()),
            vectors: Some(vec_index.clone()),
        },
        manifest,
        clock.clone(),
        EmbeddingIndexingOptions {
            text_catalog: Some(Arc::new(SQLiteEmbeddingTextCatalog::new(session_factory.clone()))),
            index_recorder: index_recorder(&settings, &session_factory),
            chunk_tokens: worker_embedding.chunk_tokens,
            source_kinds: Some(source_kinds.clone()),
            allow_peer_assets: allow_peer_assets.clone(),
            metadata_context: Some(metadata_context),
            materializer: Some(materializer.clone()),
            ..Default::default()
        },
    );
    let runtime_hooks: Option<Arc<dyn RuntimeHooksPort>> = worker_embedding
        .hooks()
        .map(|hooks| Arc::new(hooks) as Arc<dyn RuntimeHooksPort>);
    let model_download = Arc::new(build_model_download_handler(ModelDownloadHandlerOptions {
        data_dir: &data_dir,
        session_factory: session_factory.clone(),
        clock: clock.clone(),
        jobs: jobs.clone(),
        app_version: &settings.app_version,
        hooks: Some(Arc::new(
            WorkerSmartSearchHooks::new(runtime_hooks, vec_index.clone()).keep_vectors(!embeds_documents),
        )),
    })?);
    let activation = model_download.activation.clone();
    let (catalog, store) = default_model_ports(&settings);
    let reembed = Arc::new(ReembedService::new(
        assets.clone(),
        vec_index.clone(),
        vec_index.clone(),
        jobs.clone(),
        jobs.clone(),
        clock.clone(),
        ReembedServiceOptions {
            catalog,
            store,
            observer: Some(Arc::new(ReembedStatusObserver::new(activation.clone()))),
            source_kinds: Some(source_kinds.clone()),
            allow_peer_assets: allow_peer_assets.clone(),
            embeds_documents,
            ..Default::default()
        },
    ));
    if let Some(runtime) = worker_embedding.runtime.clone() {
        let served = runtime.clone();
        let status_activation = activation.clone();
        let load_status: StatusLoader = Arc::new(move || {
            let activation = status_activation.clone();
            Box::pin(async move { activation.repository.load().await })
        });
        runtime.attach_status(Some(Arc::new(RuntimeStatusRelay::new(RuntimeStatusRelayOptions {
            activation: activation.clone(),
            spaces: vec_index.clone(),
            reembed: reembed.clone(),
            load_status,
            served_model: Some(Arc::new(move || served.current_model())),
            jobs: Some(jobs.clone()),
        }))));
    }

    let mut dispatcher = WorkerDispatcher::new(jobs.clone(), Arc::new(media), clock.clone(), worker_id);
    dispatcher.ocr = Some(Arc::new(ocr));
    dispatcher.embedding = Some(Arc::new(embedding));
    dispatcher.model_download = Some(model_download);
    dispatcher.telegram = Some(Arc::new(TelegramJobHandlers::new(settings.clone())));
    dispatcher.playback = Some(pipeline.playback.clone() as Arc<dyn PlaybackJobHandler>);
    dispatcher.storage_pipeline = Some(Arc::new(StoragePipelineJobHandler::new(pipeline)));
    dispatcher.sync_snapshot = Some(Arc::new(SyncSnapshotJobHandler::new(session_factory)));
    dispatcher.processing = Some(Arc::new(ProcessingCompletionService::new(
        assets.clone(),
        jobs.clone(),
        clock,
    )));
    dispatcher.reindex = Some(Arc::new(ReindexService::new(
        assets,
        jobs.clone(),
        jobs,
        ocr_enabled,
        embeddings_on,
        ReindexOptions {
            spaces: Some(vec_index.clone()),
            vectors: Some(vec_index),
            source_kinds: Some(source_kinds),
            ocr_status: Some(ocr_status),
            blob_refs: Some(blob_refs),
            allow_peer_assets,
            ..Default::default()
        },
    )));
    dispatcher.reembed = Some(reembed);
    dispatcher.text = Some(Arc::new(text));
    dispatcher.people = Some(Arc::new(crate::people::PeopleJobHandler::new(
        services.people.clone(),
        Arc::new(SQLiteJobQueue::new(
            services.database.clone(),
            Arc::new(SystemClock::default()),
        )),
    )));
    Ok(dispatcher)
}

/// `CachedBlobSourceMaterializer` as the application's `BlobSourceMaterializerPort` (the trait lives in
/// `bento-application`, which the adapter crate does not depend on). The cache lease lives as long as the result.
pub struct WorkerBlobMaterializer(pub Arc<CachedBlobSourceMaterializer>);

#[async_trait::async_trait]
impl BlobSourceMaterializerPort for WorkerBlobMaterializer {
    async fn materialize(&self, blob_ref: &BlobRef) -> Result<MaterializedPath, DomainError> {
        let materialized = self.0.materialize(blob_ref).await?;
        Ok(MaterializedPath::with_guard(
            materialized.path.clone(),
            Box::new(materialized),
        ))
    }
}

/// `create_asset_index_recorder` as the port the indexing services take.
fn index_recorder(settings: &Settings, session_factory: &Database) -> Option<Arc<dyn AssetIndexRecorderPort>> {
    create_asset_index_recorder(settings, session_factory).map(|recorder| recorder as Arc<dyn AssetIndexRecorderPort>)
}

/// The worker's provider as the indexing service takes it: smart search providers embed into a space, the others
/// are the legacy (pre-space) providers.
fn indexing_provider(provider: &EmbeddingProvider) -> IndexingEmbeddingProvider {
    match provider {
        EmbeddingProvider::LlamaCpp(llama) => IndexingEmbeddingProvider::Space(llama.clone()),
        EmbeddingProvider::Mock(mock) => IndexingEmbeddingProvider::Legacy(mock.clone()),
        EmbeddingProvider::Disabled(disabled) => IndexingEmbeddingProvider::Legacy(disabled.clone()),
    }
}

/// The provider's space: only the smart search provider has a space.
fn provider_space(provider: &EmbeddingProvider) -> Option<EmbeddingSpace> {
    match provider {
        EmbeddingProvider::LlamaCpp(llama) => Some(llama.space()),
        EmbeddingProvider::Mock(_) | EmbeddingProvider::Disabled(_) => None,
    }
}

fn _space_janitor(services: &Services) -> Result<SmartSearchSpaceJanitor, DomainError> {
    let clock: Arc<dyn ClockPort> = Arc::new(SystemClock::default());
    let spaces = SQLiteVecSearchIndex::new(services.database.clone(), clock, SQLiteVecSearchIndexOptions::default())?;
    Ok(SmartSearchSpaceJanitor::new(
        _status_loader(&services.settings),
        Arc::new(spaces),
    ))
}

/// The embedding space this worker writes: the served (or configured) smart search space, the legacy space of
/// pre-space providers (`mock`), or `None` when embeddings are off. Used for peer vectors in sync.
pub fn worker_space_id(settings: &Settings) -> Option<String> {
    if let Some(space) = provider_space(&_worker_embedding(settings).provider) {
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
    let built = Arc::new(build_worker_embedding(
        settings,
        BuildWorkerEmbeddingOptions {
            catalog,
            store,
            load_status: Some(_status_loader(settings)),
            provider: Some(provider),
            ..Default::default()
        },
    ));
    cache.insert(key, built.clone());
    built
}

/// The persisted smart search status decides which space the worker serves (`StatusRuntimeTargets`).
/// the database is opened on the first load, not when the loader is built.
fn _status_loader(settings: &Settings) -> StatusLoader {
    let settings = Arc::new(settings.clone());
    Arc::new(move || {
        let settings = settings.clone();
        Box::pin(async move {
            let database = try_session_factory(&settings)?;
            SQLiteSmartSearchStatusRepository::new(database, Arc::new(SystemClock::default()))
                .load()
                .await
        })
    })
}

/// Standalone worker (`bento-sidecar worker`): its own tokio runtime, stopped by SIGINT/SIGTERM. The caller
/// (`bento-cli`) installs the `tracing` subscriber.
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
        use tokio::signal::unix::{SignalKind, signal};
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

    #[tokio::test]
    async fn a_stopping_worker_releases_its_job_inside_the_desktop_window() {
        // The desktop sends SIGTERM and kills the API 5 s later; the job must be back in the queue before that.
        assert!(SHUTDOWN_GRACE_SECONDS < 4.0);
        let stop = CancellationToken::new();
        let released = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let flag = released.clone();
        let task = _release_after_grace(stop.clone(), Duration::from_millis(200), move || {
            flag.store(true, std::sync::atomic::Ordering::SeqCst);
        });
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert!(
            !released.load(std::sync::atomic::Ordering::SeqCst),
            "nothing happens before the stop"
        );
        stop.cancel();
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(
            !released.load(std::sync::atomic::Ordering::SeqCst),
            "the job gets its grace first"
        );
        tokio::time::timeout(Duration::from_secs(5), task)
            .await
            .expect("released in time")
            .expect("join");
        assert!(released.load(std::sync::atomic::Ordering::SeqCst));
    }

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
