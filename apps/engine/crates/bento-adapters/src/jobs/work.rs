//! Activity statistics over the `jobs` table (`GET /api/work/summary`, repairs) and the global background-work
//! pause. Rust engine only; contract: `docs/api/jobs-events-contract.md` §Activity.
//!
//! Everything is read from the database, so the numbers survive worker restarts and are not limited to the page of
//! jobs `GET /api/jobs` returns.

use std::collections::HashSet;
use std::sync::Arc;

use async_trait::async_trait;
use chrono::{DateTime, TimeDelta, Utc};
use rusqlite::types::Value;

use bento_domain::errors::DomainError;
use bento_domain::jobs::{JobStatus, JobType, REPAIR_ID_KEY, RepairScope, WORK_PAUSED_KEY};
use bento_ports::jobs::{FailedWork, RepairWork, WorkCompletions, WorkCounts, WorkPausePort, WorkStatsPort};
use bento_ports::repositories::ClockPort;

use crate::db::engine::{Database, DbError};
use crate::db::models::{JobModel, Model, format_datetime, parse_datetime};
use crate::repositories::batching::placeholders;
use crate::repositories::mappers::job_from_model;
use crate::sync::store::SQLiteSyncStateStore;

const OUTSTANDING: &str = "('queued', 'running', 'retrying')";
const FINISHED: &str = "('succeeded', 'failed')";
/// A batch never reaches further back than this (an old job stuck in `retrying` would otherwise count every job
/// finished since).
const MAX_BATCH_HOURS: i64 = 24;
/// The asset a job works on: the column, or `payload.asset_id` for jobs queued without it.
const JOB_ASSET: &str = "COALESCE(jobs.asset_id, json_extract(jobs.payload, '$.asset_id'))";

#[derive(Clone)]
pub struct SQLiteWorkStats {
    db: Database,
    clock: Arc<dyn ClockPort>,
}

fn type_values(types: &HashSet<JobType>) -> Vec<Value> {
    let mut values: Vec<&'static str> = types.iter().map(|job_type| job_type.as_str()).collect();
    values.sort_unstable();
    values.into_iter().map(|value| Value::Text(value.to_owned())).collect()
}

fn time(row_value: Option<String>) -> Option<DateTime<Utc>> {
    row_value.as_deref().and_then(parse_datetime)
}

impl SQLiteWorkStats {
    pub fn new(db: Database, clock: Arc<dyn ClockPort>) -> Self {
        Self { db, clock }
    }

    pub fn counts_sync(&self, types: &HashSet<JobType>) -> Result<WorkCounts, DbError> {
        if types.is_empty() {
            return Ok(WorkCounts::default());
        }
        let params = type_values(types);
        let in_types = placeholders(params.len());
        let floor = self.clock.now() - TimeDelta::hours(MAX_BATCH_HOURS);
        self.db.with_conn(|conn| {
            let (outstanding, running, oldest): (i64, i64, Option<String>) = conn.query_row(
                &format!(
                    "SELECT count(*), coalesce(sum(status = 'running'), 0), min(created_at) FROM jobs \
                     WHERE type IN ({in_types}) AND status IN {OUTSTANDING}"
                ),
                rusqlite::params_from_iter(params.iter()),
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )?;
            let Some(started) = time(oldest) else {
                return Ok(WorkCounts::default());
            };
            let since = started.max(floor);
            let mut finished_params = params.clone();
            finished_params.push(Value::Text(format_datetime(&since)));
            let finished: i64 = conn.query_row(
                &format!(
                    "SELECT count(*) FROM jobs WHERE type IN ({in_types}) AND status IN {FINISHED} AND updated_at >= ?"
                ),
                rusqlite::params_from_iter(finished_params.iter()),
                |row| row.get(0),
            )?;
            Ok(WorkCounts {
                outstanding,
                running,
                batch_started_at: Some(since),
                finished,
            })
        })
    }

    pub fn completions_since_sync(
        &self,
        types: &HashSet<JobType>,
        since: DateTime<Utc>,
    ) -> Result<WorkCompletions, DbError> {
        if types.is_empty() {
            return Ok(WorkCompletions::default());
        }
        let mut params = type_values(types);
        let in_types = placeholders(params.len());
        params.push(Value::Text(format_datetime(&since)));
        self.db.with_conn(|conn| {
            let (count, oldest, newest): (i64, Option<String>, Option<String>) = conn.query_row(
                &format!(
                    "SELECT count(*), min(updated_at), max(updated_at) FROM jobs \
                     WHERE type IN ({in_types}) AND status = 'succeeded' AND updated_at >= ?"
                ),
                rusqlite::params_from_iter(params.iter()),
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )?;
            Ok(WorkCompletions {
                count,
                oldest: time(oldest),
                newest: time(newest),
            })
        })
    }

