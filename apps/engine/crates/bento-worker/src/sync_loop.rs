//! Worker composition of the sync loops (one per mounted space), the
//! `asset_index` recorder, and the `sync_snapshot` job handler.
//!
//! The worker runs in the API process, so it
//! builds them from the shared [`Services`] (one database handle, one vault session).

use std::sync::Arc;
use std::time::Duration;

use futures::future::join_all;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

use bento_adapters::db::Database;
use bento_adapters::db::clock::SystemClock;
use bento_adapters::jobs::SQLiteJobQueue;
use bento_adapters::media::SQLiteBlobRefCatalog;
use bento_adapters::ocr::SQLiteOCRCompletionStore;
use bento_adapters::repositories::devices::SQLiteDeviceRepository;
use bento_adapters::repositories::{SQLiteAssetRepository, SqlAssetSourceRepository};
use bento_adapters::search::sqlite_vec::{SQLiteVecSearchIndex, SQLiteVecSearchIndexOptions};
use bento_adapters::sync::{
    ActiveSpaceResolver, SQLiteHlcSource, SQLiteSyncAdapters, SQLiteSyncAdaptersOptions, SQLiteSyncOutbox,
    SQLiteSyncStateStore,
};
use bento_application::indexing::peer_sync::{ActiveSpaceFallback, SyncPeerIndexingOptions, SyncPeerIndexingTrigger};
use bento_application::sync::engine::{DeviceRemovalPort, SyncEngineDeps, SyncEngineOptions};
use bento_application::sync::state::format_timestamp;
use bento_application::sync::{AssetIndexRecorder, SyncEngine, SyncLoop};
use bento_application::vault::VaultService;
use bento_domain::errors::DomainError;
use bento_domain::jobs::Job;
use bento_domain::spaces::{PERSONAL_SPACE, SpaceInfo, SpaceKind, job_space_id};
use bento_domain::sync_state::SNAPSHOT_REQUESTED_AT;
use bento_infrastructure::runtime::get_telegram_runtime;
use bento_infrastructure::services::{Services, get_key_store, get_notifier, get_vault_crypto, get_vault_session};
use bento_infrastructure::settings::{Settings, live_embeddings_provider, live_index_peer_assets};
use bento_ports::repositories::ClockPort;
use bento_ports::sync::SyncStateRepositoryPort;

const LOGGER: &str = "bento.worker.sync";

/// The personal space's sync loop; `None` for local storage, or when this build cannot reach Telegram yet.
pub fn create_sync_loop(services: &Services) -> Option<Arc<SyncLoop>> {
    create_sync_loops(services, &[PERSONAL_SPACE.clone()])
        .into_iter()
        .next()
}

/// One sync loop per mounted space, personal first (it can mount, re-key or unmount the others).
///
/// Only the personal space can be mounted until shared spaces ship (Stage 34); other spaces are skipped.
pub fn create_sync_loops(services: &Services, spaces: &[SpaceInfo]) -> Vec<Arc<SyncLoop>> {
    let mut loops = Vec::new();
    for space in spaces {
        if space.kind != SpaceKind::Personal {
            tracing::warn!(
                target: LOGGER,
                "Sync loop not started for an unsupported space kind: {}",
                space.kind.as_str()
            );
            continue;
        }
        match _create_space_loop(services, &space.space_id) {
            Some(space_loop) => loops.push(space_loop),
            None => return Vec::new(),
        }
    }
    loops
}

