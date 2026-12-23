use super::*;
use bento_infrastructure::settings::Settings;
use bento_ports::jobs::ClaimOptions;
use chrono::Utc;
use tokio::sync::mpsc;

const A: &str = "spc_AAAAAAAAAAAAAAAAAAAAAA";
const B: &str = "spc_BBBBBBBBBBBBBBBBBBBBBB";

/// The lifecycle service and the sync loops of one device: what is mounted, what runs, and what happened in order.
#[derive(Default)]
struct World {
    mounted: Mutex<BTreeSet<String>>,
    live: Mutex<BTreeSet<String>>,
    log: Mutex<Vec<String>>,
    pending: Mutex<bool>,
    unclean: Mutex<bool>,
    listing_fails: Mutex<bool>,
    reconcile_panics: Mutex<bool>,
    /// Unmounted by the personal loop while the purge runs.
    ends_during_purge: Mutex<Option<String>>,
}

impl World {
    fn note(&self, line: impl Into<String>) {
        self.log.lock().unwrap().push(line.into());
    }

    fn log(&self) -> Vec<String> {
        self.log.lock().unwrap().clone()
    }

    fn mount(&self, ids: &[&str]) {
        *self.mounted.lock().unwrap() = ids.iter().map(|id| id.to_string()).collect();
    }

    fn live(&self) -> Vec<String> {
        self.live.lock().unwrap().iter().cloned().collect()
    }
}

#[async_trait]
impl SpacesService for World {
    async fn mounted(&self) -> Result<Vec<String>, DomainError> {
        if *self.listing_fails.lock().unwrap() {
            return Err(DomainError::simple("internal_error", "database is locked"));
        }
        Ok(self.mounted.lock().unwrap().iter().cloned().collect())
    }

    async fn reconcile(&self) -> Result<ReconcileReport, DomainError> {
        self.note("reconcile");
        let panics = *self.reconcile_panics.lock().unwrap();
        assert!(!panics, "a bug in one operation");
        Ok(ReconcileReport {
            pending: *self.pending.lock().unwrap(),
            failures: Vec::new(),
        })
    }

    async fn purge_ended(&self) -> Result<bool, DomainError> {
        self.note(format!("purge with {} live", self.live().len()));
        if let Some(space_id) = self.ends_during_purge.lock().unwrap().take() {
            self.mounted.lock().unwrap().remove(&space_id);
        }
        Ok(!*self.unclean.lock().unwrap())
    }

    async fn request_rekey(&self, space_id: &str, device_id: &str) -> Result<(), DomainError> {
        self.note(format!("rekey {space_id} without {device_id}"));
        Ok(())
    }
}

struct FakeLoops {
    world: Arc<World>,
    started: mpsc::UnboundedSender<String>,
    panics: Option<&'static str>,
}

struct FakeLoop {
    space_id: String,
    world: Arc<World>,
    started: mpsc::UnboundedSender<String>,
    panics: bool,
}

impl SpaceLoopFactory for FakeLoops {
    fn create(&self, space_id: &str) -> Option<Arc<dyn SpaceLoop>> {
        Some(Arc::new(FakeLoop {
            space_id: space_id.to_owned(),
            world: self.world.clone(),
            started: self.started.clone(),
            panics: self.panics == Some(space_id),
        }))
    }
}

#[async_trait]
impl SpaceLoop for FakeLoop {
    async fn run(&self, stop: CancellationToken) -> Result<(), DomainError> {
        let _ = self.started.send(self.space_id.clone());
        assert!(!self.panics, "a bug in one space's sync");
        self.world.live.lock().unwrap().insert(self.space_id.clone());
        stop.cancelled().await;
        self.world.live.lock().unwrap().remove(&self.space_id);
        self.world.note(format!("stopped {}", self.space_id));
        Ok(())
    }
}

#[derive(Default)]
struct FakeJobs {
    queued: Mutex<Vec<Job>>,
}

fn job(type_: JobType, payload: Map<String, Value>, attempts: i64) -> Job {
    let now = Utc::now();
    let status = bento_domain::jobs::JobStatus::Queued;
    Job::new(
        "job_1",
        type_,
        status,
        0,
        payload,
        attempts,
        SPACE_JOB_ATTEMPTS,
        now,
        now,
    )
    .unwrap()
}

