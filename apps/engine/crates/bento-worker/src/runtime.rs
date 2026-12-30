//! The worker as a reusable runtime — tokio tasks inside the API
//! process (`bento daemon run`, `bento-sidecar api`), the standalone `bento-sidecar worker`, and the Android engine's
//! bounded runs.
//!
//! Modes:
//! - `full`: job loop plus the Inbox loop (Telegram activity waits), storage-pipeline housekeeping with the folder
//!   watcher, and the sync loop. This is exactly the desktop worker.
//! - `drain`: no Inbox loop and no folder watcher; jobs run only inside `run_until` calls (Android background work).
//!   The sync loop and storage housekeeping still run while the runtime is up, so periodic runs pull and flush.
//!
//! `run_until(deadline, kinds)` runs eligible jobs until the deadline or until nothing eligible is left, stopping
//! only between jobs or at a handler's safe boundary (`application/work_budget.rs`). Jobs held back by device
//! conditions are skipped, and the result says so. One job runs at a time (`worker_concurrency` stays 1); only
//! uploads (network bound) run in their own lanes beside it (`full` mode: one per `telegram_parallel_transfers`).

use std::collections::{BTreeMap, HashMap, HashSet};
use std::str::FromStr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use chrono::{DateTime, Utc};
use serde_json::{Value, json};
use tokio::sync::{Notify, watch};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

use bento_adapters::jobs::SQLiteWorkPause;
use bento_adapters::runtime::power_state::{PowerStateFile, power_state_from_environment};
use bento_adapters::sync::configure_change_capture;
use bento_adapters::sync::store::SQLiteSyncStateStore;
use bento_application::work_budget::{self, MonotonicFn};
use bento_domain::activity::WORKER_FAILURE_KEY;
use bento_domain::device::{DeviceConditions, JobClass, JobDeferral, WaitReason};
use bento_domain::errors::DomainError;
use bento_domain::jobs::{JobType, claimable_types};
use bento_infrastructure::services::{JobEligibilitySource, Services};
use bento_infrastructure::settings::Settings;
use bento_ports::jobs::{ClaimOptions, JobBacklog, WorkPausePort};
use bento_ports::playback::OrphanBlobSweeperPort;
use bento_ports::sync::SyncStateRepositoryPort;

use crate::dispatch::{DispatchError, PlaybackJobHandler, ProcessOptions, WorkerDispatcher};
use crate::spaces::{SpaceJobHandler, SpaceSupervisor, create_space_supervisor};
use crate::storage_pipeline::StoragePipelineLoop;
use crate::sync_loop::{start_sync_loop, stop_sync_loop};
use crate::telegram::run_inbox_loop;

const LOGGER: &str = "bento.worker";

pub const IDLE_POLL_SECONDS: f64 = 1.0;
pub const LANE_IDLE_SECONDS: f64 = 0.5;
pub const SHORT_WAIT_SECONDS: f64 = 10.0;
/// How long a bounded run waits for the storage pipeline's first tick when the worker loop is (being) started.
pub const PIPELINE_FIRST_TICK_SECONDS: f64 = 5.0;
pub const UPLOAD_LANE_TYPES: &[JobType] = &[JobType::RemoteUpload];
/// `full` mode: model downloads (network bound, possibly hours on a slow link) run in a lane of their own, so they
/// neither wait behind CPU work such as video playback copies nor hold it up.
pub const MODEL_LANE_TYPES: &[JobType] = &[JobType::ModelDownload];
/// Clean running after which a recorded crash no longer shows in Activity.
pub const HEALTHY_RUN_SECONDS: f64 = 60.0;
pub const ANNOUNCE_INTERVAL_SECONDS: f64 = 30.0;
pub const PROGRESS_INTERVAL_SECONDS: f64 = 2.0;
/// How long a stopping worker ([`WorkerHandle::shutdown`], `run_worker`) lets the running job finish before handing
/// it back to the queue. Well inside the desktop's 5 s between SIGTERM and SIGKILL, so a restart never leaves a job
/// to be recovered as abandoned.
pub const SHUTDOWN_GRACE_SECONDS: f64 = 2.0;
/// Video playback copies: the backfill runs when the worker starts and then at most this often.
pub const PLAYBACK_BACKFILL_SECONDS: f64 = 30.0 * 60.0;
pub const PLAYBACK_BACKFILL_LIMIT: i64 = 50;
/// The local blob store sweep runs when the worker starts and then at most this often.
pub const ORPHAN_SWEEP_SECONDS: f64 = 24.0 * 60.0 * 60.0;

/// Seconds on some clock; the same type `work_budget` uses.
pub type SecondsClock = MonotonicFn;

/// `time.monotonic`.
pub fn monotonic_clock() -> SecondsClock {
    work_budget::default_monotonic()
}

/// `time.time`.
pub fn wall_clock() -> SecondsClock {
    Arc::new(|| {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|elapsed| elapsed.as_secs_f64())
            .unwrap_or(0.0)
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum WorkerMode {
    Full,
    Drain,
}

impl WorkerMode {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Full => "full",
            Self::Drain => "drain",
        }
    }
}

