//! `ReembedService` with peer assets: the re-embed part of the
//! peer reindex and re-embed scenarios.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use async_trait::async_trait;
use parking_lot::Mutex;
use serde_json::{Map, Value};

use bento_domain::asset_sources::AssetSourceKind;
use bento_domain::assets::{Asset, AssetKind, AssetOrigin, ProcessingState};
use bento_domain::errors::DomainError;
use bento_domain::jobs::{Job, JobStatus, JobType};
use bento_domain::smart_search::{EmbeddingSpaceState, space_id_for};
use bento_ports::jobs::{ActiveJobsPort, ClaimOptions, EnqueueOptions, JobQueuePort};
use bento_ports::repositories::ClockPort;

use super::{EmbeddingSpacesPort, ReembedObserverPort, ReembedService, ReembedServiceOptions};
use crate::indexing::reindex::embedding_payload;
use crate::indexing::reindex::tests::{Assets, Vectors};
use crate::media::test_support::{FakeClock, FakeSourceKinds, make_asset, now};

fn old_space() -> String {
    space_id_for("model-old", &"0".repeat(40), 384)
}

fn space() -> String {
    space_id_for("model-new", &"a".repeat(40), 512)
}

fn asset(id: &str, origin: Option<AssetOrigin>, kind: AssetKind) -> Asset {
    let mut asset = make_asset(id, kind, ProcessingState::Indexed);
    asset.origin = origin;
    asset
}

struct Spaces {
    active: Mutex<Option<String>>,
    states: Mutex<HashMap<String, EmbeddingSpaceState>>,
}

impl Spaces {
    fn building() -> Self {
        Self {
            active: Mutex::new(Some(old_space())),
            states: Mutex::new(HashMap::from([
                (old_space(), EmbeddingSpaceState::Active),
                (space(), EmbeddingSpaceState::Building),
            ])),
        }
    }

    fn state(&self, space_id: &str) -> Option<EmbeddingSpaceState> {
        self.states.lock().get(space_id).copied()
    }
}

#[async_trait]
impl EmbeddingSpacesPort for Spaces {
    async fn active_space_id(&self) -> Result<Option<String>, DomainError> {
        Ok(self.active.lock().clone())
    }

    async fn space_state(&self, space_id: &str) -> Result<Option<EmbeddingSpaceState>, DomainError> {
        Ok(self.state(space_id))
    }

    async fn activate_space(&self, space_id: &str) -> Result<Vec<String>, DomainError> {
        let mut states = self.states.lock();
        let dropped: Vec<String> = states
            .iter()
            .filter(|(id, state)| id.as_str() != space_id && **state == EmbeddingSpaceState::Active)
            .map(|(id, _)| id.clone())
            .collect();
        for id in &dropped {
            states.insert(id.clone(), EmbeddingSpaceState::Retired);
        }
        states.insert(space_id.to_string(), EmbeddingSpaceState::Active);
        *self.active.lock() = Some(space_id.to_string());
        Ok(dropped)
    }
}

/// A stateful queue: saves replace the stored job, and queued/running/retrying jobs count as active.
#[derive(Default)]
struct Jobs {
    jobs: Mutex<Vec<Job>>,
}

impl Jobs {
    fn of_type(&self, job_type: JobType) -> Vec<Job> {
        self.jobs
            .lock()
            .iter()
            .filter(|job| job.type_ == job_type)
            .cloned()
            .collect()
    }

    fn complete_asset_jobs(&self, asset_id: &str, job_type: JobType) {
        for job in self.jobs.lock().iter_mut() {
            if job.asset_id.as_deref() == Some(asset_id) && job.type_ == job_type && job.status == JobStatus::Queued {
                *job = job.complete(now());
            }
        }
    }

    fn status(&self, job_id: &str) -> Option<JobStatus> {
        self.jobs
            .lock()
            .iter()
            .find(|job| job.id == job_id)
            .map(|job| job.status)
    }
}

#[async_trait]
impl JobQueuePort for Jobs {
    async fn enqueue(
        &self,
        r#type: JobType,
        priority: i64,
        payload: Map<String, Value>,
        options: EnqueueOptions,
    ) -> Result<Job, DomainError> {
        let mut jobs = self.jobs.lock();
        let job = Job {
            id: format!("job_{}", jobs.len() + 1),
            type_: r#type,
            status: JobStatus::Queued,
            priority,
            payload,
            attempts: 0,
            max_attempts: options.max_attempts,
            created_at: now(),
            updated_at: now(),
            asset_id: options.asset_id,
            locked_by: None,
            locked_at: None,
            run_after: None,
            error: None,
            abandoned: 0,
        };
        jobs.push(job.clone());
        Ok(job)
    }

