//! The worker's dispatcher feeds live re-embed progress: an embedding job counts once it ends for good, so a retried
//! attempt never advances `indexing.done` and the last job flips the space at once.
//!

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use bento_application::smart_search::reembed::{ReembedObserverPort, ReembedService, ReembedServiceOptions};
use bento_domain::assets::{Asset, AssetKind, AssetMetadata, AssetMode, AssetOrigin, ProcessingState};
use bento_domain::errors::DomainError;
use bento_domain::jobs::{Job, JobStatus, JobType};
use bento_domain::smart_search::{EmbeddingSpaceState, space_id_for};
use bento_ports::indexing::{IndexableAssetsPort, SpaceVectorsPort};
use bento_ports::jobs::{ActiveJobsPort, ClaimOptions, EnqueueOptions, JobQueuePort};
use bento_ports::models::EmbeddingSpacesPort;
use bento_ports::repositories::ClockPort;
use bento_worker::dispatch::{
    EmbeddingJobHandler, MediaJobHandler, ProcessOptions, ReembedJobHandler, WorkerDispatcher, WorkerJobQueue,
};
use chrono::{DateTime, TimeZone, Utc};
use serde_json::{Map, Value};

fn now() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 11, 26, 12, 0, 0).unwrap()
}

fn new_space() -> String {
    space_id_for("new-model", &"b".repeat(40), 512)
}

fn asset(id: &str) -> Asset {
    let metadata = AssetMetadata::new(format!("{id}.txt"), "text/plain", 1, "a".repeat(64)).unwrap();
    let mut asset = Asset::new(
        id,
        AssetKind::Document,
        AssetMode::Drive,
        None,
        format!("{id}.txt"),
        metadata,
        ProcessingState::Indexed,
        false,
        now(),
        now(),
    )
    .unwrap();
    asset.origin = Some(AssetOrigin::Device);
    asset
}

struct FixedClock;

impl ClockPort for FixedClock {
    fn now(&self) -> DateTime<Utc> {
        now()
    }
}

struct Assets(Vec<Asset>);

#[async_trait]
impl IndexableAssetsPort for Assets {
    async fn list_live(&self, after_id: Option<&str>, limit: i64) -> Result<Vec<Asset>, DomainError> {
        let mut ordered = self.0.clone();
        ordered.sort_by(|a, b| a.id.cmp(&b.id));
        Ok(ordered
            .into_iter()
            .filter(|asset| after_id.is_none_or(|after| asset.id.as_str() > after))
            .take(limit as usize)
            .collect())
    }
}

struct Spaces(Mutex<HashMap<String, EmbeddingSpaceState>>);

#[async_trait]
impl EmbeddingSpacesPort for Spaces {
    async fn active_space_id(&self) -> Result<Option<String>, DomainError> {
        Ok(self
            .0
            .lock()
            .unwrap()
            .iter()
            .find(|(_, state)| **state == EmbeddingSpaceState::Active)
            .map(|(id, _)| id.clone()))
    }

    async fn space_state(&self, space_id: &str) -> Result<Option<EmbeddingSpaceState>, DomainError> {
        Ok(self.0.lock().unwrap().get(space_id).copied())
    }

    async fn activate_space(&self, space_id: &str) -> Result<Vec<String>, DomainError> {
        let mut states = self.0.lock().unwrap();
        let dropped: Vec<String> = states
            .iter()
            .filter(|(_, state)| **state == EmbeddingSpaceState::Active)
            .map(|(id, _)| id.clone())
            .collect();
        for space in &dropped {
            states.insert(space.clone(), EmbeddingSpaceState::Retired);
        }
        states.insert(space_id.to_string(), EmbeddingSpaceState::Active);
        Ok(dropped)
    }
}

#[derive(Default)]
struct Vectors(Mutex<HashMap<String, HashSet<String>>>);

#[async_trait]
impl SpaceVectorsPort for Vectors {
    async fn assets_with_vectors(&self, space_id: &str, asset_ids: &[String]) -> Result<HashSet<String>, DomainError> {
        let embedded = self.0.lock().unwrap().get(space_id).cloned().unwrap_or_default();
        Ok(asset_ids.iter().filter(|id| embedded.contains(*id)).cloned().collect())
    }
}

#[derive(Default)]
struct Observer {
    progress_calls: Mutex<Vec<(String, i64, i64)>>,
}

impl Observer {
    fn done(&self) -> Vec<i64> {
        self.progress_calls.lock().unwrap().iter().map(|call| call.1).collect()
    }
}

#[async_trait]
impl ReembedObserverPort for Observer {
    async fn progress(&self, space_id: &str, done: i64, total: i64) -> Result<(), DomainError> {
        self.progress_calls
            .lock()
            .unwrap()
            .push((space_id.to_string(), done, total));
        Ok(())
    }