impl FromStr for WorkerMode {
    type Err = String;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "full" => Ok(Self::Full),
            "drain" => Ok(Self::Drain),
            other => Err(format!("Unknown worker mode: {other}")),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum StoppedReason {
    Idle,
    Deadline,
    Conditions,
    Error,
    Stopped,
}

impl StoppedReason {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Deadline => "deadline",
            Self::Conditions => "conditions",
            Self::Error => "error",
            Self::Stopped => "stopped",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct RunResult {
    pub ran: i64,
    pub remaining: i64,
    pub next_eligible_at: Option<DateTime<Utc>>,
    pub stopped_reason: StoppedReason,
    pub waiting: BTreeMap<String, i64>,
}

impl RunResult {
    pub fn as_dict(&self) -> Value {
        json!({
            "ran": self.ran,
            "remaining": self.remaining,
            "next_eligible_at": self.next_eligible_at.map(|at| at.timestamp_millis()),
            "stopped_reason": self.stopped_reason.as_str(),
            "waiting": self.waiting,
        })
    }
}

/// Extra knobs of [`WorkerRuntime::new`].
#[derive(Clone, Default)]
pub struct WorkerRuntimeOptions {
    /// Built from the services when `None` (`main_module::_create_dispatcher`).
    pub dispatcher: Option<Arc<WorkerDispatcher>>,
    /// `time.monotonic` when `None`.
    pub clock: Option<SecondsClock>,
    /// `time.time` when `None`.
    pub wall_clock: Option<SecondsClock>,
    /// The host's job eligibility; `services.job_eligibility` (with the desktop power state) when `None`.
    pub eligibility: Option<Arc<dyn JobEligibilitySource>>,
}

pub struct WorkerRuntime {
    pub services: Arc<Services>,
    pub settings: Arc<Settings>,
    pub mode: WorkerMode,
    dispatcher: Arc<WorkerDispatcher>,
    /// Shared spaces; `None` while they are off.
    _spaces: Option<Arc<SpaceSupervisor>>,
    _clock: SecondsClock,
    _wall_clock: SecondsClock,
    _eligibility: Arc<dyn JobEligibilitySource>,
    _job_lock: tokio::sync::Mutex<()>,
    _wake: Notify,
    _lane_wake: Notify,
    _pipeline_poke: Mutex<Option<Arc<Notify>>>,
    _pipeline_expected: AtomicBool,
    _pipeline_ticked: Arc<watch::Sender<bool>>,
    _announced_at: Mutex<f64>,
    /// Cancelling it hands running jobs back to the queue (shutdown past the grace period).
    _cancel_jobs: CancellationToken,
    /// The global background-work pause (`POST /api/work/pause`), persisted in the catalog.
    _pause: Arc<dyn WorkPausePort>,
    _last_paused: AtomicBool,
}

impl WorkerRuntime {
    /// Fails only when the default dispatcher cannot be built (see `main_module::_create_dispatcher`).
    pub fn new(services: Arc<Services>, mode: WorkerMode, options: WorkerRuntimeOptions) -> Result<Self, DomainError> {
        let settings = services.settings.clone();
        let spaces = create_space_supervisor(&services);
        let dispatcher = match options.dispatcher {
            Some(dispatcher) => dispatcher,
            None => {
                let mut dispatcher =
                    crate::main_module::_create_dispatcher(&format!("worker-{}", std::process::id()), &services)?;
                dispatcher.spaces = spaces.clone().map(|supervisor| supervisor as Arc<dyn SpaceJobHandler>);
                Arc::new(dispatcher)
            }
        };
        let eligibility = options
            .eligibility
            .unwrap_or_else(|| with_power_state(services.job_eligibility.clone(), None));
        Ok(Self {
            settings,
            mode,
            dispatcher,
            _spaces: spaces,
            _clock: options.clock.unwrap_or_else(monotonic_clock),
            _wall_clock: options.wall_clock.unwrap_or_else(wall_clock),
            _eligibility: eligibility,
            _job_lock: tokio::sync::Mutex::new(()),
            _wake: Notify::new(),
            _lane_wake: Notify::new(),
            _pipeline_poke: Mutex::new(None),
            _pipeline_expected: AtomicBool::new(false),
            _pipeline_ticked: Arc::new(watch::Sender::new(false)),
            _announced_at: Mutex::new(f64::NEG_INFINITY),
            _cancel_jobs: CancellationToken::new(),
            _pause: Arc::new(SQLiteWorkPause::new(services.database.clone())),
            _last_paused: AtomicBool::new(false),
            services,
        })
    }

    /// Start the full worker (job loop, Inbox, housekeeping, sync, embedding runtime, space janitor) as tokio tasks
    /// in the current runtime. Stop it with [`WorkerHandle::shutdown`].
    pub fn start(services: Arc<Services>) -> Result<WorkerHandle, DomainError> {
        let runtime = Arc::new(Self::new(services, WorkerMode::Full, WorkerRuntimeOptions::default())?);
        let stop = CancellationToken::new();
        let task = tokio::spawn(crate::main_module::run_worker_with(runtime.clone(), stop.clone()));
        Ok(WorkerHandle {
            runtime,
            stop,
            task: Some(task),
        })
    }

    pub fn dispatcher(&self) -> &Arc<WorkerDispatcher> {
        &self.dispatcher
    }

    /// Re-check the queue and the watched folders now (new conditions, new media).
    pub fn wake(&self) {
        self._wake_jobs();
        if let Some(poke) = self
            ._pipeline_poke
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
        {
            poke.notify_one();
        }
    }

    fn _wake_jobs(&self) {
        self._wake.notify_one();
    }

    /// Run until `stop`: background loops always, the job loop only in `full` mode.
    ///
    /// A crash is written to `sync_state` (`WORKER_FAILURE_KEY`) before it propagates, so Activity can say the
    /// engine keeps stopping; a minute of clean running removes it.
    pub async fn run(self: &Arc<Self>, stop: CancellationToken) -> anyhow::Result<()> {
        let result = self._run(stop).await;
        if let Err(error) = &result {
            self._set_failure(Some(error)).await;
        }
        result
    }

    async fn _set_failure(&self, error: Option<&anyhow::Error>) {
        let store = SQLiteSyncStateStore::new(self.services.database.clone());
        let written = match error {
            None => store.delete_value(WORKER_FAILURE_KEY).await,
            Some(error) => {
                let at = DateTime::<Utc>::from(UNIX_EPOCH + Duration::from_secs_f64((self._wall_clock)().max(0.0)));
                let value = json!({"at": at.to_rfc3339(), "error": error_class(error)}).to_string();
                store.set_value(WORKER_FAILURE_KEY, &value).await
            }
        };
        if let Err(failure) = written {
            // Reporting must never mask the crash itself.
            tracing::debug!(target: LOGGER, "Worker failure state not written: {}", failure.code);
        }
    }

