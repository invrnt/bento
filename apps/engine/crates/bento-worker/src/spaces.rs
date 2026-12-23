//! The worker's side of shared spaces: one sync loop per mounted space and the supervisor that keeps them in step
//! with the lifecycle service (`docs/architecture/shared-spaces.md`).
//!
//! A tick of [`SpaceSupervisor`] carries on what is under way (`SharedSpaces::reconcile`), starts and stops loops to
//! match the mounted spaces, and deletes what ended spaces left (`purge_ended`), always after their loops ended. One
//! tick runs at a time. The personal loop is not its business (`sync_loop::start_sync_loop`).

use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;
use std::panic::AssertUnwindSafe;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use async_trait::async_trait;
use futures::FutureExt;
use futures::future::join_all;
use serde_json::{Map, Value};
use tokio::sync::Notify;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

use bento_application::spaces::lifecycle::ReconcileReport;
use bento_application::sync::SyncLoop;
use bento_domain::errors::DomainError;
use bento_domain::jobs::{Job, JobPriority, JobType};
use bento_domain::spaces::{SPACE_ID_PARAM, SPACE_NOT_FOUND, SPACE_NOT_READY, SpaceKind, with_space};
use bento_domain::sync::SyncOperation;
use bento_infrastructure::services::Services;
use bento_infrastructure::spaces::{DEVICE_ID_PARAM, SPACE_JOB_ATTEMPTS, SpacesRuntime, UNRECORDED_PARAM};
use bento_ports::jobs::{EnqueueOptions, JobQueuePort};
use bento_ports::spaces::SecretEntitiesPort;
use bento_ports::sync::EntityState;

use crate::sync_loop::{RESTART_INITIAL, RESTART_MAX, create_shared_space_loop, supervise};

const LOGGER: &str = "bento.worker.spaces";

/// What the supervisor needs from the lifecycle service.
#[async_trait]
pub trait SpacesService: Send + Sync {
    /// The ids of the mounted shared spaces.
    async fn mounted(&self) -> Result<Vec<String>, DomainError>;

    async fn reconcile(&self) -> Result<ReconcileReport, DomainError>;

    /// `true` once ended spaces left nothing on this device.
    async fn purge_ended(&self) -> Result<bool, DomainError>;

    async fn request_rekey(&self, space_id: &str, device_id: &str) -> Result<(), DomainError>;
}

#[async_trait]
impl SpacesService for SpacesRuntime {
    async fn mounted(&self) -> Result<Vec<String>, DomainError> {
        let spaces = self.sessions.spaces().await?;
        Ok(spaces
            .into_iter()
            .filter(|space| space.kind == SpaceKind::Shared)
            .map(|space| space.space_id)
            .collect())
    }

    async fn reconcile(&self) -> Result<ReconcileReport, DomainError> {
        self.spaces.reconcile().await
    }

    async fn purge_ended(&self) -> Result<bool, DomainError> {
        self.spaces.purge_ended().await
    }

    async fn request_rekey(&self, space_id: &str, device_id: &str) -> Result<(), DomainError> {
        self.spaces.request_rekey(space_id, device_id).await
    }
}

/// The sync loop of one shared space.
#[async_trait]
pub trait SpaceLoop: Send + Sync {
    async fn run(&self, stop: CancellationToken) -> Result<(), DomainError>;
}

#[async_trait]
impl SpaceLoop for SyncLoop {
    async fn run(&self, stop: CancellationToken) -> Result<(), DomainError> {
        SyncLoop::run(self, stop).await
    }
}

pub trait SpaceLoopFactory: Send + Sync {
    /// `None` when it cannot be built now (it is tried again).
    fn create(&self, space_id: &str) -> Option<Arc<dyn SpaceLoop>>;
}

struct WorkerSpaceLoops {
    services: Arc<Services>,
    runtime: Arc<SpacesRuntime>,
}

impl SpaceLoopFactory for WorkerSpaceLoops {
    fn create(&self, space_id: &str) -> Option<Arc<dyn SpaceLoop>> {
        let space_loop = create_shared_space_loop(&self.services, &self.runtime, space_id)?;
        Some(space_loop)
    }
}

