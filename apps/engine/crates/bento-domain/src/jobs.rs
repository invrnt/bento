use chrono::{DateTime, TimeDelta, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::errors::DomainError;

crate::str_enum! {
    pub enum JobType {
        Thumbnail = "thumbnail",
        Metadata = "metadata",
        Ocr = "ocr",
        Embedding = "embedding",
        PdfThumbnail = "pdf_thumbnail",
        VideoThumbnail = "video_thumbnail",
        Reindex = "reindex",
        TelegramImport = "telegram_import",
        JournalExport = "journal_export",
        AccountReload = "account_reload",
        InboxImport = "inbox_import",
        RemoteUpload = "remote_upload",
        BackupScan = "backup_scan",
        BackupUpload = "backup_upload",
        TrashPurge = "trash_purge",
        CacheEvict = "cache_evict",
        SyncSnapshot = "sync_snapshot",
        ModelDownload = "model_download",
        Reembed = "reembed",
        TextExtract = "text_extract",
        PackThumbnails = "pack_thumbnails",
        /// Make the 720p playback copy of one video (`architecture/video-playback-copies.md`).
        VideoPlayback = "video_playback",
        /// Ingest the next batch of a Google Takeout import (`api/takeout-import-contract.md`).
        TakeoutImport = "takeout_import",
        /// Give a shared space new keys after this person removed one of their devices.
        SpaceRekey = "space_rekey",
        /// Delete what a shared space that ended left on this device.
        SpaceUnmount = "space_unmount",
        /// Copy one file to another space (`api/shared-spaces-contract.md` § 7).
        SpaceTransfer = "space_transfer",
        /// Find the faces of the next batch of photos (`design/people.md`).
        Faces = "faces",
    }
}

crate::str_enum! {
    pub enum JobStatus {
        Queued = "queued",
        Running = "running",
        Succeeded = "succeeded",
        Failed = "failed",
        Retrying = "retrying",
    }
}

/// Job priority; `value()` is the integer stored in `jobs.priority`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(into = "i64", try_from = "i64")]
pub enum JobPriority {
    BlobAsset = 0,
    Thumbnail = 1,
    Metadata = 2,
    Ocr = 3,
    Embedding = 4,
}

impl JobPriority {
    pub const ALL: &'static [JobPriority] = &[
        JobPriority::BlobAsset,
        JobPriority::Thumbnail,
        JobPriority::Metadata,
        JobPriority::Ocr,
        JobPriority::Embedding,
    ];

    pub const fn value(self) -> i64 {
        self as i64
    }
}

impl From<JobPriority> for i64 {
    fn from(priority: JobPriority) -> Self {
        priority.value()
    }
}

impl TryFrom<i64> for JobPriority {
    type Error = DomainError;

    fn try_from(value: i64) -> Result<Self, Self::Error> {
        JobPriority::ALL
            .iter()
            .copied()
            .find(|priority| priority.value() == value)
            .ok_or_else(|| DomainError::validation_failed("Invalid job priority", crate::details! {"value" => value}))
    }
}

/// `text_extract` runs after thumbnails and before OCR and embeddings, which read the text it stores (the queue
/// claims by priority first). Not a `JobPriority` member: an equal value would make it an alias of `METADATA`.
pub const TEXT_EXTRACT_PRIORITY: i64 = JobPriority::Metadata.value();

/// Longest queue wait between attempts, per job type, in seconds. A model download waiting for the network must
/// resume soon after the network returns: uncapped doubling left it up to 32 min late near the end of its budget.
pub const RETRY_DELAY_CAPS: &[(JobType, i64)] = &[(JobType::ModelDownload, 2 * 60)];

/// The cap of [`RETRY_DELAY_CAPS`] for `job_type`, if any.
pub fn retry_delay_cap(job_type: JobType) -> Option<TimeDelta> {
    RETRY_DELAY_CAPS
        .iter()
        .find(|(kind, _)| *kind == job_type)
        .map(|(_, seconds)| TimeDelta::seconds(*seconds))
}