    async fn _run(self: &Arc<Self>, parent: CancellationToken) -> anyhow::Result<()> {
        let settings = self.settings.clone();
        tracing::info!(
            target: LOGGER,
            "Worker started in {} mode ({}) with concurrency={}",
            settings.storage_backend,
            self.mode.as_str(),
            settings.worker_concurrency
        );
        // Our own child token: the `finally` below stops every loop without cancelling the caller's token.
        let stop = parent.child_token();
        configure_change_capture(settings.storage_backend.as_str() != "local");
        let recovered = self.dispatcher.recover_abandoned().await?;
        if !recovered.is_empty() {
            tracing::info!(target: LOGGER, "Recovered {} jobs left running by a previous worker", recovered.len());
        }
        // In every mode (Android drains too): a Takeout import left planning or importing by a crash or a restart
        // gets its job back, and the temporary files of a killed batch go. Two queries and a folder removal.
        match self.services.storage_pipeline.takeout.resume_after_restart().await {
            Ok(0) => {}
            Ok(queued) => tracing::info!(target: LOGGER, "Resumed {queued} Google Takeout import(s)"),
            Err(error) => tracing::warn!(target: LOGGER, "Could not resume Takeout imports: {}", error.code),
        }
        let mut tasks: Vec<JoinHandle<()>> = Vec::new();
        if self.mode == WorkerMode::Full {
            tasks.push(tokio::spawn(run_inbox_loop(settings.clone(), stop.clone(), None)));
        }
        let watcher = (self.mode == WorkerMode::Full).then(|| self.services.folder_watcher.clone());
        let wake_jobs = Arc::downgrade(self);
        self._pipeline_expected.store(true, Ordering::SeqCst);
        self._pipeline_ticked.send_replace(false);
        let mut pipeline = StoragePipelineLoop::new(self.services.storage_pipeline.clone(), watcher)
            .with_ticked(self._pipeline_ticked.clone())
            .with_on_scans_queued(Arc::new(move || {
                if let Some(runtime) = wake_jobs.upgrade() {
                    runtime._wake_jobs();
                }
            }));
        *self._pipeline_poke.lock().unwrap_or_else(PoisonError::into_inner) = Some(pipeline.poke_handle());
        let pipeline_stop = stop.clone();
        let pipeline_loop = tokio::spawn(async move { pipeline.run(pipeline_stop).await });
        let sync_task = start_sync_loop(&self.services, stop.clone());
        let spaces_task = self._spaces.clone().map(|supervisor| {
            let spaces_stop = stop.clone();
            tokio::spawn(async move { supervisor.run(spaces_stop).await })
        });
        let (main_types, lane_types, model_types) = _full_mode_lanes();
        if self.mode == WorkerMode::Full {
            // Several files go up side by side (`telegram_parallel_transfers`, the transfer limiter's upload slots).
            let uploads = std::iter::repeat_n(lane_types, upload_lanes(settings.telegram_parallel_transfers));
            for types in uploads.chain([model_types]) {
                let runtime = self.clone();
                let lane_stop = stop.clone();
                tasks.push(tokio::spawn(
                    async move { runtime._upload_lane(types, lane_stop).await },
                ));
            }
        }
        {
            let runtime = self.clone();
            let progress_stop = stop.clone();
            tasks.push(tokio::spawn(async move { runtime._progress_loop(progress_stop).await }));
        }
        {
            let runtime = self.clone();
            let backfill_stop = stop.clone();
            tasks.push(tokio::spawn(async move {
                runtime._playback_backfill_loop(backfill_stop).await
            }));
        }
        {
            let telemetry = self.services.telemetry.clone();
            let telemetry_stop = stop.clone();
            tasks.push(tokio::spawn(async move {
                run_telemetry_loop(telemetry, telemetry_stop).await
            }));
        }
        {
            let runtime = self.clone();
            let sweep_stop = stop.clone();
            tasks.push(tokio::spawn(
                async move { runtime._orphan_sweep_loop(sweep_stop).await },
            ));
        }
        if let Some(people) = self.dispatcher.people.clone() {
            let wake_people = Arc::downgrade(self);
            let wake: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
                if let Some(runtime) = wake_people.upgrade() {
                    runtime._wake_jobs();
                }
            });
            tasks.push(tokio::spawn(crate::people::run_people_loop(
                people,
                self.services.storage_pipeline.backup_jobs.clone(),
                std::path::PathBuf::from(&settings.data_dir),
                settings.app_version.to_string(),
                wake,
                stop.clone(),
            )));
        }

        let result: anyhow::Result<()> = async {
            let mut healthy_after = Some((self._clock)() + HEALTHY_RUN_SECONDS);
            while !stop.is_cancelled() {
                if healthy_after.is_some_and(|at| (self._clock)() >= at) {
                    healthy_after = None;
                    self._set_failure(None).await;
                }
                if self.mode == WorkerMode::Full {
                    match self._process_one(main_types.clone(), None).await {
                        Ok(true) => {
                            self._lane_wake.notify_one();
                            continue;
                        }
                        Ok(false) => {}
                        Err(DispatchError::Cancelled) => break,
                        Err(DispatchError::WorkBudgetExceeded) => continue,
                        Err(DispatchError::Queue(error)) => return Err(error.into()),
                    }
                }
                self._announce_attention(false).await;
                self._flush_notifications();
                tokio::select! {
                    () = stop.cancelled() => {}
                    () = self._wake.notified() => {}
                    () = tokio::time::sleep(Duration::from_secs_f64(IDLE_POLL_SECONDS)) => {}
                }
            }
            Ok(())
        }
        .await;