    async fn get(&self, job_id: &str) -> Result<Option<Job>, DomainError> {
        Ok(self.jobs.lock().iter().find(|job| job.id == job_id).cloned())
    }

    async fn save(&self, job: &Job) -> Result<(), DomainError> {
        for existing in self.jobs.lock().iter_mut() {
            if existing.id == job.id {
                *existing = job.clone();
            }
        }
        Ok(())
    }

    async fn list(&self, _cursor: Option<&str>, _limit: i64) -> Result<(Vec<Job>, Option<String>), DomainError> {
        Ok((self.jobs.lock().clone(), None))
    }

    async fn claim_next(&self, _worker_id: &str, _options: ClaimOptions) -> Result<Option<Job>, DomainError> {
        Ok(None)
    }

    async fn release_abandoned(&self, _worker_id: &str) -> Result<Vec<Job>, DomainError> {
        Ok(Vec::new())
    }
}

#[async_trait]
impl ActiveJobsPort for Jobs {
    async fn has_active(
        &self,
        asset_id: &str,
        types: &HashSet<JobType>,
        exclude_job_id: Option<&str>,
    ) -> Result<bool, DomainError> {
        Ok(self.jobs.lock().iter().any(|job| {
            job.asset_id.as_deref() == Some(asset_id)
                && types.contains(&job.type_)
                && Some(job.id.as_str()) != exclude_job_id
                && matches!(job.status, JobStatus::Queued | JobStatus::Running | JobStatus::Retrying)
        }))
    }
}

#[derive(Default)]
struct Observer {
    progress_events: Mutex<Vec<(String, i64, i64)>>,
    activated_events: Mutex<Vec<(String, Vec<String>)>>,
}

#[async_trait]
impl ReembedObserverPort for Observer {
    async fn progress(&self, space_id: &str, done: i64, total: i64) -> Result<(), DomainError> {
        self.progress_events.lock().push((space_id.to_string(), done, total));
        Ok(())
    }

    async fn activated(&self, space_id: &str, dropped_space_ids: &[String]) -> Result<(), DomainError> {
        self.activated_events
            .lock()
            .push((space_id.to_string(), dropped_space_ids.to_vec()));
        Ok(())
    }
}

struct World {
    spaces: Arc<Spaces>,
    vectors: Arc<Vectors>,
    jobs: Arc<Jobs>,
    observer: Arc<Observer>,
    service: ReembedService,
}

fn world(
    assets: Vec<Asset>,
    kinds: &[(&str, AssetSourceKind)],
    embedded: &[&str],
    allow_peer_assets: bool,
    page_size: i64,
) -> World {
    let source_kinds = FakeSourceKinds::default();
    for (asset_id, kind) in kinds {
        source_kinds
            .kinds
            .lock()
            .insert(asset_id.to_string(), HashSet::from([*kind]));
    }
    let spaces = Arc::new(Spaces::building());
    let vectors = Arc::new(Vectors(Mutex::new(HashMap::from([(
        space(),
        embedded.iter().map(|id| id.to_string()).collect::<HashSet<String>>(),
    )]))));
    let jobs = Arc::new(Jobs::default());
    let observer = Arc::new(Observer::default());
    let clock: Arc<dyn ClockPort> = Arc::new(FakeClock::default());
    let service = ReembedService::new(
        Arc::new(Assets(assets)),
        spaces.clone(),
        vectors.clone(),
        jobs.clone(),
        jobs.clone(),
        clock,
        ReembedServiceOptions {
            observer: Some(observer.clone()),
            source_kinds: Some(Arc::new(source_kinds)),
            allow_peer_assets: Arc::new(move || allow_peer_assets),
            page_size,
            ..ReembedServiceOptions::default()
        },
    );
    World {
        spaces,
        vectors,
        jobs,
        observer,
        service,
    }
}

impl World {
    fn embed(&self, asset_id: &str) {
        self.vectors
            .0
            .lock()
            .entry(space())
            .or_default()
            .insert(asset_id.to_string());
        self.jobs.complete_asset_jobs(asset_id, JobType::Embedding);
    }

