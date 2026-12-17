//! Activity: what background work is doing, grouped by purpose (`GET /api/work/summary`), the global pause, and
//! search index repairs (`POST /api/admin/reindex`, its estimate and cancel). Rust engine only.
//!
//! Contract: `docs/api/jobs-events-contract.md` §Activity. Every number comes from the database (the `jobs` table,
//! the smart search status), so it survives worker restarts and is not limited to one page of `GET /api/jobs`.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, LazyLock};

use chrono::{DateTime, Duration, Utc};
use regex::Regex;
use serde::Serialize;

use bento_domain::activity::THROUGHPUT_WINDOW_SECONDS;
use bento_domain::errors::DomainError;
use bento_domain::jobs::{JobPriority, JobStatus, JobType, RepairScope, WorkGroup, work_group};
use bento_domain::smart_search::SmartSearchState;
use bento_ports::jobs::{EnqueueOptions, FailedWork, JobQueuePort, RepairWork, WorkPausePort, WorkStatsPort};
use bento_ports::models::SmartSearchStatusRepositoryPort;
use bento_ports::repositories::ClockPort;

use crate::indexing::reindex::ReindexService;

/// Repairs only queue other jobs: run them before the indexing backlog they would otherwise wait behind.
pub const REPAIR_PRIORITY: i64 = JobPriority::Metadata as i64;
/// At most this many failures are listed.
pub const MAX_ATTENTION: i64 = 50;
const MAX_MESSAGE_CHARS: usize = 300;
/// A rate needs at least this many completions in the window.
const MIN_RATE_SAMPLES: i64 = 2;
/// Seconds per indexing job when nothing ran recently (an embedding takes about 2 s on a laptop CPU).
const DEFAULT_SECONDS_PER_JOB: f64 = 2.0;
/// Completions measured for the repair estimate.
const ESTIMATE_WINDOW_SECONDS: i64 = 3600;
const MIN_ESTIMATE_SAMPLES: i64 = 5;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum HeadlineState {
    Idle,
    Working,
    Paused,
    Attention,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum GroupState {
    Active,
    Idle,
    Paused,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RepairState {
    Queued,
    Running,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Headline {
    pub state: HeadlineState,
    pub group: Option<WorkGroup>,
    pub eta_seconds: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct GroupSummary {
    pub id: WorkGroup,
    pub state: GroupState,
    pub done: i64,
    pub total: i64,
    pub rate_per_min: Option<f64>,
    pub eta_seconds: Option<i64>,
    /// The display file name of what runs now (never a job id or a path).
    pub current_item: Option<String>,
    /// Uploads and downloads only (the transfer meter); `None` elsewhere or when unknown.
    pub bytes_done: Option<i64>,
    pub bytes_total: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct AttentionWork {
    pub job_id: String,
    pub group: WorkGroup,
    pub file_name: Option<String>,
    pub asset_id: Option<String>,
    /// Stable code the UI maps to a localized message: see [`error_code`].
    pub error_code: String,
    /// Readable English detail without paths.
    pub message: String,
    pub failed_at: String,
    pub can_retry: bool,
    /// When the job retries on its own (`retrying`); `None` once it failed for good.
    pub next_retry_at: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct RepairSummary {
    pub id: String,
    pub scope: RepairScope,
    pub state: RepairState,
    pub done: i64,
    pub total: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct WorkSummary {
    pub paused: bool,
    pub headline: Headline,
    /// Every group, in a fixed order.
    pub groups: Vec<GroupSummary>,
    /// The idle groups.
    pub up_to_date: Vec<WorkGroup>,
    pub attention: Vec<AttentionWork>,
    pub repair: Option<RepairSummary>,
}

/// `POST /api/admin/reindex`: the repair queued now, or the one of the same scope already in progress.
#[derive(Debug, Clone, PartialEq)]
pub struct RepairStart {
    pub repair_id: String,
    pub created: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct RepairEstimate {
    pub scope: RepairScope,
    pub files: i64,
    pub estimated_seconds: Option<i64>,
}

pub struct WorkService {
    stats: Arc<dyn WorkStatsPort>,
    pause: Arc<dyn WorkPausePort>,
    jobs: Arc<dyn JobQueuePort>,
    clock: Arc<dyn ClockPort>,
    /// The persisted smart search status: while `indexing`, its `indexing.done/total` (vectors in the space vs
    /// indexable files) is the smart search progress.
    pub smart_search: Option<Arc<dyn SmartSearchStatusRepositoryPort>>,
    /// Plans repairs for the estimate.
    pub reindex: Option<Arc<ReindexService>>,
}

impl WorkService {
    pub fn new(
        stats: Arc<dyn WorkStatsPort>,
        pause: Arc<dyn WorkPausePort>,
        jobs: Arc<dyn JobQueuePort>,
        clock: Arc<dyn ClockPort>,
    ) -> Self {
        Self {
            stats,
            pause,
            jobs,
            clock,
            smart_search: None,
            reindex: None,
        }
    }

    pub async fn summary(&self) -> Result<WorkSummary, DomainError> {
        let paused = self.pause.paused().await?;
        let now = self.clock.now();
        let smart_search = match &self.smart_search {
            Some(repository) => Some(repository.load().await?),
            None => None,
        };
        let mut groups = Vec::with_capacity(WorkGroup::ALL.len());
        for group in WorkGroup::ALL {
            let types: HashSet<JobType> = group.job_types().into_iter().collect();
            let counts = self.stats.counts(&types).await?;
            let (mut done, mut total) = (counts.finished, counts.finished + counts.outstanding);
            let mut busy = counts.outstanding > 0;
            let mut held = false;
            if *group == WorkGroup::SmartSearch
                && let Some(status) = &smart_search
            {
                match status.state {
                    SmartSearchState::Indexing if status.indexed_total > 0 => {
                        (done, total) = (status.indexed_done.min(status.indexed_total), status.indexed_total);
                        busy = true;
                    }
                    SmartSearchState::Downloading | SmartSearchState::Verifying | SmartSearchState::Starting => {
                        busy = true;
                    }
                    SmartSearchState::Paused => held = true,
                    _ => {}
                }
            }
            let state = if !busy && !held {
                GroupState::Idle
            } else if held || (paused && !group.runs_while_paused()) {
                GroupState::Paused
            } else {
                GroupState::Active
            };
            let (rate_per_min, eta_seconds, current_item) = if state == GroupState::Active {
                let completions = self
                    .stats
                    .completions_since(&types, now - Duration::seconds(THROUGHPUT_WINDOW_SECONDS))
                    .await?;
                let rate = rate_per_minute(completions.count, completions.oldest, now);
                (
                    rate,
                    eta_seconds(total - done, rate),
                    self.stats.running_file_name(&types).await?,
                )
            } else {
                (None, None, None)
            };
            groups.push(GroupSummary {
                id: *group,
                state,
                done: if state == GroupState::Idle { 0 } else { done },
                total: if state == GroupState::Idle { 0 } else { total },
                rate_per_min,
                eta_seconds,
                current_item,
                bytes_done: None,
                bytes_total: None,
            });
        }
        let attention: Vec<AttentionWork> = self
            .stats
            .failed(MAX_ATTENTION)
            .await?
            .iter()
            .map(attention_item)
            .collect();
        let repair = self.stats.active_repairs().await?.first().map(repair_summary);
        let up_to_date = groups
            .iter()
            .filter(|group| group.state == GroupState::Idle)
            .map(|group| group.id)
            .collect();
        let headline = headline(paused, &groups, !attention.is_empty());
        Ok(WorkSummary {
            paused,
            headline,
            groups,
            up_to_date,
            attention,
            repair,
        })
    }

    pub async fn pause(&self) -> Result<WorkSummary, DomainError> {
        self.pause.set_paused(true).await?;
        self.summary().await
    }

    pub async fn resume(&self) -> Result<WorkSummary, DomainError> {
        self.pause.set_paused(false).await?;
        self.summary().await
    }

    /// Queue a repair, unless one with the same scope is already queued or running (then that one is returned).
    pub async fn reindex(&self, scope: RepairScope) -> Result<RepairStart, DomainError> {
        let existing = self
            .stats
            .active_repairs()
            .await?
            .into_iter()
            .find(|repair| RepairScope::of_payload(&repair.job.payload) == Some(scope));
        if let Some(repair) = existing {
            return Ok(RepairStart {
                repair_id: repair.job.id,
                created: false,
            });
        }
        let job = self
            .jobs
            .enqueue(
                JobType::Reindex,
                REPAIR_PRIORITY,
                scope.payload(),
                EnqueueOptions::default(),
            )
            .await?;
        Ok(RepairStart {
            repair_id: job.id,
            created: true,
        })
    }

    pub async fn estimate(&self, scope: RepairScope) -> Result<RepairEstimate, DomainError> {
        let Some(reindex) = &self.reindex else {
            return Ok(RepairEstimate {
                scope,
                files: 0,
                estimated_seconds: None,
            });
        };
        let plan = reindex.estimate_jobs(scope == RepairScope::MissingOnly).await?;
        let types: HashSet<JobType> = [JobType::Embedding, JobType::Ocr, JobType::TextExtract].into();
        let now = self.clock.now();
        let recent = self
            .stats
            .completions_since(&types, now - Duration::seconds(ESTIMATE_WINDOW_SECONDS))
            .await?;
        let measured = match (recent.oldest, recent.newest) {
            (Some(oldest), Some(newest)) if recent.count >= MIN_ESTIMATE_SAMPLES && newest > oldest => {
                Some((newest - oldest).num_milliseconds() as f64 / 1000.0 / (recent.count - 1) as f64)
            }
            _ => None,
        };
        let seconds = plan.jobs as f64 * measured.unwrap_or(DEFAULT_SECONDS_PER_JOB);
        Ok(RepairEstimate {
            scope,
            files: plan.files,
            estimated_seconds: Some(seconds.ceil() as i64),
        })
    }

    /// Remove the repair's queued work; returns how many jobs were removed (`job_not_found` for an unknown id).
    pub async fn cancel_repair(&self, repair_id: &str) -> Result<i64, DomainError> {
        self.stats.cancel_repair(repair_id).await
    }
}

/// Completions per minute over the window (from the oldest completion in it to now), or `None` with too few.
pub fn rate_per_minute(count: i64, oldest: Option<DateTime<Utc>>, now: DateTime<Utc>) -> Option<f64> {
    let oldest = oldest?;
    if count < MIN_RATE_SAMPLES {
        return None;
    }
    let seconds = ((now - oldest).num_milliseconds() as f64 / 1000.0).max(60.0);
    let rate = count as f64 * 60.0 / seconds;
    Some((rate * 10.0).round() / 10.0)
}

pub fn eta_seconds(remaining: i64, rate_per_min: Option<f64>) -> Option<i64> {
    let rate = rate_per_min.filter(|rate| *rate > 0.0)?;
    Some((remaining.max(0) as f64 * 60.0 / rate).ceil() as i64)
}

fn headline(paused: bool, groups: &[GroupSummary], attention: bool) -> Headline {
    if paused {
        let group = groups
            .iter()
            .find(|group| group.state == GroupState::Paused)
            .map(|group| group.id);
        return Headline {
            state: HeadlineState::Paused,
            group,
            eta_seconds: None,
        };
    }
    let active: Vec<&GroupSummary> = groups
        .iter()
        .filter(|group| group.state == GroupState::Active)
        .collect();
    if let Some(longest) = active
        .iter()
        .copied()
        .max_by_key(|group| group.eta_seconds.unwrap_or(-1))
    {
        // The longest known wait; with no ETA anywhere, the first active group.
        let longest = if longest.eta_seconds.is_some() {
            longest
        } else {
            active[0]
        };
        return Headline {
            state: HeadlineState::Working,
            group: Some(longest.id),
            eta_seconds: longest.eta_seconds,
        };
    }
    Headline {
        state: if attention {
            HeadlineState::Attention
        } else {
            HeadlineState::Idle
        },
        group: None,
        eta_seconds: None,
    }
}

fn repair_summary(repair: &RepairWork) -> RepairSummary {
    RepairSummary {
        id: repair.job.id.clone(),
        scope: RepairScope::of_payload(&repair.job.payload).unwrap_or(RepairScope::All),
        state: if matches!(repair.job.status, JobStatus::Queued | JobStatus::Retrying) {
            RepairState::Queued
        } else {
            RepairState::Running
        },
        done: repair.done,
        total: repair.total,
    }
}

fn attention_item(failed: &FailedWork) -> AttentionWork {
    // Control jobs (`reindex`, `reembed`) only feed the search index.
    let group = work_group(failed.job_type).unwrap_or(WorkGroup::SmartSearch);
    AttentionWork {
        job_id: failed.job_id.clone(),
        group,
        file_name: failed.file_name.clone(),
        asset_id: failed.asset_id.clone(),
        error_code: error_code(failed.error.as_deref(), group),
        message: readable_message(failed.error.as_deref()),
        failed_at: isoformat(&failed.failed_at),
        can_retry: failed.can_retry,
        next_retry_at: failed.next_retry_at.as_ref().map(isoformat),
    }
}

static PATH: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"(?:[A-Za-z]:\\[^\s'"]*|~?/(?:[^\s/'"]+/)+[^\s/'"]*)"#).expect("valid regex"));
static MISSING: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)asset_not_found|path_not_found|blob_not_found|no such file|not found|does not exist|missing file")
        .expect("valid regex")
});
/// SQLite's "database or disk is full", ENOSPC (os error 28) and Windows' ERROR_DISK_FULL (os error 112).
static DISK_FULL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)disk is full|disk full|no space left|not enough space|os error 28\b|os error 112\b|storage ?full")
        .expect("valid regex")
});
static CORRUPT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)corrupt|damaged|truncated|invalid (?:image|data|header|file)|bad header|cannot decode|could not decode|failed to decode|decod(?:e|ing) error|unsupported (?:image|format)|malformed|not a valid",
    )
    .expect("valid regex")
});