fn _create_space_loop(services: &Services, space_id: &str) -> Option<Arc<SyncLoop>> {
    let settings: &Settings = &services.settings;
    if settings.storage_backend.as_str() == "local" {
        return None;
    }
    let wiring = (|| -> Result<_, DomainError> {
        let key_store = get_key_store(settings)?;
        let vault = get_vault_session(settings);
        let crypto = get_vault_crypto();
        let runtime = get_telegram_runtime(settings, key_store)?;
        Ok((vault, crypto, runtime))
    })();
    let (vault, crypto, runtime) = match wiring {
        Ok(parts) => parts,
        Err(error) => {
            tracing::warn!(target: LOGGER, "Sync loop disabled: {}", error.code);
            return None;
        }
    };
    let runtime = runtime?;
    let clock: Arc<dyn ClockPort> = Arc::new(SystemClock::default());
    let session_factory = services.database.clone();
    let active_space = _worker_active_space(settings);
    let jobs = Arc::new(SQLiteJobQueue::new(session_factory.clone(), clock.clone()));
    let vec_index = match SQLiteVecSearchIndex::new(
        session_factory.clone(),
        clock.clone(),
        SQLiteVecSearchIndexOptions {
            dimensions: Some(settings.embedding_dimensions),
            ..Default::default()
        },
    ) {
        Ok(index) => Arc::new(index),
        Err(error) => {
            tracing::warn!(target: LOGGER, "Sync loop disabled: {}", error.code);
            return None;
        }
    };
    let embeddings_provider = live_embeddings_provider(settings);
    let enabled_provider = embeddings_provider.clone();
    let ocr_on = settings.ocr_provider.as_str() != "disabled";
    let active_space_fallback: Option<ActiveSpaceFallback> = active_space.clone().map(|resolve| {
        Arc::new(move || {
            let pending = resolve();
            Box::pin(async move { Ok(pending.await) }) as futures::future::BoxFuture<'static, _>
        }) as ActiveSpaceFallback
    });
    let trigger = Arc::new(SyncPeerIndexingTrigger::new(
        Arc::new(SQLiteAssetRepository::new(session_factory.clone())),
        Arc::new(SqlAssetSourceRepository::new(session_factory.clone())),
        Arc::new(SQLiteOCRCompletionStore::new(session_factory.clone())),
        Arc::new(SQLiteBlobRefCatalog::new(session_factory.clone(), clock.clone())),
        jobs.clone(),
        jobs.clone(),
        live_index_peer_assets(settings),
        Arc::new(move || ocr_on),
        Arc::new(move || enabled_provider() != "disabled"),
        SyncPeerIndexingOptions {
            spaces: Some(vec_index.clone()),
            vectors: Some(vec_index),
            active_space_fallback,
            embeddings_provider: Some(embeddings_provider),
            backlog: Some(jobs),
        },
    ));
    let adapters = SQLiteSyncAdapters::create(
        session_factory.clone(),
        clock.clone(),
        SQLiteSyncAdaptersOptions {
            space_id: space_id.to_owned(),
            vector_dimensions: Some(settings.embedding_dimensions),
            legacy_provider: legacy_embedding_provider(settings),
            active_space,
            on_applied: Some(trigger),
            ..Default::default()
        },
    );
    // The app's vault session is a `DeviceRemovalPort`.
    let device_removal: Arc<dyn DeviceRemovalPort> = Arc::new(VaultDeviceRemoval(services.vault_session.clone()));
    let engine = Arc::new(SyncEngine::new(
        SyncEngineDeps {
            vault: vault.clone(),
            transport: runtime.transport.clone(),
            crypto,
            outbox: adapters.outbox.clone(),
            state: adapters.state.clone(),
            applier: adapters.applier.clone(),
            snapshots: adapters.snapshots.clone(),
            hlc: adapters.hlc.clone(),
            holds: adapters.holds.clone(),
            publisher: adapters.publisher.clone(),
            devices: Arc::new(SQLiteDeviceRepository::new(session_factory)),
            clock: clock.clone(),
        },
        SyncEngineOptions {
            notifier: Some(get_notifier(settings)),
            device_removal: Some(device_removal),
            ..Default::default()
        },
    ));
    Some(Arc::new(SyncLoop::new(
        engine,
        vault,
        runtime.transport.clone(),
        adapters.state.clone(),
        clock,
        None,
        None,
    )))
}

/// `VaultService` as the sync engine's `DeviceRemovalPort`.
struct VaultDeviceRemoval(Arc<VaultService>);

