//! Worker-side smart search glue — the runtime's status sink,
//! the re-embed observer, the activation hooks and the space janitor. Contract: `docs/api/smart-search-contract.md`
//! (§State machine, §Re-indexing).
//!
//! - `RuntimeStatusRelay` is the runtime supervisor's `RuntimeStatusSinkPort`. It forwards `runtime_ready` /
//!   `fail(runtime)` to the activation service, and when a *managed* space comes up it registers the space and
//!   queues `reembed`, which fills it and drives `indexing → ready`.
//! - `ReembedStatusObserver` reports re-embed progress through the activation service (`index_progress`,
//!   `backlog`, `indexed`).
//! - `WorkerSmartSearchHooks` wraps the runtime hooks: `stopped(space_id)` also drops that space's vectors.
//! - `SmartSearchSpaceJanitor` does the same when cancel/remove ran without reaching these hooks: once the persisted
//!   status is `off`, every registered managed space is retired and its vectors dropped.

use std::collections::HashSet;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use futures::future::BoxFuture;
use locks::Mutex;
use tokio_util::sync::CancellationToken;

use bento_adapters::jobs::SQLiteJobQueue;
use bento_adapters::search::sqlite_vec::SQLiteVecSearchIndex;
use bento_application::smart_search::activation::{SmartSearchActivationService, SmartSearchHooksPort};
use bento_application::smart_search::reembed::{ReembedObserverPort, ReembedService};
use bento_application::smart_search::runtime::{CUSTOM_MODEL_ID, RuntimeStatusSinkPort, SmartSearchRuntimeHooks};
use bento_domain::errors::DomainError;
use bento_domain::jobs::{Job, JobType};
use bento_domain::smart_search::{
    EmbeddingSpace, EmbeddingSpaceState, ModelSpec, SmartSearchState, SmartSearchStatus, parse_space_id,
};
use bento_ports::jobs::{ClaimOptions, SelectiveJobQueuePort};

/// `std::sync::Mutex` under a local name (the worker crate has no `parking_lot`); poisoning is ignored.
mod locks {
    pub struct Mutex<T>(std::sync::Mutex<T>);

    impl<T> Mutex<T> {
        pub fn new(value: T) -> Self {
            Self(std::sync::Mutex::new(value))
        }

        pub fn lock(&self) -> std::sync::MutexGuard<'_, T> {
            self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
        }
    }

    impl<T: Default> Default for Mutex<T> {
        fn default() -> Self {
            Self::new(T::default())
        }
    }
}

const LOGGER: &str = "bento.worker.smart_search";

pub const JANITOR_INTERVAL_SECONDS: f64 = 30.0;

fn _reembed_types() -> HashSet<JobType> {
    HashSet::from([JobType::Reembed])
}

/// The slice of `SmartSearchActivationService` the worker drives.
#[async_trait]
pub trait ActivationProgressPort: Send + Sync {
    async fn runtime_ready(&self, space_id: &str) -> Result<Option<SmartSearchStatus>, DomainError>;

    async fn runtime_failed(&self, space_id: &str) -> Result<Option<SmartSearchStatus>, DomainError>;

    async fn index_progress(&self, space_id: &str, done: i64, total: i64) -> Result<bool, DomainError>;

    async fn indexed(&self, space_id: &str) -> Result<Option<SmartSearchStatus>, DomainError>;

    async fn backlog(&self, space_id: &str, count: i64) -> Result<Option<SmartSearchStatus>, DomainError>;

    async fn space_activated(
        &self,
        space_id: &str,
        dropped_space_ids: &[String],
    ) -> Result<Option<SmartSearchStatus>, DomainError>;
}

#[async_trait]
impl ActivationProgressPort for SmartSearchActivationService {
    async fn runtime_ready(&self, space_id: &str) -> Result<Option<SmartSearchStatus>, DomainError> {
        SmartSearchActivationService::runtime_ready(self, space_id).await
    }

    async fn runtime_failed(&self, space_id: &str) -> Result<Option<SmartSearchStatus>, DomainError> {
        SmartSearchActivationService::runtime_failed(self, space_id).await
    }

    async fn index_progress(&self, space_id: &str, done: i64, total: i64) -> Result<bool, DomainError> {
        SmartSearchActivationService::index_progress(self, space_id, done, total).await
    }

    async fn indexed(&self, space_id: &str) -> Result<Option<SmartSearchStatus>, DomainError> {
        SmartSearchActivationService::indexed(self, space_id).await
    }

    async fn backlog(&self, space_id: &str, count: i64) -> Result<Option<SmartSearchStatus>, DomainError> {
        SmartSearchActivationService::backlog(self, space_id, count).await
    }