/// Times a job may be found `running` after its worker died (crash, OOM, native fault, the OS killing the process)
/// before it fails instead of running again: a file that kills the worker would otherwise stall the queue forever.
pub const MAX_ABANDONED_RUNS: i64 = 5;

/// `Job.error` of a job failed by `MAX_ABANDONED_RUNS`; clients map it to a localized message.
pub const JOB_ABANDONED_REPEATEDLY: &str = "job_abandoned_repeatedly";

/// Default `base_delay` of [`retry_delay`] and [`Job::fail`].
pub fn default_base_delay() -> TimeDelta {
    TimeDelta::seconds(30)
}

/// Queue wait before attempt `attempts + 1`: doubling from `base_delay`, capped per type.
pub fn retry_delay(job_type: JobType, attempts: i64, base_delay: TimeDelta) -> TimeDelta {
    let exponent = (attempts - 1).clamp(0, 100) as u32;
    let base_micros = i128::from(base_delay.num_seconds()) * 1_000_000 + i128::from(base_delay.subsec_nanos() / 1_000);
    let delay = base_micros
        .checked_mul(1_i128 << exponent)
        .and_then(|micros| match i64::try_from(micros) {
            Ok(micros) => Some(TimeDelta::microseconds(micros)),
            Err(_) => i64::try_from(micros / 1_000).ok().and_then(TimeDelta::try_milliseconds),
        })
        .unwrap_or(TimeDelta::MAX);
    match retry_delay_cap(job_type) {
        Some(cap) => delay.min(cap),
        None => delay,
    }
}

