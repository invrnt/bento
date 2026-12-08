from __future__ import annotations

import asyncio
from datetime import UTC, datetime

from bento.adapters.db.base import Base
from bento.adapters.db.engine import create_session_factory, sqlite_url
from bento.adapters.jobs.sqlite_queue import SQLiteJobQueue
from bento.domain.jobs import JOB_ABANDONED_REPEATEDLY, MAX_ABANDONED_RUNS, JobStatus, JobType


class _Clock:
    def now(self) -> datetime:
        return datetime(2026, 10, 31, 12, 0, tzinfo=UTC)


def _queue(tmp_path) -> SQLiteJobQueue:
    factory = create_session_factory(sqlite_url(tmp_path / "jobs.sqlite3"))
    Base.metadata.create_all(factory.kw["bind"])
    return SQLiteJobQueue(factory, _Clock())


def test_release_abandoned_requeues_jobs_from_dead_workers(tmp_path) -> None:
    queue = _queue(tmp_path)

    async def scenario() -> tuple[int, list[JobStatus], int, int]:
        first = await queue.enqueue(type=JobType.THUMBNAIL, priority=1, payload={})
        second = await queue.enqueue(type=JobType.THUMBNAIL, priority=1, payload={})
        await queue.claim_next("worker-dead")
        mine = await queue.claim_next("worker-alive")
        released = await queue.release_abandoned("worker-alive")
        statuses = [(await queue.get(job.id)).status for job in (first, second)]
        reclaimed = await queue.claim_next("worker-alive")
        assert mine is not None and mine.locked_by == "worker-alive"
        assert reclaimed is not None
        return len(released), statuses, reclaimed.attempts, reclaimed.abandoned

    released, statuses, attempts, abandoned = asyncio.run(scenario())

    assert released == 1
    assert sorted(statuses) == sorted([JobStatus.RETRYING, JobStatus.RUNNING])
    assert attempts == 0
    assert abandoned == 1


def test_a_job_that_keeps_killing_the_worker_fails(tmp_path) -> None:
    queue = _queue(tmp_path)

    async def scenario() -> None:
        job = await queue.enqueue(type=JobType.OCR, priority=3, payload={})
        other = await queue.enqueue(type=JobType.OCR, priority=4, payload={})
        for run in range(1, MAX_ABANDONED_RUNS + 1):
            claimed = await queue.claim_next(f"worker-{run}")
            assert claimed is not None and claimed.id == job.id
            recovered = await queue.release_abandoned(f"worker-{run + 1}")
            assert [item.id for item in recovered] == [job.id]
            assert recovered[0].abandoned == run

        stored = await queue.get(job.id)
        assert stored is not None
        assert stored.status is JobStatus.FAILED
        assert stored.error == JOB_ABANDONED_REPEATEDLY
        assert stored.attempts == 0
        # The queue moves on to other work instead of stalling on the poisonous job.
        nxt = await queue.claim_next("worker-next")
        assert nxt is not None and nxt.id == other.id

        retried = await queue.retry(job.id)
        assert retried is not None and retried.abandoned == 0
        assert (await queue.get(job.id)).abandoned == 0

    asyncio.run(scenario())


def test_a_clean_release_is_not_counted(tmp_path) -> None:
    queue = _queue(tmp_path)

    async def scenario() -> None:
        await queue.enqueue(type=JobType.THUMBNAIL, priority=1, payload={})
        claimed = await queue.claim_next("worker-1")
        assert claimed is not None
        await queue.save(claimed.release(_Clock().now()))
        assert await queue.release_abandoned("worker-2") == ()
        assert (await queue.get(claimed.id)).abandoned == 0

    asyncio.run(scenario())