#[async_trait::async_trait]
impl DeviceRemovalPort for VaultDeviceRemoval {
    async fn forget_keys_after_removal(&self) -> Result<(), DomainError> {
        self.0.forget_keys_after_removal().await
    }
}

/// Pre-space providers keep their vectors in `legacy:<provider>/<dims>`: today only `mock`.
pub fn legacy_embedding_provider(settings: &Settings) -> Option<String> {
    let provider = settings.embeddings_provider.as_str();
    (provider == "mock").then(|| provider.to_owned())
}

/// The space this worker embeds into when no managed space is active yet (`custom` models, or a managed model whose
/// space is not registered yet): peers' vectors in it are indexed, not only stored.
fn _worker_active_space(settings: &Settings) -> Option<ActiveSpaceResolver> {
    if !matches!(settings.embeddings_provider.as_str(), "managed" | "custom") {
        return None;
    }
    let settings = settings.clone();
    let resolver: ActiveSpaceResolver = Arc::new(move || {
        let space = crate::main_module::worker_space_id(&settings);
        Box::pin(async move { space })
    });
    Some(resolver)
}

/// One task running the sync loop of every mounted space.
pub fn start_sync_loop(services: &Services, stop: CancellationToken) -> Option<JoinHandle<()>> {
    let loops = create_sync_loops(services, &[PERSONAL_SPACE.clone()]);
    if loops.is_empty() {
        return None;
    }
    tracing::info!(target: LOGGER, "Sync loops started for {} space(s)", loops.len());
    Some(tokio::spawn(_run_loops(loops, stop)))
}

async fn _run_loops(loops: Vec<Arc<SyncLoop>>, stop: CancellationToken) {
    join_all(loops.iter().map(|space_loop| {
        let (space_loop, run_stop) = (space_loop.clone(), stop.clone());
        let run = move || {
            let (space_loop, stop) = (space_loop.clone(), run_stop.clone());
            async move { space_loop.run(stop).await }
        };
        supervise(run, stop.clone(), RESTART_INITIAL, RESTART_MAX)
    }))
    .await;
}

/// First wait before a sync loop that ended with an error starts again; doubles up to [`RESTART_MAX`].
const RESTART_INITIAL: Duration = Duration::from_secs(2);
const RESTART_MAX: Duration = Duration::from_secs(120);

/// Run a sync loop until `stop`, starting it again when it ends with an error.
///
/// `SyncLoop::run` retries failed cycles itself and only returns an error when it cannot record one (the sync state
/// store failing, such as `database is locked`). Without this, that error was dropped: sync stopped for good with no
/// log line while the status kept its last state, such as a library download stuck partway (issue #225).
async fn supervise<F, Fut>(run: F, stop: CancellationToken, initial: Duration, max: Duration)
where
    F: Fn() -> Fut,
    Fut: std::future::Future<Output = Result<(), DomainError>>,
{
    let mut delay = initial;
    loop {
        let error = match run().await {
            Ok(()) => return,
            Err(error) => error,
        };
        if stop.is_cancelled() {
            return;
        }
        tracing::error!(
            target: LOGGER,
            "Sync loop stopped ({}); starting it again in {} s",
            error.code,
            delay.as_secs_f64()
        );
        tokio::select! {
            () = stop.cancelled() => return,
            () = tokio::time::sleep(delay) => {}
        }
        delay = (delay * 2).min(max);
    }
}

/// Wait up to `timeout_seconds` (default 10 s) for the loops to notice the stop, then abort them.
pub async fn stop_sync_loop(task: Option<JoinHandle<()>>, timeout_seconds: f64) {
    let Some(mut task) = task else { return };
    if tokio::time::timeout(Duration::from_secs_f64(timeout_seconds), &mut task)
        .await
        .is_err()
    {
        task.abort();
        let _ = task.await;
    }
}