    fn embedding_jobs(&self) -> Vec<(Map<String, Value>, Option<String>)> {
        self.jobs
            .of_type(JobType::Embedding)
            .into_iter()
            .map(|job| (job.payload, job.asset_id))
            .collect()
    }
}

#[tokio::test]
async fn reembed_with_peer_assets_enabled_tracks_progress_and_activates_space() {
    let world = world(
        vec![
            asset("01_local_done", Some(AssetOrigin::Device), AssetKind::Image),
            asset("02_local_pending", Some(AssetOrigin::Device), AssetKind::Pdf),
            asset("03_local_tg_inbox", Some(AssetOrigin::TelegramInbox), AssetKind::Image),
            asset("04_peer_done", None, AssetKind::Image),
            asset("05_peer_pending", None, AssetKind::Image),
            asset("06_peer_tg_only", None, AssetKind::Image),
            asset("07_peer_no_source", None, AssetKind::Image),
        ],
        &[
            ("04_peer_done", AssetSourceKind::PhoneFolder),
            ("05_peer_pending", AssetSourceKind::PhoneFolder),
            ("06_peer_tg_only", AssetSourceKind::Telegram),
        ],
        &["01_local_done", "04_peer_done"],
        true,
        2,
    );

    let initial = world.service.run(&space(), true, true).await.unwrap();

    assert_eq!((initial.total, initial.done, initial.queued), (4, 2, 2));
    assert!(!initial.complete());
    assert!(!initial.active);
    assert!(initial.scheduled_check);
    assert_eq!(*world.spaces.active.lock(), Some(old_space()));
    assert_eq!(
        world.embedding_jobs(),
        vec![
            (
                embedding_payload("02_local_pending", Some(&space())),
                Some("02_local_pending".to_string())
            ),
            (
                embedding_payload("05_peer_pending", Some(&space())),
                Some("05_peer_pending".to_string())
            ),
        ]
    );
    let wait_jobs = world.jobs.of_type(JobType::Reembed);
    assert_eq!(wait_jobs.len(), 1);
    assert_eq!(wait_jobs[0].status, JobStatus::Queued);

    // The local pending asset finishes: 3 of 4, still building.
    world.embed("02_local_pending");
    world.service.embedding_finished("02_local_pending").await.unwrap();

    assert_eq!(*world.spaces.active.lock(), Some(old_space()));
    assert_eq!(
        *world.observer.progress_events.lock(),
        vec![(space(), 2, 4), (space(), 3, 4)]
    );
    assert!(world.observer.activated_events.lock().is_empty());

    // The peer one finishes: 4 of 4, the space activates and the wait check is dropped.
    world.embed("05_peer_pending");
    world.service.embedding_finished("05_peer_pending").await.unwrap();

    assert_eq!(*world.spaces.active.lock(), Some(space()));
    assert_eq!(world.spaces.state(&space()), Some(EmbeddingSpaceState::Active));
    assert_eq!(world.spaces.state(&old_space()), Some(EmbeddingSpaceState::Retired));
    assert_eq!(
        *world.observer.progress_events.lock(),
        vec![(space(), 2, 4), (space(), 3, 4), (space(), 4, 4)]
    );
    assert_eq!(
        *world.observer.activated_events.lock(),
        vec![(space(), vec![old_space()])]
    );
    assert_eq!(world.jobs.status(&wait_jobs[0].id), Some(JobStatus::Succeeded));

    let last = world.service.run(&space(), false, false).await.unwrap();
    assert!(last.complete());
    assert!(last.active);
    assert_eq!((last.done, last.total, last.queued), (4, 4, 0));
}

#[tokio::test]
async fn reembed_with_allow_peer_assets_false_ignores_peer_assets() {
    let world = world(
        vec![
            asset("01_local_done", Some(AssetOrigin::Device), AssetKind::Image),
            asset("02_local_pending", Some(AssetOrigin::Device), AssetKind::Image),
            asset("03_peer_pending", None, AssetKind::Image),
        ],
        &[("03_peer_pending", AssetSourceKind::PhoneFolder)],
        &["01_local_done"],
        false,
        200,
    );

    let progress = world.service.run(&space(), true, true).await.unwrap();

    assert_eq!((progress.total, progress.done, progress.queued), (2, 1, 1));
    let queued: Vec<Option<String>> = world.embedding_jobs().into_iter().map(|(_, id)| id).collect();
    assert_eq!(queued, vec![Some("02_local_pending".to_string())]);
}