    async fn space_activated(
        &self,
        space_id: &str,
        dropped_space_ids: &[String],
    ) -> Result<Option<SmartSearchStatus>, DomainError> {
        SmartSearchActivationService::space_activated(self, space_id, dropped_space_ids).await
    }
}

/// `SQLiteVecSearchIndex` as the `embedding_spaces` registry and per-space vector store.
#[async_trait]
pub trait SpaceRegistryPort: Send + Sync {
    async fn register_space(&self, space: &EmbeddingSpace) -> Result<(), DomainError>;

    async fn space_state(&self, space_id: &str) -> Result<Option<EmbeddingSpaceState>, DomainError>;

    async fn registered_space_ids(&self) -> Result<Vec<String>, DomainError>;

    async fn retire_space(&self, space_id: &str) -> Result<(), DomainError>;
}

#[async_trait]
impl SpaceRegistryPort for SQLiteVecSearchIndex {
    async fn register_space(&self, space: &EmbeddingSpace) -> Result<(), DomainError> {
        SQLiteVecSearchIndex::register_space(self, space, EmbeddingSpaceState::Building).await
    }

    async fn space_state(&self, space_id: &str) -> Result<Option<EmbeddingSpaceState>, DomainError> {
        SQLiteVecSearchIndex::space_state(self, space_id).await
    }

    async fn registered_space_ids(&self) -> Result<Vec<String>, DomainError> {
        SQLiteVecSearchIndex::registered_space_ids(self, false).await
    }

    async fn retire_space(&self, space_id: &str) -> Result<(), DomainError> {
        SQLiteVecSearchIndex::retire_space(self, space_id).await
    }
}

#[async_trait]
pub trait ReembedStarterPort: Send + Sync {
    async fn start(&self, space_id: &str) -> Result<Job, DomainError>;
}

#[async_trait]
impl ReembedStarterPort for ReembedService {
    async fn start(&self, space_id: &str) -> Result<Job, DomainError> {
        ReembedService::start(self, space_id).await
    }
}

/// How many jobs of `types` are still waiting.
#[async_trait]
pub trait PendingJobsPort: Send + Sync {
    async fn remaining(&self, types: HashSet<JobType>) -> Result<i64, DomainError>;
}

#[async_trait]
impl PendingJobsPort for SQLiteJobQueue {
    async fn remaining(&self, types: HashSet<JobType>) -> Result<i64, DomainError> {
        let backlog = SelectiveJobQueuePort::backlog(
            self,
            ClaimOptions {
                types: Some(types),
                deferral: None,
            },
        )
        .await?;
        Ok(backlog.remaining())
    }
}

/// The runtime supervisor's hooks (`WorkerEmbedding::hooks`).
#[async_trait]
pub trait RuntimeHooksPort: Send + Sync {
    async fn starting(&self, spec: &ModelSpec, space: &EmbeddingSpace, weights: &Path) -> Result<(), DomainError>;

    async fn update_ready(&self, spec: &ModelSpec, space: &EmbeddingSpace, weights: &Path) -> Result<(), DomainError>;

    async fn stopped(&self, space_id: Option<&str>) -> Result<(), DomainError>;
}

#[async_trait]
impl RuntimeHooksPort for SmartSearchRuntimeHooks {
    async fn starting(&self, spec: &ModelSpec, space: &EmbeddingSpace, weights: &Path) -> Result<(), DomainError> {
        <Self as SmartSearchHooksPort>::starting(self, spec, space, weights).await
    }

    async fn update_ready(&self, spec: &ModelSpec, space: &EmbeddingSpace, weights: &Path) -> Result<(), DomainError> {
        <Self as SmartSearchHooksPort>::update_ready(self, spec, space, weights).await
    }

    async fn stopped(&self, space_id: Option<&str>) -> Result<(), DomainError> {
        <Self as SmartSearchHooksPort>::stopped(self, space_id).await
    }
}

pub type ServedModel = Arc<dyn Fn() -> Option<(ModelSpec, EmbeddingSpace)> + Send + Sync>;
pub type StatusLoader = Arc<dyn Fn() -> BoxFuture<'static, Result<SmartSearchStatus, DomainError>> + Send + Sync>;

/// `<model_id>@<revision>/<dims>` of a manifest model: not legacy, not the synthetic `custom` model.
pub fn is_managed_space(space_id: Option<&str>) -> bool {
    let Some(space_id) = space_id.filter(|id| !id.is_empty()) else {
        return false;
    };
    match parse_space_id(space_id) {
        Ok((model_id, revision, _)) => !revision.is_empty() && model_id != CUSTOM_MODEL_ID,
        Err(_) => false,
    }
}

/// `ReembedObserverPort`: re-embed progress becomes the status' `indexing.done/total`.
///
/// Pending work over the backlog threshold moves `ready` back to `indexing` (the domain ignores small backlogs); a
/// finished scan moves `indexing` to `ready`. Calls for a space the status no longer names are no-ops there.
pub struct ReembedStatusObserver {
    activation: Arc<dyn ActivationProgressPort>,
}