/// Whether an error text says the disk is full (SQLite, ENOSPC, Windows' ERROR_DISK_FULL).
pub fn is_disk_full(text: &str) -> bool {
    DISK_FULL.is_match(text)
}

/// Codes `attention[].error_code` can take besides `<group>_failed`.
pub const FILE_MISSING: &str = "file_missing";
pub const FILE_CORRUPT: &str = "file_corrupt";
pub const DISK_FULL_CODE: &str = "disk_full";

/// The code the UI maps to a message:
/// - `job_abandoned_repeatedly` (the worker stopped during the job too often);
/// - `file_missing` (the file or its stored copy is gone: `asset_not_found`, `path_not_found`, "No such file", ...);
/// - `disk_full` (this computer ran out of disk space: SQLite, staging or the cache could not write);
/// - `file_corrupt` (the file could not be decoded or read);
/// - otherwise `<group>_failed` (`smart_search_failed`, `uploads_failed`, `downloads_failed`,
///   `text_extraction_failed`, `thumbnails_failed`, `sync_failed`, `trash_failed`).
pub fn error_code(error: Option<&str>, group: WorkGroup) -> String {
    let text = error.map(str::trim).unwrap_or("");
    if text == bento_domain::jobs::JOB_ABANDONED_REPEATEDLY {
        return text.to_owned();
    }
    if DISK_FULL.is_match(text) {
        return DISK_FULL_CODE.to_owned();
    }
    if MISSING.is_match(text) {
        return FILE_MISSING.to_owned();
    }
    if CORRUPT.is_match(text) {
        return FILE_CORRUPT.to_owned();
    }
    format!("{}_failed", group.as_str())
}

