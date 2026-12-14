//! Bounded worker runs (Android background work): the upload lane, device-condition deferral in SQL, deadlines.
//!

use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use bento_adapters::jobs::sqlite_queue::SQLiteJobQueue;
use bento_application::work_budget::check_safe_boundary;
use bento_domain::device::{DeviceConditions, DevicePolicy, JobClass, WaitReason, job_deferral};
use bento_domain::errors::DomainError;
use bento_domain::jobs::{Job, JobStatus, JobType};
use bento_infrastructure::db::migrate::run_migrations;
use bento_infrastructure::mtproto::wiring::try_session_factory;
use bento_infrastructure::services::Services;
use bento_infrastructure::settings::Settings;
use bento_ports::jobs::{ClaimOptions, EnqueueOptions, JobBacklog, JobQueuePort, SelectiveJobQueuePort};
use bento_ports::repositories::ClockPort;
use bento_worker::dispatch::{MediaJobHandler, WorkerDispatcher, WorkerJobQueue};
use bento_worker::runtime::{SecondsClock, StoppedReason, WorkerMode, WorkerRuntime, WorkerRuntimeOptions};
use chrono::{DateTime, TimeDelta, TimeZone, Utc};
use serde_json::{Map, Value, json};
use std::sync::Mutex;

fn now() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 3, 1, 12, 0, 0).unwrap()
}

struct Clock(Mutex<DateTime<Utc>>);

impl Clock {
    fn new() -> Arc<Self> {
        Arc::new(Self(Mutex::new(now())))
    }

    fn set(&self, at: DateTime<Utc>) {
        *self.0.lock().unwrap() = at;
    }
}

impl ClockPort for Clock {
    fn now(&self) -> DateTime<Utc> {
        *self.0.lock().unwrap()
    }
}

/// A migrated local data dir and its services.
fn services(dir: &std::path::Path) -> Arc<Services> {
    let settings = Settings {
        data_dir: dir.join("data").to_string_lossy().into_owned(),
        storage_backend: "local".to_owned(),
        ..Settings::default()
    };
    run_migrations(&settings).unwrap();
    Services::shared(settings).unwrap()
}

fn job(id: &str, type_: JobType) -> Job {
    Job::new(id, type_, JobStatus::Running, 0, Map::new(), 0, 3, now(), now()).unwrap()
}

fn object(value: Value) -> Map<String, Value> {
    value.as_object().cloned().unwrap_or_default()
}

// Upload lane ---------------------------------------------------------------------------------------------------

/// Main-lane jobs each queue one upload once they finish (as backup ingestion does); every job takes 50 ms.
/// With `cap`, ingestion only runs while fewer than `cap` uploads wait (the staging budget).
struct LaneQueue {
    state: Mutex<LaneState>,
    cap: Option<i64>,
    started: Instant,
}

#[derive(Default)]
struct LaneState {
    main_left: i64,
    uploads_left: i64,
    next_id: i64,
    log: Vec<(&'static str, f64, f64)>,
}

impl LaneQueue {
    fn new(main_jobs: i64, cap: Option<i64>) -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(LaneState {
                main_left: main_jobs,
                ..LaneState::default()
            }),
            cap,
            started: Instant::now(),
        })
    }

    fn elapsed(&self) -> f64 {
        self.started.elapsed().as_secs_f64()
    }
}

#[async_trait]
impl WorkerJobQueue for LaneQueue {
    async fn claim_next(&self, _worker_id: &str, options: ClaimOptions) -> Result<Option<Job>, DomainError> {
        let upload = options
            .types
            .as_ref()
            .is_some_and(|types| types.contains(&JobType::RemoteUpload));
        let id = {
            let mut state = self.state.lock().unwrap();
            if upload {
                if state.uploads_left == 0 {
                    return Ok(None);
                }
                state.uploads_left -= 1;
            } else {
                if state.main_left == 0 || self.cap.is_some_and(|cap| state.uploads_left >= cap) {
                    return Ok(None);
                }
                state.main_left -= 1;
            }
            state.next_id += 1;
            format!("job_{}", state.next_id)
        };
        if upload {
            // The upload's network time; its handler then fails fast (no storage pipeline in this dispatcher).
            let started = self.elapsed();
            tokio::time::sleep(Duration::from_millis(50)).await;
            self.state.lock().unwrap().log.push(("upload", started, self.elapsed()));
            return Ok(Some(job(&id, JobType::RemoteUpload)));
        }
        let mut ingest = job(&id, JobType::Thumbnail);
        ingest.asset_id = Some(format!("asset_{id}"));
        Ok(Some(ingest))
    }

