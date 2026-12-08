"""Worker side of the storage pipeline: job handlers and the periodic loop (watchers, backfill, retention, cache)."""

from __future__ import annotations

import asyncio
import logging
import time
from collections.abc import Callable
from dataclasses import dataclass, field

from bento.application.backup import MEDIA_SYNC_SOURCE_ID, ScanDebouncer
from bento.domain.errors import StorageUnavailableError
from bento.domain.jobs import Job, JobType
from bento.domain.spaces import job_space_id, with_space
from bento.domain.storage import StorageBackend
from bento.infrastructure.storage_pipeline import StoragePipelineComponents
from bento.ports.backup import FolderWatcherPort

LOGGER = logging.getLogger("bento.worker.storage_pipeline")

PIPELINE_JOB_TYPES = frozenset(
    {
        JobType.REMOTE_UPLOAD,
        JobType.BACKUP_SCAN,
        JobType.BACKUP_UPLOAD,
        JobType.TRASH_PURGE,
        JobType.CACHE_EVICT,
        JobType.PACK_THUMBNAILS,
    }
)


@dataclass(frozen=True, slots=True)
class StoragePipelineJobHandler:
    components: StoragePipelineComponents

    def handles(self, job_type: JobType) -> bool:
        return job_type in PIPELINE_JOB_TYPES

    async def handle(self, job: Job) -> None:
        payload = job.payload
        if job.type == JobType.REMOTE_UPLOAD:
            await self._remote_upload(job)
        elif job.type == JobType.BACKUP_SCAN:
            paths = payload.get("paths")
            await self.components.backup.scan_source(
                str(payload.get("source_id") or ""),
                paths=tuple(str(path) for path in paths) if isinstance(paths, list) else None,
                retry_failed=bool(payload.get("retry_failed")),
                full=bool(payload.get("full")),
            )
        elif job.type == JobType.BACKUP_UPLOAD:
            await self.components.backup.upload_pending()
        elif job.type == JobType.TRASH_PURGE:
            if payload.get("expired"):
                await self.components.trash.purge_expired()
                return
            ids = payload.get("ids")
            result = await self.components.trash.purge(
                tuple(str(item) for item in ids) if isinstance(ids, list) else (), retry_later=False
            )
            if result.deferred:
                raise StorageUnavailableError(StorageBackend.TELEGRAM.value)
        elif job.type == JobType.CACHE_EVICT:
            low_storage = bool(job.payload.get("low_storage"))
            await self.components.cache.evict(max_bytes=0 if low_storage else self.components.cache_max_bytes)
        elif job.type == JobType.PACK_THUMBNAILS:
            await self.components.pack_builder.pack_pending(
                force=bool(job.payload.get("force")), space_id=job_space_id(job.payload)
            )
        else:
            raise RuntimeError(f"No storage pipeline handler for {job.type.value}")

    async def _remote_upload(self, job: Job) -> None:
        blob_id = _blob_id(job)
        pipeline = self.components.pipeline
        companions = await pipeline.claim_batch_companions(job, worker_id=job.locked_by or "worker")
        if not companions:
            try:
                await pipeline.upload(blob_id)
            except Exception as exc:  # noqa: BLE001 - any upload failure goes to the retry/exhausted policy
                await self._exhausted_or_raise(job, blob_id, exc)
            return
        # Thumbnails and previews waiting together go up in one album; each keeps its own job and outcome.
        jobs, clock = self.components.jobs, self.components.clock
        batch: list[tuple[Job, str]] = []
        for companion in companions:
            companion_blob = companion.payload.get("blob_id")
            if isinstance(companion_blob, str) and companion_blob:
                batch.append((companion, companion_blob))
            else:
                await jobs.save(companion.fail("remote_upload job missing blob_id", clock.now()))
        items = {item.blob_id: item for item in await pipeline.upload_many((blob_id, *(blob for _, blob in batch)))}
        for companion, companion_blob in batch:
            error = items[companion_blob].error
            try:
                if error is not None:
                    await self._exhausted_or_raise(companion, companion_blob, error)
            except Exception as exc:  # noqa: BLE001 - the companion retries with backoff, like a dispatched job
                await jobs.save(companion.fail(_safe_error(exc), clock.now()))
            else:
                await jobs.save(companion.complete(clock.now()))
        own = items[blob_id].error
        if own is not None:
            await self._exhausted_or_raise(job, blob_id, own)

    async def _exhausted_or_raise(self, job: Job, blob_id: str, exc: Exception) -> None:
        if job.attempts + 1 < job.max_attempts:
            raise exc
        # Exhausted: keep a retryable FAILED job so the Actividad panel can offer "Reintentar".
        error = _safe_error(exc)
        LOGGER.warning("Remote upload of %s failed permanently: %s", blob_id, error)
        await self.components.pipeline.park_failure(blob_id, error)


def _blob_id(job: Job) -> str:
    blob_id = job.payload.get("blob_id")
    if not isinstance(blob_id, str) or not blob_id:
        raise RuntimeError("remote_upload job missing blob_id")
    return blob_id


def _safe_error(exc: Exception) -> str:
    return " ".join((str(exc) or exc.__class__.__name__).split())[:500]


