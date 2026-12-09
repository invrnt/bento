//! The dispatcher routes `embedding` jobs
//! to the embedding handler (fakes only).

use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use bento_domain::errors::DomainError;
use bento_domain::jobs::{Job, JobStatus, JobType};
use bento_ports::jobs::ClaimOptions;
use bento_ports::repositories::ClockPort;
use bento_worker::dispatch::{EmbeddingJobHandler, MediaJobHandler, ProcessOptions, WorkerDispatcher, WorkerJobQueue};
use chrono::{DateTime, TimeZone, Utc};
use serde_json::{Map, Value};

fn now() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).unwrap()
}

struct FakeClock;

impl ClockPort for FakeClock {
    fn now(&self) -> DateTime<Utc> {
        now()
    }
}

struct FakeJobs {
    job: Mutex<Option<Job>>,
    saved: Mutex<Vec<Job>>,
}

#[async_trait]
impl WorkerJobQueue for FakeJobs {
    async fn claim_next(&self, _worker_id: &str, _options: ClaimOptions) -> Result<Option<Job>, DomainError> {
        Ok(self.job.lock().unwrap().take())
    }

    async fn save(&self, job: &Job) -> Result<(), DomainError> {
        self.saved.lock().unwrap().push(job.clone());
        Ok(())
    }

    async fn release_abandoned(&self, _worker_id: &str) -> Result<Vec<Job>, DomainError> {
        Ok(Vec::new())
    }
}

struct FakeMedia;

#[async_trait]
impl MediaJobHandler for FakeMedia {
    async fn process_asset_media(&self, asset_id: &str) -> anyhow::Result<()> {
        panic!("media handler was not expected: {asset_id}");
    }
}

#[derive(Default)]
struct FakeEmbeddingService {
    asset_ids: Mutex<Vec<String>>,
}

#[async_trait]
impl EmbeddingJobHandler for FakeEmbeddingService {
    async fn process_asset_embedding(&self, asset_id: &str) -> anyhow::Result<()> {
        self.asset_ids.lock().unwrap().push(asset_id.to_owned());
        Ok(())
    }
}

#[tokio::test]
async fn worker_dispatcher_handles_embedding_job() {
    let mut payload = Map::new();
    payload.insert("asset_id".into(), Value::String("asset_1".into()));
    let job = Job {
        id: "job_1".into(),
        type_: JobType::Embedding,
        status: JobStatus::Running,
        priority: 4,
        payload,
        attempts: 0,
        max_attempts: 3,
        created_at: now(),
        updated_at: now(),
        asset_id: None,
        locked_by: Some("worker_1".into()),
        locked_at: None,
        run_after: None,
        error: None,
        abandoned: 0,
    };
    let jobs = Arc::new(FakeJobs {
        job: Mutex::new(Some(job)),
        saved: Mutex::new(Vec::new()),
    });
    let embedding = Arc::new(FakeEmbeddingService::default());
    let mut dispatcher = WorkerDispatcher::new(jobs.clone(), Arc::new(FakeMedia), Arc::new(FakeClock), "worker_1");
    dispatcher.embedding = Some(embedding.clone());

    assert!(
        dispatcher
            .process_one(ProcessOptions::default())
            .await
            .expect("processed")
    );

    assert_eq!(*embedding.asset_ids.lock().unwrap(), vec!["asset_1".to_owned()]);
    assert_eq!(
        jobs.saved.lock().unwrap().last().expect("saved").status,
        JobStatus::Succeeded
    );
}
