//! The persistent job queue in the catalog's `jobs` table.
//!
//! Claims run in one IMMEDIATE transaction (select the next due job, mark it running), so two workers never claim
//! the same job. Retry/backoff, abandon and wake semantics live in `bento_domain::jobs::Job`.

use std::collections::HashSet;
use std::sync::Arc;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use rusqlite::types::Value;
use serde_json::{Map, Value as JsonValue};

use bento_domain::device::{JobClass, JobDeferral, WaitReason};
use bento_domain::errors::DomainError;
use bento_domain::jobs::{Job, JobStatus, JobType, default_base_delay};
use bento_domain::storage::BlobKind;
use bento_ports::jobs::{
    ActiveJobsPort, ClaimOptions, EnqueueOptions, JobBacklog, JobQueuePort, JobWakePort, NewJob, SelectiveJobQueuePort,
};
use bento_ports::repositories::ClockPort;

use crate::db::engine::{Database, DbError};
use crate::db::models::{JobModel, Model, format_datetime, get_model, parse_datetime, query_model, query_models};
use crate::repositories::batching::placeholders;
use crate::repositories::ids::new_id;
use crate::repositories::mappers::{job_from_model, job_to_model};
use crate::repositories::pagination::decode_offset_cursor;

const WAITING: &str = "jobs.status IN ('queued', 'retrying')";

#[derive(Clone)]
pub struct SQLiteJobQueue {
    db: Database,
    clock: Arc<dyn ClockPort>,
}

/// One SQL predicate with its bind values.
type Condition = (String, Vec<Value>);

fn text(value: &str) -> Value {
    Value::Text(value.to_string())
}

fn sorted_types(types: &HashSet<JobType>) -> Vec<&'static str> {
    let mut values: Vec<&'static str> = types.iter().map(|job_type| job_type.as_str()).collect();
    values.sort_unstable();
    values
}

fn types_condition(types: &HashSet<JobType>) -> Condition {
    let values = sorted_types(types);
    (
        format!("jobs.type IN ({})", placeholders(values.len())),
        values.into_iter().map(text).collect(),
    )
}

fn due_condition(now: &DateTime<Utc>) -> Condition {
    (
        "(jobs.run_after IS NULL OR jobs.run_after <= ?)".into(),
        vec![Value::Text(format_datetime(now))],
    )
}

fn and_all(conditions: &[Condition]) -> Condition {
    let sql = conditions
        .iter()
        .map(|(sql, _)| format!("({sql})"))
        .collect::<Vec<_>>()
        .join(" AND ");
    let params = conditions.iter().flat_map(|(_, params)| params.clone()).collect();
    (if sql.is_empty() { "1".into() } else { sql }, params)
}

/// SQL for "a job of `job_class` that `deferral` holds back" (see `domain/device.rs`); None is SQL `false`.
fn class_condition(job_class: JobClass, deferral: &JobDeferral) -> Option<Condition> {
    let kind = "json_extract(jobs.payload, '$.kind')";
    let videos = "SELECT assets.id FROM assets WHERE assets.kind = 'video'";
    let remote = format!("jobs.type = '{}'", JobType::RemoteUpload.as_str());
    let playback = BlobKind::Playback.as_str();
    // A copy between spaces ends in the upload of one original, and often starts by downloading it.
    let transfer = format!("jobs.type = '{}'", JobType::SpaceTransfer.as_str());
    let mut condition: Condition = match job_class {
        JobClass::OriginalUpload => (
            format!(
                "(({remote} AND {kind} = 'original') OR {transfer}) \
                 AND (jobs.asset_id IS NULL OR (jobs.asset_id NOT IN ({videos})))"
            ),
            vec![],
        ),
        // Playback copies are video-sized: they follow the video rules, whatever the asset row says.
        JobClass::VideoUpload => (
            format!(
                "((({remote} AND {kind} = 'original') OR {transfer}) AND coalesce(jobs.asset_id, '') IN ({videos})) \
                 OR ({remote} AND {kind} = '{playback}')"
            ),
            vec![],
        ),
        JobClass::DerivedUpload => (
            format!("{remote} AND ({kind} IS NULL OR {kind} NOT IN ('original', '{playback}'))"),
            vec![],
        ),
        JobClass::Indexing => (
            format!(
                "jobs.type IN ('{}', '{}')",
                JobType::Ocr.as_str(),
                JobType::Embedding.as_str()
            ),
            vec![],
        ),
        JobClass::BulkLocal => (format!("jobs.type = '{}'", JobType::BackupUpload.as_str()), vec![]),
        JobClass::Transcode => (format!("jobs.type = '{}'", JobType::VideoPlayback.as_str()), vec![]),
        JobClass::Other => return None,
    };
    if let Some(cutoff) = deferral.wifi_override_before {
        if deferral.reasons.get(&job_class) == Some(&WaitReason::Wifi) {
            // `POST /backup/run-now`: uploads queued before the override run anyway; newer ones keep waiting.
            condition.0 = format!("({}) AND jobs.created_at > ?", condition.0);
            condition.1.push(Value::Text(format_datetime(&cutoff)));
        }
    }
    condition.0 = format!("({})", condition.0);
    Some(condition)
}

