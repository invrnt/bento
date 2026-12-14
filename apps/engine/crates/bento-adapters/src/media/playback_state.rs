//! Per-device state of video playback copies (`playback_copies`, migration 0017) and the backfill candidates
//! (`docs/architecture/video-playback-copies.md` §4).
//!
//! Writes run on the raw connection, below the session helpers: the table is device-local and never synced.

use std::collections::HashSet;
use std::sync::Arc;

use async_trait::async_trait;
use rusqlite::types::Value;
use rusqlite::{OptionalExtension, params};

use bento_domain::assets::AssetKind;
use bento_domain::errors::DomainError;
use bento_domain::jobs::{JobStatus, JobType};
use bento_domain::playback::{MAX_ATTEMPTS, MIN_DURATION_MS, MIN_SOURCE_BYTES_PER_SECOND, PlaybackState};
use bento_domain::storage::BlobKind;
use bento_ports::playback::{PlaybackRecord, PlaybackStateRepositoryPort};
use bento_ports::repositories::ClockPort;

use crate::backup::sql::{parse_enum, req_time};
use crate::db::engine::Database;
use crate::db::models::format_datetime;
use crate::repositories::batching::placeholders;

const CHUNK: usize = 500;

#[derive(Clone)]
pub struct SQLitePlaybackStateRepository {
    database: Database,
}

impl SQLitePlaybackStateRepository {
    /// Records carry their own `updated_at`, so the clock is not read (kept for wiring parity with the catalogs).
    pub fn new(database: Database, _clock: Arc<dyn ClockPort>) -> Self {
        Self { database }
    }
}

/// Live videos that `needs_playback_copy` would accept and that have no copy, no pending job and no settled record.
fn candidates_sql() -> String {
    format!(
        "SELECT assets.id FROM assets \
         WHERE assets.kind = '{video}' AND assets.deleted_at IS NULL \
         AND assets.duration_ms >= {min_duration} \
         AND assets.size_bytes * 1000.0 / assets.duration_ms > {min_rate} \
         AND NOT EXISTS (SELECT 1 FROM blob_refs WHERE blob_refs.asset_id = assets.id \
              AND blob_refs.kind = '{playback}' AND blob_refs.remote_deleted_at IS NULL) \
         AND NOT EXISTS (SELECT 1 FROM jobs WHERE jobs.type = '{job}' \
              AND jobs.status IN ('{queued}', '{running}', '{retrying}') \
              AND (jobs.asset_id = assets.id OR json_extract(jobs.payload, '$.asset_id') = assets.id)) \
         AND NOT EXISTS (SELECT 1 FROM playback_copies WHERE playback_copies.asset_id = assets.id \
              AND NOT (playback_copies.state = '{failed}' AND playback_copies.attempts < {max_attempts})) \
         ORDER BY coalesce(assets.taken_at, assets.created_at) DESC, assets.id DESC \
         LIMIT ?",
        video = AssetKind::Video.as_str(),
        min_duration = MIN_DURATION_MS,
        min_rate = MIN_SOURCE_BYTES_PER_SECOND,
        playback = BlobKind::Playback.as_str(),
        job = JobType::VideoPlayback.as_str(),
        queued = JobStatus::Queued.as_str(),
        running = JobStatus::Running.as_str(),
        retrying = JobStatus::Retrying.as_str(),
        failed = PlaybackState::Failed.as_str(),
        max_attempts = MAX_ATTEMPTS,
    )
}

#[async_trait]
impl PlaybackStateRepositoryPort for SQLitePlaybackStateRepository {
    async fn get(&self, asset_id: &str) -> Result<Option<PlaybackRecord>, DomainError> {
        let asset_id = asset_id.to_owned();
        self.database
            .with_conn_async(move |conn| {
                Ok(conn
                    .query_row(
                        "SELECT asset_id, state, reason, attempts, updated_at FROM playback_copies WHERE asset_id = ?",
                        [&asset_id],
                        |row| {
                            let state: String = row.get("state")?;
                            Ok(PlaybackRecord {
                                asset_id: row.get("asset_id")?,
                                state: parse_enum::<PlaybackState>(&state)?,
                                reason: row.get("reason")?,
                                attempts: row.get("attempts")?,
                                updated_at: req_time(row, "updated_at")?,
                            })
                        },
                    )
                    .optional()?)
            })
            .await
            .map_err(DomainError::from)
    }

