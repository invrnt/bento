"""Uploads drain in their own lane: the network works while the next photos are hashed and encrypted."""

from __future__ import annotations

import asyncio
import time
from pathlib import Path
from typing import Any

from bento.domain.jobs import JobType
from bento.infrastructure.settings import Settings
from bento.interfaces.worker.runtime import WorkerRuntime


class FakeQueue:
    backlog = None  # `WorkerRuntime.backlog` then reports an empty backlog


class LaneDispatcher:
    """Main-lane jobs each queue one upload (as backup ingestion does); every job takes 50 ms."""

    def __init__(self, main_jobs: int) -> None:
        self.jobs = FakeQueue()
        self.worker_id = "w"
        self.main_left = main_jobs
        self.uploads_left = 0
        self.log: list[tuple[str, float, float]] = []

    async def process_one(self, *, types: Any = None, deferral: Any = None) -> bool:
        if JobType.REMOTE_UPLOAD in types:
            if not self.uploads_left:
                return False
            self.uploads_left -= 1
            kind = "upload"
        else:
            if not self.main_left:
                return False
            self.main_left -= 1
            kind = "ingest"
        started = time.monotonic()
        await asyncio.sleep(0.05)
        if kind == "ingest":
            self.uploads_left += 1
        self.log.append((kind, started, time.monotonic()))
        return True


def test_uploads_overlap_ingestion_and_late_uploads_still_drain(tmp_path: Path) -> None:
    dispatcher = LaneDispatcher(main_jobs=4)
    runtime = WorkerRuntime(
        Settings(_env_file=None, data_dir=str(tmp_path), storage_backend="local"),  # type: ignore[call-arg]
        mode="drain",
        dispatcher=dispatcher,  # type: ignore[arg-type]
    )
    started = time.monotonic()
    result = asyncio.run(runtime.run_until(int((time.time() + 30) * 1000)))
    elapsed = time.monotonic() - started

    assert result.ran == 8 and result.stopped_reason == "idle"
    assert [kind for kind, *_ in dispatcher.log].count("upload") == 4  # the last one was queued by the last ingest
    uploads = [(start, end) for kind, start, end in dispatcher.log if kind == "upload"]
    ingests = [(start, end) for kind, start, end in dispatcher.log if kind == "ingest"]
    assert any(u_start < i_end and i_start < u_end for u_start, u_end in uploads for i_start, i_end in ingests)
    assert elapsed < 0.05 * 8  # serial would take 8 × 50 ms


def test_a_run_limited_to_other_kinds_has_no_upload_lane(tmp_path: Path) -> None:
    dispatcher = LaneDispatcher(main_jobs=2)
    runtime = WorkerRuntime(
        Settings(_env_file=None, data_dir=str(tmp_path), storage_backend="local"),  # type: ignore[call-arg]
        mode="drain",
        dispatcher=dispatcher,  # type: ignore[arg-type]
    )
    result = asyncio.run(runtime.run_until(int((time.time() + 30) * 1000), kinds=["ocr"]))
    assert result.ran == 2 and dispatcher.uploads_left == 2


class CappedDispatcher(LaneDispatcher):
    """Ingestion only runs while fewer than `cap` uploads wait (the staging budget); uploads free room."""

    def __init__(self, main_jobs: int, cap: int) -> None:
        super().__init__(main_jobs)
        self.cap = cap

    async def process_one(self, *, types: Any = None, deferral: Any = None) -> bool:
        if JobType.REMOTE_UPLOAD not in types and self.uploads_left >= self.cap:
            return False
        return await super().process_one(types=types, deferral=deferral)


def test_ingestion_waits_for_uploads_to_free_staging_instead_of_ending_the_run(tmp_path: Path) -> None:
    dispatcher = CappedDispatcher(main_jobs=6, cap=2)
    runtime = WorkerRuntime(
        Settings(_env_file=None, data_dir=str(tmp_path), storage_backend="local"),  # type: ignore[call-arg]
        mode="drain",
        dispatcher=dispatcher,  # type: ignore[arg-type]
    )
    result = asyncio.run(runtime.run_until(int((time.time() + 30) * 1000)))
    assert result.ran == 12 and result.stopped_reason == "idle"
    assert dispatcher.main_left == 0 and dispatcher.uploads_left == 0
