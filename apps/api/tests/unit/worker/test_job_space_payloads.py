"""Space-scoped job payloads (shared-spaces contract § 2): enqueued jobs name their space, old jobs mean `personal`."""

from __future__ import annotations

import asyncio
from dataclasses import dataclass, field
from datetime import UTC, datetime
from pathlib import Path
from types import SimpleNamespace
from typing import Any

from bento.application.backup import BackupService
from bento.application.storage_pipeline import StoragePipelineService
from bento.application.thumbnail_packs import ThumbnailPackBuilder
from bento.application.trash import TrashService
from bento.domain.jobs import Job, JobStatus, JobType
from bento.domain.spaces import PERSONAL_SPACE_ID, SPACE_ID_PARAM, job_space_id
from bento.domain.storage import BlobKind, BlobPart, BlobRef, StorageBackend
from bento.interfaces.worker.storage_pipeline import StoragePipelineJobHandler
from bento.ports.trash import PurgeBlob, PurgeScope

NOW = datetime(2026, 12, 8, 9, tzinfo=UTC)


class Clock:
    def now(self) -> datetime:
        return NOW


@dataclass
class RecordingJobs:
    enqueued: list[dict[str, Any]] = field(default_factory=list)

    async def enqueue(
        self,
        *,
        type: JobType,
        priority: int,
        payload: dict[str, object],
        asset_id: str | None = None,
        max_attempts: int = 3,
    ) -> Job:
        self.enqueued.append({"type": type, "payload": dict(payload)})
        return _job(type, payload)

    async def save(self, job: Job) -> None:
        del job


def _job(type: JobType, payload: dict[str, object]) -> Job:
    return Job(
        id=f"job_{type.value}",
        type=type,
        status=JobStatus.QUEUED,
        priority=1,
        payload=dict(payload),
        attempts=0,
        max_attempts=3,
        created_at=NOW,
        updated_at=NOW,
    )


def _blob(*, space_id: str = PERSONAL_SPACE_ID, backend: StorageBackend = StorageBackend.LOCAL) -> BlobRef:
    parts = (BlobPart(index=0, channel_id="-1", message_id="1", size_bytes=10),)
    return BlobRef(
        id="blob_1",
        asset_id="asset_1",
        backend=backend,
        kind=BlobKind.ORIGINAL,
        object_key="aa/blob_1",
        size_bytes=10,
        sha256="0" * 64,
        parts=parts if backend == StorageBackend.TELEGRAM else (),
        space_id=space_id,
    )


class PipelineCatalog:
    async def has_active_upload(self, blob_id: str) -> bool:
        return False


def _pipeline(jobs: RecordingJobs) -> StoragePipelineService:
    return StoragePipelineService(
        catalog=PipelineCatalog(),  # type: ignore[arg-type]
        jobs=jobs,  # type: ignore[arg-type]
        remote=object,  # type: ignore[arg-type]
        local_files=SimpleNamespace(),  # type: ignore[arg-type]
        cache=SimpleNamespace(),  # type: ignore[arg-type]
        clock=Clock(),
    )


def test_remote_upload_jobs_name_the_blob_space() -> None:
    async def scenario() -> None:
        jobs = RecordingJobs()
        pipeline = _pipeline(jobs)

        assert await pipeline.schedule(_blob())
        assert await pipeline.schedule(_blob(space_id="spc_family"))

        payloads = [item["payload"] for item in jobs.enqueued]
        assert [payload[SPACE_ID_PARAM] for payload in payloads] == [PERSONAL_SPACE_ID, "spc_family"]
        # The keys other queries match on (`$.blob_id`, `$.kind`, `$.size_bytes`) are unchanged.
        assert payloads[0] == {"blob_id": "blob_1", "kind": "original", "size_bytes": 10, SPACE_ID_PARAM: "personal"}

    asyncio.run(scenario())


class TrashCatalog:
    async def expand(self, ids: tuple[str, ...]) -> PurgeScope:
        return PurgeScope(top_level_ids=ids, asset_ids=("asset_1",), folder_ids=())

    async def purge_blobs(self, asset_ids: tuple[str, ...]) -> tuple[PurgeBlob, ...]:
        return (PurgeBlob(blob_ref=_blob(backend=StorageBackend.TELEGRAM), remote_deleted=False),)