#[derive(Debug, Clone, Copy)]
pub struct SupervisorTimes {
    /// Before the first tick, so it does not compete with the start of the worker.
    pub first: Duration,
    /// Between ticks while something is under way; doubles up to `idle` when it takes long.
    pub pending: Duration,
    pub idle: Duration,
    /// How long a loop may take to notice it has to stop before it is aborted.
    pub stop: Duration,
}

impl Default for SupervisorTimes {
    fn default() -> Self {
        Self {
            first: Duration::from_secs(1),
            pending: Duration::from_secs(3),
            idle: Duration::from_secs(60),
            stop: Duration::from_secs(8),
        }
    }
}

/// What a tick left behind.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TickReport {
    /// Look again soon.
    pub pending: bool,
    /// Nothing of an ended space is left on this device.
    pub clean: bool,
    /// The first failure of the tick itself (failures of single spaces only make it `pending`).
    pub error: Option<DomainError>,
}

impl TickReport {
    fn failed(&mut self, what: &str, error: DomainError) {
        tracing::warn!(target: LOGGER, "{what} failed: {}", error.code);
        self.pending = true;
        self.error.get_or_insert(error);
    }
}

struct RunningLoop {
    stop: CancellationToken,
    task: JoinHandle<()>,
}

impl RunningLoop {
    /// Ask it to stop and wait until it did. May be called again after being cancelled itself.
    async fn finish(&mut self, timeout: Duration) {
        self.stop.cancel();
        if self.task.is_finished() {
            return;
        }
        if tokio::time::timeout(timeout, &mut self.task).await.is_err() {
            self.task.abort();
            let _ = (&mut self.task).await;
        }
    }
}

pub struct SpaceSupervisor {
    service: Arc<dyn SpacesService>,
    loops: Arc<dyn SpaceLoopFactory>,
    jobs: Arc<dyn JobQueuePort>,
    wake: Arc<Notify>,
    times: SupervisorTimes,
    /// Set while [`SpaceSupervisor::run`] is: a tick outside it (a bounded run's job) starts no loop.
    lifetime: Mutex<Option<CancellationToken>>,
    /// Held for a whole tick.
    running: tokio::sync::Mutex<BTreeMap<String, RunningLoop>>,
}

/// The supervisor of this worker; `None` while shared spaces are off or unavailable.
pub fn create_space_supervisor(services: &Arc<Services>) -> Option<Arc<SpaceSupervisor>> {
    let runtime = shared_spaces(services)?;
    let loops = Arc::new(WorkerSpaceLoops {
        services: services.clone(),
        runtime: runtime.clone(),
    });
    let wake = runtime.wake.clone();
    Some(Arc::new(SpaceSupervisor::new(
        runtime,
        loops,
        services.jobs_queue.clone(),
        wake,
        SupervisorTimes::default(),
    )))
}

/// `Services::shared_spaces`, where a failure only means personal sync goes on alone.
pub(crate) fn shared_spaces(services: &Services) -> Option<Arc<SpacesRuntime>> {
    match services.shared_spaces() {
        Ok(runtime) => runtime,
        Err(error) => {
            tracing::warn!(target: LOGGER, "Shared spaces are unavailable: {}", error.code);
            None
        }
    }
}

/// A panic counts as a failure of `future` alone.
async fn guarded<T>(future: impl Future<Output = Result<T, DomainError>>) -> Result<T, DomainError> {
    AssertUnwindSafe(future)
        .catch_unwind()
        .await
        .unwrap_or_else(|_| Err(DomainError::simple("internal_error", "A shared space task panicked")))
}

impl SpaceSupervisor {
    /// `wake` starts a tick at once.
    pub fn new(
        service: Arc<dyn SpacesService>,
        loops: Arc<dyn SpaceLoopFactory>,
        jobs: Arc<dyn JobQueuePort>,
        wake: Arc<Notify>,
        times: SupervisorTimes,
    ) -> Self {
        Self {
            service,
            loops,
            jobs,
            wake,
            times,
            lifetime: Mutex::new(None),
            running: tokio::sync::Mutex::new(BTreeMap::new()),
        }
    }

