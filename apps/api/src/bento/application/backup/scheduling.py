"""Backup policy (pause, battery, bandwidth, camera auto, videos) and the scan/upload jobs it schedules."""

from __future__ import annotations

from dataclasses import replace
from datetime import timedelta

from bento.application.backup.base import BackupServiceBase
from bento.application.backup.constants import (
    BACKUP_SCAN_PRIORITY,
    BACKUP_UPLOAD_PRIORITY,
    MAX_BANDWIDTH_KBPS,
    MEDIA_SYNC_SOURCE_ID,
    WATCH_MAX_PATHS,
)
from bento.domain.backup import BackupPolicy, BackupSourceKind
from bento.domain.errors import ValidationFailedError
from bento.domain.jobs import JobStatus, JobType
from bento.domain.spaces import with_space


class BackupSchedulingMixin(BackupServiceBase):
    # Policy ------------------------------------------------------------------------------------------

    async def get_policy(self) -> BackupPolicy:
        return await self._policy.get()

    async def update_policy(
        self,
        *,
        paused: bool | None = None,
        pause_on_battery: bool | None = None,
        bandwidth_limit_kbps: int | None = None,
        camera_auto: bool | None = None,
        include_videos: bool | None = None,
    ) -> BackupPolicy:
        current = await self._policy.get()
        if bandwidth_limit_kbps is not None and not 0 <= bandwidth_limit_kbps <= MAX_BANDWIDTH_KBPS:
            raise ValidationFailedError(
                "Bandwidth limit is out of range", {"minimum": 0, "maximum": MAX_BANDWIDTH_KBPS}
            )
        updated = replace(
            current,
            paused=current.paused if paused is None else paused,
            pause_on_battery=current.pause_on_battery if pause_on_battery is None else pause_on_battery,
            bandwidth_limit_kbps=current.bandwidth_limit_kbps if bandwidth_limit_kbps is None else bandwidth_limit_kbps,
            camera_auto=current.camera_auto if camera_auto is None else camera_auto,
            include_videos=current.include_videos if include_videos is None else include_videos,
        )
        await self._policy.save(updated)
        after = await self._policy.get()
        media_rules_changed = (after.include_videos != current.include_videos) or (
            after.camera_auto and not current.camera_auto
        )
        if media_rules_changed:
            # Re-evaluate every phone item (skipped videos, newly wanted camera buckets) on the next scan.
            if self._media_cursor is not None:
                await self._media_cursor.clear()
            await self.enqueue_scans_for_all(kind=BackupSourceKind.MEDIA_STORE)
        return await self._resume_if_unpaused(current, after)

    async def set_power(self, *, on_battery: bool) -> BackupPolicy:
        current = await self._policy.get()
        await self._policy.save(replace(current, on_battery=on_battery))
        return await self._resume_if_unpaused(current, await self._policy.get())

    async def _resume_if_unpaused(self, before: BackupPolicy, after: BackupPolicy) -> BackupPolicy:
        if before.effective_paused and not after.effective_paused:
            await self.enqueue_scans_for_all()
        return after

    # Jobs --------------------------------------------------------------------------------------------

    async def enqueue_scan(
        self,
        source_id: str,
        *,
        paths: tuple[str, ...] | None = None,
        retry_failed: bool = False,
        full: bool = False,
    ) -> bool:
        if (
            paths is None
            and not retry_failed
            and not full
            and await self._job_state.has_waiting(JobType.BACKUP_SCAN, source_id=source_id)
        ):
            return False
        payload: dict[str, object] = {"source_id": source_id, "retry_failed": retry_failed}
        if paths is not None:
            payload["paths"] = list(paths[:WATCH_MAX_PATHS])
        if full:
            payload["full"] = True
        await self._jobs.enqueue(type=JobType.BACKUP_SCAN, priority=BACKUP_SCAN_PRIORITY, payload=payload)
        return True

    async def enqueue_scans_for_all(self, *, kind: BackupSourceKind | None = None, full: bool = False) -> int:
        count = 0
        for source in await self._sources.list():
            if source.enabled and (kind is None or source.kind == kind):
                count += int(await self.enqueue_scan(source.id, full=full))
        if kind in (None, BackupSourceKind.MEDIA_STORE) and not await self._has_media_source():
            count += int(await self._enqueue_media_sync())
        return count

    async def media_sync_watch_needed(self) -> bool:
        """Empty camera roll with `camera_auto`: there is no phone source to watch yet, so the source-less sync scan
        (`MEDIA_SYNC_SOURCE_ID`) is watched instead and the first camera photo is picked up as it is taken."""
        if self._media is None or not (await self._policy.get()).camera_auto:
            return False
        return not await self._has_media_source()

    async def _has_media_source(self) -> bool:
        return any(source.kind == BackupSourceKind.MEDIA_STORE for source in await self._sources.list())

    async def _enqueue_media_sync(self) -> bool:
        """With `camera_auto` and no phone source yet (empty camera roll), a source-less scan watches for the
        first camera bucket."""
        if self._media is None or not (await self._policy.get()).camera_auto:
            return False
        return await self.enqueue_scan(MEDIA_SYNC_SOURCE_ID)

    async def park_failed_files(self, source_id: str) -> bool:
        """Expose failed files as a retryable FAILED `backup_scan` job (retrying it re-queues them)."""
        if await self._job_state.has_parked_retry(source_id):
            return False
        job = await self._jobs.enqueue(
            type=JobType.BACKUP_SCAN,
            priority=BACKUP_SCAN_PRIORITY,
            payload={"source_id": source_id, "retry_failed": True, "parked": True},
        )
        await self._jobs.save(
            replace(job, status=JobStatus.FAILED, attempts=0, error="backup_files_failed", updated_at=self._clock.now())
        )
        return True

    async def ensure_upload_job(self, *, delay_seconds: float = 0) -> bool:
        if await self._job_state.has_waiting(JobType.BACKUP_UPLOAD):
            return False
        job = await self._jobs.enqueue(
            type=JobType.BACKUP_UPLOAD, priority=BACKUP_UPLOAD_PRIORITY, payload=with_space({}), max_attempts=5
        )
        if delay_seconds > 0:
            await self._jobs.save(replace(job, run_after=self._clock.now() + timedelta(seconds=delay_seconds)))
        return True