#[async_trait]
impl JobQueuePort for FakeJobs {
    async fn enqueue(
        &self,
        r#type: JobType,
        _priority: i64,
        payload: Map<String, Value>,
        _options: EnqueueOptions,
    ) -> Result<Job, DomainError> {
        let queued = job(r#type, payload, 0);
        self.queued.lock().unwrap().push(queued.clone());
        Ok(queued)
    }

    async fn get(&self, _job_id: &str) -> Result<Option<Job>, DomainError> {
        Ok(None)
    }

    async fn save(&self, _job: &Job) -> Result<(), DomainError> {
        Ok(())
    }

    async fn list(&self, _cursor: Option<&str>, _limit: i64) -> Result<(Vec<Job>, Option<String>), DomainError> {
        Ok((Vec::new(), None))
    }

    async fn claim_next(&self, _worker_id: &str, _options: ClaimOptions) -> Result<Option<Job>, DomainError> {
        Ok(None)
    }

    async fn release_abandoned(&self, _worker_id: &str) -> Result<Vec<Job>, DomainError> {
        Ok(Vec::new())
    }
}

struct Fixture {
    world: Arc<World>,
    jobs: Arc<FakeJobs>,
    wake: Arc<Notify>,
    supervisor: Arc<SpaceSupervisor>,
    started: mpsc::UnboundedReceiver<String>,
}

/// Timers so long that only `wake` starts a tick.
fn fixture(panics: Option<&'static str>) -> Fixture {
    let world = Arc::new(World::default());
    let jobs = Arc::new(FakeJobs::default());
    let wake = Arc::new(Notify::new());
    let (sender, started) = mpsc::unbounded_channel();
    let loops = Arc::new(FakeLoops {
        world: world.clone(),
        started: sender,
        panics,
    });
    let hour = Duration::from_secs(3600);
    let times = SupervisorTimes {
        first: hour,
        pending: hour,
        idle: hour,
        stop: Duration::from_secs(5),
    };
    let supervisor = Arc::new(SpaceSupervisor::new(
        world.clone(),
        loops,
        jobs.clone(),
        wake.clone(),
        times,
    ));
    Fixture {
        world,
        jobs,
        wake,
        supervisor,
        started,
    }
}

#[tokio::test]
async fn loops_follow_the_mounted_spaces_and_end_before_the_purge() {
    let mut fixture = fixture(None);
    fixture.supervisor.set_lifetime(Some(CancellationToken::new()));
    fixture.world.mount(&[A, B]);
    let report = fixture.supervisor.tick().await;
    assert!(report.clean && !report.pending && report.error.is_none());
    fixture.started.recv().await.unwrap();
    fixture.started.recv().await.unwrap();
    assert_eq!(fixture.supervisor.tick().await, report, "running loops are left alone");
    assert!(fixture.started.try_recv().is_err());

    fixture.world.log.lock().unwrap().clear();
    fixture.world.mount(&[B]);
    assert!(fixture.supervisor.tick().await.clean);
    let stopped = format!("stopped {A}");
    assert_eq!(
        fixture.world.log(),
        ["reconcile", stopped.as_str(), "purge with 1 live"]
    );
    assert_eq!(fixture.world.live(), [B]);
    let queued = fixture.jobs.queued.lock().unwrap().clone();
    assert_eq!(queued.len(), 1);
    assert_eq!(queued[0].type_, JobType::SpaceUnmount);
    assert_eq!(queued[0].payload[SPACE_ID_PARAM], A);
}

#[tokio::test]
async fn a_panic_stays_in_its_own_space() {
    let mut fixture = fixture(Some(A));
    fixture.supervisor.set_lifetime(Some(CancellationToken::new()));
    fixture.world.mount(&[A, B]);
    *fixture.world.reconcile_panics.lock().unwrap() = true;
    let report = fixture.supervisor.tick().await;
    assert_eq!(report.error.unwrap().code, "internal_error");
    assert!(report.pending);
    let mut started = [
        fixture.started.recv().await.unwrap(),
        fixture.started.recv().await.unwrap(),
    ];
    started.sort();
    assert_eq!(started, [A, B]);
    assert_eq!(fixture.world.live(), [B]);
    let running = fixture.supervisor.running.lock().await;
    assert!(!running[A].task.is_finished(), "it is started again after a while");
}

#[tokio::test]
async fn nothing_is_purged_while_the_mounted_spaces_are_unknown() {
    let mut fixture = fixture(None);
    fixture.supervisor.set_lifetime(Some(CancellationToken::new()));
    fixture.world.mount(&[A]);
    fixture.supervisor.tick().await;
    fixture.started.recv().await.unwrap();
    fixture.world.log.lock().unwrap().clear();

    *fixture.world.listing_fails.lock().unwrap() = true;
    let report = fixture.supervisor.tick().await;
    assert!(report.pending && !report.clean && report.error.is_some());
    assert_eq!(fixture.world.log(), ["reconcile"]);
    assert_eq!(fixture.world.live(), [A]);
}

#[tokio::test]
async fn a_space_that_ends_during_the_purge_is_purged_again() {
    let mut fixture = fixture(None);
    fixture.supervisor.set_lifetime(Some(CancellationToken::new()));
    fixture.world.mount(&[A]);
    fixture.supervisor.tick().await;
    fixture.started.recv().await.unwrap();

    *fixture.world.ends_during_purge.lock().unwrap() = Some(A.to_owned());
    let report = fixture.supervisor.tick().await;
    assert!(report.pending && !report.clean);
    assert!(fixture.world.live().is_empty());
    assert!(fixture.supervisor.tick().await.clean);
}

#[tokio::test]
async fn a_running_supervisor_ticks_when_woken_and_ends_every_loop() {
    let mut fixture = fixture(None);
    fixture.world.mount(&[A, B]);
    let stop = CancellationToken::new();
    let task = tokio::spawn({
        let (supervisor, stop) = (fixture.supervisor.clone(), stop.clone());
        async move { supervisor.run(stop).await }
    });
    fixture.wake.notify_one();
    fixture.started.recv().await.unwrap();
    fixture.started.recv().await.unwrap();
    stop.cancel();
    task.await.unwrap();
    assert!(fixture.world.live().is_empty());
    assert!(fixture.supervisor.running.lock().await.is_empty());

    fixture.supervisor.tick().await;
    assert!(
        fixture.started.try_recv().is_err(),
        "nobody would stop a loop started now"
    );
    assert!(fixture.supervisor.running.lock().await.is_empty());
}

#[tokio::test]
async fn jobs_go_through_a_tick() {
    let fixture = fixture(None);
    let mut payload = with_space(&Map::new(), A);
    payload.insert(DEVICE_ID_PARAM.to_owned(), Value::from("dev_gone"));
    let recorded = job(JobType::SpaceRekey, payload.clone(), 0);
    fixture.supervisor.handle(&recorded).await.unwrap();
    assert_eq!(fixture.world.log(), ["reconcile", "purge with 0 live"]);

    payload.insert(UNRECORDED_PARAM.to_owned(), Value::Bool(true));
    let unrecorded = job(JobType::SpaceRekey, payload, 0);
    fixture.supervisor.handle(&unrecorded).await.unwrap();
    assert_eq!(fixture.world.log()[2], format!("rekey {A} without dev_gone"));

    *fixture.world.unclean.lock().unwrap() = true;
    let unmount = |attempts| job(JobType::SpaceUnmount, with_space(&Map::new(), A), attempts);
    assert!(
        fixture.supervisor.handle(&unmount(0)).await.is_err(),
        "tried again later"
    );
    let last = unmount(SPACE_JOB_ATTEMPTS - 1);
    fixture.supervisor.handle(&last).await.expect("no failed job to show");
    *fixture.world.unclean.lock().unwrap() = false;
    fixture.supervisor.handle(&unmount(0)).await.unwrap();
    assert!(
        fixture
            .supervisor
            .handle(&job(JobType::Ocr, Map::new(), 0))
            .await
            .is_err()
    );
}

#[tokio::test]
async fn only_the_flag_gives_a_worker_a_supervisor() {
    let dir = tempfile::tempdir().unwrap();
    let settings = |name: &str, enabled: bool| Settings {
        data_dir: dir.path().join(name).display().to_string(),
        fake_telegram_dir: dir.path().join("cloud").display().to_string(),
        storage_backend: "fake".to_owned(),
        spaces_enabled: enabled,
        ..Settings::default()
    };
    let off = Services::shared(settings("off", false)).unwrap();
    assert!(create_space_supervisor(&off).is_none());
    let on = Services::shared(settings("on", true)).unwrap();
    assert!(create_space_supervisor(&on).is_some());
}
