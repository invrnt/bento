"""`SQLiteActivitySource` counts the uploads finished in the current batch, so phone backup progress reads
"2.5 GB of 27 GB" instead of "0 B of 27 GB" (only the file in flight)."""

from __future__ import annotations

import asyncio
from datetime import UTC, datetime, timedelta
from pathlib import Path

from tests.integration.db.support import migrated_session_factory

from bento.adapters.backup.activity import SQLiteActivitySource
from bento.domain.jobs import JobStatus, JobType
from bento.infrastructure.db.engine import session_scope
from bento.infrastructure.db.models import JobModel

NOW = datetime(2026, 12, 5, 20, 0, tzinfo=UTC)


def _job(job_id: str, status: JobStatus, size: int, created: datetime, updated: datetime) -> JobModel:
    return JobModel(
        id=job_id,
        type=JobType.REMOTE_UPLOAD.value,
        status=status.value,
        priority=0,
        payload_json={"size_bytes": size, "kind": "original"},
        attempts=0,
        max_attempts=5,
        created_at=created,
        updated_at=updated,
    )


def test_done_includes_uploads_finished_in_the_current_batch(tmp_path: Path) -> None:
    factory = migrated_session_factory(tmp_path)
    minute = timedelta(minutes=1)
    with session_scope(factory) as session:
        # Yesterday's batch: the queue emptied after it, so it does not count.
        session.add(_job("old", JobStatus.SUCCEEDED, 9_000, NOW - timedelta(days=1), NOW - timedelta(days=1) + minute))
        # Today's batch: `a` finished before `c` was even queued, but `b` overlapped both.
        session.add(_job("a", JobStatus.SUCCEEDED, 100, NOW - 10 * minute, NOW - 8 * minute))
        session.add(_job("b", JobStatus.SUCCEEDED, 200, NOW - 9 * minute, NOW - 2 * minute))
        session.add(_job("c", JobStatus.QUEUED, 1_000, NOW - 3 * minute, NOW - 3 * minute))
    snapshot = asyncio.run(SQLiteActivitySource(factory).snapshot(now=NOW))
    assert snapshot.upload_bytes_completed == 300
    assert snapshot.upload_bytes_total == 1_000


def test_nothing_pending_means_no_batch(tmp_path: Path) -> None:
    factory = migrated_session_factory(tmp_path)
    with session_scope(factory) as session:
        session.add(_job("done", JobStatus.SUCCEEDED, 500, NOW - timedelta(minutes=5), NOW - timedelta(minutes=4)))
    assert asyncio.run(SQLiteActivitySource(factory).snapshot(now=NOW)).upload_bytes_completed == 0


def test_a_worker_that_crashes_at_startup_records_it_and_a_clean_run_clears_it(tmp_path: Path) -> None:
    from bento.application.activity import WORKER_FAILURE_KEY
    from bento.infrastructure.settings import Settings
    from bento.interfaces.worker.runtime import WorkerRuntime

    (tmp_path / "db").mkdir()
    factory = migrated_session_factory(tmp_path / "db")
    settings = Settings(_env_file=None, data_dir=str(tmp_path), storage_backend="local")  # type: ignore[call-arg]

    class Broken(WorkerRuntime):
        @property
        def dispatcher(self):  # type: ignore[no-untyped-def]
            raise FileNotFoundError("manifest.json")

    runtime = Broken(settings, wall_clock=lambda: NOW.timestamp())
    monkey_factory = _patch_session_factory(factory)
    try:
        try:
            asyncio.run(runtime.run(asyncio.Event()))
        except FileNotFoundError:
            pass
        snapshot = asyncio.run(SQLiteActivitySource(factory).snapshot(now=NOW))
        assert snapshot.worker_failed_at == NOW and snapshot.worker_error == "FileNotFoundError"
        asyncio.run(runtime._set_failure(None))
        with session_scope(factory) as session:
            from bento.infrastructure.db.models import SyncStateModel

            assert session.get(SyncStateModel, WORKER_FAILURE_KEY) is None
    finally:
        monkey_factory()


def _patch_session_factory(factory):  # type: ignore[no-untyped-def]
    from bento.infrastructure.db import engine

    original = engine.create_app_session_factory
    engine.create_app_session_factory = lambda _settings: factory  # type: ignore[assignment]

    def restore() -> None:
        engine.create_app_session_factory = original  # type: ignore[assignment]

    return restore