        stop.cancel();
        for task in tasks {
            let _ = task.await;
        }
        let _ = pipeline_loop.await;
        tokio::join!(stop_sync_loop(sync_task, 10.0), stop_sync_loop(spaces_task, 10.0));
        *self._pipeline_poke.lock().unwrap_or_else(PoisonError::into_inner) = None;
        self._pipeline_expected.store(false, Ordering::SeqCst);
        result
    }

    /// At most every `ANNOUNCE_INTERVAL_SECONDS` (and at the end of bounded runs): notify new Activity items.
    async fn _announce_attention(&self, force: bool) {
        let now = (self._clock)();
        {
            let mut announced_at = self._announced_at.lock().unwrap_or_else(PoisonError::into_inner);
            if !force && now - *announced_at < ANNOUNCE_INTERVAL_SECONDS {
                return;
            }
            *announced_at = now;
        }
        if let Err(error) = self.services.storage_pipeline.activity.announce().await {
            // Notifications are best effort.
            tracing::debug!(target: LOGGER, "Attention announcement skipped: {}", error.code);
        }
    }

    /// Queue playback copies of videos that still need one (`VideoPlaybackService::enqueue_backfill`): now, then
    /// every `PLAYBACK_BACKFILL_SECONDS`. A disabled setting queues nothing.
    async fn _playback_backfill_loop(&self, stop: CancellationToken) {
        let Some(playback) = self.dispatcher.playback.clone() else {
            return;
        };
        while !stop.is_cancelled() {
            match playback.enqueue_backfill(PLAYBACK_BACKFILL_LIMIT).await {
                Ok(0) => {}
                Ok(queued) => {
                    tracing::info!(target: LOGGER, "Queued {} video playback copies", queued);
                    self._wake_jobs();
                }
                Err(error) => tracing::warn!(target: LOGGER, "Playback copy backfill failed: {}", error.code),
            }
            tokio::select! {
                () = stop.cancelled() => {}
                () = tokio::time::sleep(Duration::from_secs_f64(PLAYBACK_BACKFILL_SECONDS)) => {}
            }
        }
    }

    /// Delete local blob files whose content is already in Telegram and that nothing points to: now, then every
    /// `ORPHAN_SWEEP_SECONDS`. Errors are logged by code only (never a path).
    async fn _orphan_sweep_loop(&self, stop: CancellationToken) {
        let sweeper = self.services.storage_pipeline.orphan_sweeper.clone();
        while !stop.is_cancelled() {
            tokio::select! {
                () = stop.cancelled() => break,
                result = sweeper.sweep() => match result {
                    Ok(swept) if swept.files_deleted > 0 => tracing::info!(
                        target: LOGGER,
                        "Removed {} unused local blob files ({} bytes)",
                        swept.files_deleted,
                        swept.bytes_freed
                    ),
                    Ok(_) => {}
                    Err(error) => tracing::warn!(target: LOGGER, "Local blob sweep failed: {}", error.code),
                },
            }
            tokio::select! {
                () = stop.cancelled() => {}
                () = tokio::time::sleep(Duration::from_secs_f64(ORPHAN_SWEEP_SECONDS)) => {}
            }
        }
    }

    /// Keeps the host's transfer notification on the real backup progress while the worker runs.
    async fn _progress_loop(&self, stop: CancellationToken) {
        while !stop.is_cancelled() {
            self._report_progress().await;
            tokio::select! {
                () = stop.cancelled() => {}
                () = tokio::time::sleep(Duration::from_secs_f64(PROGRESS_INTERVAL_SECONDS)) => {}
            }
        }
        self._report_progress().await;
    }

    async fn _report_progress(&self) {
        if let Err(error) = self.services.storage_pipeline.activity.report_progress().await {
            tracing::debug!(target: LOGGER, "Transfer progress skipped: {}", error.code);
        }
    }

    /// Deliver progress the 1 Hz limiter is still holding once its window has closed.
    ///
    /// `NotifierPort` has no `flush`, so the rate-limited adapter flushes on its own timer and this is a no-op.
    fn _flush_notifications(&self) {}

    /// Run eligible jobs (of `kinds`, or all) until `deadline_epoch_ms` or until none is eligible.
    ///
    /// Uploads drain in their own lane beside the other jobs (see [`_split_lanes`]). Each lane keeps waiting while
    /// the other still works (uploads free staging space that lets backup ingestion continue, ingestion queues
    /// uploads), and a job due within `SHORT_WAIT_SECONDS` is waited for instead of ending the run.
    pub async fn run_until(
        self: &Arc<Self>,
        deadline_epoch_ms: i64,
        kinds: Option<&[String]>,
    ) -> anyhow::Result<RunResult> {
        let types = _job_types(kinds)?;
        let (main_types, lane_types) = _split_lanes(types.as_ref());
        let deadline = (self._clock)() + (deadline_epoch_ms as f64 / 1000.0 - (self._wall_clock)()).max(0.0);
        self._await_pipeline_first_tick(deadline).await;
        let mut ran = 0;
        let progress_stop = CancellationToken::new();
        let progress = {
            let runtime = self.clone();
            let stop = progress_stop.clone();
            tokio::spawn(async move { runtime._progress_loop(stop).await })
        };
        let mut reason = StoppedReason::Idle;
        let mut rechecked = false;
        let outcome: anyhow::Result<()> = async {
            loop {
                let (lanes_ran, lanes_reason) = self._run_lanes(main_types.clone(), lane_types.clone(), deadline).await;
                ran += lanes_ran;
                reason = lanes_reason;
                if reason != StoppedReason::Idle {
                    break;
                }
                let backlog = self.backlog(types.clone()).await?;
                if backlog.runnable > 0 {
                    // One lane stopped just before the other queued work for it, or the storage pipeline queued jobs
                    // after both lanes went idle: run them. A pass that still runs nothing ends the run.
                    if lanes_ran > 0 || !rechecked {
                        rechecked = lanes_ran == 0;
                        continue;
                    }
                    break;
                }
                rechecked = false;
                let due = _seconds_until(backlog.next_run_after, (self._wall_clock)());
                match due {
                    Some(due) if due <= SHORT_WAIT_SECONDS && (self._clock)() + due < deadline => {
                        tokio::time::sleep(Duration::from_secs_f64(due.max(0.05))).await;
                    }
                    _ => break,
                }
            }
            Ok(())
        }
        .await;
        progress_stop.cancel();
        let _ = progress.await;
        outcome?;
        self._announce_attention(true).await;
        self._flush_notifications();
        let backlog = self.backlog(types).await?;
        if reason == StoppedReason::Idle && !backlog.deferred.is_empty() && backlog.runnable == 0 {
            reason = StoppedReason::Conditions;
        }
        Ok(RunResult {
            ran,
            remaining: backlog.remaining(),
            next_eligible_at: backlog.next_run_after,
            stopped_reason: reason,
            waiting: backlog
                .deferred
                .iter()
                .map(|(key, value)| (key.as_str().to_owned(), *value))
                .collect(),
        })
    }

