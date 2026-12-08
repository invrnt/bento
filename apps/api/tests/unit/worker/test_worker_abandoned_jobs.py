from __future__ import annotations

import asyncio
from dataclasses import dataclass, field
from datetime import UTC, datetime
from typing import Any

import pytest

from bento.domain.jobs import JOB_ABANDONED_REPEATEDLY, MAX_ABANDONED_RUNS, Job, JobStatus, JobType
from bento.interfaces.worker.dispatch import WorkerDispatcher

NOW = datetime(2026, 12, 7, tzinfo=UTC)


def _job(**changes: Any) -> Job:
    values: dict[str, Any] = {
        "id": "job_1",
        "type": JobType.THUMBNAIL,
        "status": JobStatus.RUNNING,
        "priority": 1,
        "payload": {"asset_id": "asset_1"},
        "attempts": 0,
        "max_attempts": 3,
        "created_at": NOW,
        "updated_at": NOW,
        "asset_id": "asset_1",
        "locked_by": "worker_1",
    }
    values.update(changes)
    return Job(**values)


def test_a_cancelled_job_is_released_not_left_running() -> None:
    async def scenario() -> None:
        jobs = FakeJobs(claimable=_job())
        dispatcher = WorkerDispatcher(jobs=jobs, media=BlockingMedia(), clock=FakeClock(), worker_id="worker_1")
        task = asyncio.create_task(dispatcher.process_one())
        await asyncio.sleep(0)
        await asyncio.sleep(0)
        task.cancel()
        with pytest.raises(asyncio.CancelledError):
            await task

        released = jobs.saved[-1]
        assert released.status is JobStatus.RETRYING
        assert released.locked_by is None
        assert released.abandoned == 0
        assert released.attempts == 0

    asyncio.run(scenario())


def test_recover_abandoned_settles_jobs_that_failed_for_good() -> None:
    async def scenario() -> None:
        failed = _job(
            status=JobStatus.FAILED,
            locked_by=None,
            abandoned=MAX_ABANDONED_RUNS,
            error=JOB_ABANDONED_REPEATEDLY,
        )
        requeued = _job(id="job_2", status=JobStatus.RETRYING, locked_by=None, abandoned=1, asset_id="asset_2")
        processing = FakeProcessing()
        dispatcher = WorkerDispatcher(
            jobs=FakeJobs(recovered=(failed, requeued)),
            media=BlockingMedia(),
            clock=FakeClock(),
            worker_id="worker_1",
            processing=processing,  # type: ignore[arg-type]
        )

        assert await dispatcher.recover_abandoned() == (failed, requeued)
        assert processing.settled == [("asset_1", "job_1", True)]

    asyncio.run(scenario())


@dataclass
class FakeClock:
    def now(self) -> datetime:
        return NOW


@dataclass
class FakeJobs:
    claimable: Job | None = None
    recovered: tuple[Job, ...] = ()
    saved: list[Job] = field(default_factory=list)

    async def claim_next(self, worker_id: str) -> Job | None:
        del worker_id
        job, self.claimable = self.claimable, None
        return job

    async def save(self, job: Job) -> None:
        self.saved.append(job)

    async def release_abandoned(self, worker_id: str) -> tuple[Job, ...]:
        del worker_id
        return self.recovered


class BlockingMedia:
    async def process_asset_media(self, asset_id: str) -> tuple[Any, ...]:
        del asset_id
        await asyncio.Event().wait()
        return ()


@dataclass
class FakeProcessing:
    settled: list[tuple[str, str | None, bool]] = field(default_factory=list)

    async def settle(self, asset_id: str, *, finished_job_id: str | None = None, failed: bool = False) -> None:
        self.settled.append((asset_id, finished_job_id, failed))