/// `OR` of every deferred class (None when nothing is deferred).
fn deferred_condition(deferral: &JobDeferral) -> Option<Condition> {
    let parts: Vec<Condition> = deferral
        .reasons
        .keys()
        .filter_map(|job_class| class_condition(*job_class, deferral))
        .collect();
    if parts.is_empty() {
        return None;
    }
    let sql = parts
        .iter()
        .map(|(sql, _)| sql.clone())
        .collect::<Vec<_>>()
        .join(" OR ");
    Some((
        format!("({sql})"),
        parts.into_iter().flat_map(|(_, params)| params).collect(),
    ))
}

/// Mirror of `class_condition` for one job (asset kind supplied by the caller).
pub fn job_class(job: &Job, is_video: bool) -> JobClass {
    match job.type_ {
        JobType::RemoteUpload => match job.payload.get("kind").and_then(JsonValue::as_str) {
            Some("original") if is_video => JobClass::VideoUpload,
            Some("original") => JobClass::OriginalUpload,
            Some(kind) if kind == BlobKind::Playback.as_str() => JobClass::VideoUpload,
            _ => JobClass::DerivedUpload,
        },
        JobType::SpaceTransfer if is_video => JobClass::VideoUpload,
        JobType::SpaceTransfer => JobClass::OriginalUpload,
        JobType::Ocr | JobType::Embedding | JobType::Faces => JobClass::Indexing,
        JobType::BackupUpload => JobClass::BulkLocal,
        JobType::VideoPlayback => JobClass::Transcode,
        _ => JobClass::Other,
    }
}

impl SQLiteJobQueue {
    pub fn new(db: Database, clock: Arc<dyn ClockPort>) -> Self {
        Self { db, clock }
    }

    pub fn next_id(&self) -> String {
        new_id("job")
    }

    pub fn enqueue_sync(
        &self,
        r#type: JobType,
        priority: i64,
        payload: Map<String, JsonValue>,
        options: EnqueueOptions,
    ) -> Result<Job, DomainError> {
        let now = self.clock.now();
        let mut job = Job::new(
            self.next_id(),
            r#type,
            JobStatus::Queued,
            priority,
            payload,
            0,
            options.max_attempts,
            now,
            now,
        )?;
        job.asset_id = options.asset_id;
        self.db
            .transaction(|session| session.insert_model(&job_to_model(&job)))?;
        Ok(job)
    }

    /// Queue several jobs in one transaction (a long `reembed` scan would otherwise commit once per file and starve
    /// every other writer of the catalog).
    pub fn enqueue_many_sync(&self, new_jobs: Vec<NewJob>) -> Result<Vec<Job>, DomainError> {
        let now = self.clock.now();
        let mut jobs = Vec::with_capacity(new_jobs.len());
        for new in new_jobs {
            let mut job = Job::new(
                self.next_id(),
                new.r#type,
                JobStatus::Queued,
                new.priority,
                new.payload,
                0,
                new.options.max_attempts,
                now,
                now,
            )?;
            job.asset_id = new.options.asset_id;
            jobs.push(job);
        }
        if jobs.is_empty() {
            return Ok(jobs);
        }
        self.db.transaction(|session| {
            for job in &jobs {
                session.insert_model(&job_to_model(job))?;
            }
            Ok(())
        })?;
        Ok(jobs)
    }

    /// Which of `asset_ids` have queued, running or retrying jobs of `types` (one query per 500 ids).
    pub fn active_asset_ids_sync(
        &self,
        asset_ids: &[String],
        types: &HashSet<JobType>,
    ) -> Result<HashSet<String>, DbError> {
        let mut active = HashSet::new();
        if asset_ids.is_empty() || types.is_empty() {
            return Ok(active);
        }
        let type_values = sorted_types(types);
        for chunk in asset_ids.chunks(500) {
            let mut params: Vec<Value> = chunk.iter().map(|id| text(id)).collect();
            params.extend(type_values.iter().map(|value| text(value)));
            let sql = format!(
                "SELECT DISTINCT asset_id FROM jobs WHERE asset_id IN ({}) AND type IN ({}) \
                 AND status IN ('queued', 'running', 'retrying')",
                placeholders(chunk.len()),
                placeholders(type_values.len())
            );
            self.db.with_conn(|conn| {
                let mut statement = conn.prepare(&sql)?;
                let rows = statement.query_map(rusqlite::params_from_iter(params.iter()), |row| row.get(0))?;
                for row in rows {
                    active.insert(row?);
                }
                Ok(())
            })?;
        }
        Ok(active)
    }