/// The stored error without file system paths, one line, at most `MAX_MESSAGE_CHARS` characters.
pub fn readable_message(error: Option<&str>) -> String {
    let text = error
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .unwrap_or("The job failed");
    let cleaned = PATH.replace_all(text, "<path>");
    let line = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    line.chars().take(MAX_MESSAGE_CHARS).collect()
}

fn isoformat(value: &DateTime<Utc>) -> String {
    use chrono::Timelike;
    if value.nanosecond() / 1_000 == 0 {
        value.format("%Y-%m-%dT%H:%M:%S+00:00").to_string()
    } else {
        value.format("%Y-%m-%dT%H:%M:%S%.6f+00:00").to_string()
    }
}

/// How many files and jobs a repair would queue now.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct RepairPlan {
    pub files: i64,
    pub jobs: i64,
}

impl ReindexService {
    /// [`ReindexService::estimate`] with the job count too (for the time estimate).
    pub async fn estimate_jobs(&self, missing_only: bool) -> Result<RepairPlan, DomainError> {
        let (files, jobs) = self.planned_counts(missing_only).await?;
        Ok(RepairPlan { files, jobs })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use async_trait::async_trait;
    use bento_domain::jobs::Job;
    use bento_domain::smart_search::SmartSearchStatus;
    use bento_ports::jobs::{ClaimOptions, WorkCompletions, WorkCounts};
    use bento_ports::models::ModelInstallRecord;
    use chrono::TimeZone;
    use parking_lot::Mutex;
    use serde_json::{Map, Value, json};

    fn now() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 12, 8, 23, 30, 0).unwrap()
    }

    struct Clock;

    impl ClockPort for Clock {
        fn now(&self) -> DateTime<Utc> {
            now()
        }
    }

    #[derive(Default)]
    struct Stats {
        counts: HashMap<WorkGroup, WorkCounts>,
        completions: HashMap<WorkGroup, WorkCompletions>,
        running: HashMap<WorkGroup, String>,
        failed: Vec<FailedWork>,
        repairs: Mutex<Vec<RepairWork>>,
    }

    fn group_of(types: &HashSet<JobType>) -> Option<WorkGroup> {
        types.iter().next().and_then(|job_type| work_group(*job_type))
    }

    #[async_trait]
    impl WorkStatsPort for Stats {
        async fn counts(&self, types: &HashSet<JobType>) -> Result<WorkCounts, DomainError> {
            Ok(group_of(types)
                .and_then(|group| self.counts.get(&group).cloned())
                .unwrap_or_default())
        }

        async fn completions_since(
            &self,
            types: &HashSet<JobType>,
            _since: DateTime<Utc>,
        ) -> Result<WorkCompletions, DomainError> {
            Ok(group_of(types)
                .and_then(|group| self.completions.get(&group).cloned())
                .unwrap_or_default())
        }

        async fn running_file_name(&self, types: &HashSet<JobType>) -> Result<Option<String>, DomainError> {
            Ok(group_of(types).and_then(|group| self.running.get(&group).cloned()))
        }

        async fn failed(&self, _limit: i64) -> Result<Vec<FailedWork>, DomainError> {
            Ok(self.failed.clone())
        }

        async fn active_repairs(&self) -> Result<Vec<RepairWork>, DomainError> {
            Ok(self.repairs.lock().clone())
        }

        async fn cancel_repair(&self, repair_id: &str) -> Result<i64, DomainError> {
            let mut repairs = self.repairs.lock();
            let before = repairs.len();
            repairs.retain(|repair| repair.job.id != repair_id);
            if repairs.len() == before {
                return Err(DomainError::job_not_found(repair_id));
            }
            Ok(1)
        }
    }

    #[derive(Default)]
    struct Pause(Mutex<bool>);

    #[async_trait]
    impl WorkPausePort for Pause {
        async fn paused(&self) -> Result<bool, DomainError> {
            Ok(*self.0.lock())
        }

        async fn set_paused(&self, paused: bool) -> Result<(), DomainError> {
            *self.0.lock() = paused;
            Ok(())
        }
    }

    /// Queued reindex jobs become active repairs, as the SQL adapter reports them.
    struct Jobs(Arc<Stats>);

    #[async_trait]
    impl JobQueuePort for Jobs {
        async fn enqueue(
            &self,
            r#type: JobType,
            priority: i64,
            payload: Map<String, Value>,
            options: EnqueueOptions,
        ) -> Result<Job, DomainError> {
            let mut repairs = self.0.repairs.lock();
            let job = Job::new(
                format!("job_{}", repairs.len() + 1),
                r#type,
                JobStatus::Queued,
                priority,
                payload,
                0,
                options.max_attempts,
                now(),
                now(),
            )?;
            repairs.insert(
                0,
                RepairWork {
                    job: job.clone(),
                    total: 0,
                    done: 0,
                },
            );
            Ok(job)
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

    struct Status(SmartSearchStatus);

    #[async_trait]
    impl SmartSearchStatusRepositoryPort for Status {
        async fn load(&self) -> Result<SmartSearchStatus, DomainError> {
            Ok(self.0.clone())
        }

        async fn replace(&self, _expected: &SmartSearchStatus, _new: &SmartSearchStatus) -> Result<bool, DomainError> {
            Ok(false)
        }

        async fn set_download_progress(&self, _space_id: &str, _bytes_done: i64) -> Result<bool, DomainError> {
            Ok(false)
        }

        async fn set_index_progress(&self, _space_id: &str, _done: i64, _total: i64) -> Result<bool, DomainError> {
            Ok(false)
        }

        async fn save_install(&self, _record: &ModelInstallRecord) -> Result<(), DomainError> {
            Ok(())
        }

        async fn installs(&self) -> Result<Vec<ModelInstallRecord>, DomainError> {
            Ok(Vec::new())
        }

        async fn delete_installs(&self, _model_id: &str, _revision: Option<&str>) -> Result<(), DomainError> {
            Ok(())
        }
    }

    fn service(stats: Stats) -> (WorkService, Arc<Stats>, Arc<Pause>) {
        let stats = Arc::new(stats);
        let pause = Arc::new(Pause::default());
        let service = WorkService::new(
            stats.clone(),
            pause.clone(),
            Arc::new(Jobs(stats.clone())),
            Arc::new(Clock),
        );
        (service, stats, pause)
    }

    fn indexing() -> Stats {
        let mut stats = Stats::default();
        stats.counts.insert(
            WorkGroup::SmartSearch,
            WorkCounts {
                outstanding: 1440,
                running: 1,
                batch_started_at: Some(now() - Duration::hours(1)),
                finished: 576,
            },
        );
        stats.completions.insert(
            WorkGroup::SmartSearch,
            WorkCompletions {
                count: 300,
                oldest: Some(now() - Duration::seconds(600)),
                newest: Some(now()),
            },
        );
        stats.running.insert(WorkGroup::SmartSearch, "IMG_2041.HEIC".into());
        stats.counts.insert(
            WorkGroup::Uploads,
            WorkCounts {
                outstanding: 3,
                running: 1,
                batch_started_at: Some(now()),
                finished: 0,
            },
        );
        stats
    }

    #[tokio::test]
    async fn summary_groups_real_totals_with_rate_and_eta() {
        let (service, ..) = service(indexing());
        let summary = service.summary().await.unwrap();
        let value = serde_json::to_value(&summary).unwrap();
        assert_eq!(value["paused"], json!(false));
        assert_eq!(
            value["groups"][0],
            json!({"id": "smart_search", "state": "active", "done": 576, "total": 2016, "rate_per_min": 30.0,
                   "eta_seconds": 2880, "current_item": "IMG_2041.HEIC", "bytes_done": null, "bytes_total": null})
        );
        assert_eq!(value["groups"][1]["state"], "active");
        assert_eq!(value["groups"][1]["rate_per_min"], Value::Null);
        assert_eq!(
            value["headline"],
            json!({"state": "working", "group": "smart_search", "eta_seconds": 2880})
        );
        assert_eq!(
            value["up_to_date"],
            json!(["downloads", "text_extraction", "thumbnails", "sync", "trash"])
        );
        assert_eq!(value["attention"], json!([]));
        assert_eq!(value["repair"], Value::Null);
    }

    #[tokio::test]
    async fn smart_search_progress_comes_from_the_indexing_status() {
        let (mut service, ..) = service(indexing());
        service.smart_search = Some(Arc::new(Status(SmartSearchStatus {
            state: SmartSearchState::Indexing,
            space_id: Some("space".into()),
            indexed_done: 412,
            indexed_total: 2000,
            ..SmartSearchStatus::default()
        })));
        let group = &service.summary().await.unwrap().groups[0];
        assert_eq!((group.done, group.total), (412, 2000));
        assert_eq!(group.eta_seconds, Some(3176));
    }

    #[tokio::test]
    async fn pause_holds_background_groups_and_resume_releases_them() {
        let mut stats = indexing();
        stats.counts.insert(
            WorkGroup::Sync,
            WorkCounts {
                outstanding: 1,
                running: 0,
                batch_started_at: Some(now()),
                finished: 0,
            },
        );
        let (service, _, pause) = service(stats);
        let summary = service.pause().await.unwrap();
        assert!(summary.paused && *pause.0.lock());
        let states: HashMap<WorkGroup, GroupState> = summary.groups.iter().map(|g| (g.id, g.state)).collect();
        assert_eq!(states[&WorkGroup::SmartSearch], GroupState::Paused);
        assert_eq!(states[&WorkGroup::Uploads], GroupState::Paused);
        assert_eq!(states[&WorkGroup::Sync], GroupState::Active);
        assert_eq!(summary.headline.state, HeadlineState::Paused);
        assert_eq!(summary.groups[0].eta_seconds, None);

        let summary = service.resume().await.unwrap();
        assert!(!summary.paused);
        assert_eq!(summary.headline.state, HeadlineState::Working);
    }

    #[tokio::test]
    async fn failures_need_attention_with_codes_names_and_no_paths() {
        let mut stats = Stats::default();
        stats.failed = vec![
            FailedWork {
                job_id: "job_1".into(),
                job_type: JobType::Thumbnail,
                asset_id: Some("asset_1".into()),
                file_name: Some("IMG_2041.HEIC".into()),
                error: Some("cannot decode /home/someone/.config/Bento/cache/IMG_2041.HEIC: bad header".into()),
                failed_at: now(),
                can_retry: false,
                next_retry_at: None,
            },
            FailedWork {
                job_id: "job_2".into(),
                job_type: JobType::Ocr,
                asset_id: None,
                file_name: None,
                error: Some("job_abandoned_repeatedly".into()),
                failed_at: now(),
                can_retry: false,
                next_retry_at: Some(now() + Duration::minutes(10)),
            },
            FailedWork {
                job_id: "job_3".into(),
                job_type: JobType::RemoteUpload,
                asset_id: None,
                file_name: None,
                error: Some("Telegram said no".into()),
                failed_at: now(),
                can_retry: true,
                next_retry_at: None,
            },
        ];
        let (service, ..) = service(stats);
        let summary = service.summary().await.unwrap();
        assert_eq!(summary.headline.state, HeadlineState::Attention);
        let value = serde_json::to_value(&summary.attention).unwrap();
        assert_eq!(
            value[0],
            json!({"job_id": "job_1", "group": "thumbnails", "file_name": "IMG_2041.HEIC", "asset_id": "asset_1",
                   "error_code": "file_corrupt", "message": "cannot decode <path> bad header",
                   "failed_at": "2026-12-08T23:30:00+00:00", "can_retry": false, "next_retry_at": null})
        );
        assert_eq!(value[1]["error_code"], "job_abandoned_repeatedly");
        assert_eq!(value[1]["group"], "text_extraction");
        assert_eq!(value[1]["next_retry_at"], "2026-12-08T23:40:00+00:00");
        assert_eq!(value[2]["error_code"], "uploads_failed");
    }

    #[test]
    fn error_codes_the_ui_knows() {
        let code = |text: &str| error_code(Some(text), WorkGroup::Thumbnails);
        assert_eq!(code("asset_not_found"), "file_missing");
        assert_eq!(code("Asset not found"), "file_missing");
        assert_eq!(code("No such file or directory (os error 2)"), "file_missing");
        assert_eq!(code("path_not_found"), "file_missing");
        assert_eq!(code("image decoding error: truncated"), "file_corrupt");
        assert_eq!(code("job_abandoned_repeatedly"), "job_abandoned_repeatedly");
        assert_eq!(code("sqlite error: database is locked"), "thumbnails_failed");
        assert_eq!(code("sqlite error: database or disk is full"), "disk_full");
        assert_eq!(code("No space left on device (os error 28)"), "disk_full");
        assert_eq!(
            code("There is not enough space on the disk. (os error 112)"),
            "disk_full"
        );
        assert_eq!(code("connection reset (os error 2810)"), "thumbnails_failed");
        assert_eq!(error_code(None, WorkGroup::Sync), "sync_failed");
    }

    #[tokio::test]
    async fn reindex_is_idempotent_per_scope_and_cancel_removes_the_repair() {
        let (service, stats, _) = service(Stats::default());
        let first = service.reindex(RepairScope::MissingOnly).await.unwrap();
        assert!(first.created);
        let again = service.reindex(RepairScope::MissingOnly).await.unwrap();
        assert_eq!(
            again,
            RepairStart {
                repair_id: first.repair_id.clone(),
                created: false
            }
        );
        let all = service.reindex(RepairScope::All).await.unwrap();
        assert!(all.created && all.repair_id != first.repair_id);
        assert_eq!(stats.repairs.lock().len(), 2);

        let summary = service.summary().await.unwrap();
        let repair = summary.repair.unwrap();
        assert_eq!(
            (repair.id, repair.scope, repair.state),
            (all.repair_id.clone(), RepairScope::All, RepairState::Queued)
        );

        assert_eq!(service.cancel_repair(&first.repair_id).await.unwrap(), 1);
        assert_eq!(
            service.cancel_repair(&first.repair_id).await.unwrap_err().code,
            "job_not_found"
        );
        // Cancelled: a new request queues a new repair.
        assert!(service.reindex(RepairScope::MissingOnly).await.unwrap().created);
    }

    #[test]
    fn rate_and_eta() {
        assert_eq!(rate_per_minute(1, Some(now()), now()), None);
        assert_eq!(
            rate_per_minute(30, Some(now() - Duration::seconds(600)), now()),
            Some(3.0)
        );
        // A burst within a minute is spread over at least one minute.
        assert_eq!(
            rate_per_minute(10, Some(now() - Duration::seconds(5)), now()),
            Some(10.0)
        );
        assert_eq!(eta_seconds(90, Some(30.0)), Some(180));
        assert_eq!(eta_seconds(90, None), None);
        assert_eq!(eta_seconds(0, Some(30.0)), Some(0));
    }
}