impl ReembedStatusObserver {
    pub fn new(activation: Arc<dyn ActivationProgressPort>) -> Self {
        Self { activation }
    }

    pub async fn progress(&self, space_id: &str, done: i64, total: i64) {
        let pending = (total - done).max(0);
        let result: Result<(), DomainError> = async {
            if pending > 0 {
                self.activation.backlog(space_id, pending).await?;
            }
            self.activation.index_progress(space_id, done, total).await?;
            if pending == 0 {
                self.activation.indexed(space_id).await?;
            }
            Ok(())
        }
        .await;
        if let Err(error) = result {
            // Status bookkeeping never fails the re-embed job.
            tracing::warn!(target: LOGGER, "Could not record the re-embedding progress: {}", error.code);
        }
    }

    pub async fn activated(&self, space_id: &str, dropped_space_ids: &[String]) {
        if let Err(error) = self.activation.space_activated(space_id, dropped_space_ids).await {
            tracing::warn!(target: LOGGER, "Could not record the embedding space switch: {}", error.code);
            return;
        }
        tracing::info!(
            target: LOGGER,
            "Search switched to the new embedding space ({} older spaces dropped)",
            dropped_space_ids.len()
        );
    }
}

#[async_trait]
impl ReembedObserverPort for ReembedStatusObserver {
    async fn progress(&self, space_id: &str, done: i64, total: i64) -> Result<(), DomainError> {
        ReembedStatusObserver::progress(self, space_id, done, total).await;
        Ok(())
    }

    async fn activated(&self, space_id: &str, dropped_space_ids: &[String]) -> Result<(), DomainError> {
        ReembedStatusObserver::activated(self, space_id, dropped_space_ids).await;
        Ok(())
    }
}

/// `RuntimeStatusSinkPort` for the worker's runtime supervisor.
///
/// On `runtime_ready` of a managed space: register it (`building` when new) and queue `reembed` when the space still
/// has to be built or the status is `indexing`. At most once per space per process, and not while a `reembed` job is
/// already waiting, unless the space was (re)registered just now: removal retires it, and activating it again in the
/// same process must fill it again.
pub struct RuntimeStatusRelay {
    activation: Arc<dyn ActivationProgressPort>,
    spaces: Arc<dyn SpaceRegistryPort>,
    reembed: Arc<dyn ReembedStarterPort>,
    load_status: StatusLoader,
    served_model: Option<ServedModel>,
    jobs: Option<Arc<dyn PendingJobsPort>>,
    started: Mutex<HashSet<String>>,
}

/// Arguments of [`RuntimeStatusRelay::new`].
pub struct RuntimeStatusRelayOptions {
    pub activation: Arc<dyn ActivationProgressPort>,
    pub spaces: Arc<dyn SpaceRegistryPort>,
    pub reembed: Arc<dyn ReembedStarterPort>,
    pub load_status: StatusLoader,
    pub served_model: Option<ServedModel>,
    pub jobs: Option<Arc<dyn PendingJobsPort>>,
}

impl RuntimeStatusRelay {
    pub fn new(options: RuntimeStatusRelayOptions) -> Self {
        Self {
            activation: options.activation,
            spaces: options.spaces,
            reembed: options.reembed,
            load_status: options.load_status,
            served_model: options.served_model,
            jobs: options.jobs,
            started: Mutex::new(HashSet::new()),
        }
    }

    pub async fn runtime_ready(&self, space_id: &str) -> Result<Option<SmartSearchStatus>, DomainError> {
        let result = self.activation.runtime_ready(space_id).await?;
        if is_managed_space(Some(space_id)) {
            if let Err(error) = self._prepare_space(space_id).await {
                // The next runtime_ready (or restart) tries again.
                tracing::warn!(target: LOGGER, "Could not start re-embedding into the new space: {}", error.code);
            }
        }
        Ok(result)
    }

    pub async fn runtime_failed(&self, space_id: &str) -> Result<Option<SmartSearchStatus>, DomainError> {
        self.activation.runtime_failed(space_id).await
    }

    pub async fn runtime_stopped(&self, space_id: &str) {
        // Off or removed: activating the same space again in this process must fill it again, even when the
        // janitor has not retired it yet (it sweeps every 30 s).
        self.started.lock().remove(space_id);
    }