    /// The worker loop is about to start ([`run`](Self::run) on another task): bounded runs from now on wait for its
    /// storage pipeline's first tick.
    pub fn expect_pipeline(&self) {
        self._pipeline_expected.store(true, Ordering::SeqCst);
    }

    /// A run started together with the worker (Android starts it for each bounded run) includes the housekeeping
    /// the storage pipeline queues on its first tick (backup scans, trash purge) instead of leaving it to the next run.
    async fn _await_pipeline_first_tick(&self, deadline: f64) {
        if !self._pipeline_expected.load(Ordering::SeqCst) {
            return;
        }
        let mut ticked = self._pipeline_ticked.subscribe();
        let budget = PIPELINE_FIRST_TICK_SECONDS.min((deadline - (self._clock)()).max(0.0));
        let _ = tokio::time::timeout(Duration::from_secs_f64(budget), ticked.wait_for(|done| *done)).await;
    }

    async fn _run_lanes(
        self: &Arc<Self>,
        main_types: Option<HashSet<JobType>>,
        lane_types: HashSet<JobType>,
        deadline: f64,
    ) -> (i64, StoppedReason) {
        let main_done = Arc::new(AtomicBool::new(false));
        let lane_done = Arc::new(AtomicBool::new(false));
        let main_idle = Arc::new(AtomicBool::new(false));
        let lane_idle = Arc::new(AtomicBool::new(false));
        // Wake the lane / the main loop.
        let queued = Arc::new(Notify::new());
        let uploaded = Arc::new(Notify::new());

        let main = async {
            let lane_finished = {
                let (lane_done, lane_idle) = (lane_done.clone(), lane_idle.clone());
                move || lane_done.load(Ordering::SeqCst) || lane_idle.load(Ordering::SeqCst)
            };
            let result = self
                ._drain(
                    main_types,
                    deadline,
                    &lane_finished,
                    None,
                    DrainSignals {
                        after_job: Some(queued.clone()),
                        idle: Some(uploaded.clone()),
                        idle_flag: Some(main_idle.clone()),
                        on_idle: Some(queued.clone()),
                    },
                )
                .await;
            main_done.store(true, Ordering::SeqCst);
            queued.notify_one();
            result
        };
        let lane = async {
            let result = if lane_types.is_empty() {
                (0, StoppedReason::Idle)
            } else {
                let main_finished = {
                    let (main_done, main_idle) = (main_done.clone(), main_idle.clone());
                    move || main_done.load(Ordering::SeqCst) || main_idle.load(Ordering::SeqCst)
                };
                let lock = tokio::sync::Mutex::new(());
                self._drain(
                    Some(lane_types),
                    deadline,
                    &main_finished,
                    Some(&lock),
                    DrainSignals {
                        after_job: Some(uploaded.clone()),
                        idle: Some(queued.clone()),
                        idle_flag: Some(lane_idle.clone()),
                        on_idle: Some(uploaded.clone()),
                    },
                )
                .await
            };
            lane_done.store(true, Ordering::SeqCst);
            uploaded.notify_one();
            result
        };
        let ((main_ran, main_reason), (lane_ran, lane_reason)) = tokio::join!(main, lane);
        let reasons = [main_reason, lane_reason];
        let reason = if reasons.contains(&StoppedReason::Error) {
            StoppedReason::Error
        } else if reasons.contains(&StoppedReason::Deadline) {
            StoppedReason::Deadline
        } else {
            StoppedReason::Idle
        };
        (main_ran + lane_ran, reason)
    }

    /// Process `types` until `deadline`, or until none is eligible and `may_stop()` says nothing more will come.
    ///
    /// `after_job` is notified after each job (the main lane wakes the upload lane); an idle lane waits for `idle`.
    async fn _drain(
        &self,
        types: Option<HashSet<JobType>>,
        deadline: f64,
        may_stop: &(dyn Fn() -> bool + Send + Sync),
        lock: Option<&tokio::sync::Mutex<()>>,
        signals: DrainSignals,
    ) -> (i64, StoppedReason) {
        let mut ran = 0;
        loop {
            if (self._clock)() >= deadline {
                return (ran, StoppedReason::Deadline);
            }
            let processed = work_budget::work_deadline(
                Some(deadline),
                Some(self._clock.clone()),
                self._process_one(types.clone(), lock),
            )
            .await;
            match processed {
                Ok(true) => {
                    ran += 1;
                    if let Some(flag) = &signals.idle_flag {
                        flag.store(false, Ordering::SeqCst);
                    }
                    if let Some(after_job) = &signals.after_job {
                        after_job.notify_one();
                    }
                    continue;
                }
                Ok(false) => {}
                Err(DispatchError::WorkBudgetExceeded) => return (ran, StoppedReason::Deadline),
                Err(DispatchError::Cancelled) => return (ran, StoppedReason::Stopped),
                Err(DispatchError::Queue(error)) => {
                    tracing::error!(target: LOGGER, "Bounded worker run failed: {}", error.code);
                    return (ran, StoppedReason::Error);
                }
            }
            if let Some(flag) = &signals.idle_flag {
                if !flag.swap(true, Ordering::SeqCst) {
                    if let Some(on_idle) = &signals.on_idle {
                        on_idle.notify_one();
                    }
                }
            }
            if may_stop() {
                return (ran, StoppedReason::Idle);
            }
            match &signals.idle {
                None => tokio::time::sleep(Duration::from_secs_f64(LANE_IDLE_SECONDS)).await,
                Some(idle) => {
                    let _ = tokio::time::timeout(Duration::from_secs_f64(LANE_IDLE_SECONDS), idle.notified()).await;
                }
            }
        }
    }

