"""How much prepared-but-not-uploaded original data sits in the local blob store."""

from __future__ import annotations

import asyncio

from sqlalchemy import func, select
from sqlalchemy.orm import Session, sessionmaker

from bento.domain.jobs import JobStatus, JobType
from bento.domain.storage import BlobKind
from bento.infrastructure.db.engine import session_scope
from bento.infrastructure.db.models import JobModel

_OPEN = (JobStatus.QUEUED.value, JobStatus.RETRYING.value, JobStatus.RUNNING.value)


class SQLiteStagedUploads:
    def __init__(self, session_factory: sessionmaker[Session]) -> None:
        self._session_factory = session_factory

    async def staged_bytes(self) -> int:
        return await asyncio.to_thread(self._staged_bytes)

    def _staged_bytes(self) -> int:
        kind = func.coalesce(func.json_extract(JobModel.payload_json, "$.kind"), BlobKind.ORIGINAL.value)
        with session_scope(self._session_factory) as session:
            total = session.scalar(
                select(func.coalesce(func.sum(func.json_extract(JobModel.payload_json, "$.size_bytes")), 0)).where(
                    JobModel.type == JobType.REMOTE_UPLOAD.value,
                    JobModel.status.in_(_OPEN),
                    kind == BlobKind.ORIGINAL.value,
                )
            )
        return int(total or 0)