    pub fn get_sync(&self, job_id: &str) -> Result<Option<Job>, DbError> {
        self.db.with_conn(|conn| {
            get_model::<JobModel>(conn, &[text(job_id)])?
                .as_ref()
                .map(job_from_model)
                .transpose()
        })
    }

    pub fn save_sync(&self, job: &Job) -> Result<(), DbError> {
        self.db.transaction(|session| session.merge_model(&job_to_model(job)))
    }

    pub fn list_sync(&self, cursor: Option<&str>, limit: i64) -> Result<(Vec<Job>, Option<String>), DbError> {
        let offset = decode_offset_cursor(cursor);
        self.db.with_conn(|conn| {
            let sql = format!(
                "{} ORDER BY jobs.updated_at DESC, jobs.priority ASC, jobs.id ASC LIMIT ? OFFSET ?",
                JobModel::select_sql()
            );
            let models = query_models::<JobModel>(conn, &sql, &[Value::Integer(limit + 1), Value::Integer(offset)])?;
            let next_cursor = if models.len() as i64 > limit {
                Some((offset + limit).to_string())
            } else {
                None
            };
            let jobs = models
                .iter()
                .take(limit.max(0) as usize)
                .map(job_from_model)
                .collect::<Result<Vec<_>, _>>()?;
            Ok((jobs, next_cursor))
        })
    }

    /// The next due job by priority; `types` limits the job types, `deferral` skips deferred job classes.
    pub fn claim_next_sync(&self, worker_id: &str, options: &ClaimOptions) -> Result<Option<Job>, DomainError> {
        let now = self.clock.now();
        let mut conditions: Vec<Condition> = vec![
            (WAITING.into(), vec![]),
            ("jobs.locked_by IS NULL".into(), vec![]),
            due_condition(&now),
        ];
        if let Some(types) = &options.types {
            conditions.push(types_condition(types));
        }
        if let Some(deferral) = options.deferral.as_ref().filter(|deferral| !deferral.empty()) {
            if let Some((sql, params)) = deferred_condition(deferral) {
                conditions.push((format!("NOT {sql}"), params));
            }
        }
        let (condition, params) = and_all(&conditions);
        let sql = format!(
            "SELECT {} FROM jobs LEFT OUTER JOIN assets ON assets.id = jobs.asset_id WHERE {condition} \
             ORDER BY jobs.priority ASC, assets.taken_local DESC NULLS LAST, jobs.created_at ASC, jobs.id ASC LIMIT 1",
            JobModel::select_columns("jobs")
        );
        let claimed = self.db.transaction(|session| {
            let Some(model) = query_model::<JobModel>(session.conn(), &sql, &params)? else {
                return Ok(None);
            };
            let claimed = job_from_model(&model)?.claim(worker_id, now)?;
            session.merge_model(&job_to_model(&claimed))?;
            Ok(Some(claimed))
        })?;
        Ok(claimed)
    }

    /// Recover jobs left running by workers other than `worker_id` (one worker runs at a time): each counts as
    /// abandoned once, and fails instead of requeueing at `MAX_ABANDONED_RUNS` (see `Job::abandon`).
    pub fn release_abandoned_sync(&self, worker_id: &str) -> Result<Vec<Job>, DomainError> {
        let now = self.clock.now();
        let recovered = self.db.transaction(|session| {
            let sql = format!(
                "{} WHERE jobs.status = 'running' AND (jobs.locked_by IS NULL OR jobs.locked_by != ?)",
                JobModel::select_sql()
            );
            let models = query_models::<JobModel>(session.conn(), &sql, &[text(worker_id)])?;
            let mut recovered = Vec::new();
            for model in &models {
                let job = job_from_model(model)?.abandon(now)?;
                session.merge_model(&job_to_model(&job))?;
                recovered.push(job);
            }
            Ok(recovered)
        })?;
        Ok(recovered)
    }