def test_deferred_trash_purges_name_the_personal_space() -> None:
    async def scenario() -> None:
        jobs = RecordingJobs()
        trash = TrashService(
            catalog=TrashCatalog(),  # type: ignore[arg-type]
            cache=SimpleNamespace(),  # type: ignore[arg-type]
            local_files=SimpleNamespace(),  # type: ignore[arg-type]
            remote=lambda: None,
            jobs=jobs,  # type: ignore[arg-type]
            clock=Clock(),
        )

        result = await trash.purge(("asset_1",))

        assert result.deferred == ("asset_1",)
        [queued] = jobs.enqueued
        assert queued["type"] == JobType.TRASH_PURGE
        assert queued["payload"] == {"ids": ["asset_1"], SPACE_ID_PARAM: PERSONAL_SPACE_ID}

    asyncio.run(scenario())


class NoWaitingJobs:
    async def has_waiting(self, type: JobType, *, source_id: str | None = None) -> bool:
        return False


def test_backup_upload_jobs_name_the_personal_space() -> None:
    async def scenario() -> None:
        jobs = RecordingJobs()
        backup = BackupService.__new__(BackupService)
        backup._jobs = jobs  # type: ignore[assignment]
        backup._job_state = NoWaitingJobs()  # type: ignore[assignment]
        backup._clock = Clock()

        assert await backup.ensure_upload_job()

        assert jobs.enqueued == [{"type": JobType.BACKUP_UPLOAD, "payload": {SPACE_ID_PARAM: PERSONAL_SPACE_ID}}]

    asyncio.run(scenario())


@dataclass
class PackBuilderSpy:
    calls: list[tuple[bool, str]] = field(default_factory=list)

    async def pack_pending(self, *, force: bool = False, space_id: str = PERSONAL_SPACE_ID) -> int:
        self.calls.append((force, space_id))
        return 0


@dataclass
class TrashSpy:
    expired: int = 0

    async def purge_expired(self, *, limit: int = 100) -> object:
        self.expired += 1
        return SimpleNamespace(purged=0, deferred=())


def test_handlers_accept_payloads_queued_before_spaces() -> None:
    async def scenario() -> None:
        packs, trash = PackBuilderSpy(), TrashSpy()
        handler = StoragePipelineJobHandler(SimpleNamespace(pack_builder=packs, trash=trash))  # type: ignore[arg-type]

        await handler.handle(_job(JobType.PACK_THUMBNAILS, {}))
        await handler.handle(_job(JobType.PACK_THUMBNAILS, {"force": True, SPACE_ID_PARAM: "spc_family"}))
        await handler.handle(_job(JobType.TRASH_PURGE, {"expired": True}))

        assert packs.calls == [(False, PERSONAL_SPACE_ID), (True, "spc_family")]
        assert trash.expired == 1

    asyncio.run(scenario())


def test_old_payloads_belong_to_the_personal_space() -> None:
    assert job_space_id({}) == PERSONAL_SPACE_ID
    assert job_space_id(None) == PERSONAL_SPACE_ID
    assert job_space_id({SPACE_ID_PARAM: "spc_family"}) == "spc_family"


class PackCatalogSpy:
    def __init__(self) -> None:
        self.spaces: list[str] = []

    async def unpacked_candidates(self, *, limit: int = 500, space_id: str = PERSONAL_SPACE_ID) -> tuple[()]:
        self.spaces.append(space_id)
        return ()


def test_pack_builder_selects_thumbnails_of_the_job_space(tmp_path: Path) -> None:
    async def scenario() -> None:
        catalog = PackCatalogSpy()
        builder = ThumbnailPackBuilder(
            catalog=catalog,  # type: ignore[arg-type]
            content=SimpleNamespace(),  # type: ignore[arg-type]
            cache=SimpleNamespace(),  # type: ignore[arg-type]
            remote=object,  # type: ignore[arg-type]
            clock=Clock(),
        )

        assert await builder.pack_pending() == 0
        assert await builder.pack_pending(space_id="spc_family") == 0

        assert catalog.spaces == [PERSONAL_SPACE_ID, "spc_family"]

    asyncio.run(scenario())