    async fn _prepare_space(&self, space_id: &str) -> Result<(), DomainError> {
        let mut state = self.spaces.space_state(space_id).await?;
        let fresh = matches!(state, None | Some(EmbeddingSpaceState::Retired));
        if fresh {
            self.spaces.register_space(&self._space(space_id)?).await?;
            state = Some(EmbeddingSpaceState::Building);
        } else if self.started.lock().contains(space_id) {
            return Ok(());
        }
        let status = (self.load_status)().await?;
        let indexing = status.space_id.as_deref() == Some(space_id) && status.state == SmartSearchState::Indexing;
        if state == Some(EmbeddingSpaceState::Active) && !indexing {
            return Ok(()); // built already; new files get their own embedding jobs
        }
        // A fresh space (first activation, or activated again after removal in this process) always gets its own
        // `queue` scan: a `wait` check left from before the removal never queues embedding jobs.
        if !fresh && self._reembed_waiting().await {
            self.started.lock().insert(space_id.to_owned());
            return Ok(());
        }
        self.reembed.start(space_id).await?;
        self.started.lock().insert(space_id.to_owned());
        tracing::info!(target: LOGGER, "Queued re-embedding of this device's files into the active smart search space");
        Ok(())
    }

    fn _space(&self, space_id: &str) -> Result<EmbeddingSpace, DomainError> {
        if let Some((_, space)) = self.served_model.as_ref().and_then(|served| served()) {
            if space.id == space_id {
                return Ok(space);
            }
        }
        let (model_id, revision, dims) = parse_space_id(space_id)?;
        EmbeddingSpace::text(space_id, model_id, revision, dims)
    }

    async fn _reembed_waiting(&self) -> bool {
        let Some(jobs) = &self.jobs else { return false };
        // When unsure, queue: the job is idempotent.
        jobs.remaining(_reembed_types())
            .await
            .map(|remaining| remaining > 0)
            .unwrap_or(false)
    }
}

#[async_trait]
impl RuntimeStatusSinkPort for RuntimeStatusRelay {
    async fn runtime_ready(&self, space_id: &str) -> Result<(), DomainError> {
        RuntimeStatusRelay::runtime_ready(self, space_id).await.map(|_| ())
    }

    async fn runtime_failed(&self, space_id: &str) -> Result<(), DomainError> {
        RuntimeStatusRelay::runtime_failed(self, space_id).await.map(|_| ())
    }

    async fn runtime_stopped(&self, space_id: &str) -> Result<(), DomainError> {
        RuntimeStatusRelay::runtime_stopped(self, space_id).await;
        Ok(())
    }
}

/// `SmartSearchHooksPort` in the worker: the runtime hooks, plus dropping a stopped space's vectors.
pub struct WorkerSmartSearchHooks {
    runtime: Option<Arc<dyn RuntimeHooksPort>>,
    spaces: Arc<dyn SpaceRegistryPort>,
    keep_vectors: bool,
}

impl WorkerSmartSearchHooks {
    pub fn new(runtime: Option<Arc<dyn RuntimeHooksPort>>, spaces: Arc<dyn SpaceRegistryPort>) -> Self {
        Self {
            runtime,
            spaces,
            keep_vectors: false,
        }
    }

    /// A phone keeps a stopped space's vectors: they came from a desktop and it could not rebuild them.
    pub fn keep_vectors(mut self, keep: bool) -> Self {
        self.keep_vectors = keep;
        self
    }
}

#[async_trait]
impl SmartSearchHooksPort for WorkerSmartSearchHooks {
    async fn starting(&self, spec: &ModelSpec, space: &EmbeddingSpace, weights: &Path) -> Result<(), DomainError> {
        if let Some(runtime) = &self.runtime {
            runtime.starting(spec, space, weights).await?;
        }
        Ok(())
    }

    async fn update_ready(&self, spec: &ModelSpec, space: &EmbeddingSpace, weights: &Path) -> Result<(), DomainError> {
        if let Some(runtime) = &self.runtime {
            runtime.update_ready(spec, space, weights).await?;
        }
        Ok(())
    }

    async fn stopped(&self, space_id: Option<&str>) -> Result<(), DomainError> {
        if let Some(runtime) = &self.runtime {
            runtime.stopped(space_id).await?;
        }
        if let Some(space_id) = space_id.filter(|id| !self.keep_vectors && is_managed_space(Some(id))) {
            self.spaces.retire_space(space_id).await?;
            tracing::info!(target: LOGGER, "Dropped the vectors of the removed smart search space");
        }
        Ok(())
    }
}

/// Cancel/remove run outside these hooks; the worker drops the vectors once the status says `off`.
pub struct SmartSearchSpaceJanitor {
    load_status: StatusLoader,
    spaces: Arc<dyn SpaceRegistryPort>,
    interval: Duration,
}

impl SmartSearchSpaceJanitor {
    pub fn new(load_status: StatusLoader, spaces: Arc<dyn SpaceRegistryPort>) -> Self {
        Self::with_interval(load_status, spaces, JANITOR_INTERVAL_SECONDS)
    }