    /// Tick until `stop`, then end every loop.
    pub async fn run(&self, stop: CancellationToken) {
        self.set_lifetime(Some(stop.clone()));
        let mut delay = self.times.first;
        let mut pending_delay = self.times.pending;
        loop {
            tokio::select! {
                biased;
                () = stop.cancelled() => break,
                () = self.wake.notified() => pending_delay = self.times.pending,
                () = tokio::time::sleep(delay) => {}
            }
            // A tick may be cut short anywhere: every step of it can be repeated.
            let report = tokio::select! {
                biased;
                () = stop.cancelled() => break,
                report = self.tick() => report,
            };
            if report.pending {
                delay = pending_delay;
                pending_delay = (pending_delay * 2).min(self.times.idle);
            } else {
                delay = self.times.idle;
                pending_delay = self.times.pending;
            }
        }
        self.set_lifetime(None);
        let mut running = self.running.lock().await;
        join_all(
            running
                .values_mut()
                .map(|space_loop| space_loop.finish(self.times.stop)),
        )
        .await;
        running.clear();
    }

    fn set_lifetime(&self, lifetime: Option<CancellationToken>) {
        *self.lifetime.lock().unwrap_or_else(PoisonError::into_inner) = lifetime;
    }

    /// The token new loops hang from, while loops may start.
    fn lifetime(&self) -> Option<CancellationToken> {
        self.lifetime
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
            .filter(|stop| !stop.is_cancelled())
    }

    /// Reconcile, align the loops with the mounted spaces, delete what ended spaces left.
    pub async fn tick(&self) -> TickReport {
        let mut running = self.running.lock().await;
        let mut report = TickReport::default();
        match guarded(self.service.reconcile()).await {
            Ok(reconciled) => {
                report.pending |= reconciled.pending;
                for (scope, code) in &reconciled.failures {
                    tracing::info!(target: LOGGER, "Shared space work on {scope} will be tried again: {code}");
                }
            }
            Err(error) => report.failed("Carrying on with the shared spaces", error),
        }
        // Without knowing which spaces ended, nothing may be deleted: a loop could still be writing.
        let Some(ended) = self.align(&mut running, &mut report).await else {
            return report;
        };
        for space_id in &ended {
            self.queue_unmount(space_id).await;
        }
        match guarded(self.service.purge_ended()).await {
            Ok(clean) => {
                report.clean = clean;
                report.pending |= !clean;
            }
            Err(error) => report.failed("Removing ended shared spaces", error),
        }
        // A space the personal loop unmounted meanwhile was purged under a live loop, which may have written again.
        if self
            .align(&mut running, &mut report)
            .await
            .is_none_or(|ended| !ended.is_empty())
        {
            report.clean = false;
            report.pending = true;
        }
        report
    }

    /// Stop the loops of spaces that are no longer mounted (returned) and start the missing ones. `None` when the
    /// mounted spaces are unknown.
    async fn align(&self, running: &mut BTreeMap<String, RunningLoop>, report: &mut TickReport) -> Option<Vec<String>> {
        let mounted: BTreeSet<String> = match guarded(self.service.mounted()).await {
            Ok(mounted) => mounted.into_iter().collect(),
            Err(error) => {
                report.failed("Listing the shared spaces", error);
                return None;
            }
        };
        let ended: Vec<String> = running.keys().filter(|id| !mounted.contains(*id)).cloned().collect();
        join_all(
            running
                .iter_mut()
                .filter(|(id, _)| !mounted.contains(*id))
                .map(|(_, space_loop)| space_loop.finish(self.times.stop)),
        )
        .await;
        running.retain(|id, _| mounted.contains(id));
        let Some(lifetime) = self.lifetime() else {
            return Some(ended);
        };
        for space_id in mounted {
            if running
                .get(&space_id)
                .is_some_and(|space_loop| !space_loop.task.is_finished())
            {
                continue;
            }
            match self.loops.create(&space_id) {
                Some(space_loop) => {
                    running.insert(space_id, start_loop(space_loop, lifetime.child_token()));
                }
                None => report.pending = true,
            }
        }
        Some(ended)
    }

    /// Best effort: if this worker dies before the space is gone, the job brings the next one here.
    async fn queue_unmount(&self, space_id: &str) {
        let options = EnqueueOptions {
            max_attempts: SPACE_JOB_ATTEMPTS,
            ..EnqueueOptions::default()
        };
        let payload = with_space(&Map::new(), space_id);
        let queued = self
            .jobs
            .enqueue(JobType::SpaceUnmount, JobPriority::BlobAsset as i64, payload, options)
            .await;
        if let Err(error) = queued {
            tracing::warn!(target: LOGGER, "The clean-up of an ended space was not queued: {}", error.code);
        }
    }