    async fn save(&self, record: &PlaybackRecord) -> Result<(), DomainError> {
        let record = record.clone();
        self.database
            .with_conn_async(move |conn| {
                conn.execute(
                    "INSERT INTO playback_copies (asset_id, state, reason, attempts, updated_at) \
                     VALUES (?1, ?2, ?3, ?4, ?5) \
                     ON CONFLICT (asset_id) DO UPDATE SET state = excluded.state, reason = excluded.reason, \
                     attempts = excluded.attempts, updated_at = excluded.updated_at",
                    params![
                        record.asset_id,
                        record.state.as_str(),
                        record.reason,
                        record.attempts,
                        format_datetime(&record.updated_at),
                    ],
                )?;
                Ok(())
            })
            .await
            .map_err(DomainError::from)
    }

    async fn candidates(&self, limit: i64) -> Result<Vec<String>, DomainError> {
        if limit <= 0 {
            return Ok(Vec::new());
        }
        self.database
            .with_conn_async(move |conn| {
                let mut statement = conn.prepare(&candidates_sql())?;
                let ids = statement
                    .query_map([limit], |row| row.get::<_, String>(0))?
                    .collect::<rusqlite::Result<Vec<_>>>()?;
                Ok(ids)
            })
            .await
            .map_err(DomainError::from)
    }

    async fn with_playback(&self, asset_ids: &[String]) -> Result<Vec<String>, DomainError> {
        if asset_ids.is_empty() {
            return Ok(Vec::new());
        }
        let asset_ids = asset_ids.to_vec();
        self.database
            .with_conn_async(move |conn| {
                let mut found: HashSet<String> = HashSet::new();
                for chunk in asset_ids.chunks(CHUNK) {
                    let sql = format!(
                        "SELECT DISTINCT asset_id FROM blob_refs WHERE asset_id IN ({}) AND kind = ? \
                         AND remote_deleted_at IS NULL",
                        placeholders(chunk.len())
                    );
                    let mut values: Vec<Value> = chunk.iter().map(|id| Value::Text(id.clone())).collect();
                    values.push(Value::Text(BlobKind::Playback.as_str().to_owned()));
                    let mut statement = conn.prepare(&sql)?;
                    let rows = statement
                        .query_map(rusqlite::params_from_iter(values.iter()), |row| row.get::<_, String>(0))?;
                    for row in rows {
                        found.insert(row?);
                    }
                }
                let mut seen = HashSet::new();
                Ok(asset_ids
                    .into_iter()
                    .filter(|id| found.contains(id) && seen.insert(id.clone()))
                    .collect())
            })
            .await
            .map_err(DomainError::from)
    }
}

#[cfg(test)]
mod tests {
    use chrono::TimeDelta;

    use super::*;
    use crate::db::test_support::{FixedClock, migrated_database, now};