    pub fn backlog_sync(&self, options: &ClaimOptions) -> Result<JobBacklog, DbError> {
        let now = self.clock.now();
        let mut waiting: Vec<Condition> = vec![(WAITING.into(), vec![]), ("jobs.locked_by IS NULL".into(), vec![])];
        if let Some(types) = &options.types {
            waiting.push(types_condition(types));
        }
        let due = due_condition(&now);
        let not_due: Condition = (format!("NOT {}", due.0), due.1.clone());
        self.db.with_conn(|conn| {
            let count = |conditions: &[Condition]| -> Result<i64, DbError> {
                let (sql, params) = and_all(conditions);
                Ok(conn.query_row(
                    &format!("SELECT count(*) FROM jobs WHERE {sql}"),
                    rusqlite::params_from_iter(params.iter()),
                    |row| row.get(0),
                )?)
            };
            let mut backlog = JobBacklog::default();
            let mut counted: Option<Condition> = None;
            if let Some(deferral) = &options.deferral {
                for (job_class, reason) in &deferral.reasons {
                    let Some(condition) = class_condition(*job_class, deferral) else {
                        continue;
                    };
                    let mut conditions = waiting.clone();
                    conditions.push(due.clone());
                    conditions.push(condition.clone());
                    if let Some((sql, params)) = &counted {
                        conditions.push((format!("NOT ({sql})"), params.clone()));
                    }
                    let found = count(&conditions)?;
                    if found > 0 {
                        *backlog.deferred.entry(*reason).or_insert(0) += found;
                    }
                    counted = Some(match counted.take() {
                        None => condition,
                        Some((sql, mut params)) => {
                            params.extend(condition.1);
                            (format!("{sql} OR {}", condition.0), params)
                        }
                    });
                }
            }
            let mut runnable = waiting.clone();
            runnable.push(due.clone());
            if let Some((sql, params)) = &counted {
                runnable.push((format!("NOT ({sql})"), params.clone()));
            }
            backlog.runnable = count(&runnable)?;
            let mut scheduled = waiting.clone();
            scheduled.push(not_due.clone());
            backlog.scheduled = count(&scheduled)?;
            let (sql, params) = and_all(&scheduled);
            let next: Option<String> = conn.query_row(
                &format!("SELECT min(jobs.run_after) FROM jobs WHERE {sql}"),
                rusqlite::params_from_iter(params.iter()),
                |row| row.get(0),
            )?;
            backlog.next_run_after = next.as_deref().and_then(parse_datetime);
            Ok(backlog)
        })
    }

    pub fn has_active_sync(
        &self,
        asset_id: &str,
        types: &HashSet<JobType>,
        exclude_job_id: Option<&str>,
    ) -> Result<bool, DbError> {
        let values: Vec<&'static str> = types.iter().map(|job_type| job_type.as_str()).collect();
        let mut params: Vec<Value> = vec![text(asset_id)];
        params.extend(values.iter().map(|value| text(value)));
        let mut sql = format!(
            "SELECT count(*) FROM jobs WHERE asset_id = ? AND type IN ({}) AND status IN ('queued', 'running', 'retrying')",
            placeholders(values.len())
        );
        if let Some(exclude) = exclude_job_id {
            sql.push_str(" AND id != ?");
            params.push(text(exclude));
        }
        self.db.with_conn(|conn| {
            let count: i64 = conn.query_row(&sql, rusqlite::params_from_iter(params.iter()), |row| row.get(0))?;
            Ok(count > 0)
        })
    }

    fn transition(
        &self,
        job_id: &str,
        change: impl FnOnce(Job, DateTime<Utc>) -> Result<Job, DomainError>,
    ) -> Result<Option<Job>, DomainError> {
        let now = self.clock.now();
        let updated = self.db.transaction(|session| {
            let Some(model) = get_model::<JobModel>(session.conn(), &[text(job_id)])? else {
                return Ok(None);
            };
            let job = change(job_from_model(&model)?, now)?;
            session.merge_model(&job_to_model(&job))?;
            Ok(Some(job))
        })?;
        Ok(updated)
    }

    pub fn complete_sync(&self, job_id: &str) -> Result<Option<Job>, DomainError> {
        self.transition(job_id, |job, now| Ok(job.complete(now)))
    }

    pub fn fail_sync(&self, job_id: &str, error: &str) -> Result<Option<Job>, DomainError> {
        self.transition(job_id, |job, now| Ok(job.fail(error, now, default_base_delay())))
    }

    pub fn retry_sync(&self, job_id: &str) -> Result<Option<Job>, DomainError> {
        self.transition(job_id, |job, now| job.retry(now))
    }