fn add_delay(at: DateTime<Utc>, delay: TimeDelta) -> DateTime<Utc> {
    at.checked_add_signed(delay).unwrap_or(DateTime::<Utc>::MAX_UTC)
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Job {
    pub id: String,
    #[serde(rename = "type")]
    pub type_: JobType,
    pub status: JobStatus,
    pub priority: i64,
    pub payload: Map<String, Value>,
    pub attempts: i64,
    pub max_attempts: i64,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    #[serde(default)]
    pub asset_id: Option<String>,
    #[serde(default)]
    pub locked_by: Option<String>,
    #[serde(default)]
    pub locked_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub run_after: Option<DateTime<Utc>>,
    #[serde(default)]
    pub error: Option<String>,
    /// Runs cut short by the death of the worker (`abandon`). Clean stops (`release`) and failures don't count.
    #[serde(default)]
    pub abandoned: i64,
}

impl Job {
    /// A validated job with the optional fields at their defaults.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        id: impl Into<String>,
        type_: JobType,
        status: JobStatus,
        priority: i64,
        payload: Map<String, Value>,
        attempts: i64,
        max_attempts: i64,
        created_at: DateTime<Utc>,
        updated_at: DateTime<Utc>,
    ) -> Result<Self, DomainError> {
        Job {
            id: id.into(),
            type_,
            status,
            priority,
            payload,
            attempts,
            max_attempts,
            created_at,
            updated_at,
            asset_id: None,
            locked_by: None,
            locked_at: None,
            run_after: None,
            error: None,
            abandoned: 0,
        }
        .checked()
    }

    /// Construction-time invariant checks.
    pub fn validate(&self) -> Result<(), DomainError> {
        if self.id.trim().is_empty() {
            return Err(DomainError::invalid("Job id is required"));
        }
        if self.attempts < 0 {
            return Err(DomainError::invalid("Job attempts cannot be negative"));
        }
        if self.abandoned < 0 {
            return Err(DomainError::invalid("Job abandoned count cannot be negative"));
        }
        if self.max_attempts < 1 {
            return Err(DomainError::invalid("Job max_attempts must be positive"));
        }
        Ok(())
    }

    /// `self` after [`Job::validate`].
    pub fn checked(self) -> Result<Self, DomainError> {
        self.validate()?;
        Ok(self)
    }

    /// Whether a person may run this job again. A job fails for good only once its attempts are spent (or its worker
    /// died too often), so a manual retry starts over with fresh attempts: a fix in a newer version, more disk space
    /// or a file put back can make it succeed.
    pub fn can_retry(&self) -> bool {
        self.status == JobStatus::Failed
    }

    pub fn claim(&self, worker_id: &str, at: DateTime<Utc>) -> Result<Job, DomainError> {
        if !matches!(self.status, JobStatus::Queued | JobStatus::Retrying) {
            return Err(DomainError::invalid("Only queued or retrying jobs can be claimed"));
        }
        Ok(Job {
            status: JobStatus::Running,
            locked_by: Some(worker_id.to_string()),
            locked_at: Some(at),
            updated_at: at,
            ..self.clone()
        })
    }

    /// Return a job a worker stopped cleanly (shutdown, cancel, work budget) to the queue; spends no attempt and
    /// does not count as abandoned.
    pub fn release(&self, at: DateTime<Utc>) -> Result<Job, DomainError> {
        if self.status != JobStatus::Running {
            return Err(DomainError::invalid("Only running jobs can be released"));
        }
        Ok(Job {
            status: JobStatus::Retrying,
            locked_by: None,
            locked_at: None,
            run_after: Some(at),
            updated_at: at,
            ..self.clone()
        })
    }

    /// A job left running by a worker that died: back to the queue (no attempt spent) until it has been
    /// abandoned `MAX_ABANDONED_RUNS` times, then failed with `JOB_ABANDONED_REPEATEDLY` (still retryable by hand).
    pub fn abandon(&self, at: DateTime<Utc>) -> Result<Job, DomainError> {
        if self.status != JobStatus::Running {
            return Err(DomainError::invalid("Only running jobs can be abandoned"));
        }
        let abandoned = self.abandoned + 1;
        if abandoned < MAX_ABANDONED_RUNS {
            return Ok(Job {
                abandoned,
                ..self.release(at)?
            });
        }
        Ok(Job {
            status: JobStatus::Failed,
            abandoned,
            locked_by: None,
            locked_at: None,
            run_after: None,
            updated_at: at,
            error: Some(JOB_ABANDONED_REPEATEDLY.to_string()),
            ..self.clone()
        })
    }

    pub fn complete(&self, at: DateTime<Utc>) -> Job {
        Job {
            status: JobStatus::Succeeded,
            locked_by: None,
            locked_at: None,
            updated_at: at,
            error: None,
            ..self.clone()
        }
    }

    /// Spends an attempt: back to `retrying` after [`retry_delay`] while attempts remain, `failed` otherwise.
    pub fn fail(&self, error: &str, at: DateTime<Utc>, base_delay: TimeDelta) -> Job {
        let attempts = self.attempts + 1;
        if attempts < self.max_attempts {
            let delay = retry_delay(self.type_, attempts, base_delay);
            return Job {
                status: JobStatus::Retrying,
                attempts,
                locked_by: None,
                locked_at: None,
                run_after: Some(add_delay(at, delay)),
                updated_at: at,
                error: Some(error.to_string()),
                ..self.clone()
            };
        }
        Job {
            status: JobStatus::Failed,
            attempts,
            locked_by: None,
            locked_at: None,
            updated_at: at,
            error: Some(error.to_string()),
            ..self.clone()
        }
    }

    pub fn retry(&self, at: DateTime<Utc>) -> Result<Job, DomainError> {
        if !self.can_retry() {
            return Err(DomainError::job_not_retryable(self.id.clone(), self.status.as_str()));
        }
        Ok(Job {
            status: JobStatus::Queued,
            attempts: 0,
            run_after: None,
            error: None,
            abandoned: 0,
            updated_at: at,
            ..self.clone()
        })
    }

    /// Run a job waiting for its retry time now ("Reintentar ahora"). Spends no attempt.
    pub fn wake(&self, at: DateTime<Utc>) -> Result<Job, DomainError> {
        if self.status != JobStatus::Retrying || self.locked_by.is_some() {
            return Err(DomainError::invalid(
                "Only retrying jobs that are not running can be woken",
            ));
        }
        Ok(Job {
            run_after: Some(at),
            updated_at: at,
            ..self.clone()
        })
    }
}