    pub fn running_file_name_sync(&self, types: &HashSet<JobType>) -> Result<Option<String>, DbError> {
        if types.is_empty() {
            return Ok(None);
        }
        let params = type_values(types);
        let in_types = placeholders(params.len());
        self.db.with_conn(|conn| {
            let mut statement = conn.prepare(&format!(
                "SELECT assets.filename FROM jobs JOIN assets ON assets.id = {JOB_ASSET} \
                 WHERE jobs.status = 'running' AND jobs.type IN ({in_types}) \
                 ORDER BY jobs.locked_at ASC, jobs.id ASC LIMIT 1"
            ))?;
            let mut rows = statement.query(rusqlite::params_from_iter(params.iter()))?;
            match rows.next()? {
                Some(row) => Ok(row.get::<_, Option<String>>(0)?),
                None => Ok(None),
            }
        })
    }

    /// Failed jobs people may act on (failed for good, or `retrying` after an error): not superseded by a later job of
    /// the same type for the same file (or, for jobs without a file, by a later success), and not about a file that is
    /// gone or in the trash.
    pub fn failed_sync(&self, limit: i64) -> Result<Vec<FailedWork>, DbError> {
        let sql = format!(
            "SELECT {columns}, assets.filename FROM jobs LEFT JOIN assets ON assets.id = {JOB_ASSET} \
             WHERE (jobs.status = 'failed' OR (jobs.status = 'retrying' AND jobs.error IS NOT NULL)) \
             AND (json_extract(jobs.payload, '$.asset_id') IS NULL OR assets.id IS NOT NULL) \
             AND (assets.id IS NULL OR assets.deleted_at IS NULL) \
             AND NOT EXISTS (SELECT 1 FROM jobs AS later WHERE later.type = jobs.type \
                 AND later.created_at > jobs.created_at AND later.id != jobs.id \
                 AND ((jobs.asset_id IS NOT NULL AND later.asset_id = jobs.asset_id) \
                      OR (jobs.asset_id IS NULL AND later.status = 'succeeded'))) \
             ORDER BY jobs.updated_at DESC, jobs.id ASC LIMIT ?",
            columns = JobModel::select_columns("jobs"),
        );
        let width = JobModel::COLUMNS.len();
        let rows: Vec<(JobModel, Option<String>)> = self.db.with_conn(|conn| {
            let mut statement = conn.prepare(&sql)?;
            let rows = statement.query_map([limit.max(0)], |row| {
                Ok((JobModel::from_row(row)?, row.get::<_, Option<String>>(width)?))
            })?;
            Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
        })?;
        rows.into_iter()
            .map(|(model, file_name)| {
                let job = job_from_model(&model)?;
                let asset_id = job.asset_id.clone().or_else(|| {
                    job.payload
                        .get("asset_id")
                        .and_then(serde_json::Value::as_str)
                        .map(str::to_owned)
                });
                Ok(FailedWork {
                    job_id: job.id.clone(),
                    job_type: job.type_,
                    asset_id,
                    file_name,
                    error: job.error.clone(),
                    failed_at: job.updated_at,
                    can_retry: job.can_retry(),
                    next_retry_at: (job.status == JobStatus::Retrying).then_some(job.run_after).flatten(),
                })
            })
            .collect()
    }

