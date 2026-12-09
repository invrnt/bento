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

    /// Queue several jobs (`(type, priority, payload, options)` each). Queues may commit them in one transaction;
    /// the default queues them one by one.
    async fn enqueue_many(&self, jobs: Vec<NewJob>) -> Result<Vec<Job>, DomainError> {
        let mut queued = Vec::with_capacity(jobs.len());
        for job in jobs {
            queued.push(self.enqueue(job.r#type, job.priority, job.payload, job.options).await?);
        }
        Ok(queued)
    }
}

/// One job for [`JobQueuePort::enqueue_many`].
#[derive(Debug, Clone, PartialEq)]
pub struct NewJob {
    pub r#type: JobType,
    pub priority: i64,
    pub payload: Map<String, Value>,
    pub options: EnqueueOptions,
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

    /// Which of `asset_ids` have queued, running, or retrying jobs of these types. The default asks per asset.
    async fn active_asset_ids(
        &self,
        asset_ids: &[String],
        types: &HashSet<JobType>,
    ) -> Result<HashSet<String>, DomainError> {
        let mut active = HashSet::new();
        for asset_id in asset_ids {
            if self.has_active(asset_id, types, None).await? {
                active.insert(asset_id.clone());
            }
        }
        Ok(active)
    }
}

#[async_trait]
pub trait JobWakePort: Send + Sync {
    /// Make every retrying job of this type that is not running due now, without spending an attempt.
    /// Returns how many jobs were woken.
    async fn wake(&self, r#type: JobType) -> Result<i64, DomainError>;
}

// Activity (`GET /api/work/summary`, Rust engine only) ---------------------------------------------------------------

/// Jobs of some types: what is still to do, and what finished since the oldest of those was queued (the "batch").
#[derive(Debug, Clone, PartialEq, Default)]
pub struct WorkCounts {
    /// Queued, running or retrying.
    pub outstanding: i64,
    pub running: i64,
    /// `created_at` of the oldest outstanding job; `None` when nothing is outstanding.
    pub batch_started_at: Option<DateTime<Utc>>,
    /// Succeeded or failed for good since `batch_started_at`.
    pub finished: i64,
}

/// Jobs that succeeded since some instant, for a moving-window rate.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct WorkCompletions {
    pub count: i64,
    pub oldest: Option<DateTime<Utc>>,
    pub newest: Option<DateTime<Utc>>,
}

/// A job that failed (for good, or waiting for its automatic retry) and was not superseded by a later job of the same
/// type for the same file.
#[derive(Debug, Clone, PartialEq)]
pub struct FailedWork {
    pub job_id: String,
    pub job_type: JobType,
    pub asset_id: Option<String>,
    /// The asset's display file name (never a path).
    pub file_name: Option<String>,
    pub error: Option<String>,
    pub failed_at: DateTime<Utc>,
    pub can_retry: bool,
    /// When a `retrying` job runs again on its own; `None` once it failed for good.
    pub next_retry_at: Option<DateTime<Utc>>,
}

/// A repair (`reindex` job) still queued or running, or whose queued work is not done yet.
#[derive(Debug, Clone, PartialEq)]
pub struct RepairWork {
    pub job: Job,
    /// Jobs queued by the repair (payload `repair_id`).
    pub total: i64,
    /// Of those, succeeded or failed for good.
    pub done: i64,
}

#[async_trait]
pub trait WorkStatsPort: Send + Sync {
    async fn counts(&self, types: &HashSet<JobType>) -> Result<WorkCounts, DomainError>;

    async fn completions_since(
        &self,
        types: &HashSet<JobType>,
        since: DateTime<Utc>,
    ) -> Result<WorkCompletions, DomainError>;

    /// The display file name of the asset of a running job of these types (the oldest claim first).
    async fn running_file_name(&self, types: &HashSet<JobType>) -> Result<Option<String>, DomainError>;

    /// Newest first, at most `limit`.
    async fn failed(&self, limit: i64) -> Result<Vec<FailedWork>, DomainError>;

    /// Repairs in progress, newest first.
    async fn active_repairs(&self) -> Result<Vec<RepairWork>, DomainError>;

    /// Remove the repair's work that has not started (its queued `reindex` job and the jobs it queued). Returns how
    /// many jobs were removed; running jobs finish.
    async fn cancel_repair(&self, repair_id: &str) -> Result<i64, DomainError>;
}

/// The global background-work pause, persisted on this device.
#[async_trait]
pub trait WorkPausePort: Send + Sync {
    async fn paused(&self) -> Result<bool, DomainError>;

    async fn set_paused(&self, paused: bool) -> Result<(), DomainError>;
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