    pub fn with_interval(load_status: StatusLoader, spaces: Arc<dyn SpaceRegistryPort>, interval_seconds: f64) -> Self {
        Self {
            load_status,
            spaces,
            interval: Duration::from_secs_f64(interval_seconds.max(0.0)),
        }
    }

    /// Retire every registered managed space while smart search is off. Returns the retired space ids.
    pub async fn sweep(&self) -> Result<Vec<String>, DomainError> {
        let status = (self.load_status)().await?;
        if status.state != SmartSearchState::Off {
            return Ok(Vec::new());
        }
        let mut retired = Vec::new();
        for space_id in self.spaces.registered_space_ids().await? {
            if !is_managed_space(Some(&space_id)) {
                continue;
            }
            self.spaces.retire_space(&space_id).await?;
            retired.push(space_id);
        }
        if !retired.is_empty() {
            tracing::info!(
                target: LOGGER,
                "Smart search is off: dropped the vectors of {} embedding spaces",
                retired.len()
            );
        }
        Ok(retired)
    }

    pub async fn run(&self, stop: CancellationToken) {
        while !stop.is_cancelled() {
            if let Err(error) = self.sweep().await {
                // The loop must survive one bad check.
                tracing::debug!(target: LOGGER, "Smart search space check skipped: {}", error.code);
            }
            tokio::select! {
                () = stop.cancelled() => {}
                () = tokio::time::sleep(self.interval) => {}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bento_domain::jobs::JobStatus;
    use bento_domain::smart_search::{legacy_space_id, space_id_for};
    use chrono::{TimeZone, Utc};
    use std::collections::HashMap;

    const REVISION: &str = "6ea3e3a309d12a4779cfda98b8c19800d2d5da71";

    fn managed() -> EmbeddingSpace {
        EmbeddingSpace::text(
            space_id_for("embeddinggemma-2-q8_0", REVISION, 512),
            "embeddinggemma-2-q8_0",
            REVISION,
            512,
        )
        .expect("space")
    }

    fn custom() -> String {
        space_id_for("custom", "0123456789ab", 768)
    }

    #[derive(Default)]
    struct FakeActivation {
        calls: Mutex<Vec<Vec<String>>>,
        broken_progress: bool,
    }

    impl FakeActivation {
        fn record(&self, call: &[&str]) {
            self.calls
                .lock()
                .push(call.iter().map(|part| (*part).to_owned()).collect());
        }

        fn calls(&self) -> Vec<Vec<String>> {
            self.calls.lock().clone()
        }
    }

    #[async_trait]
    impl ActivationProgressPort for FakeActivation {
        async fn runtime_ready(&self, space_id: &str) -> Result<Option<SmartSearchStatus>, DomainError> {
            self.record(&["runtime_ready", space_id]);
            Ok(None)
        }

        async fn runtime_failed(&self, space_id: &str) -> Result<Option<SmartSearchStatus>, DomainError> {
            self.record(&["runtime_failed", space_id]);
            Ok(None)
        }

        async fn index_progress(&self, space_id: &str, done: i64, total: i64) -> Result<bool, DomainError> {
            if self.broken_progress {
                return Err(DomainError {
                    code: "database_locked".into(),
                    message: "database is locked".into(),
                    details: Default::default(),
                });
            }
            self.record(&["index_progress", space_id, &done.to_string(), &total.to_string()]);
            Ok(true)
        }

        async fn indexed(&self, space_id: &str) -> Result<Option<SmartSearchStatus>, DomainError> {
            self.record(&["indexed", space_id]);
            Ok(None)
        }

        async fn backlog(&self, space_id: &str, count: i64) -> Result<Option<SmartSearchStatus>, DomainError> {
            self.record(&["backlog", space_id, &count.to_string()]);
            Ok(None)
        }

        async fn space_activated(
            &self,
            _space_id: &str,
            _dropped_space_ids: &[String],
        ) -> Result<Option<SmartSearchStatus>, DomainError> {
            Ok(None)
        }
    }

    #[derive(Default)]
    struct FakeSpaces {
        states: Mutex<HashMap<String, EmbeddingSpaceState>>,
        registered: Mutex<Vec<EmbeddingSpace>>,
        retired: Mutex<Vec<String>>,
    }

    impl FakeSpaces {
        fn with(states: &[(&str, EmbeddingSpaceState)]) -> Self {
            let spaces = Self::default();
            for (id, state) in states {
                spaces.states.lock().insert((*id).to_owned(), *state);
            }
            spaces
        }
    }

    #[async_trait]
    impl SpaceRegistryPort for FakeSpaces {
        async fn register_space(&self, space: &EmbeddingSpace) -> Result<(), DomainError> {
            self.registered.lock().push(space.clone());
            let mut states = self.states.lock();
            if matches!(states.get(&space.id), None | Some(EmbeddingSpaceState::Retired)) {
                states.insert(space.id.clone(), EmbeddingSpaceState::Building);
            }
            Ok(())
        }

        async fn space_state(&self, space_id: &str) -> Result<Option<EmbeddingSpaceState>, DomainError> {
            Ok(self.states.lock().get(space_id).copied())
        }

        async fn registered_space_ids(&self) -> Result<Vec<String>, DomainError> {
            let mut ids: Vec<String> = self
                .states
                .lock()
                .iter()
                .filter(|(_, state)| **state != EmbeddingSpaceState::Retired)
                .map(|(id, _)| id.clone())
                .collect();
            ids.sort();
            Ok(ids)
        }

        async fn retire_space(&self, space_id: &str) -> Result<(), DomainError> {
            self.retired.lock().push(space_id.to_owned());
            self.states
                .lock()
                .insert(space_id.to_owned(), EmbeddingSpaceState::Retired);
            Ok(())
        }
    }

    #[derive(Default)]
    struct FakeReembed {
        started: Mutex<Vec<String>>,
    }

    #[async_trait]
    impl ReembedStarterPort for FakeReembed {
        async fn start(&self, space_id: &str) -> Result<Job, DomainError> {
            let mut started = self.started.lock();
            started.push(space_id.to_owned());
            let now = Utc.with_ymd_and_hms(2026, 11, 26, 0, 0, 0).unwrap();
            let mut payload = serde_json::Map::new();
            payload.insert("space_id".into(), serde_json::Value::String(space_id.into()));
            Ok(Job {
                id: format!("job_{}", started.len()),
                type_: JobType::Reembed,
                status: JobStatus::Queued,
                priority: 41,
                payload,
                attempts: 0,
                max_attempts: 3,
                created_at: now,
                updated_at: now,
                asset_id: None,
                locked_by: None,
                locked_at: None,
                run_after: None,
                error: None,
                abandoned: 0,
            })
        }
    }

    #[derive(Default)]
    struct FakeJobs {
        waiting: i64,
        asked: Mutex<Vec<HashSet<JobType>>>,
    }

    #[async_trait]
    impl PendingJobsPort for FakeJobs {
        async fn remaining(&self, types: HashSet<JobType>) -> Result<i64, DomainError> {
            self.asked.lock().push(types);
            Ok(self.waiting)
        }
    }

    fn status(state: SmartSearchState, space_id: Option<&str>) -> SmartSearchStatus {
        SmartSearchStatus {
            state,
            space_id: space_id.map(Into::into),
            ..Default::default()
        }
    }

    fn loader(value: SmartSearchStatus) -> StatusLoader {
        Arc::new(move || {
            let value = value.clone();
            Box::pin(async move { Ok(value) })
        })
    }

    fn relay(
        activation: Arc<FakeActivation>,
        spaces: Arc<FakeSpaces>,
        reembed: Arc<FakeReembed>,
        current: SmartSearchStatus,
        jobs: Option<Arc<FakeJobs>>,
    ) -> RuntimeStatusRelay {
        RuntimeStatusRelay::new(RuntimeStatusRelayOptions {
            activation,
            spaces,
            reembed,
            load_status: loader(current),
            served_model: Some(Arc::new(|| None)),
            jobs: jobs.map(|jobs| jobs as Arc<dyn PendingJobsPort>),
        })
    }

    #[test]
    fn managed_space_ids() {
        assert!(is_managed_space(Some(&managed().id)));
        assert!(!is_managed_space(Some(&custom())));
        assert!(!is_managed_space(Some(&legacy_space_id("mock", 8))));
        assert!(!is_managed_space(None));
        assert!(!is_managed_space(Some("not a space")));
    }

    #[tokio::test]
    async fn runtime_ready_of_a_new_managed_space_registers_it_and_queues_reembed() {
        let (activation, spaces, reembed) = (
            Arc::new(FakeActivation::default()),
            Arc::new(FakeSpaces::default()),
            Arc::new(FakeReembed::default()),
        );
        let id = managed().id;
        let sink = relay(
            activation.clone(),
            spaces.clone(),
            reembed.clone(),
            status(SmartSearchState::Indexing, Some(&id)),
            None,
        );

        sink.runtime_ready(&id).await.expect("ready");
        sink.runtime_ready(&id).await.expect("ready again"); // a restart of the same space queues nothing more

        assert_eq!(
            activation.calls(),
            vec![vec!["runtime_ready".to_owned(), id.clone()]; 2]
        );
        let registered = spaces.registered.lock().clone();
        assert_eq!(
            registered.iter().map(|space| space.id.clone()).collect::<Vec<_>>(),
            vec![id.clone()]
        );
        assert_eq!(registered[0].dims, 512);
        assert_eq!(registered[0].revision, REVISION);
        assert_eq!(*reembed.started.lock(), vec![id]);
    }

    #[tokio::test]
    async fn runtime_ready_of_a_built_space_in_ready_state_queues_nothing() {
        let id = managed().id;
        let spaces = Arc::new(FakeSpaces::with(&[(&id, EmbeddingSpaceState::Active)]));
        let reembed = Arc::new(FakeReembed::default());
        let sink = relay(
            Arc::new(FakeActivation::default()),
            spaces.clone(),
            reembed.clone(),
            status(SmartSearchState::Ready, Some(&id)),
            None,
        );

        sink.runtime_ready(&id).await.expect("ready");

        assert!(reembed.started.lock().is_empty());
        assert!(spaces.registered.lock().is_empty());
    }

    #[tokio::test]
    async fn runtime_ready_while_indexing_resumes_reembed_unless_one_is_waiting() {
        let id = managed().id;
        let spaces = Arc::new(FakeSpaces::with(&[(&id, EmbeddingSpaceState::Active)]));
        let resumed = Arc::new(FakeReembed::default());
        relay(
            Arc::new(FakeActivation::default()),
            spaces.clone(),
            resumed.clone(),
            status(SmartSearchState::Indexing, Some(&id)),
            Some(Arc::new(FakeJobs::default())),
        )
        .runtime_ready(&id)
        .await
        .expect("ready");
        assert_eq!(*resumed.started.lock(), vec![id.clone()]);

        let jobs = Arc::new(FakeJobs {
            waiting: 1,
            ..Default::default()
        });
        let waiting = Arc::new(FakeReembed::default());
        relay(
            Arc::new(FakeActivation::default()),
            spaces,
            waiting.clone(),
            status(SmartSearchState::Indexing, Some(&id)),
            Some(jobs.clone()),
        )
        .runtime_ready(&id)
        .await
        .expect("ready");
        assert!(waiting.started.lock().is_empty());
        assert_eq!(*jobs.asked.lock(), vec![HashSet::from([JobType::Reembed])]);
    }

    #[tokio::test]
    async fn custom_and_failed_runtimes_never_touch_spaces() {
        let (activation, spaces, reembed) = (
            Arc::new(FakeActivation::default()),
            Arc::new(FakeSpaces::default()),
            Arc::new(FakeReembed::default()),
        );
        let custom = custom();
        let sink = relay(
            activation.clone(),
            spaces.clone(),
            reembed.clone(),
            status(SmartSearchState::Indexing, Some(&custom)),
            None,
        );

        sink.runtime_ready(&custom).await.expect("ready");
        sink.runtime_failed(&managed().id).await.expect("failed");

        assert_eq!(
            activation.calls(),
            vec![
                vec!["runtime_ready".to_owned(), custom],
                vec!["runtime_failed".to_owned(), managed().id]
            ]
        );
        assert!(spaces.registered.lock().is_empty());
        assert!(reembed.started.lock().is_empty());
    }

    #[tokio::test]
    async fn reembed_observer_reports_progress_backlog_and_completion() {
        let activation = Arc::new(FakeActivation::default());
        let observer = ReembedStatusObserver::new(activation.clone());
        let id = managed().id;

        observer.progress(&id, 40, 100).await;
        observer.progress(&id, 100, 100).await;
        observer.activated(&id, &["legacy:mock/8".to_owned()]).await;

        let strings = |parts: &[&str]| parts.iter().map(|part| (*part).to_owned()).collect::<Vec<_>>();
        assert_eq!(
            activation.calls(),
            vec![
                strings(&["backlog", &id, "60"]),
                strings(&["index_progress", &id, "40", "100"]),
                strings(&["index_progress", &id, "100", "100"]),
                strings(&["indexed", &id]),
            ]
        );
    }

    #[tokio::test]
    async fn reembed_observer_never_fails_the_job() {
        let broken = Arc::new(FakeActivation {
            broken_progress: true,
            ..Default::default()
        });
        ReembedStatusObserver::new(broken).progress(&managed().id, 1, 2).await;
    }

    #[derive(Default)]
    struct FakeRuntimeHooks {
        calls: Mutex<Vec<(String, Option<String>)>>,
    }

    #[async_trait]
    impl RuntimeHooksPort for FakeRuntimeHooks {
        async fn starting(
            &self,
            _spec: &ModelSpec,
            space: &EmbeddingSpace,
            _weights: &Path,
        ) -> Result<(), DomainError> {
            self.calls.lock().push(("starting".into(), Some(space.id.clone())));
            Ok(())
        }

        async fn update_ready(
            &self,
            _spec: &ModelSpec,
            space: &EmbeddingSpace,
            _weights: &Path,
        ) -> Result<(), DomainError> {
            self.calls.lock().push(("update_ready".into(), Some(space.id.clone())));
            Ok(())
        }

        async fn stopped(&self, space_id: Option<&str>) -> Result<(), DomainError> {
            self.calls.lock().push(("stopped".into(), space_id.map(Into::into)));
            Ok(())
        }
    }

    #[tokio::test]
    async fn stopped_hook_stops_the_runtime_and_drops_the_space() {
        let id = managed().id;
        let runtime = Arc::new(FakeRuntimeHooks::default());
        let spaces = Arc::new(FakeSpaces::with(&[(&id, EmbeddingSpaceState::Active)]));
        let hooks = WorkerSmartSearchHooks::new(Some(runtime.clone()), spaces.clone());

        hooks.stopped(Some(&id)).await.expect("stopped");
        hooks.stopped(None).await.expect("stopped");

        assert_eq!(
            *runtime.calls.lock(),
            vec![("stopped".to_owned(), Some(id.clone())), ("stopped".to_owned(), None)]
        );
        assert_eq!(*spaces.retired.lock(), vec![id.clone()]);

        // Without a runtime (smart search off in this worker) the vectors still go.
        let bare = Arc::new(FakeSpaces::with(&[(&id, EmbeddingSpaceState::Active)]));
        WorkerSmartSearchHooks::new(None, bare.clone())
            .stopped(Some(&id))
            .await
            .expect("stopped");
        assert_eq!(*bare.retired.lock(), vec![id]);
    }

    #[tokio::test]
    async fn janitor_retires_managed_spaces_only_while_off() {
        let id = managed().id;
        let legacy = legacy_space_id("mock", 8);
        let spaces = Arc::new(FakeSpaces::with(&[
            (&id, EmbeddingSpaceState::Active),
            (&legacy, EmbeddingSpaceState::Active),
        ]));

        let busy = SmartSearchSpaceJanitor::new(loader(status(SmartSearchState::Ready, Some(&id))), spaces.clone());
        assert!(busy.sweep().await.expect("sweep").is_empty());
        assert!(spaces.retired.lock().is_empty());

        let off = SmartSearchSpaceJanitor::new(loader(SmartSearchStatus::default()), spaces.clone());
        assert_eq!(off.sweep().await.expect("sweep"), vec![id.clone()]);
        assert!(off.sweep().await.expect("sweep").is_empty()); // idempotent
        assert_eq!(*spaces.retired.lock(), vec![id]);
    }

    #[tokio::test]
    async fn janitor_loop_survives_errors_and_stops() {
        let broken: StatusLoader = Arc::new(|| {
            Box::pin(async {
                Err(DomainError {
                    code: "no_such_table".into(),
                    message: "no such table".into(),
                    details: Default::default(),
                })
            })
        });
        let stop = CancellationToken::new();
        let janitor = Arc::new(SmartSearchSpaceJanitor::with_interval(
            broken,
            Arc::new(FakeSpaces::default()),
            0.01,
        ));
        let task = tokio::spawn({
            let janitor = janitor.clone();
            let stop = stop.clone();
            async move { janitor.run(stop).await }
        });
        tokio::time::sleep(Duration::from_millis(50)).await;
        stop.cancel();
        tokio::time::timeout(Duration::from_secs(1), task)
            .await
            .expect("stopped in time")
            .expect("join");
    }

    #[tokio::test]
    async fn removing_and_activating_again_before_the_janitor_sweeps_queues_reembed_again() {
        let id = managed().id;
        let (spaces, reembed) = (Arc::new(FakeSpaces::default()), Arc::new(FakeReembed::default()));
        let sink = relay(
            Arc::new(FakeActivation::default()),
            spaces.clone(),
            reembed.clone(),
            status(SmartSearchState::Indexing, Some(&id)),
            Some(Arc::new(FakeJobs::default())),
        );

        sink.runtime_ready(&id).await.expect("ready");
        spaces.states.lock().insert(id.clone(), EmbeddingSpaceState::Active); // built, and not retired yet
        sink.runtime_stopped(&id).await; // removed: the runtime stopped the server
        sink.runtime_ready(&id).await.expect("ready"); // activated again in the same worker process

        assert_eq!(*reembed.started.lock(), vec![id.clone(), id]);
    }

    #[tokio::test]
    async fn a_server_restart_without_a_stop_still_queues_nothing_more() {
        let id = managed().id;
        let (spaces, reembed) = (Arc::new(FakeSpaces::default()), Arc::new(FakeReembed::default()));
        let sink = relay(
            Arc::new(FakeActivation::default()),
            spaces.clone(),
            reembed.clone(),
            status(SmartSearchState::Indexing, Some(&id)),
            Some(Arc::new(FakeJobs::default())),
        );

        sink.runtime_ready(&id).await.expect("ready");
        spaces.states.lock().insert(id.clone(), EmbeddingSpaceState::Active);
        sink.runtime_ready(&id).await.expect("ready"); // crash and restart while indexing

        assert_eq!(*reembed.started.lock(), vec![id]);
    }
}