    /// `full` mode: uploads and model downloads (network bound) each run in a lane of their own while the main loop
    /// hashes, encrypts, transcodes and indexes.
    async fn _upload_lane(&self, types: HashSet<JobType>, stop: CancellationToken) {
        let lock = tokio::sync::Mutex::new(());
        while !stop.is_cancelled() {
            match self._process_one(Some(types.clone()), Some(&lock)).await {
                Ok(true) => {
                    // More may be queued: wake a sibling lane rather than leave it to its idle poll.
                    self._lane_wake.notify_one();
                    continue;
                }
                Ok(false) => {}
                Err(DispatchError::Cancelled) => break,
                Err(error) => tracing::error!(target: LOGGER, "Upload lane step failed: {}", error),
            }
            tokio::select! {
                () = stop.cancelled() => {}
                () = self._lane_wake.notified() => {}
                () = tokio::time::sleep(Duration::from_secs_f64(IDLE_POLL_SECONDS)) => {}
            }
        }
    }

    pub async fn backlog(&self, types: Option<HashSet<JobType>>) -> Result<JobBacklog, DomainError> {
        self.dispatcher
            .jobs
            .backlog(ClaimOptions {
                types,
                deferral: Some(self._eligibility.current()),
            })
            .await
    }

    async fn _process_one(
        &self,
        types: Option<HashSet<JobType>>,
        lock: Option<&tokio::sync::Mutex<()>>,
    ) -> Result<bool, DispatchError> {
        let _guard = lock.unwrap_or(&self._job_lock).lock().await;
        // `POST /api/work/pause`: only sync and downloads keep being claimed (read each time, so the API's change
        // applies at the next job boundary and survives restarts).
        let types = match claimable_types(types.as_ref(), self._paused().await) {
            Some(allowed) if allowed.is_empty() => return Ok(false),
            allowed => allowed,
        };
        self.dispatcher
            .process_one(ProcessOptions {
                types,
                deferral: Some(self._eligibility.current()),
                cancel: Some(self._cancel_jobs.clone()),
            })
            .await
    }

    async fn _paused(&self) -> bool {
        let paused = match self._pause.paused().await {
            Ok(paused) => paused,
            Err(error) => {
                // An unreadable flag (a busy catalog) keeps the last known answer rather than flapping.
                tracing::debug!(target: LOGGER, "Work pause state unreadable: {}", error.code);
                return self._last_paused.load(Ordering::SeqCst);
            }
        };
        self._last_paused.store(paused, Ordering::SeqCst);
        paused
    }

    /// Hand the running jobs back to the queue now (they are released, not failed).
    pub fn cancel_running_jobs(&self) {
        self._cancel_jobs.cancel();
    }
}

/// The events `_drain` handles.
struct DrainSignals {
    after_job: Option<Arc<Notify>>,
    idle: Option<Arc<Notify>>,
    idle_flag: Option<Arc<AtomicBool>>,
    on_idle: Option<Arc<Notify>>,
}

/// A running worker started by [`WorkerRuntime::start`] (or `main_module::spawn_worker`).
pub struct WorkerHandle {
    pub(crate) runtime: Arc<WorkerRuntime>,
    pub(crate) stop: CancellationToken,
    pub(crate) task: Option<JoinHandle<anyhow::Result<()>>>,
}

impl WorkerHandle {
    pub fn runtime(&self) -> &Arc<WorkerRuntime> {
        &self.runtime
    }

    /// The token that stops the worker; cancelling it is what `shutdown` does first.
    pub fn stop_token(&self) -> CancellationToken {
        self.stop.clone()
    }

    pub fn wake(&self) {
        self.runtime.wake();
    }

    pub fn is_finished(&self) -> bool {
        self.task.as_ref().is_none_or(JoinHandle::is_finished)
    }

    /// Ordered shutdown: stop the loops (the running job finishes), wait up to `SHUTDOWN_GRACE_SECONDS`, then hand
    /// the running jobs back to the queue and wait for the loops to exit.
    pub async fn shutdown(mut self) -> anyhow::Result<()> {
        self.stop.cancel();
        let Some(mut task) = self.task.take() else {
            return Ok(());
        };
        match tokio::time::timeout(Duration::from_secs_f64(SHUTDOWN_GRACE_SECONDS), &mut task).await {
            Ok(joined) => joined?,
            Err(_) => {
                tracing::info!(target: LOGGER, "Worker still busy at shutdown: releasing the running jobs");
                self.runtime.cancel_running_jobs();
                task.await?
            }
        }
    }

    /// Wait for the worker to end on its own (standalone mode: it ends when the stop token is cancelled).
    pub async fn join(mut self) -> anyhow::Result<()> {
        match self.task.take() {
            Some(task) => task.await?,
            None => Ok(()),
        }
    }
}

impl Drop for WorkerHandle {
    fn drop(&mut self) {
        // A dropped handle stops the loops; the tasks wind down on their own.
        if self.task.is_some() {
            self.stop.cancel();
        }
    }
}