// Activity (`GET /api/work/summary`) --------------------------------------------------------------------------------

crate::str_enum! {
    /// What a job is for, as people see it on the Activity screen. Rust engine only.
    pub enum WorkGroup {
        SmartSearch = "smart_search",
        Uploads = "uploads",
        Downloads = "downloads",
        TextExtraction = "text_extraction",
        Thumbnails = "thumbnails",
        Sync = "sync",
        Trash = "trash",
    }
}

impl WorkGroup {
    /// The job types counted in this group (control jobs such as `reindex` and `reembed` count in none).
    pub fn job_types(self) -> Vec<JobType> {
        JobType::ALL
            .iter()
            .copied()
            .filter(|job_type| work_group(*job_type) == Some(self))
            .collect()
    }

    /// Whether the global pause (`POST /api/work/pause`) leaves this group running.
    pub fn runs_while_paused(self) -> bool {
        matches!(self, WorkGroup::Sync | WorkGroup::Downloads)
    }
}

/// The Activity group of a job type, by purpose. `reindex` (a repair) and `reembed` (the smart search space
/// builder) only queue other jobs, so they belong to no group.
pub fn work_group(job_type: JobType) -> Option<WorkGroup> {
    match job_type {
        JobType::Embedding | JobType::ModelDownload => Some(WorkGroup::SmartSearch),
        JobType::RemoteUpload
        | JobType::BackupUpload
        | JobType::BackupScan
        | JobType::TakeoutImport
        | JobType::SpaceTransfer => Some(WorkGroup::Uploads),
        JobType::TelegramImport | JobType::InboxImport => Some(WorkGroup::Downloads),
        JobType::Ocr | JobType::TextExtract => Some(WorkGroup::TextExtraction),
        JobType::Thumbnail
        | JobType::PdfThumbnail
        | JobType::VideoThumbnail
        | JobType::PackThumbnails
        | JobType::VideoPlayback
        | JobType::Metadata => Some(WorkGroup::Thumbnails),
        JobType::SyncSnapshot
        | JobType::JournalExport
        | JobType::AccountReload
        | JobType::SpaceRekey
        | JobType::SpaceUnmount => Some(WorkGroup::Sync),
        JobType::TrashPurge | JobType::CacheEvict => Some(WorkGroup::Trash),
        JobType::Faces => Some(WorkGroup::SmartSearch),
        JobType::Reindex | JobType::Reembed => None,
    }
}

/// `sync_state` key (device-local) holding `"1"` while background work is paused (`POST /api/work/pause`).
pub const WORK_PAUSED_KEY: &str = "work.paused";

/// Job types the worker may still claim while background work is paused: sync, downloads people asked for, and the
/// smart search model download (it has its own pause, `POST /api/smart-search/pause`).
pub fn runs_while_paused(job_type: JobType) -> bool {
    job_type == JobType::ModelDownload || work_group(job_type).is_some_and(WorkGroup::runs_while_paused)
}

/// The job types a claim may take: `requested` (`None`: all) narrowed to [`runs_while_paused`] while paused.
pub fn claimable_types(
    requested: Option<&std::collections::HashSet<JobType>>,
    paused: bool,
) -> Option<std::collections::HashSet<JobType>> {
    if !paused {
        return requested.cloned();
    }
    let allowed = JobType::ALL
        .iter()
        .copied()
        .filter(|job_type| runs_while_paused(*job_type));
    Some(match requested {
        None => allowed.collect(),
        Some(requested) => allowed.filter(|job_type| requested.contains(job_type)).collect(),
    })
}

/// Payload key naming the repair (`reindex` job id) that queued an indexing job, so the repair can be followed and
/// cancelled.
pub const REPAIR_ID_KEY: &str = "repair_id";