@dataclass
class StoragePipelineLoop:
    """Periodic, idempotent housekeeping; every step only reads state or enqueues jobs."""

    components: StoragePipelineComponents
    watcher: FolderWatcherPort | None = None
    debouncer: ScanDebouncer = field(default_factory=ScanDebouncer)
    clock: Callable[[], float] = time.monotonic
    tick_seconds: float = 0.5
    sources_interval: float = 2.0
    backfill_interval: float = 120.0
    # Folder sources rescan in full; phone sources decide themselves (generation diff, full reconcile at
    # most every 12 h, after a permission change or a MediaStore volume change).
    full_scan_interval: float = 12 * 3600.0
    retention_interval: float = 3600.0
    cache_interval: float = 600.0
    pack_interval: float = 30.0
    prefetch_interval: float = 300.0
    ready_interval: float = 5.0
    errored_rescan_interval: float = 300.0
    _last: dict[str, float] = field(default_factory=dict)
    _watched: dict[str, str] = field(default_factory=dict)
    _watch_failures: set[str] = field(default_factory=set)
    _remote_ready: bool = False
    _paused: bool | None = None
    # Called after debounced scans are queued, so the job loop starts them now instead of at its next idle poll.
    on_scans_queued: Callable[[], None] | None = None
    _poke: asyncio.Event | None = None

    def poke(self) -> None:
        """Tick now (a watcher event arrived); call on the loop that runs [run]."""
        if self._poke is not None:
            self._poke.set()

    async def run(self, stop_event: asyncio.Event) -> None:
        self._poke = asyncio.Event()
        try:
            while not stop_event.is_set():
                self._poke.clear()
                try:
                    await self.tick()
                except Exception as exc:  # noqa: BLE001 - housekeeping must never stop the worker
                    LOGGER.warning("Storage pipeline housekeeping failed: %s", exc.__class__.__name__)
                await self._wait(stop_event)
        finally:
            if self.watcher is not None:
                await asyncio.to_thread(self.watcher.stop)

    async def _wait(self, stop_event: asyncio.Event) -> None:
        """Sleep one tick, less when a debounced source falls due sooner; a [poke] or the stop ends it early."""
        due_in = self.debouncer.next_due_in()
        timeout = self.tick_seconds if due_in is None else min(self.tick_seconds, due_in)
        poke = self._poke or asyncio.Event()
        waiters = [asyncio.ensure_future(stop_event.wait()), asyncio.ensure_future(poke.wait())]
        try:
            await asyncio.wait(waiters, timeout=timeout, return_when=asyncio.FIRST_COMPLETED)
        finally:
            for waiter in waiters:
                waiter.cancel()

    async def tick(self) -> None:
        backup = self.components.backup
        due = self.debouncer.due()
        for source_id, paths in due:
            await backup.enqueue_scan(source_id, paths=paths)
        if due and self.on_scans_queued is not None:
            self.on_scans_queued()

        if self._due("sources", self.sources_interval):
            await self._sync_watches()
            paused = (await backup.get_policy()).effective_paused
            if self._paused is True and not paused:
                await backup.enqueue_scans_for_all()
            self._paused = paused

        ready = self._remote_ready
        if self._due("ready", self.ready_interval):
            ready = self.components.pipeline.remote_available()
        became_ready = ready and not self._remote_ready
        self._remote_ready = ready
        if became_ready or (ready and self._due("backfill", self.backfill_interval)):
            if became_ready:
                self._last["backfill"] = self.clock()
            queued = await self.components.pipeline.backfill()
            if queued:
                LOGGER.info("Queued %s local blobs for encrypted upload", queued)
        if (
            ready
            and self._due("pack_thumbnails", self.pack_interval)
            and not await self.components.backup_jobs.has_waiting(JobType.PACK_THUMBNAILS)
        ):
            await self.components.jobs.enqueue(type=JobType.PACK_THUMBNAILS, priority=1, payload=with_space({}))
        if became_ready or (ready and self._due("pack_prefetch", self.prefetch_interval)):
            if became_ready:
                self._last["pack_prefetch"] = self.clock()
            prefetched = await self.components.pack_reader.prefetch_newest()
            if prefetched:
                LOGGER.info("Prefetched %s newest thumbnail packs", prefetched)

        if self._due("full_scan", self.full_scan_interval):
            await backup.enqueue_scans_for_all()
        elif self._due("errored", self.errored_rescan_interval):
            for source in await backup.list_sources():
                if source.enabled and source.error_code:
                    await backup.enqueue_scan(source.id)
        if self._due("retention", self.retention_interval) and not await self.components.backup_jobs.has_waiting(
            JobType.TRASH_PURGE
        ):
            await self.components.jobs.enqueue(
                type=JobType.TRASH_PURGE, priority=7, payload=with_space({"expired": True})
            )
        if self._due("cache", self.cache_interval):
            await self.components.request_cache_eviction()

    async def _sync_watches(self) -> None:
        if self.watcher is None:
            return
        backup = self.components.backup
        # One-shot imports are scanned once and never watched.
        sources = {
            source.id: source.path for source in await backup.list_sources() if source.enabled and not source.one_shot
        }
        if await backup.media_sync_watch_needed():
            sources[MEDIA_SYNC_SOURCE_ID] = MEDIA_SYNC_SOURCE_ID  # the media-store watcher matches it to any bucket
        for source_id in set(self._watched) - set(sources):
            await asyncio.to_thread(self.watcher.unwatch, source_id)
            self._watched.pop(source_id, None)
            self.debouncer.discard(source_id)
        for source_id, path in sources.items():
            if self._watched.get(source_id) == path:
                continue
            try:
                await asyncio.to_thread(self.watcher.watch, source_id, path, self.debouncer.add)
            except OSError as exc:
                if source_id not in self._watch_failures:
                    LOGGER.warning("Cannot watch backup folder %s: %s", source_id, exc.__class__.__name__)
                self._watch_failures.add(source_id)
                continue
            self._watch_failures.discard(source_id)
            self._watched[source_id] = path
            # Files created between the source's first scan and this watch would otherwise wait for the full scan.
            await backup.enqueue_scan(source_id)

    def _due(self, name: str, interval: float) -> bool:
        now = self.clock()
        last = self._last.get(name)
        if last is not None and now - last < interval:
            return False
        self._last[name] = now
        return True