pub fn create_asset_index_recorder(settings: &Settings, session_factory: &Database) -> Option<Arc<AssetIndexRecorder>> {
    if settings.storage_backend.as_str() == "local" {
        return None;
    }
    Some(Arc::new(AssetIndexRecorder::new(
        Arc::new(SQLiteSyncOutbox::new(session_factory.clone())),
        Arc::new(SQLiteHlcSource::new(session_factory.clone())),
        Arc::new(SQLiteSyncStateStore::new(session_factory.clone())),
    )))
}

/// `sync_snapshot` jobs ask the job's space's sync loop for a snapshot on its next caught-up cycle.
pub struct SyncSnapshotJobHandler {
    _session_factory: Database,
    _clock: SystemClock,
}

impl SyncSnapshotJobHandler {
    pub fn new(session_factory: Database) -> Self {
        Self {
            _session_factory: session_factory,
            _clock: SystemClock::default(),
        }
    }

    /// Records the asset index.
    pub async fn call(&self, job: &Job) -> anyhow::Result<()> {
        let state = SQLiteSyncStateStore::for_space(self._session_factory.clone(), &job_space_id(Some(&job.payload)));
        state
            .set_value(SNAPSHOT_REQUESTED_AT, &format_timestamp(self._clock.now()))
            .await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_sync_loop_that_ends_with_an_error_starts_again() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let runs = Arc::new(AtomicUsize::new(0));
        let counter = runs.clone();
        super::supervise(
            move || {
                let counter = counter.clone();
                async move {
                    if counter.fetch_add(1, Ordering::SeqCst) < 2 {
                        Err(DomainError::simple("internal_error", "database is locked"))
                    } else {
                        Ok(())
                    }
                }
            },
            CancellationToken::new(),
            Duration::from_millis(1),
            Duration::from_millis(2),
        )
        .await;
        assert_eq!(runs.load(Ordering::SeqCst), 3, "two failed runs, then a clean stop");
    }

    #[tokio::test]
    async fn a_stopped_worker_does_not_restart_its_sync_loop() {
        let stop = CancellationToken::new();
        stop.cancel();
        let runs = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counter = runs.clone();
        super::supervise(
            move || {
                counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                async { Err(DomainError::simple("internal_error", "stopping")) }
            },
            stop,
            Duration::from_secs(60),
            Duration::from_secs(60),
        )
        .await;
        assert_eq!(runs.load(std::sync::atomic::Ordering::SeqCst), 1);
    }

    #[test]
    fn only_mock_is_a_legacy_embedding_provider() {
        let mut settings = Settings::default();
        settings.embeddings_provider = "mock".parse().expect("provider");
        assert_eq!(legacy_embedding_provider(&settings).as_deref(), Some("mock"));
        settings.embeddings_provider = "managed".parse().expect("provider");
        assert_eq!(legacy_embedding_provider(&settings), None);
        settings.embeddings_provider = "disabled".parse().expect("provider");
        assert_eq!(legacy_embedding_provider(&settings), None);
    }

    #[test]
    fn local_storage_has_no_asset_index_recorder() {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut settings = Settings::default();
        settings.data_dir = dir.path().to_string_lossy().into_owned().into();
        settings.storage_backend = "local".parse().expect("backend");
        let database = bento_infrastructure::db::engine::create_app_session_factory(&settings).expect("database");
        assert!(create_asset_index_recorder(&settings, &database).is_none());
    }

    #[test]
    fn only_smart_providers_resolve_an_active_space() {
        let mut settings = Settings::default();
        settings.embeddings_provider = "disabled".parse().expect("provider");
        assert!(_worker_active_space(&settings).is_none());
        settings.embeddings_provider = "mock".parse().expect("provider");
        assert!(_worker_active_space(&settings).is_none());
        settings.embeddings_provider = "custom".parse().expect("provider");
        assert!(_worker_active_space(&settings).is_some());
    }

    #[tokio::test]
    async fn stopping_no_sync_loop_is_a_no_op() {
        stop_sync_loop(None, 0.01).await;
        let task = tokio::spawn(std::future::pending::<()>());
        stop_sync_loop(Some(task), 0.01).await;
    }
}
