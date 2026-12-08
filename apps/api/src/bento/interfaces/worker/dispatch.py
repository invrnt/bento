from __future__ import annotations

import asyncio
import logging
from collections.abc import Awaitable, Callable
from dataclasses import dataclass
from typing import TYPE_CHECKING

from bento.application.indexing import OCRIndexingService
from bento.application.indexing.embedding import EmbeddingIndexingService
from bento.application.indexing.reindex import ReindexService
from bento.application.indexing.text import TextExtractionService
from bento.application.media import PROCESSING_JOB_TYPES, MediaProcessingService, ProcessingCompletionService
from bento.application.smart_search.reembed import ReembedService
from bento.application.work_budget import WorkBudgetExceeded
from bento.domain.device import JobDeferral
from bento.domain.jobs import Job, JobStatus, JobType
from bento.ports.jobs import JobQueuePort
from bento.ports.repositories import ClockPort

if TYPE_CHECKING:
    from bento.interfaces.worker.handlers_models import ModelDownloadJobHandler
    from bento.interfaces.worker.storage_pipeline import StoragePipelineJobHandler
    from bento.interfaces.worker.telegram import TelegramJobHandlers


LOGGER = logging.getLogger("bento.worker.dispatch")


@dataclass(frozen=True, slots=True)
class WorkerDispatcher:
    jobs: JobQueuePort
    media: MediaProcessingService
    clock: ClockPort
    worker_id: str
    ocr: OCRIndexingService | None = None
    embedding: EmbeddingIndexingService | None = None
    telegram: TelegramJobHandlers | None = None
    storage_pipeline: StoragePipelineJobHandler | None = None
    sync_snapshot: Callable[[Job], Awaitable[None]] | None = None
    processing: ProcessingCompletionService | None = None
    reindex: ReindexService | None = None
    model_download: ModelDownloadJobHandler | None = None
    reembed: ReembedService | None = None
    text: TextExtractionService | None = None

    async def process_one(
        self, *, types: frozenset[JobType] | None = None, deferral: JobDeferral | None = None
    ) -> bool:
        """Claim and run one job. `types`/`deferral` narrow what may be claimed (only passed when set, so queues
        without selective claiming keep working). Raises `WorkBudgetExceeded` after requeueing a job that stopped
        at a safe boundary past its deadline."""
        selection: dict[str, object] = {}
        if types is not None:
            selection["types"] = types
        if deferral is not None and not deferral.empty:
            selection["deferral"] = deferral
        job = await self.jobs.claim_next(self.worker_id, **selection)  # type: ignore[call-arg]
        if job is None:
            return False
        try:
            await self._handle(job)
        except WorkBudgetExceeded:
            await self.jobs.save(job.release(self.clock.now()))
            raise
        except asyncio.CancelledError:
            # A clean stop (Android cancelling a bounded run, task cancellation on shutdown): hand the job back
            # now so the next start does not count it as abandoned by a dead worker.
            await self._release_cancelled(job)
            raise
        except Exception as exc:  # noqa: BLE001 - job isolation: any handler failure marks the job failed/retried
            safe_error = _safe_error(exc)
            LOGGER.warning("Job %s failed: %s", job.id, safe_error)
            failed = job.fail(safe_error, self.clock.now())
            await self.jobs.save(failed)
            if failed.status == JobStatus.FAILED:
                await self._settle(job, failed=True)
                await self._embedding_finished(job)
        else:
            await self.jobs.save(job.complete(self.clock.now()))
            await self._settle(job, failed=False)
            await self._embedding_finished(job)
        return True

    async def recover_abandoned(self) -> tuple[Job, ...]:
        """At start: recover the jobs a dead worker left running. A job abandoned too often (it keeps killing the
        worker) comes back failed; settle it like any other final failure so its asset leaves `processing`."""
        recovered = await self.jobs.release_abandoned(self.worker_id)
        for job in recovered:
            if job.status is JobStatus.FAILED:
                LOGGER.warning("Job %s failed: the worker stopped during it %s times", job.id, job.abandoned)
                await self._settle(job, failed=True)
                await self._embedding_finished(job)
        return recovered

    async def _release_cancelled(self, job: Job) -> None:
        try:
            await self.jobs.save(job.release(self.clock.now()))
        except Exception as exc:  # noqa: BLE001 - the cancellation must still propagate
            LOGGER.warning("Could not release cancelled job %s: %s", job.id, exc.__class__.__name__)

    async def _embedding_finished(self, job: Job) -> None:
        """Live re-embed progress: count an embedding job once it ended for good (not on a retried attempt)."""
        if self.reembed is None or job.type is not JobType.EMBEDDING:
            return
        asset_id = job.asset_id or job.payload.get("asset_id")
        if not isinstance(asset_id, str) or not asset_id:
            return
        try:
            await self.reembed.embedding_finished(asset_id)
        except Exception as exc:  # noqa: BLE001 - progress is bookkeeping; it never fails the job
            LOGGER.warning("Could not record the re-embedding progress: %s", exc.__class__.__name__)

    async def _settle(self, job: Job, *, failed: bool) -> None:
        """After the last thumbnail/OCR/embedding job of an asset, move it to its terminal processing state."""
        if self.processing is None or job.type not in PROCESSING_JOB_TYPES:
            return
        asset_id = job.asset_id or job.payload.get("asset_id")
        if not isinstance(asset_id, str) or not asset_id:
            return
        try:
            await self.processing.settle(asset_id, finished_job_id=job.id, failed=failed)
        except Exception as exc:  # noqa: BLE001 - settling is bookkeeping; it never fails the job
            LOGGER.warning("Could not settle the processing state of %s: %s", asset_id, exc.__class__.__name__)

    async def _handle(self, job: Job) -> None:
        if self.telegram is not None and self.telegram.handles(job):
            await self.telegram.handle(job)
            return
        if self.storage_pipeline is not None and self.storage_pipeline.handles(job.type):
            await self.storage_pipeline.handle(job)
            return
        if job.type in {JobType.THUMBNAIL, JobType.PDF_THUMBNAIL, JobType.VIDEO_THUMBNAIL}:
            asset_id = job.asset_id or _payload_asset_id(job)
            await self.media.process_asset_media(asset_id)
            return
        if job.type == JobType.TEXT_EXTRACT:
            if self.text is None:
                raise RuntimeError("No text extraction handler registered")
            asset_id = job.asset_id or _payload_asset_id(job)
            await self.text.process_asset_text(asset_id)
            return
        if job.type == JobType.OCR:
            if self.ocr is None:
                raise RuntimeError("No OCR handler registered")
            asset_id = job.asset_id or _payload_asset_id(job)
            await self.ocr.process_asset_ocr(asset_id)
            return
        if job.type == JobType.EMBEDDING:
            if self.embedding is None:
                raise RuntimeError("No embedding handler registered")
            asset_id = job.asset_id or _payload_asset_id(job)
            await self.embedding.process_asset_embedding(asset_id)
            return
        if job.type == JobType.SYNC_SNAPSHOT and self.sync_snapshot is not None:
            await self.sync_snapshot(job)
            return
        if self.model_download is not None and self.model_download.handles(job.type):
            await self.model_download.handle(job)
            return
        if job.type == JobType.REINDEX and self.reindex is not None:
            queued = await self.reindex.run(
                missing_only=job.payload.get("missing_only") is True,
                text_only=job.payload.get("text_only") is True,
            )
            LOGGER.info("Reindex queued %s indexing jobs", queued)
            return
        if job.type == JobType.REEMBED and self.reembed is not None:
            progress = await self.reembed.handle(job)
            LOGGER.info("Re-embedding: %s of %s files, %s jobs queued", progress.done, progress.total, progress.queued)
            return
        raise RuntimeError(f"No handler registered for job type {job.type.value}")


def _payload_asset_id(job: Job) -> str:
    asset_id = job.payload.get("asset_id")
    if isinstance(asset_id, str) and asset_id:
        return asset_id
    raise RuntimeError("Media job missing asset_id")


def _safe_error(exc: Exception) -> str:
    message = str(exc) or exc.__class__.__name__
    return " ".join(message.split())[:500]
