from __future__ import annotations

from dataclasses import dataclass, replace
from datetime import datetime, timedelta
from enum import IntEnum, StrEnum
from typing import Any

from bento.domain.errors import JobNotRetryableError, ValidationFailedError


class JobType(StrEnum):
    THUMBNAIL = "thumbnail"
    METADATA = "metadata"
    OCR = "ocr"
    EMBEDDING = "embedding"
    PDF_THUMBNAIL = "pdf_thumbnail"
    VIDEO_THUMBNAIL = "video_thumbnail"
    REINDEX = "reindex"
    TELEGRAM_IMPORT = "telegram_import"
    JOURNAL_EXPORT = "journal_export"
    ACCOUNT_RELOAD = "account_reload"
    INBOX_IMPORT = "inbox_import"
    REMOTE_UPLOAD = "remote_upload"
    BACKUP_SCAN = "backup_scan"
    BACKUP_UPLOAD = "backup_upload"
    TRASH_PURGE = "trash_purge"
    CACHE_EVICT = "cache_evict"
    SYNC_SNAPSHOT = "sync_snapshot"
    MODEL_DOWNLOAD = "model_download"
    REEMBED = "reembed"
    TEXT_EXTRACT = "text_extract"
    PACK_THUMBNAILS = "pack_thumbnails"


class JobStatus(StrEnum):
    QUEUED = "queued"
    RUNNING = "running"
    SUCCEEDED = "succeeded"
    FAILED = "failed"
    RETRYING = "retrying"


class JobPriority(IntEnum):
    BLOB_ASSET = 0
    THUMBNAIL = 1
    METADATA = 2
    OCR = 3
    EMBEDDING = 4


TEXT_EXTRACT_PRIORITY = int(JobPriority.METADATA)
"""`text_extract` runs after thumbnails and before OCR and embeddings, which read the text it stores (the queue
claims by priority first). Not a `JobPriority` member: an equal value would make it an alias of `METADATA`."""

RETRY_DELAY_CAPS: dict[JobType, timedelta] = {JobType.MODEL_DOWNLOAD: timedelta(minutes=2)}
"""Longest queue wait between attempts, per job type. A model download waiting for the network must resume soon
after the network returns: uncapped doubling left it up to 32 min late near the end of its budget."""


MAX_ABANDONED_RUNS = 5
"""Times a job may be found `running` after its worker died (crash, OOM, native fault, the OS killing the process)
before it fails instead of running again: a file that kills the worker would otherwise stall the queue forever."""

JOB_ABANDONED_REPEATEDLY = "job_abandoned_repeatedly"
"""`Job.error` of a job failed by `MAX_ABANDONED_RUNS`; clients map it to a localized message."""


def retry_delay(job_type: JobType, attempts: int, base_delay: timedelta = timedelta(seconds=30)) -> timedelta:
    """Queue wait before attempt `attempts + 1`: doubling from `base_delay`, capped per type."""
    delay = base_delay * (2 ** max(attempts - 1, 0))
    cap = RETRY_DELAY_CAPS.get(job_type)
    return min(delay, cap) if cap is not None else delay


@dataclass(frozen=True, slots=True)
class Job:
    id: str
    type: JobType
    status: JobStatus
    priority: int
    payload: dict[str, Any]
    attempts: int
    max_attempts: int
    created_at: datetime
    updated_at: datetime
    asset_id: str | None = None
    locked_by: str | None = None
    locked_at: datetime | None = None
    run_after: datetime | None = None
    error: str | None = None
    abandoned: int = 0
    """Runs cut short by the death of the worker (`abandon`). Clean stops (`release`) and failures don't count."""

    def __post_init__(self) -> None:
        if not self.id.strip():
            raise ValidationFailedError("Job id is required")
        if self.attempts < 0:
            raise ValidationFailedError("Job attempts cannot be negative")
        if self.abandoned < 0:
            raise ValidationFailedError("Job abandoned count cannot be negative")
        if self.max_attempts < 1:
            raise ValidationFailedError("Job max_attempts must be positive")

    @property
    def can_retry(self) -> bool:
        return self.status == JobStatus.FAILED and self.attempts < self.max_attempts

    def claim(self, worker_id: str, at: datetime) -> Job:
        if self.status not in {JobStatus.QUEUED, JobStatus.RETRYING}:
            raise ValidationFailedError("Only queued or retrying jobs can be claimed")
        return replace(self, status=JobStatus.RUNNING, locked_by=worker_id, locked_at=at, updated_at=at)

    def release(self, at: datetime) -> Job:
        """Return a job a worker stopped cleanly (shutdown, cancel, work budget) to the queue; spends no attempt and
        does not count as abandoned."""
        if self.status != JobStatus.RUNNING:
            raise ValidationFailedError("Only running jobs can be released")
        return replace(self, status=JobStatus.RETRYING, locked_by=None, locked_at=None, run_after=at, updated_at=at)

    def abandon(self, at: datetime) -> Job:
        """A job left running by a worker that died: back to the queue (no attempt spent) until it has been
        abandoned `MAX_ABANDONED_RUNS` times, then failed with `JOB_ABANDONED_REPEATEDLY` (still retryable by hand)."""
        if self.status != JobStatus.RUNNING:
            raise ValidationFailedError("Only running jobs can be abandoned")
        abandoned = self.abandoned + 1
        if abandoned < MAX_ABANDONED_RUNS:
            return replace(self.release(at), abandoned=abandoned)
        return replace(
            self,
            status=JobStatus.FAILED,
            abandoned=abandoned,
            locked_by=None,
            locked_at=None,
            run_after=None,
            updated_at=at,
            error=JOB_ABANDONED_REPEATEDLY,
        )

    def complete(self, at: datetime) -> Job:
        return replace(self, status=JobStatus.SUCCEEDED, locked_by=None, locked_at=None, updated_at=at, error=None)

    def fail(self, error: str, at: datetime, base_delay: timedelta = timedelta(seconds=30)) -> Job:
        attempts = self.attempts + 1
        if attempts < self.max_attempts:
            delay = retry_delay(self.type, attempts, base_delay)
            return replace(
                self,
                status=JobStatus.RETRYING,
                attempts=attempts,
                locked_by=None,
                locked_at=None,
                run_after=at + delay,
                updated_at=at,
                error=error,
            )
        return replace(
            self,
            status=JobStatus.FAILED,
            attempts=attempts,
            locked_by=None,
            locked_at=None,
            updated_at=at,
            error=error,
        )

    def retry(self, at: datetime) -> Job:
        if not self.can_retry:
            raise JobNotRetryableError(self.id, self.status.value)
        return replace(self, status=JobStatus.QUEUED, run_after=None, error=None, abandoned=0, updated_at=at)

    def wake(self, at: datetime) -> Job:
        """Run a job waiting for its retry time now ("Reintentar ahora"). Spends no attempt."""
        if self.status is not JobStatus.RETRYING or self.locked_by is not None:
            raise ValidationFailedError("Only retrying jobs that are not running can be woken")
        return replace(self, run_after=at, updated_at=at)