    pub fn active_repairs_sync(&self) -> Result<Vec<RepairWork>, DbError> {
        let tagged = format!("json_extract(tagged.payload, '$.{REPAIR_ID_KEY}')");
        let sql = format!(
            "{select} WHERE jobs.type = 'reindex' AND (jobs.status IN {OUTSTANDING} OR EXISTS \
             (SELECT 1 FROM jobs AS tagged WHERE {tagged} = jobs.id AND tagged.status IN {OUTSTANDING})) \
             ORDER BY jobs.created_at DESC, jobs.id DESC",
            select = JobModel::select_sql(),
        );
        let models: Vec<JobModel> = self.db.with_conn(|conn| {
            let mut statement = conn.prepare(&sql)?;
            let rows = statement.query_map([], |row| JobModel::from_row(row))?;
            Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
        })?;
        let mut repairs = Vec::new();
        for model in &models {
            let job = job_from_model(model)?;
            if RepairScope::of_payload(&job.payload).is_none() {
                continue; // the `text_only` backfill is not a repair
            }
            let (total, done) = self.db.with_conn(|conn| {
                Ok(conn.query_row(
                    &format!(
                        "SELECT count(*), coalesce(sum(status IN {FINISHED}), 0) FROM jobs \
                         WHERE json_extract(payload, '$.{REPAIR_ID_KEY}') = ?"
                    ),
                    [job.id.as_str()],
                    |row| Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?)),
                )?)
            })?;
            repairs.push(RepairWork { job, total, done });
        }
        Ok(repairs)
    }

    pub fn cancel_repair_sync(&self, repair_id: &str) -> Result<Option<i64>, DbError> {
        self.db.transaction(|session| {
            let found: Option<String> = {
                let mut statement = session
                    .conn()
                    .prepare("SELECT status FROM jobs WHERE id = ? AND type = 'reindex'")?;
                let mut rows = statement.query([repair_id])?;
                match rows.next()? {
                    Some(row) => Some(row.get(0)?),
                    None => None,
                }
            };
            if found.is_none() {
                return Ok(None);
            }
            let waiting = "status IN ('queued', 'retrying') AND locked_by IS NULL";
            let tagged = session.delete_where(
                "jobs",
                &format!("json_extract(payload, '$.{REPAIR_ID_KEY}') = ? AND {waiting}"),
                &[Value::Text(repair_id.to_owned())],
            )?;
            let own = session.delete_where(
                "jobs",
                &format!("id = ? AND type = 'reindex' AND {waiting}"),
                &[Value::Text(repair_id.to_owned())],
            )?;
            Ok(Some((tagged + own) as i64))
        })
    }
}

#[async_trait]
impl WorkStatsPort for SQLiteWorkStats {
    async fn counts(&self, types: &HashSet<JobType>) -> Result<WorkCounts, DomainError> {
        Ok(self.counts_sync(types)?)
    }

    async fn completions_since(
        &self,
        types: &HashSet<JobType>,
        since: DateTime<Utc>,
    ) -> Result<WorkCompletions, DomainError> {
        Ok(self.completions_since_sync(types, since)?)
    }

    async fn running_file_name(&self, types: &HashSet<JobType>) -> Result<Option<String>, DomainError> {
        Ok(self.running_file_name_sync(types)?)
    }

    async fn failed(&self, limit: i64) -> Result<Vec<FailedWork>, DomainError> {
        Ok(self.failed_sync(limit)?)
    }

    async fn active_repairs(&self) -> Result<Vec<RepairWork>, DomainError> {
        Ok(self.active_repairs_sync()?)
    }

    async fn cancel_repair(&self, repair_id: &str) -> Result<i64, DomainError> {
        self.cancel_repair_sync(repair_id)?
            .ok_or_else(|| DomainError::job_not_found(repair_id))
    }
}

/// The global pause as a device-local `sync_state` value (`WORK_PAUSED_KEY`), next to `backup.paused`.
#[derive(Clone)]
pub struct SQLiteWorkPause {
    store: SQLiteSyncStateStore,
}

impl SQLiteWorkPause {
    pub fn new(db: Database) -> Self {
        Self {
            store: SQLiteSyncStateStore::new(db),
        }
    }
}

#[async_trait]
impl WorkPausePort for SQLiteWorkPause {
    async fn paused(&self) -> Result<bool, DomainError> {
        Ok(self.store.get_value(WORK_PAUSED_KEY).await?.as_deref() == Some("1"))
    }

