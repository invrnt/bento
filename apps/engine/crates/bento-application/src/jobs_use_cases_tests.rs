//! `JobsUseCases::retry_failed_job`.

use std::sync::Arc;

use async_trait::async_trait;
use parking_lot::Mutex;
use serde_json::{Map, Value};

use bento_domain::errors::{DomainError, JOB_NOT_RETRYABLE};
use bento_domain::jobs::{Job, JobStatus, JobType};
use bento_ports::jobs::{ClaimOptions, EnqueueOptions, JobQueuePort};

use super::JobsUseCases;
use crate::media::test_support::{FakeClock, make_job};

/// A queue whose `save` replaces the stored job, so a second retry sees the first one's result.
struct StoredJobs(Mutex<Vec<Job>>);

#[async_trait]
impl JobQueuePort for StoredJobs {
    async fn enqueue(
        &self,
        _type: JobType,
        _priority: i64,
        _payload: Map<String, Value>,
        _options: EnqueueOptions,
    ) -> Result<Job, DomainError> {
        unimplemented!("not used by the retry use case")
    }

    async fn get(&self, job_id: &str) -> Result<Option<Job>, DomainError> {
        Ok(self.0.lock().iter().find(|job| job.id == job_id).cloned())
    }

    async fn save(&self, job: &Job) -> Result<(), DomainError> {
        let mut jobs = self.0.lock();
        let slot = jobs
            .iter_mut()
            .find(|stored| stored.id == job.id)
            .expect("saved job exists");
        *slot = job.clone();
        Ok(())
    }

    async fn list(&self, _cursor: Option<&str>, _limit: i64) -> Result<(Vec<Job>, Option<String>), DomainError> {
        Ok((self.0.lock().clone(), None))
    }

    async fn claim_next(&self, _worker_id: &str, _options: ClaimOptions) -> Result<Option<Job>, DomainError> {
        Ok(None)
    }

    async fn release_abandoned(&self, _worker_id: &str) -> Result<Vec<Job>, DomainError> {
        Ok(Vec::new())
    }
}

#[tokio::test]
async fn retry_requeues_only_retryable_failed_jobs() {
    let mut failed = make_job("job-1", JobType::Ocr, Map::new(), None);
    failed.status = JobStatus::Failed;
    failed.priority = 3;
    failed.attempts = 1;
    failed.max_attempts = 3;
    failed.error = Some("boom".to_string());
    let jobs = Arc::new(StoredJobs(Mutex::new(vec![failed])));
    let use_cases = JobsUseCases::new(jobs.clone(), Arc::new(FakeClock::default()));

    let retried = use_cases.retry_failed_job("job-1").await.unwrap();
    assert_eq!(retried.status, JobStatus::Queued);
    assert_eq!(retried.error, None);
    assert_eq!(retried.attempts, 0);
    assert_eq!(jobs.0.lock()[0].status, JobStatus::Queued);

    let again = use_cases.retry_failed_job("job-1").await.unwrap_err();
    assert_eq!(again.code, JOB_NOT_RETRYABLE);
}

#[tokio::test]
async fn an_exhausted_job_can_be_retried_and_an_unknown_one_cannot() {
    let mut exhausted = make_job("job-2", JobType::Embedding, Map::new(), None);
    exhausted.status = JobStatus::Failed;
    exhausted.attempts = 3;
    exhausted.max_attempts = 3;
    let jobs = Arc::new(StoredJobs(Mutex::new(vec![exhausted])));
    let use_cases = JobsUseCases::new(jobs.clone(), Arc::new(FakeClock::default()));

    let retried = use_cases.retry_failed_job("job-2").await.unwrap();
    assert_eq!((retried.status, retried.attempts), (JobStatus::Queued, 0));
    assert_eq!(jobs.0.lock()[0].status, JobStatus::Queued);
    assert!(use_cases.retry_failed_job("missing").await.is_err());
}