    struct Video<'a> {
        id: &'a str,
        width: Option<i64>,
        height: Option<i64>,
        size_bytes: i64,
        duration_ms: Option<i64>,
        taken_minutes_ago: i64,
    }

    fn phone_video(id: &str, taken_minutes_ago: i64) -> Video<'_> {
        Video {
            id,
            width: Some(1920),
            height: Some(1080),
            size_bytes: 60_000_000,
            duration_ms: Some(30_000),
            taken_minutes_ago,
        }
    }

    fn add_video(database: &Database, video: &Video<'_>, kind: &str, deleted: bool) {
        let at = format_datetime(&now());
        let taken = format_datetime(&(now() - TimeDelta::minutes(video.taken_minutes_ago)));
        database
            .with_conn(|conn| {
                conn.execute(
                    "INSERT INTO assets (id, kind, mode, filename, original_filename, mime_type, size_bytes, sha256, \
                     processing_state, favorite, created_at, updated_at, deleted_at, taken_at, width, height, \
                     duration_ms, placement, rotation, space_id) \
                     VALUES (?1, ?2, 'photos', 'v.mp4', 'v.mp4', 'video/mp4', ?3, 'sha', 'ready', 0, ?4, ?4, ?5, ?6, \
                     ?7, ?8, ?9, 'auto', 0, 'personal')",
                    params![
                        video.id,
                        kind,
                        video.size_bytes,
                        at,
                        deleted.then(|| at.clone()),
                        taken,
                        video.width,
                        video.height,
                        video.duration_ms,
                    ],
                )?;
                Ok(())
            })
            .unwrap();
    }

    fn exec(database: &Database, sql: &str) {
        database.with_conn(|conn| Ok(conn.execute_batch(sql)?)).unwrap();
    }

    fn add_playback_blob(database: &Database, id: &str, asset_id: &str, remote_deleted: bool) {
        let deleted = if remote_deleted {
            "'2026-01-01 00:00:00'"
        } else {
            "NULL"
        };
        exec(
            database,
            &format!(
                "INSERT INTO blob_refs (id, asset_id, backend, kind, object_key, size_bytes, encryption_mode, \
                 format_version, created_at, space_id, remote_deleted_at) VALUES ('{id}', '{asset_id}', 'telegram', \
                 'playback', 'k', 1, 'none', 1, '2026-01-01 00:00:00', 'personal', {deleted})"
            ),
        );
    }

    fn add_job(database: &Database, id: &str, asset_id: Option<&str>, payload_asset: &str, status: &str) {
        let asset = asset_id.map_or("NULL".to_owned(), |value| format!("'{value}'"));
        exec(
            database,
            &format!(
                "INSERT INTO jobs (id, type, status, priority, payload, attempts, max_attempts, abandoned, asset_id, \
                 created_at, updated_at) VALUES ('{id}', 'video_playback', '{status}', 4, \
                 '{{\"asset_id\": \"{payload_asset}\"}}', 0, 3, 0, {asset}, '2026-01-01 00:00:00', \
                 '2026-01-01 00:00:00')"
            ),
        );
    }

    fn record(asset_id: &str, state: PlaybackState, attempts: i64) -> PlaybackRecord {
        PlaybackRecord {
            asset_id: asset_id.to_owned(),
            state,
            reason: Some("transcode_failed".to_owned()),
            attempts,
            updated_at: now(),
        }
    }

    fn repository(database: &Database) -> SQLitePlaybackStateRepository {
        SQLitePlaybackStateRepository::new(database.clone(), FixedClock::new(now()))
    }

    #[tokio::test]
    async fn records_round_trip_and_upsert() {
        let (_dir, database) = migrated_database();
        add_video(&database, &phone_video("v1", 0), "video", false);
        let repo = repository(&database);
        assert_eq!(repo.get("v1").await.unwrap(), None);

        let failed = record("v1", PlaybackState::Failed, 1);
        repo.save(&failed).await.unwrap();
        assert_eq!(repo.get("v1").await.unwrap(), Some(failed));

        let ready = PlaybackRecord {
            reason: None,
            updated_at: now() + TimeDelta::seconds(5),
            ..record("v1", PlaybackState::Ready, 1)
        };
        repo.save(&ready).await.unwrap();
        assert_eq!(repo.get("v1").await.unwrap(), Some(ready));
    }

    #[tokio::test]
    async fn candidates_are_newest_first_and_skip_settled_pending_or_light_videos() {
        let (_dir, database) = migrated_database();
        let repo = repository(&database);
        add_video(&database, &phone_video("newest", 1), "video", false);
        add_video(&database, &phone_video("older", 60), "video", false);
        add_video(&database, &phone_video("oldest", 600), "video", false);
        add_video(
            &database,
            &Video {
                width: None,
                height: None,
                size_bytes: 60_000_000,
                ..phone_video("unknown_size", 700)
            },
            "video",
            false,
        );
        add_video(
            &database,
            &Video {
                width: Some(1280),
                height: Some(720),
                size_bytes: 90_000_000,
                duration_ms: Some(60_000),
                ..phone_video("heavy_720p", 800)
            },
            "video",
            false,
        );
        // Not needed: light 1080p lecture, light 720p, too short, unknown duration, an image, a trashed video.
        add_video(
            &database,
            &Video {
                width: Some(1920),
                height: Some(1080),
                size_bytes: 200_000_000,
                duration_ms: Some(2_700_000),
                ..phone_video("light_1080p", 2)
            },
            "video",
            false,
        );
        add_video(
            &database,
            &Video {
                width: Some(1280),
                height: Some(720),
                size_bytes: 9_000_000,
                duration_ms: Some(60_000),
                ..phone_video("light_720p", 2)
            },
            "video",
            false,
        );
        add_video(
            &database,
            &Video {
                duration_ms: Some(500),
                ..phone_video("short", 3)
            },
            "video",
            false,
        );
        add_video(
            &database,
            &Video {
                duration_ms: None,
                ..phone_video("no_duration", 4)
            },
            "video",
            false,
        );
        add_video(&database, &phone_video("image", 5), "image", false);
        add_video(&database, &phone_video("trashed", 6), "video", true);
        // Settled, already copied or pending.
        for id in [
            "has_copy",
            "copy_gone",
            "queued",
            "running_by_payload",
            "done_job",
            "ready",
            "skipped",
        ] {
            add_video(&database, &phone_video(id, 10), "video", false);
        }
        for id in ["failed_once", "failed_out"] {
            add_video(&database, &phone_video(id, 20), "video", false);
        }
        add_playback_blob(&database, "blob_has_copy", "has_copy", false);
        add_playback_blob(&database, "blob_copy_gone", "copy_gone", true);
        add_job(&database, "job_q", Some("queued"), "queued", "queued");
        add_job(&database, "job_r", None, "running_by_payload", "running");
        add_job(&database, "job_d", Some("done_job"), "done_job", "succeeded");
        repo.save(&record("ready", PlaybackState::Ready, 0)).await.unwrap();
        repo.save(&record("skipped", PlaybackState::Skipped, 0)).await.unwrap();
        repo.save(&record("failed_once", PlaybackState::Failed, 1))
            .await
            .unwrap();
        repo.save(&record("failed_out", PlaybackState::Failed, MAX_ATTEMPTS))
            .await
            .unwrap();

        assert_eq!(
            repo.candidates(50).await.unwrap(),
            vec![
                "newest",
                "done_job",
                "copy_gone",
                "failed_once",
                "older",
                "oldest",
                "unknown_size",
                "heavy_720p"
            ]
        );
        assert_eq!(repo.candidates(2).await.unwrap(), vec!["newest", "done_job"]);
        assert!(repo.candidates(0).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn with_playback_lists_assets_whose_copy_is_still_stored() {
        let (_dir, database) = migrated_database();
        let repo = repository(&database);
        for id in ["a", "b", "c"] {
            add_video(&database, &phone_video(id, 0), "video", false);
        }
        add_playback_blob(&database, "blob_a", "a", false);
        add_playback_blob(&database, "blob_a2", "a", false);
        add_playback_blob(&database, "blob_b", "b", true);
        let asked = vec!["c".to_owned(), "a".to_owned(), "b".to_owned(), "a".to_owned()];
        assert_eq!(repo.with_playback(&asked).await.unwrap(), vec!["a"]);
        assert!(repo.with_playback(&[]).await.unwrap().is_empty());
    }
}