    async fn rekey_job(&self, job: &Job) -> Result<(), DomainError> {
        if job.payload.get(UNRECORDED_PARAM) == Some(&Value::Bool(true)) {
            let device_id = param(job, DEVICE_ID_PARAM)?;
            match guarded(self.service.request_rekey(param(job, SPACE_ID_PARAM)?, device_id)).await {
                // The space ended, or this device lacks its keys: another device of this person changes them.
                Err(error) if matches!(error.code.as_str(), SPACE_NOT_FOUND | SPACE_NOT_READY) => return Ok(()),
                result => result?,
            }
            // Written down now: running this job again would ask for yet another change of keys.
            self.tick().await;
            return Ok(());
        }
        self.job_tick(job, |report| report.error.is_none()).await
    }

    async fn job_tick(&self, job: &Job, done: impl FnOnce(&TickReport) -> bool) -> Result<(), DomainError> {
        let report = self.tick().await;
        if report.pending {
            // The supervisor may be in a long wait.
            self.wake.notify_one();
        }
        // The next ticks go on with it anyway: spending the last attempt would only alarm people about a job that is
        // no more than a wake-up.
        if done(&report) || job.attempts + 1 >= job.max_attempts {
            return Ok(());
        }
        Err(report
            .error
            .unwrap_or_else(|| DomainError::simple("space_cleanup_pending", "An ended space is still being removed")))
    }
}

fn start_loop(space_loop: Arc<dyn SpaceLoop>, stop: CancellationToken) -> RunningLoop {
    let run_stop = stop.clone();
    let run = move || {
        let (space_loop, stop) = (space_loop.clone(), run_stop.clone());
        async move { guarded(space_loop.run(stop)).await }
    };
    RunningLoop {
        task: tokio::spawn(supervise(run, stop.clone(), RESTART_INITIAL, RESTART_MAX)),
        stop,
    }
}

fn param<'a>(job: &'a Job, name: &str) -> Result<&'a str, DomainError> {
    job.payload
        .get(name)
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| DomainError::validation_failed(format!("A {} job needs {name}", job.type_.as_str()), None))
}

/// `space_rekey` and `space_unmount` jobs.
#[async_trait]
pub trait SpaceJobHandler: Send + Sync {
    async fn handle(&self, job: &Job) -> anyhow::Result<()>;
}

#[async_trait]
impl SpaceJobHandler for SpaceSupervisor {
    async fn handle(&self, job: &Job) -> anyhow::Result<()> {
        match job.type_ {
            JobType::SpaceRekey => self.rekey_job(job).await?,
            JobType::SpaceUnmount => self.job_tick(job, |report| report.clean).await?,
            other => anyhow::bail!("Not a shared space job: {}", other.as_str()),
        }
        Ok(())
    }
}

/// The personal engine's `SecretEntitiesPort`: a space that another device of this person mounted, re-keyed or left
/// gets the supervisor's attention at once.
pub(crate) struct WakingSecrets {
    pub inner: Arc<dyn SecretEntitiesPort>,
    pub wake: Arc<Notify>,
}

impl WakingSecrets {
    fn applied(&self, changed: i64) -> i64 {
        if changed > 0 {
            self.wake.notify_one();
        }
        changed
    }
}

#[async_trait]
impl SecretEntitiesPort for WakingSecrets {
    async fn resolve(&self, operation: &SyncOperation) -> Result<Option<SyncOperation>, DomainError> {
        self.inner.resolve(operation).await
    }

    async fn apply(&self, operations: &[SyncOperation]) -> Result<i64, DomainError> {
        Ok(self.applied(self.inner.apply(operations).await?))
    }

    async fn states(&self) -> Result<Vec<EntityState>, DomainError> {
        self.inner.states().await
    }

    async fn apply_states(&self, states: &[EntityState]) -> Result<i64, DomainError> {
        Ok(self.applied(self.inner.apply_states(states).await?))
    }
}

#[cfg(test)]
mod tests;