    async fn save(&self, _job: &Job) -> Result<(), DomainError> {
        Ok(())
    }

    async fn release_abandoned(&self, _worker_id: &str) -> Result<Vec<Job>, DomainError> {
        Ok(Vec::new())
    }
}

/// The ingestion of a main-lane job: 50 ms, then one upload is queued.
struct Ingest(Arc<LaneQueue>);

#[async_trait]
impl MediaJobHandler for Ingest {
    async fn process_asset_media(&self, _asset_id: &str) -> anyhow::Result<()> {
        let started = self.0.elapsed();
        tokio::time::sleep(Duration::from_millis(50)).await;
        let mut state = self.0.state.lock().unwrap();
        state.uploads_left += 1;
        let ended = self.0.elapsed();
        state.log.push(("ingest", started, ended));
        Ok(())
    }
}

fn lane_runtime(dir: &std::path::Path, queue: &Arc<LaneQueue>) -> Arc<WorkerRuntime> {
    let dispatcher = WorkerDispatcher::new(queue.clone(), Arc::new(Ingest(queue.clone())), Clock::new(), "w");
    Arc::new(
        WorkerRuntime::new(
            services(dir),
            WorkerMode::Drain,
            WorkerRuntimeOptions {
                dispatcher: Some(Arc::new(dispatcher)),
                ..WorkerRuntimeOptions::default()
            },
        )
        .unwrap(),
    )
}