pub trait LowBatteryPort: Send + Sync {
    fn low_battery(&self) -> bool;
}

impl LowBatteryPort for PowerStateFile {
    fn low_battery(&self) -> bool {
        PowerStateFile::low_battery(self)
    }
}

/// The host's deferral plus the desktop power state: while `low_battery`, OCR and embedding jobs (the `indexing`
/// class) and video playback copies (`transcode`) wait with reason `battery`. Uploads, thumbnails and the rest keep
/// running.
/// Job classes held back while the desktop battery is low.
pub const BATTERY_DEFERRED_CLASSES: &[JobClass] = &[JobClass::Indexing, JobClass::Transcode];

pub struct PowerAwareEligibility {
    _inner: Arc<dyn JobEligibilitySource>,
    _power: Arc<dyn LowBatteryPort>,
}

impl PowerAwareEligibility {
    pub fn new(inner: Arc<dyn JobEligibilitySource>, power: Arc<dyn LowBatteryPort>) -> Self {
        Self {
            _inner: inner,
            _power: power,
        }
    }
}

impl JobEligibilitySource for PowerAwareEligibility {
    fn current(&self) -> JobDeferral {
        let base = self._inner.current();
        // An unreadable power state means "on AC" (the adapter reports `false` then).
        if !self._power.low_battery() {
            return base;
        }
        let mut reasons = base.reasons.clone();
        for class in BATTERY_DEFERRED_CLASSES {
            // A reason the host already gave wins.
            reasons.entry(*class).or_insert(WaitReason::Battery);
        }
        JobDeferral {
            reasons,
            wifi_override_before: base.wifi_override_before,
        }
    }

    fn conditions(&self) -> DeviceConditions {
        self._inner.conditions()
    }
}

/// Wrap the eligibility when the desktop host publishes its power state (`BENTO_POWER_STATE_FILE`).
pub fn with_power_state(
    eligibility: Arc<dyn JobEligibilitySource>,
    environ: Option<&HashMap<String, String>>,
) -> Arc<dyn JobEligibilitySource> {
    match power_state_from_environment(environ) {
        None => eligibility,
        Some(power) => Arc::new(PowerAwareEligibility::new(eligibility, Arc::new(power))),
    }
}

/// (main lane, upload lane) job types for a run limited to `types` (`None`: all).
///
/// Uploads are network bound and take one Telegram transfer slot; everything else (hashing, encryption, thumbnails,
/// OCR, embeddings) stays one at a time, so CPU use is unchanged (worker concurrency 1).
pub fn _split_lanes(types: Option<&HashSet<JobType>>) -> (Option<HashSet<JobType>>, HashSet<JobType>) {
    let upload: HashSet<JobType> = UPLOAD_LANE_TYPES.iter().copied().collect();
    match types {
        None => (
            Some(
                JobType::ALL
                    .iter()
                    .copied()
                    .filter(|kind| !upload.contains(kind))
                    .collect(),
            ),
            upload,
        ),
        Some(types) => (
            Some(types.difference(&upload).copied().collect()),
            types.intersection(&upload).copied().collect(),
        ),
    }
}

/// Upload lanes of the `full` worker loop: one per upload slot of the transfer limiter (1 to 4).
pub fn upload_lanes(parallel_transfers: i64) -> usize {
    parallel_transfers.clamp(1, 4) as usize
}

/// The `full` worker loop's lanes: (main, uploads, model downloads).
pub fn _full_mode_lanes() -> (Option<HashSet<JobType>>, HashSet<JobType>, HashSet<JobType>) {
    let (main, uploads) = _split_lanes(None);
    let models: HashSet<JobType> = MODEL_LANE_TYPES.iter().copied().collect();
    let main = main.map(|types| types.difference(&models).copied().collect());
    (main, uploads, models)
}

pub fn _job_types(kinds: Option<&[String]>) -> anyhow::Result<Option<HashSet<JobType>>> {
    let Some(kinds) = kinds else { return Ok(None) };
    let mut types = HashSet::new();
    for kind in kinds {
        let parsed = JobType::from_str(kind).map_err(|_| anyhow::anyhow!("Unknown job kind: '{kind}'"))?;
        types.insert(parsed);
    }
    Ok(Some(types))
}

pub fn _seconds_until(when: Option<DateTime<Utc>>, now_epoch: f64) -> Option<f64> {
    when.map(|moment| moment.timestamp_micros() as f64 / 1_000_000.0 - now_epoch)
}