    async fn activated(&self, _space_id: &str, _dropped_space_ids: &[String]) -> Result<(), DomainError> {
        Ok(())
    }
}

/// The re-embed test queue plus claiming: lowest priority first, retries due at once (no real clock). Only
/// embedding jobs are claimed (the `wait` checks never run in these tests).
#[derive(Default)]
struct ClaimingJobs {
    jobs: Mutex<Vec<Job>>,
}

impl ClaimingJobs {
    fn of_type(&self, job_type: JobType) -> Vec<Job> {
        self.jobs
            .lock()
            .unwrap()
            .iter()
            .filter(|job| job.type_ == job_type)
            .cloned()
            .collect()
    }

    fn put(&self, job: &Job) {
        for existing in self.jobs.lock().unwrap().iter_mut() {
            if existing.id == job.id {
                *existing = job.clone();
            }
        }
    }

    fn claim(&self, worker_id: &str) -> Option<Job> {
        let mut jobs = self.jobs.lock().unwrap();
        let due = jobs
            .iter()
            .filter(|job| matches!(job.status, JobStatus::Queued | JobStatus::Retrying))
            .filter(|job| job.type_ != JobType::Reembed)
            .min_by(|a, b| (a.priority, a.created_at, &a.id).cmp(&(b.priority, b.created_at, &b.id)))?
            .clone();
        let claimed = due.claim(worker_id, now()).unwrap();
        for existing in jobs.iter_mut() {
            if existing.id == claimed.id {
                *existing = claimed.clone();
            }
        }
        Some(claimed)
    }
}

#[async_trait]
impl JobQueuePort for ClaimingJobs {
    async fn enqueue(
        &self,
        r#type: JobType,
        priority: i64,
        payload: Map<String, Value>,
        options: EnqueueOptions,
    ) -> Result<Job, DomainError> {
        let mut jobs = self.jobs.lock().unwrap();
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
        Ok(self.jobs.lock().unwrap().iter().find(|job| job.id == job_id).cloned())
    }

    async fn save(&self, job: &Job) -> Result<(), DomainError> {
        self.put(job);
        Ok(())
    }

    async fn list(&self, _cursor: Option<&str>, _limit: i64) -> Result<(Vec<Job>, Option<String>), DomainError> {
        Ok((self.jobs.lock().unwrap().clone(), None))
    }

    async fn claim_next(&self, worker_id: &str, _options: ClaimOptions) -> Result<Option<Job>, DomainError> {
        Ok(self.claim(worker_id))
    }

    async fn release_abandoned(&self, _worker_id: &str) -> Result<Vec<Job>, DomainError> {
        Ok(Vec::new())
    }
}

#[async_trait]
impl WorkerJobQueue for ClaimingJobs {
    async fn claim_next(&self, worker_id: &str, _options: ClaimOptions) -> Result<Option<Job>, DomainError> {
        Ok(self.claim(worker_id))
    }

    async fn save(&self, job: &Job) -> Result<(), DomainError> {
        self.put(job);
        Ok(())
    }

    async fn release_abandoned(&self, _worker_id: &str) -> Result<Vec<Job>, DomainError> {
        Ok(Vec::new())
    }
}

#[async_trait]
impl ActiveJobsPort for ClaimingJobs {
    async fn has_active(
        &self,
        asset_id: &str,
        types: &HashSet<JobType>,
        exclude_job_id: Option<&str>,
    ) -> Result<bool, DomainError> {
        Ok(self.jobs.lock().unwrap().iter().any(|job| {
            job.asset_id.as_deref() == Some(asset_id)
                && types.contains(&job.type_)
                && Some(job.id.as_str()) != exclude_job_id
                && matches!(job.status, JobStatus::Queued | JobStatus::Running | JobStatus::Retrying)
        }))
    }
}

struct NoMedia;

#[async_trait]
impl MediaJobHandler for NoMedia {
    async fn process_asset_media(&self, _asset_id: &str) -> anyhow::Result<()> {
        Ok(())
    }
}

/// `EmbeddingIndexingService` stand-in: writes the vector, but fails the first `failures[asset]` attempts.
struct FlakyEmbedding {
    vectors: Arc<Vectors>,
    failures: Mutex<HashMap<String, i64>>,
    calls: Mutex<Vec<String>>,
}

impl FlakyEmbedding {
    fn calls_for(&self, asset_id: &str) -> usize {
        self.calls.lock().unwrap().iter().filter(|id| *id == asset_id).count()
    }
}