    async fn set_paused(&self, paused: bool) -> Result<(), DomainError> {
        if paused {
            self.store.set_value(WORK_PAUSED_KEY, "1").await
        } else {
            self.store.delete_value(WORK_PAUSED_KEY).await
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::test_support::{FixedClock, SHA, make_named_asset, migrated_database, now};
    use crate::jobs::SQLiteJobQueue;
    use crate::repositories::assets::SQLiteAssetRepository;
    use bento_domain::assets::{AssetKind, AssetMode};
    use bento_ports::jobs::{ClaimOptions, EnqueueOptions, JobQueuePort};
    use bento_ports::repositories::AssetRepositoryPort;
    use serde_json::{Map, Value as JsonValue, json};

    fn types(list: &[JobType]) -> HashSet<JobType> {
        list.iter().copied().collect()
    }

    fn payload(pairs: &[(&str, JsonValue)]) -> Map<String, JsonValue> {
        pairs
            .iter()
            .map(|(key, value)| ((*key).to_owned(), value.clone()))
            .collect()
    }

    struct World {
        _dir: tempfile::TempDir,
        db: Database,
        clock: Arc<FixedClock>,
        queue: SQLiteJobQueue,
        stats: SQLiteWorkStats,
    }

    fn world() -> World {
        let (dir, db) = migrated_database();
        let clock = FixedClock::new(now());
        World {
            queue: SQLiteJobQueue::new(db.clone(), clock.clone()),
            stats: SQLiteWorkStats::new(db.clone(), clock.clone()),
            _dir: dir,
            db,
            clock,
        }
    }

    async fn finish(world: &World, job_id: &str, ok: bool) {
        let job = world.queue.get(job_id).await.unwrap().unwrap();
        let done = if ok {
            job.complete(world.clock.now())
        } else {
            let mut failed = job.fail("boom", world.clock.now(), TimeDelta::seconds(1));
            while failed.status != JobStatus::Failed {
                failed = failed.fail("boom", world.clock.now(), TimeDelta::seconds(1));
            }
            failed
        };
        world.queue.save(&done).await.unwrap();
    }

    #[tokio::test]
    async fn counts_are_real_totals_beyond_one_page_of_jobs() {
        let world = world();
        let embedding = types(&[JobType::Embedding]);
        let mut ids = Vec::new();
        for _ in 0..120 {
            let job = world
                .queue
                .enqueue(JobType::Embedding, 4, Map::new(), EnqueueOptions::default())
                .await
                .unwrap();
            ids.push(job.id);
        }
        world
            .queue
            .enqueue(JobType::Thumbnail, 1, Map::new(), EnqueueOptions::default())
            .await
            .unwrap();
        world.clock.advance(TimeDelta::seconds(30));
        for id in &ids[..70] {
            finish(&world, id, true).await;
        }
        let counts = world.stats.counts_sync(&embedding).unwrap();
        assert_eq!((counts.outstanding, counts.finished), (50, 70));
        assert_eq!(counts.batch_started_at, Some(now()));

        let window = world
            .stats
            .completions_since_sync(&embedding, now() + TimeDelta::seconds(10))
            .unwrap();
        assert_eq!(window.count, 70);
        assert_eq!(window.oldest, Some(now() + TimeDelta::seconds(30)));

        // Nothing outstanding: no batch, nothing to report.
        for id in &ids[70..] {
            finish(&world, id, true).await;
        }
        assert_eq!(world.stats.counts_sync(&embedding).unwrap(), WorkCounts::default());
    }

    #[tokio::test]
    async fn running_item_and_failures_use_file_names_and_skip_superseded_ones() {
        let world = world();
        let assets = SQLiteAssetRepository::new(world.db.clone());
        for (id, name) in [("asset_1", "IMG_2041.HEIC"), ("asset_2", "Contrato 2025.pdf")] {
            let sha = format!("{}{}", &SHA[..63], &id[6..]);
            assets
                .add(&make_named_asset(
                    id,
                    name,
                    &sha,
                    None,
                    AssetKind::Image,
                    AssetMode::Photos,
                ))
                .await
                .unwrap();
        }
        let asset = |id: &str| EnqueueOptions {
            asset_id: Some(id.to_owned()),
            ..EnqueueOptions::default()
        };
        let thumb = world
            .queue
            .enqueue(
                JobType::Thumbnail,
                1,
                payload(&[("asset_id", json!("asset_1"))]),
                asset("asset_1"),
            )
            .await
            .unwrap();
        finish(&world, &thumb.id, false).await;
        let ocr = world
            .queue
            .enqueue(
                JobType::Ocr,
                3,
                payload(&[("asset_id", json!("asset_2"))]),
                asset("asset_2"),
            )
            .await
            .unwrap();
        finish(&world, &ocr.id, false).await;
        world.clock.advance(TimeDelta::seconds(5));
        // A later OCR job for the same file supersedes the failure.
        let again = world
            .queue
            .enqueue(
                JobType::Ocr,
                3,
                payload(&[("asset_id", json!("asset_2"))]),
                asset("asset_2"),
            )
            .await
            .unwrap();
        let claimed = world
            .queue
            .claim_next("worker", ClaimOptions::default())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(claimed.id, again.id);

        // A job waiting for its automatic retry is listed with the retry time.
        let text = world
            .queue
            .enqueue(JobType::TextExtract, 2, Map::new(), EnqueueOptions::default())
            .await
            .unwrap();
        let retrying = text.fail("busy", world.clock.now(), TimeDelta::seconds(60));
        world.queue.save(&retrying).await.unwrap();

        let failed = world.stats.failed_sync(50).unwrap();
        assert_eq!(failed.len(), 2);
        let waiting = failed.iter().find(|item| item.job_id == text.id).unwrap();
        assert_eq!(waiting.next_retry_at, retrying.run_after);
        assert!(waiting.next_retry_at.is_some());
        let failed: Vec<FailedWork> = failed.into_iter().filter(|item| item.job_id != text.id).collect();
        assert_eq!(failed[0].next_retry_at, None);
        assert_eq!(failed[0].job_id, thumb.id);
        assert_eq!(failed[0].file_name.as_deref(), Some("IMG_2041.HEIC"));
        assert_eq!(failed[0].error.as_deref(), Some("boom"));
        assert!(failed[0].can_retry); // attempts spent, but a person may run it again

        assert_eq!(
            world
                .stats
                .running_file_name_sync(&types(&[JobType::Ocr]))
                .unwrap()
                .as_deref(),
            Some("Contrato 2025.pdf")
        );
        assert_eq!(
            world
                .stats
                .running_file_name_sync(&types(&[JobType::Embedding]))
                .unwrap(),
            None
        );
    }

    #[tokio::test]
    async fn repairs_follow_their_tagged_jobs_and_cancel_removes_waiting_work() {
        let world = world();
        let repair = world
            .queue
            .enqueue(
                JobType::Reindex,
                2,
                RepairScope::MissingOnly.payload(),
                EnqueueOptions::default(),
            )
            .await
            .unwrap();
        // The text-only backfill is not a repair.
        world
            .queue
            .enqueue(
                JobType::Reindex,
                5,
                payload(&[("text_only", json!(true))]),
                EnqueueOptions::default(),
            )
            .await
            .unwrap();
        let repairs = world.stats.active_repairs_sync().unwrap();
        assert_eq!(repairs.len(), 1);
        assert_eq!((repairs[0].job.id.clone(), repairs[0].total), (repair.id.clone(), 0));

        // The reindex job ran and queued three tagged jobs; one finished.
        finish(&world, &repair.id, true).await;
        let mut tagged = Vec::new();
        for _ in 0..3 {
            let job = world
                .queue
                .enqueue(
                    JobType::Embedding,
                    4,
                    payload(&[(REPAIR_ID_KEY, json!(repair.id))]),
                    EnqueueOptions::default(),
                )
                .await
                .unwrap();
            tagged.push(job.id);
        }
        finish(&world, &tagged[0], true).await;
        let repairs = world.stats.active_repairs_sync().unwrap();
        assert_eq!(repairs.len(), 1);
        assert_eq!((repairs[0].total, repairs[0].done), (3, 1));

        assert_eq!(world.stats.cancel_repair_sync(&repair.id).unwrap(), Some(2));
        assert!(world.stats.active_repairs_sync().unwrap().is_empty());
        assert_eq!(world.stats.cancel_repair_sync("job_missing").unwrap(), None);
    }

    #[tokio::test]
    async fn pause_survives_a_new_store() {
        let world = world();
        let pause = SQLiteWorkPause::new(world.db.clone());
        assert!(!pause.paused().await.unwrap());
        pause.set_paused(true).await.unwrap();
        // A restarted process opens a new store on the same database.
        assert!(SQLiteWorkPause::new(world.db.clone()).paused().await.unwrap());
        pause.set_paused(false).await.unwrap();
        assert!(!SQLiteWorkPause::new(world.db.clone()).paused().await.unwrap());
    }

    #[tokio::test]
    async fn a_persisted_pause_blocks_background_claims_but_not_sync() {
        let world = world();
        let embedding = world
            .queue
            .enqueue(JobType::Embedding, 4, Map::new(), EnqueueOptions::default())
            .await
            .unwrap();
        let snapshot = world
            .queue
            .enqueue(JobType::SyncSnapshot, 5, Map::new(), EnqueueOptions::default())
            .await
            .unwrap();
        SQLiteWorkPause::new(world.db.clone()).set_paused(true).await.unwrap();

        // What the worker does before each claim, with a fresh store as after a restart.
        let claim = |paused: bool| ClaimOptions {
            types: bento_domain::jobs::claimable_types(None, paused),
            deferral: None,
        };
        let paused = SQLiteWorkPause::new(world.db.clone()).paused().await.unwrap();
        let first = world.queue.claim_next("worker", claim(paused)).await.unwrap().unwrap();
        assert_eq!(first.id, snapshot.id);
        assert!(world.queue.claim_next("worker", claim(paused)).await.unwrap().is_none());

        SQLiteWorkPause::new(world.db.clone()).set_paused(false).await.unwrap();
        let paused = SQLiteWorkPause::new(world.db.clone()).paused().await.unwrap();
        let next = world.queue.claim_next("worker", claim(paused)).await.unwrap().unwrap();
        assert_eq!(next.id, embedding.id);
    }
}