/// The error's type name for the failure marker (never the message).
fn error_class(error: &anyhow::Error) -> String {
    match error.downcast_ref::<DomainError>() {
        Some(domain) => domain.code.clone(),
        None => "Error".to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;
    use std::sync::atomic::AtomicBool;

    #[test]
    fn worker_modes_parse() {
        assert_eq!("full".parse::<WorkerMode>(), Ok(WorkerMode::Full));
        assert_eq!("drain".parse::<WorkerMode>(), Ok(WorkerMode::Drain));
        assert_eq!(
            "turbo".parse::<WorkerMode>(),
            Err("Unknown worker mode: turbo".to_owned())
        );
    }

    #[test]
    fn uploads_get_their_own_lane() {
        let (main, lane) = _split_lanes(None);
        let main = main.expect("all but uploads");
        assert!(!main.contains(&JobType::RemoteUpload));
        assert_eq!(main.len(), JobType::ALL.len() - 1);
        assert_eq!(lane, HashSet::from([JobType::RemoteUpload]));

        let only = HashSet::from([JobType::Ocr, JobType::RemoteUpload]);
        let (main, lane) = _split_lanes(Some(&only));
        assert_eq!(main, Some(HashSet::from([JobType::Ocr])));
        assert_eq!(lane, HashSet::from([JobType::RemoteUpload]));

        let (_, lane) = _split_lanes(Some(&HashSet::from([JobType::Thumbnail])));
        assert!(lane.is_empty());
    }

    #[test]
    fn model_downloads_get_their_own_lane_in_full_mode() {
        let (main, uploads, models) = _full_mode_lanes();
        let main = main.expect("all but uploads and model downloads");
        assert!(!main.contains(&JobType::ModelDownload));
        assert!(!main.contains(&JobType::RemoteUpload));
        assert!(main.contains(&JobType::VideoPlayback));
        assert_eq!(main.len(), JobType::ALL.len() - 2);
        assert_eq!(uploads, HashSet::from([JobType::RemoteUpload]));
        assert_eq!(models, HashSet::from([JobType::ModelDownload]));
        // Bounded runs keep model downloads in their main lane.
        let (bounded, _) = _split_lanes(None);
        assert!(bounded.expect("main").contains(&JobType::ModelDownload));
    }

    #[test]
    fn upload_lanes_follow_the_transfer_slots() {
        assert_eq!(upload_lanes(0), 1);
        assert_eq!(upload_lanes(1), 1);
        assert_eq!(upload_lanes(3), 3);
        assert_eq!(upload_lanes(9), 4);
    }

    #[test]
    fn job_kinds_are_validated() {
        assert_eq!(_job_types(None).expect("all"), None);
        let kinds = vec!["ocr".to_owned(), "remote_upload".to_owned()];
        assert_eq!(
            _job_types(Some(&kinds)).expect("valid"),
            Some(HashSet::from([JobType::Ocr, JobType::RemoteUpload]))
        );
        let bad = vec!["nope".to_owned()];
        assert!(
            _job_types(Some(&bad))
                .unwrap_err()
                .to_string()
                .starts_with("Unknown job kind")
        );
    }

    #[test]
    fn seconds_until_measures_from_the_wall_clock() {
        let at = Utc.with_ymd_and_hms(2026, 12, 8, 0, 0, 10).unwrap();
        let now = Utc.with_ymd_and_hms(2026, 12, 8, 0, 0, 0).unwrap().timestamp() as f64;
        assert_eq!(_seconds_until(Some(at), now), Some(10.0));
        assert_eq!(_seconds_until(None, now), None);
    }

    #[test]
    fn run_result_serializes_to_its_wire_shape() {
        let result = RunResult {
            ran: 2,
            remaining: 3,
            next_eligible_at: Some(Utc.timestamp_millis_opt(1_765_000_000_123).unwrap()),
            stopped_reason: StoppedReason::Conditions,
            waiting: BTreeMap::from([("battery".to_owned(), 3)]),
        };
        assert_eq!(
            result.as_dict(),
            json!({
                "ran": 2,
                "remaining": 3,
                "next_eligible_at": 1_765_000_000_123_i64,
                "stopped_reason": "conditions",
                "waiting": {"battery": 3},
            })
        );
        let idle = RunResult {
            next_eligible_at: None,
            stopped_reason: StoppedReason::Idle,
            ..result
        };
        assert_eq!(idle.as_dict()["next_eligible_at"], Value::Null);
    }

    struct Fixed(JobDeferral);

    impl JobEligibilitySource for Fixed {
        fn current(&self) -> JobDeferral {
            self.0.clone()
        }

        fn conditions(&self) -> DeviceConditions {
            DeviceConditions::default()
        }
    }

    struct Battery(AtomicBool);

    impl LowBatteryPort for Battery {
        fn low_battery(&self) -> bool {
            self.0.load(Ordering::SeqCst)
        }
    }

    #[test]
    fn low_battery_defers_indexing_and_transcoding_only() {
        let base = JobDeferral {
            reasons: Default::default(),
            wifi_override_before: None,
        };
        let battery = Arc::new(Battery(AtomicBool::new(false)));
        let eligibility = PowerAwareEligibility::new(Arc::new(Fixed(base.clone())), battery.clone());
        assert_eq!(eligibility.current(), base);

        battery.0.store(true, Ordering::SeqCst);
        let deferred = eligibility.current();
        assert_eq!(deferred.reasons.get(&JobClass::Indexing), Some(&WaitReason::Battery));
        assert_eq!(deferred.reasons.get(&JobClass::Transcode), Some(&WaitReason::Battery));
        assert_eq!(deferred.reasons.len(), 2);

        // A reason the host already gave wins.
        let mut offline = base;
        offline.reasons.insert(JobClass::Indexing, WaitReason::Offline);
        offline.reasons.insert(JobClass::Transcode, WaitReason::Charging);
        let host = PowerAwareEligibility::new(Arc::new(Fixed(offline.clone())), battery);
        assert_eq!(host.current(), offline);
    }

    #[test]
    fn no_power_state_file_keeps_the_eligibility() {
        let base = JobDeferral {
            reasons: Default::default(),
            wifi_override_before: None,
        };
        let inner: Arc<dyn JobEligibilitySource> = Arc::new(Fixed(base.clone()));
        let wrapped = with_power_state(inner, Some(&HashMap::new()));
        assert_eq!(wrapped.current(), base);
    }
}

#[cfg(test)]
#[path = "runtime_power_tests.rs"]
mod power_tests;

/// First statistics delivery a minute after start (so an update reports at once), then every ten minutes.
const TELEMETRY_FIRST_TICK: Duration = Duration::from_secs(60);
const TELEMETRY_INTERVAL: Duration = Duration::from_secs(600);

async fn run_telemetry_loop(telemetry: Arc<bento_application::telemetry::TelemetryService>, stop: CancellationToken) {
    let mut wait = TELEMETRY_FIRST_TICK;
    loop {
        tokio::select! {
            () = stop.cancelled() => return,
            () = tokio::time::sleep(wait) => {}
        }
        telemetry.tick().await;
        wait = TELEMETRY_INTERVAL;
    }
}