    pub fn wake_sync(&self, r#type: JobType) -> Result<i64, DomainError> {
        let now = self.clock.now();
        let woken = self.db.transaction(|session| {
            let sql = format!(
                "{} WHERE jobs.type = ? AND jobs.status = 'retrying' AND jobs.locked_by IS NULL",
                JobModel::select_sql()
            );
            let models = query_models::<JobModel>(session.conn(), &sql, &[text(r#type.as_str())])?;
            for model in &models {
                let job = job_from_model(model)?.wake(now)?;
                session.merge_model(&job_to_model(&job))?;
            }
            Ok(models.len() as i64)
        })?;
        Ok(woken)
    }

    pub async fn complete(&self, job_id: &str) -> Result<Option<Job>, DomainError> {
        self.complete_sync(job_id)
    }

    pub async fn fail(&self, job_id: &str, error: &str) -> Result<Option<Job>, DomainError> {
        self.fail_sync(job_id, error)
    }

    pub async fn retry(&self, job_id: &str) -> Result<Option<Job>, DomainError> {
        self.retry_sync(job_id)
    }
}

#[async_trait]
impl JobQueuePort for SQLiteJobQueue {
    async fn enqueue(
        &self,
        r#type: JobType,
        priority: i64,
        payload: Map<String, JsonValue>,
        options: EnqueueOptions,
    ) -> Result<Job, DomainError> {
        self.enqueue_sync(r#type, priority, payload, options)
    }

    async fn get(&self, job_id: &str) -> Result<Option<Job>, DomainError> {
        Ok(self.get_sync(job_id)?)
    }

    async fn save(&self, job: &Job) -> Result<(), DomainError> {
        Ok(self.save_sync(job)?)
    }

    async fn list(&self, cursor: Option<&str>, limit: i64) -> Result<(Vec<Job>, Option<String>), DomainError> {
        Ok(self.list_sync(cursor, limit)?)
    }

    async fn claim_next(&self, worker_id: &str, options: ClaimOptions) -> Result<Option<Job>, DomainError> {
        self.claim_next_sync(worker_id, &options)
    }

    async fn release_abandoned(&self, worker_id: &str) -> Result<Vec<Job>, DomainError> {
        self.release_abandoned_sync(worker_id)
    }

    async fn enqueue_many(&self, jobs: Vec<NewJob>) -> Result<Vec<Job>, DomainError> {
        self.enqueue_many_sync(jobs)
    }
}

#[async_trait]
impl SelectiveJobQueuePort for SQLiteJobQueue {
    async fn backlog(&self, options: ClaimOptions) -> Result<JobBacklog, DomainError> {
        Ok(self.backlog_sync(&options)?)
    }
}

#[async_trait]
impl ActiveJobsPort for SQLiteJobQueue {
    async fn has_active(
        &self,
        asset_id: &str,
        types: &HashSet<JobType>,
        exclude_job_id: Option<&str>,
    ) -> Result<bool, DomainError> {
        Ok(self.has_active_sync(asset_id, types, exclude_job_id)?)
    }

    async fn active_asset_ids(
        &self,
        asset_ids: &[String],
        types: &HashSet<JobType>,
    ) -> Result<HashSet<String>, DomainError> {
        Ok(self.active_asset_ids_sync(asset_ids, types)?)
    }
}

#[async_trait]
impl JobWakePort for SQLiteJobQueue {
    async fn wake(&self, r#type: JobType) -> Result<i64, DomainError> {
        self.wake_sync(r#type)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::test_support::{FixedClock, migrated_database, now};
    use bento_domain::errors::JOB_NOT_RETRYABLE;
    use bento_domain::jobs::{JOB_ABANDONED_REPEATEDLY, MAX_ABANDONED_RUNS};
    use chrono::TimeDelta;
    use std::collections::BTreeMap;

    fn payload(asset_id: Option<&str>) -> Map<String, JsonValue> {
        let mut map = Map::new();
        if let Some(asset_id) = asset_id {
            map.insert("asset_id".into(), JsonValue::String(asset_id.into()));
        }
        map
    }

    fn queue() -> (tempfile::TempDir, SQLiteJobQueue, Arc<FixedClock>) {
        let (dir, db) = migrated_database();
        let clock = FixedClock::new(now());
        (dir, SQLiteJobQueue::new(db, clock.clone()), clock)
    }

    fn any() -> ClaimOptions {
        ClaimOptions::default()
    }

    #[tokio::test]
    async fn job_queue_claims_by_priority_and_locks_running_job() {
        let (_dir, queue, _clock) = queue();
        queue
            .enqueue(JobType::Ocr, 3, payload(Some("asset_1")), EnqueueOptions::default())
            .await
            .unwrap();
        let fast = queue
            .enqueue(
                JobType::Thumbnail,
                1,
                payload(Some("asset_2")),
                EnqueueOptions::default(),
            )
            .await
            .unwrap();

        let claimed = queue.claim_next("worker_a", any()).await.unwrap().unwrap();
        assert_eq!(claimed.id, fast.id);
        assert_eq!(claimed.status, JobStatus::Running);
        assert_eq!(claimed.locked_by.as_deref(), Some("worker_a"));

        let next = queue.claim_next("worker_b", any()).await.unwrap().unwrap();
        assert_ne!(next.id, claimed.id);
        assert!(queue.claim_next("worker_b", any()).await.unwrap().is_none());

        let completed = queue.complete(&claimed.id).await.unwrap().unwrap();
        assert_eq!(completed.status, JobStatus::Succeeded);
        assert_eq!(completed.locked_by, None);
    }

    #[tokio::test]
    async fn job_queue_retry_backoff_and_max_attempts() {
        let (_dir, queue, clock) = queue();
        let job = queue
            .enqueue(
                JobType::Ocr,
                3,
                payload(None),
                EnqueueOptions {
                    asset_id: None,
                    max_attempts: 2,
                },
            )
            .await
            .unwrap();
        let claimed = queue.claim_next("worker_a", any()).await.unwrap().unwrap();
        let first = queue.fail(&claimed.id, "ocr failed").await.unwrap().unwrap();
        assert_eq!(first.status, JobStatus::Retrying);
        assert_eq!(first.attempts, 1);
        assert!(first.run_after.is_some());

        assert!(queue.claim_next("worker_a", any()).await.unwrap().is_none());
        clock.advance(TimeDelta::seconds(31));
        let retry_claim = queue.claim_next("worker_a", any()).await.unwrap().unwrap();
        assert_eq!(retry_claim.id, job.id);
        assert_eq!(retry_claim.attempts, 1);

        let last = queue.fail(&retry_claim.id, "still failed").await.unwrap().unwrap();
        assert_eq!(last.status, JobStatus::Failed);
        assert_eq!(last.attempts, 2);
        assert_eq!(last.error.as_deref(), Some("still failed"));
        // A person can still run it again, with fresh attempts.
        let again = queue.retry(&last.id).await.unwrap().unwrap();
        assert_eq!((again.status, again.attempts), (JobStatus::Queued, 0));
        let error = queue.retry(&last.id).await.unwrap_err();
        assert_eq!(error.code, JOB_NOT_RETRYABLE);
    }

    #[tokio::test]
    async fn model_download_retries_wait_at_most_two_minutes_and_can_be_woken() {
        let (_dir, queue, clock) = queue();
        let download = queue
            .enqueue(
                JobType::ModelDownload,
                4,
                payload(None),
                EnqueueOptions {
                    asset_id: None,
                    max_attempts: 25,
                },
            )
            .await
            .unwrap();
        let other = queue
            .enqueue(
                JobType::Ocr,
                3,
                payload(Some("asset_1")),
                EnqueueOptions {
                    asset_id: None,
                    max_attempts: 10,
                },
            )
            .await
            .unwrap();
        let mut waits: BTreeMap<String, Vec<i64>> = BTreeMap::new();
        for _ in 0..5 {
            for job_id in [&download.id, &other.id] {
                let failed = queue.fail(job_id, "offline").await.unwrap().unwrap();
                waits
                    .entry(job_id.clone())
                    .or_default()
                    .push((failed.run_after.unwrap() - clock.now()).num_seconds());
            }
        }
        assert_eq!(waits[&download.id], vec![30, 60, 120, 120, 120]);
        assert_eq!(waits[&other.id], vec![30, 60, 120, 240, 480]);

        assert!(queue.claim_next("worker_a", any()).await.unwrap().is_none());
        assert_eq!(queue.wake(JobType::ModelDownload).await.unwrap(), 1);
        let woken = queue.claim_next("worker_a", any()).await.unwrap().unwrap();
        assert_eq!(woken.id, download.id);
        assert_eq!(woken.attempts, 5);
        assert_eq!(queue.wake(JobType::ModelDownload).await.unwrap(), 0);
    }

    #[tokio::test]
    async fn release_abandoned_requeues_jobs_from_dead_workers() {
        let (_dir, queue, _clock) = queue();
        let first = queue
            .enqueue(JobType::Thumbnail, 1, payload(None), EnqueueOptions::default())
            .await
            .unwrap();
        let second = queue
            .enqueue(JobType::Thumbnail, 1, payload(None), EnqueueOptions::default())
            .await
            .unwrap();
        queue.claim_next("worker-dead", any()).await.unwrap();
        let mine = queue.claim_next("worker-alive", any()).await.unwrap().unwrap();
        let released = queue.release_abandoned("worker-alive").await.unwrap();
        let mut statuses = vec![
            queue.get(&first.id).await.unwrap().unwrap().status,
            queue.get(&second.id).await.unwrap().unwrap().status,
        ];
        statuses.sort();
        let reclaimed = queue.claim_next("worker-alive", any()).await.unwrap().unwrap();
        assert_eq!(mine.locked_by.as_deref(), Some("worker-alive"));
        assert_eq!(released.len(), 1);
        let mut expected = vec![JobStatus::Retrying, JobStatus::Running];
        expected.sort();
        assert_eq!(statuses, expected);
        assert_eq!(reclaimed.attempts, 0);
        assert_eq!(reclaimed.abandoned, 1);
    }

    #[tokio::test]
    async fn a_job_that_keeps_killing_the_worker_fails() {
        let (_dir, queue, _clock) = queue();
        let job = queue
            .enqueue(JobType::Ocr, 3, payload(None), EnqueueOptions::default())
            .await
            .unwrap();
        let other = queue
            .enqueue(JobType::Ocr, 4, payload(None), EnqueueOptions::default())
            .await
            .unwrap();
        for run in 1..=MAX_ABANDONED_RUNS {
            let claimed = queue
                .claim_next(&format!("worker-{run}"), any())
                .await
                .unwrap()
                .unwrap();
            assert_eq!(claimed.id, job.id);
            let recovered = queue.release_abandoned(&format!("worker-{}", run + 1)).await.unwrap();
            assert_eq!(
                recovered.iter().map(|item| item.id.clone()).collect::<Vec<_>>(),
                vec![job.id.clone()]
            );
            assert_eq!(recovered[0].abandoned, run);
        }
        let stored = queue.get(&job.id).await.unwrap().unwrap();
        assert_eq!(stored.status, JobStatus::Failed);
        assert_eq!(stored.error.as_deref(), Some(JOB_ABANDONED_REPEATEDLY));
        assert_eq!(stored.attempts, 0);
        let next = queue.claim_next("worker-next", any()).await.unwrap().unwrap();
        assert_eq!(next.id, other.id);

        let retried = queue.retry(&job.id).await.unwrap().unwrap();
        assert_eq!(retried.abandoned, 0);
        assert_eq!(queue.get(&job.id).await.unwrap().unwrap().abandoned, 0);
    }

    #[tokio::test]
    async fn a_clean_release_is_not_counted() {
        let (_dir, queue, clock) = queue();
        queue
            .enqueue(JobType::Thumbnail, 1, payload(None), EnqueueOptions::default())
            .await
            .unwrap();
        let claimed = queue.claim_next("worker-1", any()).await.unwrap().unwrap();
        queue.save(&claimed.release(clock.now()).unwrap()).await.unwrap();
        assert!(queue.release_abandoned("worker-2").await.unwrap().is_empty());
        assert_eq!(queue.get(&claimed.id).await.unwrap().unwrap().abandoned, 0);
    }

    #[tokio::test]
    async fn deferred_indexing_waits_and_is_counted_in_the_backlog() {
        let (_dir, queue, clock) = queue();
        queue
            .db
            .with_conn(|conn| {
                conn.execute(
                    "INSERT INTO assets (id, kind, mode, filename, original_filename, mime_type, size_bytes, sha256, \
                     processing_state, favorite, created_at, updated_at, placement, rotation, space_id) \
                     VALUES ('a', 'image', 'photo', 'a.jpg', 'a.jpg', 'image/jpeg', 1, 'sha', 'ready', 0, ?1, ?1, \
                     'auto', 0, 'personal')",
                    [format_datetime(&now())],
                )?;
                Ok(())
            })
            .unwrap();
        let for_asset = || EnqueueOptions {
            asset_id: Some("a".into()),
            ..EnqueueOptions::default()
        };
        queue
            .enqueue(JobType::Embedding, 4, payload(Some("a")), for_asset())
            .await
            .unwrap();
        queue
            .enqueue(JobType::Thumbnail, 1, payload(Some("a")), for_asset())
            .await
            .unwrap();
        let deferral = JobDeferral {
            reasons: BTreeMap::from([(JobClass::Indexing, WaitReason::Battery)]),
            wifi_override_before: None,
        };
        let deferred = ClaimOptions {
            types: None,
            deferral: Some(deferral.clone()),
        };

        let backlog = queue.backlog(deferred.clone()).await.unwrap();
        assert_eq!(backlog.deferred.get(&WaitReason::Battery), Some(&1));
        assert_eq!(backlog.runnable, 1);
        let claimed = queue.claim_next("worker-1", deferred.clone()).await.unwrap().unwrap();
        assert_eq!(claimed.type_, JobType::Thumbnail);
        queue.save(&claimed.complete(clock.now())).await.unwrap();
        assert!(queue.claim_next("worker-1", deferred).await.unwrap().is_none());
        let resumed = queue.claim_next("worker-1", any()).await.unwrap().unwrap();
        assert_eq!(resumed.type_, JobType::Embedding);
        assert!(
            queue
                .has_active("a", &HashSet::from([JobType::Embedding]), None)
                .await
                .unwrap()
        );
        assert!(
            !queue
                .has_active("a", &HashSet::from([JobType::Embedding]), Some(&resumed.id))
                .await
                .unwrap()
        );
    }

    #[test]
    fn job_class_mirrors_the_sql_conditions() {
        let mut job = Job::new(
            "job_1",
            JobType::RemoteUpload,
            JobStatus::Queued,
            0,
            Map::new(),
            0,
            3,
            now(),
            now(),
        )
        .unwrap();
        assert_eq!(job_class(&job, false), JobClass::DerivedUpload);
        job.payload.insert("kind".into(), JsonValue::String("original".into()));
        assert_eq!(job_class(&job, true), JobClass::VideoUpload);
        assert_eq!(job_class(&job, false), JobClass::OriginalUpload);
        job.payload.insert("kind".into(), JsonValue::String("playback".into()));
        assert_eq!(job_class(&job, true), JobClass::VideoUpload);
        assert_eq!(job_class(&job, false), JobClass::VideoUpload);
        job.payload.insert("kind".into(), JsonValue::String("preview".into()));
        assert_eq!(job_class(&job, true), JobClass::DerivedUpload);
        job.type_ = JobType::SpaceTransfer;
        assert_eq!(job_class(&job, true), JobClass::VideoUpload);
        assert_eq!(job_class(&job, false), JobClass::OriginalUpload);
        job.type_ = JobType::VideoPlayback;
        job.payload = Map::new();
        assert_eq!(job_class(&job, true), JobClass::Transcode);
    }

    #[tokio::test]
    async fn transcodes_and_playback_uploads_follow_their_own_classes() {
        let (_dir, queue, _clock) = queue();
        queue
            .db
            .with_conn(|conn| {
                conn.execute(
                    "INSERT INTO assets (id, kind, mode, filename, original_filename, mime_type, size_bytes, sha256, \
                     processing_state, favorite, created_at, updated_at, placement, rotation, space_id) \
                     VALUES ('v', 'video', 'photos', 'v.mp4', 'v.mp4', 'video/mp4', 1, 'sha', 'ready', 0, ?1, ?1, \
                     'auto', 0, 'personal')",
                    [format_datetime(&now())],
                )?;
                Ok(())
            })
            .unwrap();
        let for_video = || EnqueueOptions {
            asset_id: Some("v".into()),
            ..EnqueueOptions::default()
        };
        let upload = |kind: &str| {
            let mut map = payload(Some("v"));
            map.insert("kind".into(), JsonValue::String(kind.into()));
            map
        };
        queue
            .enqueue(JobType::VideoPlayback, 4, payload(Some("v")), for_video())
            .await
            .unwrap();
        queue
            .enqueue(JobType::RemoteUpload, 0, upload("playback"), for_video())
            .await
            .unwrap();
        queue
            .enqueue(JobType::RemoteUpload, 0, upload("preview"), for_video())
            .await
            .unwrap();
        let held = |classes: &[(JobClass, WaitReason)]| ClaimOptions {
            types: None,
            deferral: Some(JobDeferral {
                reasons: classes.iter().copied().collect(),
                wifi_override_before: None,
            }),
        };

        let backlog = queue
            .backlog(held(&[
                (JobClass::Transcode, WaitReason::Charging),
                (JobClass::VideoUpload, WaitReason::Wifi),
            ]))
            .await
            .unwrap();
        assert_eq!(backlog.deferred.get(&WaitReason::Charging), Some(&1));
        assert_eq!(backlog.deferred.get(&WaitReason::Wifi), Some(&1));
        assert_eq!(backlog.runnable, 1);

        let only_derived = held(&[(JobClass::DerivedUpload, WaitReason::Wifi)]);
        let mut claimed = Vec::new();
        while let Some(job) = queue.claim_next("worker-1", only_derived.clone()).await.unwrap() {
            claimed.push(job.payload.get("kind").and_then(JsonValue::as_str).map(str::to_owned));
        }
        claimed.sort();
        assert_eq!(claimed, vec![None, Some("playback".to_owned())]);
    }

    /// On mobile data or with no network a copy between spaces waits like the upload it ends in, attempts untouched.
    #[tokio::test]
    async fn copies_between_spaces_wait_for_the_network_like_uploads() {
        let (_dir, queue, clock) = queue();
        queue
            .db
            .with_conn(|conn| {
                for (id, kind) in [("v", "video"), ("p", "image")] {
                    conn.execute(
                        "INSERT INTO assets (id, kind, mode, filename, original_filename, mime_type, size_bytes, \
                         sha256, processing_state, favorite, created_at, updated_at, placement, rotation, space_id) \
                         VALUES (?1, ?2, 'photos', 'x', 'x', 'x', 1, ?1, 'ready', 0, ?3, ?3, 'auto', 0, 'personal')",
                        [id, kind, &format_datetime(&now())],
                    )?;
                }
                Ok(())
            })
            .unwrap();
        for asset_id in [Some("v"), Some("p"), None] {
            let options = EnqueueOptions {
                asset_id: asset_id.map(str::to_owned),
                ..EnqueueOptions::default()
            };
            queue
                .enqueue(JobType::SpaceTransfer, 8, Map::new(), options)
                .await
                .unwrap();
        }
        let claimable = async |classes: &[JobClass], run_now: bool| {
            let options = ClaimOptions {
                types: None,
                deferral: Some(JobDeferral {
                    reasons: classes.iter().map(|class| (*class, WaitReason::Wifi)).collect(),
                    wifi_override_before: run_now.then(|| clock.now()),
                }),
            };
            let mut found = Vec::new();
            while let Some(job) = queue.claim_next("worker-1", options.clone()).await.unwrap() {
                found.push(job);
            }
            for job in &found {
                let mut free = job.clone();
                free.status = JobStatus::Queued;
                free.locked_by = None;
                free.locked_at = None;
                queue.save(&free).await.unwrap();
            }
            let mut assets: Vec<String> = found.into_iter().map(|job| job.asset_id.unwrap_or_default()).collect();
            assets.sort();
            assets
        };
        assert_eq!(claimable(&[JobClass::VideoUpload], false).await, ["", "p"]);
        assert_eq!(claimable(&[JobClass::OriginalUpload], false).await, ["v"]);
        let both = [JobClass::OriginalUpload, JobClass::VideoUpload];
        assert!(claimable(&both, false).await.is_empty());
        assert_eq!(
            claimable(&both, true).await,
            ["", "p", "v"],
            "`run now` lets them through"
        );
    }
}