crate::str_enum! {
    /// `POST /api/admin/reindex` scope: only what is missing, or everything again.
    pub enum RepairScope {
        MissingOnly = "missing_only",
        All = "all",
    }
}

impl RepairScope {
    /// The scope of a `reindex` job's payload, or `None` for jobs that are not repairs (the `text_only` backfill).
    pub fn of_payload(payload: &Map<String, Value>) -> Option<RepairScope> {
        if payload.get("text_only") == Some(&Value::Bool(true)) {
            return None;
        }
        if payload.get("missing_only") == Some(&Value::Bool(true)) {
            return Some(RepairScope::MissingOnly);
        }
        match payload.get("scope").and_then(Value::as_str) {
            Some("missing_only") => Some(RepairScope::MissingOnly),
            _ => Some(RepairScope::All),
        }
    }

    /// The `reindex` job payload of a repair with this scope.
    pub fn payload(self) -> Map<String, Value> {
        let mut payload = Map::new();
        payload.insert("scope".into(), Value::String(self.as_str().into()));
        if self == RepairScope::MissingOnly {
            payload.insert("missing_only".into(), Value::Bool(true));
        }
        payload
    }
}

#[cfg(test)]
mod work_tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn every_job_type_but_control_jobs_has_a_group() {
        for job_type in JobType::ALL {
            let control = matches!(job_type, JobType::Reindex | JobType::Reembed);
            assert_eq!(work_group(*job_type).is_none(), control, "{job_type:?}");
        }
        assert_eq!(
            WorkGroup::TextExtraction.job_types(),
            vec![JobType::Ocr, JobType::TextExtract]
        );
    }

    #[test]
    fn pause_keeps_only_sync_downloads_and_model_downloads() {
        assert_eq!(claimable_types(None, false), None);
        let paused = claimable_types(None, true).unwrap();
        assert!(paused.contains(&JobType::SyncSnapshot));
        assert!(paused.contains(&JobType::TelegramImport));
        assert!(paused.contains(&JobType::ModelDownload));
        assert!(!paused.contains(&JobType::Embedding));
        assert!(!paused.contains(&JobType::RemoteUpload));
        assert!(!paused.contains(&JobType::Thumbnail));
        let uploads: HashSet<JobType> = HashSet::from([JobType::RemoteUpload]);
        assert_eq!(claimable_types(Some(&uploads), true), Some(HashSet::new()));
        assert_eq!(claimable_types(Some(&uploads), false), Some(uploads));
    }

    #[test]
    fn repair_scope_reads_old_and_new_payloads() {
        assert_eq!(RepairScope::of_payload(&Map::new()), Some(RepairScope::All));
        let mut legacy = Map::new();
        legacy.insert("missing_only".into(), Value::Bool(true));
        assert_eq!(RepairScope::of_payload(&legacy), Some(RepairScope::MissingOnly));
        let mut backfill = Map::new();
        backfill.insert("text_only".into(), Value::Bool(true));
        assert_eq!(RepairScope::of_payload(&backfill), None);
        for scope in RepairScope::ALL {
            assert_eq!(RepairScope::of_payload(&scope.payload()), Some(*scope));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn now() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).unwrap()
    }

    fn job(status: JobStatus, attempts: i64, max_attempts: i64) -> Job {
        Job::new(
            "job-1",
            JobType::Ocr,
            status,
            3,
            Map::new(),
            attempts,
            max_attempts,
            now(),
            now(),
        )
        .unwrap()
    }

    #[test]
    fn failed_jobs_can_be_retried_with_fresh_attempts() {
        let exhausted = job(JobStatus::Failed, 3, 3);
        assert!(exhausted.can_retry());
        let retried = exhausted.retry(now()).unwrap();
        assert_eq!((retried.status, retried.attempts), (JobStatus::Queued, 0));

        for status in [
            JobStatus::Queued,
            JobStatus::Running,
            JobStatus::Retrying,
            JobStatus::Succeeded,
        ] {
            let other = job(status, 1, 3);
            assert!(!other.can_retry());
            assert_eq!(other.retry(now()).unwrap_err().code, "job_not_retryable");
        }
    }

    #[test]
    fn validation_rejects_bad_counters() {
        assert!(Job::new(" ", JobType::Ocr, JobStatus::Queued, 0, Map::new(), 0, 1, now(), now()).is_err());
        assert!(Job::new("j", JobType::Ocr, JobStatus::Queued, 0, Map::new(), -1, 1, now(), now()).is_err());
        assert!(Job::new("j", JobType::Ocr, JobStatus::Queued, 0, Map::new(), 0, 0, now(), now()).is_err());
    }

    #[test]
    fn retry_delay_doubles_and_caps() {
        let base = default_base_delay();
        assert_eq!(retry_delay(JobType::Ocr, 0, base), TimeDelta::seconds(30));
        assert_eq!(retry_delay(JobType::Ocr, 1, base), TimeDelta::seconds(30));
        assert_eq!(retry_delay(JobType::Ocr, 3, base), TimeDelta::seconds(120));
        assert_eq!(retry_delay(JobType::ModelDownload, 6, base), TimeDelta::minutes(2));
        assert_eq!(
            retry_delay(JobType::Ocr, 40, base),
            TimeDelta::seconds(30 * (1_i64 << 39))
        );
        assert!(retry_delay(JobType::Ocr, 500, base) > TimeDelta::days(365));
    }

    #[test]
    fn fail_schedules_a_retry_then_fails() {
        let running = job(JobStatus::Queued, 0, 2).claim("w", now()).unwrap();
        let retrying = running.fail("boom", now(), default_base_delay());
        assert_eq!(retrying.status, JobStatus::Retrying);
        assert_eq!(retrying.run_after, Some(now() + TimeDelta::seconds(30)));
        assert_eq!(retrying.locked_by, None);
        let failed = retrying
            .claim("w", now())
            .unwrap()
            .fail("boom", now(), default_base_delay());
        assert_eq!(failed.status, JobStatus::Failed);
        assert_eq!(failed.attempts, 2);
        assert_eq!(failed.error.as_deref(), Some("boom"));
    }

    #[test]
    fn abandon_requeues_until_the_limit() {
        let mut current = job(JobStatus::Queued, 0, 3);
        for round in 1..MAX_ABANDONED_RUNS {
            current = current.claim("w", now()).unwrap().abandon(now()).unwrap();
            assert_eq!(current.status, JobStatus::Retrying);
            assert_eq!(current.abandoned, round);
            assert_eq!(current.attempts, 0);
        }
        let failed = current.claim("w", now()).unwrap().abandon(now()).unwrap();
        assert_eq!(failed.status, JobStatus::Failed);
        assert_eq!(failed.error.as_deref(), Some(JOB_ABANDONED_REPEATEDLY));
        let retried = failed.retry(now()).unwrap();
        assert_eq!(retried.abandoned, 0);
    }

    #[test]
    fn release_and_wake() {
        let running = job(JobStatus::Queued, 0, 3).claim("w", now()).unwrap();
        assert!(running.claim("w", now()).is_err());
        let released = running.release(now()).unwrap();
        assert_eq!(released.status, JobStatus::Retrying);
        assert_eq!(released.run_after, Some(now()));
        let later = now() + TimeDelta::minutes(5);
        assert_eq!(released.wake(later).unwrap().run_after, Some(later));
        assert!(running.wake(later).is_err());
        assert!(job(JobStatus::Queued, 0, 3).release(now()).is_err());
    }

    #[test]
    fn priorities() {
        assert_eq!(TEXT_EXTRACT_PRIORITY, 2);
        assert_eq!(JobPriority::Embedding.value(), 4);
        assert_eq!(JobPriority::try_from(1).unwrap(), JobPriority::Thumbnail);
        assert!(JobPriority::try_from(9).is_err());
    }
}

#[cfg(test)]
#[path = "jobs_abandoned_tests.rs"]
mod abandoned_tests;
