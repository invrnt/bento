from __future__ import annotations

from datetime import UTC, datetime

import pytest

from bento.domain.errors import ValidationFailedError
from bento.domain.jobs import JOB_ABANDONED_REPEATEDLY, MAX_ABANDONED_RUNS, Job, JobStatus, JobType

NOW = datetime(2026, 12, 7, 12, 0, tzinfo=UTC)


def _running(abandoned: int = 0) -> Job:
    queued = Job(
        id="job_1",
        type=JobType.THUMBNAIL,
        status=JobStatus.QUEUED,
        priority=1,
        payload={},
        attempts=0,
        max_attempts=3,
        created_at=NOW,
        updated_at=NOW,
        abandoned=abandoned,
    )
    return queued.claim("worker-1", NOW)


def test_abandon_requeues_without_spending_an_attempt() -> None:
    job = _running().abandon(NOW)

    assert job.status is JobStatus.RETRYING
    assert job.abandoned == 1
    assert job.attempts == 0
    assert job.locked_by is None
    assert job.error is None


def test_abandon_fails_the_job_at_the_threshold() -> None:
    job = _running()
    for _ in range(MAX_ABANDONED_RUNS - 1):
        job = job.abandon(NOW).claim("worker-2", NOW)
        assert job.status is JobStatus.RUNNING

    failed = job.abandon(NOW)

    assert failed.status is JobStatus.FAILED
    assert failed.abandoned == MAX_ABANDONED_RUNS
    assert failed.error == JOB_ABANDONED_REPEATEDLY
    assert failed.locked_by is None
    assert failed.attempts == 0
    assert failed.can_retry


def test_manual_retry_resets_the_abandoned_count() -> None:
    failed = _running(abandoned=MAX_ABANDONED_RUNS - 1).abandon(NOW)

    retried = failed.retry(NOW)

    assert retried.status is JobStatus.QUEUED
    assert retried.abandoned == 0
    assert retried.error is None


@pytest.mark.parametrize(
    "transition",
    [
        lambda job: job.release(NOW),
        lambda job: job.fail("boom", NOW),
        lambda job: job.complete(NOW),
    ],
    ids=["clean-release", "failure-with-backoff", "complete"],
)
def test_normal_paths_do_not_count_as_abandoned(transition) -> None:
    assert transition(_running(abandoned=2)).abandoned == 2


def test_only_running_jobs_can_be_abandoned() -> None:
    queued = _running().release(NOW)

    with pytest.raises(ValidationFailedError):
        queued.abandon(NOW)


def test_abandoned_count_cannot_be_negative() -> None:
    with pytest.raises(ValidationFailedError):
        _running(abandoned=-1)
