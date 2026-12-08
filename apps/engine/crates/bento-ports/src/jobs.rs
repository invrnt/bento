//! Port of `bento/ports/jobs.py`. Owner: see docs/architecture/rust-migration.md.
//!
//! Python's `SelectiveJobQueuePort.claim_next` widens `JobQueuePort.claim_next` with `types` and `deferral`. Rust
//! cannot overload a supertrait method, so `JobQueuePort::claim_next` takes [`ClaimOptions`] (default: any type,
//! no deferral), which is what the plain Python `claim_next(worker_id)` means.

use std::collections::{HashMap, HashSet};

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use serde_json::{Map, Value};

use bento_domain::device::{JobDeferral, WaitReason};
use bento_domain::errors::DomainError;
use bento_domain::jobs::{Job, JobType};

/// Queued/retrying jobs (optionally of some types) as the worker sees them now.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct JobBacklog {
    pub runnable: i64,
    pub deferred: HashMap<WaitReason, i64>,
    pub scheduled: i64,
    pub next_run_after: Option<DateTime<Utc>>,
}

impl JobBacklog {
    pub fn remaining(&self) -> i64 {
        self.runnable + self.deferred.values().sum::<i64>() + self.scheduled
    }
}

/// Keyword arguments of `enqueue` that have defaults in Python.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnqueueOptions {
    /// Python default: `None`.
    pub asset_id: Option<String>,
    /// Python default: `3`.
    pub max_attempts: i64,
}

impl Default for EnqueueOptions {
    fn default() -> Self {
        Self {
            asset_id: None,
            max_attempts: 3,
        }
    }
}

/// Keyword arguments of the selective `claim_next`/`backlog` (both default to `None`).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ClaimOptions {
    /// Limits the job types; `None` means any type.
    pub types: Option<HashSet<JobType>>,
    /// Skips job classes deferred by device conditions; `None` means nothing is deferred.
    pub deferral: Option<JobDeferral>,
}

#[async_trait]
pub trait JobQueuePort: Send + Sync {
    async fn enqueue(
        &self,
        r#type: JobType,
        priority: i64,
        payload: Map<String, Value>,
        options: EnqueueOptions,
    ) -> Result<Job, DomainError>;

    async fn get(&self, job_id: &str) -> Result<Option<Job>, DomainError>;

    async fn save(&self, job: &Job) -> Result<(), DomainError>;

    /// `(jobs, next_cursor)`. Python defaults: `cursor = None`, `limit = 50`.
    async fn list(&self, cursor: Option<&str>, limit: i64) -> Result<(Vec<Job>, Option<String>), DomainError>;

    /// The next due job by priority; `options.types` limits the job types, `options.deferral` skips deferred job
    /// classes. `ClaimOptions::default()` is the plain Python `claim_next(worker_id)`.
    async fn claim_next(&self, worker_id: &str, options: ClaimOptions) -> Result<Option<Job>, DomainError>;

    /// Recover jobs left running by a worker that is no longer alive (`Job.abandon`): requeued, or failed once
    /// abandoned `MAX_ABANDONED_RUNS` times. Returns them in their new state.
    async fn release_abandoned(&self, worker_id: &str) -> Result<Vec<Job>, DomainError>;
}

/// A queue that can claim by job type and skip jobs deferred by device conditions.
#[async_trait]
pub trait SelectiveJobQueuePort: JobQueuePort {
    async fn backlog(&self, options: ClaimOptions) -> Result<JobBacklog, DomainError>;
}

#[async_trait]
pub trait ActiveJobsPort: Send + Sync {
    /// Whether the asset has queued, running, or retrying jobs of these types (other than `exclude_job_id`).
    async fn has_active(
        &self,
        asset_id: &str,
        types: &HashSet<JobType>,
        exclude_job_id: Option<&str>,
    ) -> Result<bool, DomainError>;
}

#[async_trait]
pub trait JobWakePort: Send + Sync {
    /// Make every retrying job of this type that is not running due now, without spending an attempt.
    /// Returns how many jobs were woken.
    async fn wake(&self, r#type: JobType) -> Result<i64, DomainError>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backlog_remaining_sums_every_bucket() {
        let backlog = JobBacklog {
            runnable: 2,
            deferred: HashMap::new(),
            scheduled: 3,
            next_run_after: None,
        };
        assert_eq!(backlog.remaining(), 5);
        assert_eq!(JobBacklog::default().remaining(), 0);
        assert_eq!(EnqueueOptions::default().max_attempts, 3);
    }
}
