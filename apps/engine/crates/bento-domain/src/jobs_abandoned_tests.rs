use chrono::{DateTime, TimeZone, Utc};
use serde_json::Map;

use super::*;

fn now() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 12, 7, 12, 0, 0).unwrap()
}

fn running(abandoned: i64) -> Job {
    Job {
        abandoned,
        ..Job::new(
            "job_1",
            JobType::Thumbnail,
            JobStatus::Queued,
            1,
            Map::new(),
            0,
            3,
            now(),
            now(),
        )
        .unwrap()
    }
    .checked()
    .unwrap()
    .claim("worker-1", now())
    .unwrap()
}

#[test]
fn abandon_requeues_without_spending_an_attempt() {
    let job = running(0).abandon(now()).unwrap();
    assert_eq!(job.status, JobStatus::Retrying);
    assert_eq!(job.abandoned, 1);
    assert_eq!(job.attempts, 0);
    assert_eq!(job.locked_by, None);
    assert_eq!(job.error, None);
}

#[test]
fn abandon_fails_the_job_at_the_threshold() {
    let mut job = running(0);
    for _ in 0..MAX_ABANDONED_RUNS - 1 {
        job = job.abandon(now()).unwrap().claim("worker-2", now()).unwrap();
        assert_eq!(job.status, JobStatus::Running);
    }
    let failed = job.abandon(now()).unwrap();
    assert_eq!(failed.status, JobStatus::Failed);
    assert_eq!(failed.abandoned, MAX_ABANDONED_RUNS);
    assert_eq!(failed.error.as_deref(), Some(JOB_ABANDONED_REPEATEDLY));
    assert_eq!(failed.locked_by, None);
    assert_eq!(failed.attempts, 0);
    assert!(failed.can_retry());
}

#[test]
fn manual_retry_resets_the_abandoned_count() {
    let failed = running(MAX_ABANDONED_RUNS - 1).abandon(now()).unwrap();
    let retried = failed.retry(now()).unwrap();
    assert_eq!(retried.status, JobStatus::Queued);
    assert_eq!(retried.abandoned, 0);
    assert_eq!(retried.error, None);
}

#[test]
fn normal_paths_do_not_count_as_abandoned() {
    assert_eq!(running(2).release(now()).unwrap().abandoned, 2);
    assert_eq!(running(2).fail("boom", now(), default_base_delay()).abandoned, 2);
    assert_eq!(running(2).complete(now()).abandoned, 2);
}

#[test]
fn only_running_jobs_can_be_abandoned() {
    let queued = running(0).release(now()).unwrap();
    assert!(queued.abandon(now()).is_err());
}

#[test]
fn abandoned_count_cannot_be_negative() {
    let job = Job {
        abandoned: -1,
        ..Job::new(
            "job_1",
            JobType::Thumbnail,
            JobStatus::Queued,
            1,
            Map::new(),
            0,
            3,
            now(),
            now(),
        )
        .unwrap()
    };
    assert!(job.checked().is_err());
}
