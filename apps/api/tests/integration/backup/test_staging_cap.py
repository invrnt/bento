"""Backup ingestion stops once prepared-but-not-uploaded copies fill the staging budget, and looks again soon."""

from __future__ import annotations

from datetime import UTC, datetime, timedelta
from pathlib import Path

from sqlalchemy import select

from bento.domain.jobs import JobStatus, JobType
from bento.infrastructure.db.engine import session_scope
from bento.infrastructure.db.models import JobModel
from bento.infrastructure.storage_pipeline import STAGING_MAX_BYTES, STAGING_MIN_BYTES, staging_budget_bytes
from tests.integration.storage_pipeline.support import RemoteSwitch, age, migrated_data_dir, pipeline_for, run

JPEG = b"\xff\xd8\xff\xe0"


class Staged:
    """Each ingested file adds 100 bytes of staged originals."""

    def __init__(self) -> None:
        self.bytes = 0

    async def staged_bytes(self) -> int:
        return self.bytes


def test_ingestion_stops_at_the_staging_budget_and_retries_shortly(tmp_path: Path) -> None:
    components = pipeline_for(migrated_data_dir(tmp_path), RemoteSwitch(None), storage_backend="local")
    backup = components.backup
    backup._settle_seconds = 0  # noqa: SLF001
    staged = Staged()
    backup._staged = staged  # noqa: SLF001
    backup._staging_budget = lambda: 150  # noqa: SLF001
    root = tmp_path / "fotos"
    root.mkdir()
    for index in range(4):
        path = root / f"img{index}.jpg"
        path.write_bytes(JPEG + bytes([index]) * 40)
        age(path)
    source = run(backup.add_source(str(root), label="Fotos"))
    run(backup.scan_source(source.id))

    original = backup._upload_one  # noqa: SLF001

    async def counting(*args, **kwargs):  # type: ignore[no-untyped-def]
        outcome = await original(*args, **kwargs)
        staged.bytes += 100
        return outcome

    backup._upload_one = counting  # type: ignore[method-assign]  # noqa: SLF001
    with session_scope(components.session_factory) as session:  # the worker claimed the scan's job
        session.query(JobModel).filter(JobModel.type == JobType.BACKUP_UPLOAD.value).delete()
    before = datetime.now(UTC)
    assert run(backup.upload_pending()) == 2  # 0 → 100 → 200 ≥ 150: the third waits
    with session_scope(components.session_factory) as session:
        waiting = list(
            session.scalars(
                select(JobModel).where(JobModel.type == JobType.BACKUP_UPLOAD.value, JobModel.status == JobStatus.QUEUED.value)
            )
        )
    assert len(waiting) == 1
    run_after = waiting[0].run_after if waiting[0].run_after.tzinfo else waiting[0].run_after.replace(tzinfo=UTC)
    assert run_after >= before + timedelta(seconds=4)

    staged.bytes = 0  # uploads drained the staging area
    assert run(backup.upload_pending()) == 2


def test_staging_budget_is_a_share_of_free_space_within_bounds() -> None:
    assert staging_budget_bytes(None) == STAGING_MAX_BYTES
    assert staging_budget_bytes(0) == STAGING_MIN_BYTES
    assert staging_budget_bytes(6_500_000_000) == 650_000_000
    assert staging_budget_bytes(10**13) == STAGING_MAX_BYTES