fn in_30_seconds() -> i64 {
    Utc::now().timestamp_millis() + 30_000
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn uploads_overlap_ingestion_and_late_uploads_still_drain() {
    let dir = tempfile::tempdir().unwrap();
    let queue = LaneQueue::new(4, None);
    let runtime = lane_runtime(dir.path(), &queue);
    let started = Instant::now();
    let result = runtime.run_until(in_30_seconds(), None).await.unwrap();
    let elapsed = started.elapsed().as_secs_f64();

    assert_eq!((result.ran, result.stopped_reason), (8, StoppedReason::Idle));
    let state = queue.state.lock().unwrap();
    let uploads: Vec<(f64, f64)> = state
        .log
        .iter()
        .filter(|(kind, ..)| *kind == "upload")
        .map(|(_, start, end)| (*start, *end))
        .collect();
    let ingests: Vec<(f64, f64)> = state
        .log
        .iter()
        .filter(|(kind, ..)| *kind == "ingest")
        .map(|(_, start, end)| (*start, *end))
        .collect();
    assert_eq!(uploads.len(), 4, "the last one was queued by the last ingest");
    assert!(
        uploads.iter().any(|(u_start, u_end)| ingests
            .iter()
            .any(|(i_start, i_end)| u_start < i_end && i_start < u_end)),
        "uploads run while the next file is ingested"
    );
    assert!(elapsed < 0.05 * 8.0, "serial would take 8 x 50 ms; took {elapsed}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_run_limited_to_other_kinds_has_no_upload_lane() {
    let dir = tempfile::tempdir().unwrap();
    let queue = LaneQueue::new(2, None);
    let runtime = lane_runtime(dir.path(), &queue);
    let result = runtime
        .run_until(in_30_seconds(), Some(&["thumbnail".to_owned()]))
        .await
        .unwrap();
    assert_eq!(result.ran, 2);
    assert_eq!(queue.state.lock().unwrap().uploads_left, 2);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ingestion_waits_for_uploads_to_free_staging_instead_of_ending_the_run() {
    let dir = tempfile::tempdir().unwrap();
    let queue = LaneQueue::new(6, Some(2));
    let runtime = lane_runtime(dir.path(), &queue);
    let result = runtime.run_until(in_30_seconds(), None).await.unwrap();
    assert_eq!((result.ran, result.stopped_reason), (12, StoppedReason::Idle));
    let state = queue.state.lock().unwrap();
    assert_eq!((state.main_left, state.uploads_left), (0, 0));
}

/// Jobs another task queues right after both lanes went idle (the storage pipeline does this): they appear at the
/// next backlog check. `stuck` jobs are counted as runnable but never claimed.
#[derive(Default)]
struct LateQueue {
    late: Mutex<i64>,
    visible: Mutex<i64>,
    stuck: i64,
    backlog_calls: Mutex<i64>,
}

#[async_trait]
impl WorkerJobQueue for LateQueue {
    async fn claim_next(&self, _worker_id: &str, _options: ClaimOptions) -> Result<Option<Job>, DomainError> {
        let mut visible = self.visible.lock().unwrap();
        if *visible == 0 {
            return Ok(None);
        }
        *visible -= 1;
        let mut late = job("late", JobType::Thumbnail);
        late.asset_id = Some("asset_late".to_owned());
        Ok(Some(late))
    }

    async fn save(&self, _job: &Job) -> Result<(), DomainError> {
        Ok(())
    }

    async fn release_abandoned(&self, _worker_id: &str) -> Result<Vec<Job>, DomainError> {
        Ok(Vec::new())
    }

    async fn backlog(&self, _options: ClaimOptions) -> Result<JobBacklog, DomainError> {
        *self.backlog_calls.lock().unwrap() += 1;
        let queued = std::mem::take(&mut *self.late.lock().unwrap());
        let mut visible = self.visible.lock().unwrap();
        *visible += queued;
        Ok(JobBacklog {
            runnable: *visible + self.stuck,
            ..JobBacklog::default()
        })
    }
}

struct NoopIngest;

#[async_trait]
impl MediaJobHandler for NoopIngest {
    async fn process_asset_media(&self, _asset_id: &str) -> anyhow::Result<()> {
        Ok(())
    }
}

fn late_runtime(dir: &std::path::Path, queue: Arc<LateQueue>) -> Arc<WorkerRuntime> {
    let dispatcher = WorkerDispatcher::new(queue, Arc::new(NoopIngest), Clock::new(), "w");
    Arc::new(
        WorkerRuntime::new(
            services(dir),
            WorkerMode::Drain,
            WorkerRuntimeOptions {
                dispatcher: Some(Arc::new(dispatcher)),
                ..WorkerRuntimeOptions::default()
            },
        )
        .unwrap(),
    )
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn jobs_queued_after_the_lanes_went_idle_still_run() {
    let dir = tempfile::tempdir().unwrap();
    let queue = Arc::new(LateQueue {
        late: Mutex::new(2),
        ..LateQueue::default()
    });
    let result = late_runtime(dir.path(), queue)
        .run_until(in_30_seconds(), None)
        .await
        .unwrap();
    assert_eq!((result.ran, result.remaining), (2, 0), "{result:?}");
    assert_eq!(result.stopped_reason, StoppedReason::Idle);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn runnable_jobs_no_pass_can_claim_end_the_run_instead_of_spinning() {
    let dir = tempfile::tempdir().unwrap();
    let queue = Arc::new(LateQueue {
        stuck: 1,
        ..LateQueue::default()
    });
    let result = late_runtime(dir.path(), queue.clone())
        .run_until(in_30_seconds(), None)
        .await
        .unwrap();
    assert_eq!((result.ran, result.remaining), (0, 1), "{result:?}");
    assert!(
        *queue.backlog_calls.lock().unwrap() <= 4,
        "one recheck, then the run ends"
    );
}
// Deferral in SQL and deadlines --------------------------------------------------------------------------------

fn sqlite_queue(dir: &std::path::Path, clock: Arc<Clock>) -> Arc<SQLiteJobQueue> {
    Arc::new(SQLiteJobQueue::new(database(dir), clock))
}

fn database(dir: &std::path::Path) -> bento_adapters::db::engine::Database {
    let services = services(dir);
    try_session_factory(&services.settings).unwrap()
}

fn insert_asset(dir: &std::path::Path, id: &str, kind: &str, filename: &str, mime: &str) {
    database(dir)
        .with_conn(|conn| {
            conn.execute(
                "INSERT INTO assets (id, kind, mode, filename, original_filename, mime_type, size_bytes, sha256, \
                 processing_state, favorite, created_at, updated_at, placement, rotation, space_id) \
                 VALUES (?1, ?2, 'photo', ?3, ?3, ?4, 1, ?1, 'ready', 0, '2026-03-01 12:00:00.000000', \
                 '2026-03-01 12:00:00.000000', 'auto', 0, 'personal')",
                [id, kind, filename, mime],
            )?;
            Ok(())
        })
        .unwrap();
}

async fn enqueue(queue: &SQLiteJobQueue, type_: JobType, priority: i64, payload: Value, asset: Option<&str>) -> Job {
    queue
        .enqueue(
            type_,
            priority,
            object(payload),
            EnqueueOptions {
                asset_id: asset.map(str::to_owned),
                ..EnqueueOptions::default()
            },
        )
        .await
        .unwrap()
}

fn metered() -> DeviceConditions {
    DeviceConditions {
        metered: true,
        unmetered: false,
        charging: false,
        battery_pct: 70,
        ..DeviceConditions::default()
    }
}

#[tokio::test]
async fn queue_skips_deferred_classes_and_counts_them_by_reason() {
    let dir = tempfile::tempdir().unwrap();
    let clock = Clock::new();
    let queue = sqlite_queue(dir.path(), clock.clone());
    insert_asset(dir.path(), "asset_photo", "image", "a.jpg", "image/jpeg");
    insert_asset(dir.path(), "asset_video", "video", "v.mp4", "video/mp4");
    let photo = enqueue(
        &queue,
        JobType::RemoteUpload,
        10,
        json!({"kind": "original"}),
        Some("asset_photo"),
    )
    .await;
    let video = enqueue(
        &queue,
        JobType::RemoteUpload,
        10,
        json!({"kind": "original"}),
        Some("asset_video"),
    )
    .await;
    let thumb = enqueue(
        &queue,
        JobType::RemoteUpload,
        11,
        json!({"kind": "thumbnail"}),
        Some("asset_photo"),
    )
    .await;
    enqueue(&queue, JobType::Ocr, 3, json!({}), Some("asset_photo")).await;
    let scan = enqueue(&queue, JobType::BackupScan, 5, json!({}), None).await;

    let deferral = job_deferral(
        &metered(),
        &DevicePolicy {
            wifi_only: true,
            ocr_requires_charging: true,
            ..DevicePolicy::default()
        },
        None,
    );
    assert_eq!(
        deferral.reasons,
        BTreeMap::from([
            (JobClass::OriginalUpload, WaitReason::Wifi),
            (JobClass::VideoUpload, WaitReason::Wifi),
            (JobClass::Indexing, WaitReason::Charging),
            (JobClass::Transcode, WaitReason::Charging),
        ])
    );
    let deferred = ClaimOptions {
        types: None,
        deferral: Some(deferral),
    };
    let backlog = SelectiveJobQueuePort::backlog(queue.as_ref(), deferred.clone())
        .await
        .unwrap();
    assert_eq!(backlog.deferred.get(&WaitReason::Wifi), Some(&2));
    assert_eq!(backlog.deferred.get(&WaitReason::Charging), Some(&1));
    assert_eq!(backlog.deferred.len(), 2);
    assert_eq!((backlog.runnable, backlog.remaining()), (2, 5));

    let mut claimed = Vec::new();
    while let Some(job) = JobQueuePort::claim_next(queue.as_ref(), "w", deferred.clone())
        .await
        .unwrap()
    {
        claimed.push(job.id);
    }
    assert_eq!(claimed, vec![scan.id.clone(), thumb.id.clone()]);

    // `kinds` filter.
    let ocr_only = ClaimOptions {
        types: Some(HashSet::from([JobType::Ocr])),
        deferral: None,
    };
    assert!(
        JobQueuePort::claim_next(queue.as_ref(), "w", ocr_only)
            .await
            .unwrap()
            .is_some()
    );

    // Run-now: uploads queued before the override ignore the Wi-Fi rule; newer ones keep waiting.
    clock.set(now() + TimeDelta::minutes(5));
    let later = enqueue(
        &queue,
        JobType::RemoteUpload,
        10,
        json!({"kind": "original"}),
        Some("asset_photo"),
    )
    .await;
    let overridden = ClaimOptions {
        types: None,
        deferral: Some(job_deferral(
            &metered(),
            &DevicePolicy {
                wifi_only: true,
                ..DevicePolicy::default()
            },
            Some(now() + TimeDelta::minutes(1)),
        )),
    };
    let mut released = HashSet::new();
    for _ in 0..2 {
        let job = JobQueuePort::claim_next(queue.as_ref(), "w", overridden.clone())
            .await
            .unwrap()
            .unwrap();
        released.insert(job.id);
    }
    assert_eq!(released, HashSet::from([photo.id, video.id]));
    assert!(
        JobQueuePort::claim_next(queue.as_ref(), "w", overridden.clone())
            .await
            .unwrap()
            .is_none()
    );
    let backlog = SelectiveJobQueuePort::backlog(queue.as_ref(), overridden)
        .await
        .unwrap();
    assert_eq!(backlog.deferred.len(), 1);
    assert_eq!(backlog.deferred.get(&WaitReason::Wifi), Some(&1));
    let stored = JobQueuePort::get(queue.as_ref(), &later.id).await.unwrap().unwrap();
    assert_eq!(stored.status, JobStatus::Queued);
}

/// Thumbnail handler that advances the shared clock by `step` seconds, optionally checking the safe boundary.
struct SteppingMedia {
    clock: Arc<Mutex<f64>>,
    step: f64,
    boundary_inside: bool,
    handled: Mutex<Vec<String>>,
}

#[async_trait]
impl MediaJobHandler for SteppingMedia {
    async fn process_asset_media(&self, asset_id: &str) -> anyhow::Result<()> {
        self.handled.lock().unwrap().push(asset_id.to_owned());
        *self.clock.lock().unwrap() += self.step;
        if self.boundary_inside {
            check_safe_boundary()?;
        }
        Ok(())
    }
}

fn stepping_runtime(
    dir: &std::path::Path,
    queue: Arc<SQLiteJobQueue>,
    media: Arc<SteppingMedia>,
) -> Arc<WorkerRuntime> {
    let seconds: SecondsClock = {
        let clock = media.clock.clone();
        Arc::new(move || *clock.lock().unwrap())
    };
    let dispatcher = WorkerDispatcher::new(queue, media, Clock::new(), "w");
    Arc::new(
        WorkerRuntime::new(
            services(dir),
            WorkerMode::Drain,
            WorkerRuntimeOptions {
                dispatcher: Some(Arc::new(dispatcher)),
                clock: Some(seconds.clone()),
                wall_clock: Some(seconds),
                ..WorkerRuntimeOptions::default()
            },
        )
        .unwrap(),
    )
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn run_until_stops_at_the_deadline_between_jobs_and_reports_the_backlog() {
    let dir = tempfile::tempdir().unwrap();
    let queue = sqlite_queue(dir.path(), Clock::new());
    for index in 0..5 {
        enqueue(
            &queue,
            JobType::Thumbnail,
            1,
            json!({"asset_id": format!("asset_{index}")}),
            None,
        )
        .await;
    }
    enqueue(&queue, JobType::Ocr, 0, json!({"asset_id": "asset_ocr"}), None).await;
    let media = Arc::new(SteppingMedia {
        clock: Arc::new(Mutex::new(1000.0)),
        step: 4.0,
        boundary_inside: false,
        handled: Mutex::default(),
    });
    let runtime = stepping_runtime(dir.path(), queue, media.clone());
    let kinds = ["thumbnail".to_owned()];

    let deadline = ((*media.clock.lock().unwrap() + 10.0) * 1000.0) as i64;
    let result = runtime.run_until(deadline, Some(&kinds)).await.unwrap();
    assert_eq!(result.stopped_reason, StoppedReason::Deadline);
    // 4 s each, 10 s budget: stops between jobs.
    assert_eq!((result.ran, media.handled.lock().unwrap().len()), (3, 3));
    assert_eq!(result.remaining, 2, "thumbnails left; the OCR job is outside `kinds`");

    let deadline = ((*media.clock.lock().unwrap() + 60.0) * 1000.0) as i64;
    let result = runtime.run_until(deadline, Some(&kinds)).await.unwrap();
    assert_eq!((result.stopped_reason, result.ran), (StoppedReason::Idle, 2));
    assert_eq!(result.as_dict()["next_eligible_at"], Value::Null);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_job_stopped_at_a_safe_boundary_is_requeued_without_an_attempt() {
    let dir = tempfile::tempdir().unwrap();
    let queue = sqlite_queue(dir.path(), Clock::new());
    let job = enqueue(&queue, JobType::Thumbnail, 1, json!({"asset_id": "asset_1"}), None).await;
    let media = Arc::new(SteppingMedia {
        clock: Arc::new(Mutex::new(0.0)),
        step: 30.0,
        boundary_inside: true,
        handled: Mutex::default(),
    });
    let runtime = stepping_runtime(dir.path(), queue.clone(), media);

    let result = runtime.run_until(10 * 1000, None).await.unwrap();
    assert_eq!((result.stopped_reason, result.ran), (StoppedReason::Deadline, 0));
    let stored = JobQueuePort::get(queue.as_ref(), &job.id).await.unwrap().unwrap();
    assert_eq!((stored.status, stored.attempts), (JobStatus::Retrying, 0));
    assert_eq!(stored.locked_by, None);
}

/// `run_worker_until(kinds=…)` rejects unknown kinds; a typo in the Android workers made every OCR run fail.
#[test]
fn android_background_workers_ask_for_job_kinds_that_exist() {
    let workers = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../android/core/background/src/main/kotlin/dev/bento/background/Workers.kt");
    let source = std::fs::read_to_string(&workers).unwrap();
    let mut kinds = Vec::new();
    for group in source.split("kinds = listOf(").skip(1) {
        let group = group.split(')').next().unwrap_or_default();
        kinds.extend(group.split('"').skip(1).step_by(2).map(str::to_owned));
    }
    assert!(!kinds.is_empty(), "no worker kinds found");
    let unknown: Vec<&String> = kinds.iter().filter(|kind| kind.parse::<JobType>().is_err()).collect();
    assert!(unknown.is_empty(), "unknown job kinds: {unknown:?}");
}