#[async_trait]
impl EmbeddingJobHandler for FlakyEmbedding {
    async fn process_asset_embedding(&self, asset_id: &str) -> anyhow::Result<()> {
        self.calls.lock().unwrap().push(asset_id.to_string());
        {
            let mut failures = self.failures.lock().unwrap();
            if let Some(left) = failures.get_mut(asset_id)
                && *left > 0
            {
                *left -= 1;
                anyhow::bail!("The embedding server is unavailable");
            }
        }
        self.vectors
            .0
            .lock()
            .unwrap()
            .entry(new_space())
            .or_default()
            .insert(asset_id.to_string());
        Ok(())
    }
}

struct World {
    jobs: Arc<ClaimingJobs>,
    observer: Arc<Observer>,
    service: Arc<ReembedService>,
    dispatcher: WorkerDispatcher,
    embedding: Arc<FlakyEmbedding>,
}

fn dispatching_world(assets: usize, failures: &[(&str, i64)]) -> World {
    let jobs = Arc::new(ClaimingJobs::default());
    let vectors = Arc::new(Vectors::default());
    let observer = Arc::new(Observer::default());
    let spaces = Arc::new(Spaces(Mutex::new(HashMap::from([(
        new_space(),
        EmbeddingSpaceState::Building,
    )]))));
    let clock: Arc<dyn ClockPort> = Arc::new(FixedClock);
    let service = Arc::new(ReembedService::new(
        Arc::new(Assets(
            (1..=assets).map(|index| asset(&format!("asset_{index}"))).collect(),
        )),
        spaces,
        vectors.clone(),
        jobs.clone(),
        jobs.clone(),
        clock.clone(),
        ReembedServiceOptions {
            observer: Some(observer.clone()),
            page_size: 2,
            poll_seconds: 60,
            ..ReembedServiceOptions::default()
        },
    ));
    let embedding = Arc::new(FlakyEmbedding {
        vectors,
        failures: Mutex::new(failures.iter().map(|(id, count)| (id.to_string(), *count)).collect()),
        calls: Mutex::new(Vec::new()),
    });
    let mut dispatcher = WorkerDispatcher::new(jobs.clone(), Arc::new(NoMedia), clock, "worker-test");
    dispatcher.embedding = Some(embedding.clone());
    dispatcher.reembed = Some(service.clone() as Arc<dyn ReembedJobHandler>);
    World {
        jobs,
        observer,
        service,
        dispatcher,
        embedding,
    }
}

async fn drain(dispatcher: &WorkerDispatcher) -> usize {
    let mut ran = 0;
    while dispatcher.process_one(ProcessOptions::default()).await.unwrap() {
        ran += 1;
    }
    ran
}

#[tokio::test]
async fn a_retried_attempt_does_not_count_and_progress_stays_monotonic() {
    let world = dispatching_world(4, &[("asset_2", 1)]);
    world.service.run(&new_space(), true, true).await.unwrap();

    let ran = drain(&world.dispatcher).await;

    assert_eq!(ran, 5);
    assert_eq!(world.embedding.calls_for("asset_2"), 2);
    assert_eq!(world.observer.done(), vec![0, 1, 2, 3, 4]);
    assert!(
        world
            .observer
            .progress_calls
            .lock()
            .unwrap()
            .iter()
            .all(|(_, _, total)| *total == 4)
    );
}

#[tokio::test]
async fn a_job_that_fails_for_good_counts_once() {
    let world = dispatching_world(2, &[("asset_1", 99)]);
    world.service.run(&new_space(), true, true).await.unwrap();
    let job = world
        .jobs
        .of_type(JobType::Embedding)
        .into_iter()
        .find(|job| job.asset_id.as_deref() == Some("asset_1"))
        .unwrap();
    world.jobs.put(&Job {
        max_attempts: 2,
        ..job.clone()
    });

    drain(&world.dispatcher).await;

    assert_eq!(world.embedding.calls_for("asset_1"), 2);
    assert_eq!(world.observer.done(), vec![0, 1, 2]);
    let failed = world
        .jobs
        .of_type(JobType::Embedding)
        .into_iter()
        .find(|candidate| candidate.id == job.id)
        .unwrap();
    assert_eq!(failed.status, JobStatus::Failed);
}

#[tokio::test]
async fn the_last_embedding_job_reports_100_percent_without_the_wait_check() {
    let world = dispatching_world(3, &[]);
    world.service.run(&new_space(), true, true).await.unwrap();
    let checks: Vec<String> = world
        .jobs
        .of_type(JobType::Reembed)
        .into_iter()
        .map(|job| job.id)
        .collect();

    drain(&world.dispatcher).await;

    assert_eq!(
        world.observer.progress_calls.lock().unwrap().last().cloned(),
        Some((new_space(), 3, 3))
    );
    // No new check, and the waiting one was closed without running (it was due only in 60 s).
    let after = world.jobs.of_type(JobType::Reembed);
    assert_eq!(after.iter().map(|job| job.id.clone()).collect::<Vec<_>>(), checks);
    assert!(after.iter().all(|job| job.status == JobStatus::Succeeded));
}
