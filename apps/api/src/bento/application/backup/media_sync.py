"""Phone library (MediaStore) sync: generation diffs, full bucket reconciles and camera auto-sources."""

from __future__ import annotations

import asyncio
from dataclasses import replace
from datetime import datetime

from bento.application.backup.base import BackupServiceBase
from bento.application.backup.constants import MAX_CHANGE_PAGES
from bento.application.backup.models import ScanSummary
from bento.application.backup.rules import (
    access_fingerprint,
    decide_file,
    media_relative_path,
    media_skip_reason,
    needs_full_reconcile,
)
from bento.application.work_budget import WorkBudgetExceeded, check_safe_boundary
from bento.domain.backup import (
    BackupFile,
    BackupFileState,
    BackupPolicy,
    BackupSource,
    BackupSourceKind,
    MediaBucket,
    MediaItem,
)
from bento.domain.errors import DomainError
from bento.domain.media_buckets import BucketKind, classify_bucket
from bento.ports.backup import MediaChanges, MediaReconcileState, ScannedFile


class MediaSyncMixin(BackupServiceBase):
    async def _scan_media(self, source: BackupSource | None, *, retry_failed: bool, full: bool) -> ScanSummary:
        """One sync covers every phone source: the generation diff is volume-wide, not per bucket."""
        if self._media is None or (source is not None and source.bucket_id is None):
            if source is not None:
                await self._sources.save(replace(source, error_code="source_unavailable", updated_at=self._clock.now()))
            return ScanSummary(skipped=True)
        async with self._media_lock:
            try:
                summary = await self._sync_media(full=full)
            except (DomainError, WorkBudgetExceeded):
                raise
            except Exception:  # noqa: BLE001 - bridge failures (permission revoked) surface as a source error
                if source is not None:
                    await self._sources.save(
                        replace(source, error_code="source_unavailable", updated_at=self._clock.now())
                    )
                return ScanSummary(skipped=True)
        if source is not None and retry_failed:
            requeued = await self._files.requeue_failed(source.id, self._clock.now())
            summary = replace(summary, queued=summary.queued + requeued)
        if await self._files.pending(limit=1):
            await self.ensure_upload_job()
        return summary

    async def _sync_media(self, *, full: bool) -> ScanSummary:
        assert self._media is not None
        media = self._media
        policy = await self._policy.get()
        now = self._clock.now()
        access = await asyncio.to_thread(media.access)
        fingerprint = access_fingerprint(access.full, access.partial, access.location)
        cursor = await self._media_cursor.get() if self._media_cursor is not None else None
        first = await asyncio.to_thread(media.changes, cursor[1] if cursor is not None else 0)
        state = (
            await self._media_cursor.reconcile_state()
            if self._media_cursor is not None
            else MediaReconcileState(last_full_at=None, access=None)
        )
        full = needs_full_reconcile(
            requested=full,
            cursor=cursor,
            volume_version=first.volume_version,
            state=state,
            access=fingerprint,
            now=now,
            interval=self._reconcile_interval,
        )
        queued = removed = 0
        if full:
            await self._auto_camera(policy, await asyncio.to_thread(media.buckets))
            same_volume = cursor is not None and cursor[0] == first.volume_version
            generation = first.generation if same_volume else 0
            for source in await self._media_sources(enabled_only=True):
                q, r, top = await self._reconcile_bucket(source, policy)
                queued, removed, generation = queued + q, removed + r, max(generation, top)
            if self._media_cursor is not None:
                await self._media_cursor.save(first.volume_version, generation, now)
                await self._media_cursor.mark_reconciled(now, fingerprint)
            return ScanSummary(queued=queued, removed=removed, full=True)

        assert cursor is not None
        page, since = first, cursor[1]
        for _ in range(MAX_CHANGE_PAGES):
            await self._auto_camera_from_items(policy, page.items)
            q, r = await self._apply_changes(page, policy)
            queued, removed = queued + q, removed + r
            if self._media_cursor is not None:
                await self._media_cursor.save(page.volume_version, page.generation, self._clock.now())
            if not page.items or page.generation <= since:
                break
            check_safe_boundary()  # the cursor is saved per page; a bounded run resumes from here
            since = page.generation
            page = await asyncio.to_thread(media.changes, since)
            if page.volume_version != first.volume_version:
                break  # next sync sees the new version and reconciles in full
        # Sources never scanned (just added, re-enabled, start point changed): their bucket in full.
        for source in await self._media_sources(enabled_only=True):
            if source.last_scan_at is None:
                q, r, _top = await self._reconcile_bucket(source, policy)
                queued, removed = queued + q, removed + r
        return ScanSummary(queued=queued, removed=removed)

    async def _media_sources(self, *, enabled_only: bool) -> list[BackupSource]:
        return [
            source
            for source in await self._sources.list()
            if source.kind == BackupSourceKind.MEDIA_STORE and source.bucket_id and (source.enabled or not enabled_only)
        ]

    async def _auto_camera(self, policy: BackupPolicy, buckets: tuple[MediaBucket, ...]) -> list[BackupSource]:
        """`camera_auto`: every camera bucket without a source gets one, enabled."""
        if not policy.camera_auto:
            return []
        covered = {source.bucket_id for source in await self._media_sources(enabled_only=False)}
        created = []
        for bucket in buckets:
            if bucket.bucket_id in covered or classify_bucket(bucket.relative_path, bucket.name) != BucketKind.CAMERA:
                continue
            created.append(await self._create_media_source(bucket))
            covered.add(bucket.bucket_id)
        return created

    async def _auto_camera_from_items(self, policy: BackupPolicy, items: tuple[MediaItem, ...]) -> None:
        if not policy.camera_auto or not items:
            return
        covered = {source.bucket_id for source in await self._media_sources(enabled_only=False)}
        if any(
            item.bucket_id
            and item.bucket_id not in covered
            and classify_bucket(item.relative_path, "") == BucketKind.CAMERA
            for item in items
        ):
            assert self._media is not None
            await self._auto_camera(policy, await asyncio.to_thread(self._media.buckets))

    async def _reconcile_bucket(self, source: BackupSource, policy: BackupPolicy) -> tuple[int, int, int]:
        """Full listing of one bucket: (queued, removed, highest generation seen)."""
        assert self._media is not None and source.bucket_id is not None
        bucket_id = source.bucket_id
        items = sorted(
            await asyncio.to_thread(lambda: list(self._media.scan(bucket_id))),  # type: ignore[union-attr]
            key=lambda item: (item.date_taken_ms or (item.date_modified_s or 0) * 1000, item.media_id),
            reverse=True,
        )
        for item in items:
            self._media_items[item.media_id] = item
        known = await self._files.snapshot(source.id)
        by_key = {file.source_key: file for file in known.values() if file.source_key}
        now = self._clock.now()
        changed: list[BackupFile] = []
        stale_paths: list[str] = []
        for item in items:
            existing = by_key.get(item.media_id)
            relative = media_relative_path(item)
            if existing is not None and existing.relative_path != relative and existing.state != BackupFileState.FREED:
                stale_paths.append(existing.relative_path)
                existing = None
            row = self._media_row(source, item, existing, policy, now)
            if row is not None:
                changed.append(row)
        seen = {item.media_id for item in items}
        vanished = [
            file.relative_path
            for file in known.values()
            if file.source_key not in seen and file.state != BackupFileState.FREED
        ]
        if changed:
            await self._files.save_many(tuple(changed))
        removed = 0
        if vanished or stale_paths:
            removed = await self._files.delete_paths(source.id, tuple(vanished + stale_paths))
        await self._sources.save(replace(source, last_scan_at=now, error_code=None, updated_at=now))
        top = max((item.generation for item in items), default=0)
        return sum(1 for row in changed if row.state == BackupFileState.PENDING), removed, top

    async def _apply_changes(self, page: MediaChanges, policy: BackupPolicy) -> tuple[int, int]:
        sources = await self._media_sources(enabled_only=False)
        by_bucket = {source.bucket_id: source for source in sources}
        source_ids = tuple(source.id for source in sources)
        removed = 0
        if page.deleted_ids:
            removed += await self._files.delete_source_keys(source_ids, page.deleted_ids)
        if not page.items:
            return 0, removed
        rows: dict[str, list[BackupFile]] = {}
        for row in await self._files.by_source_keys(source_ids, tuple(item.media_id for item in page.items)):
            rows.setdefault(row.source_key or "", []).append(row)
        now = self._clock.now()
        changed: list[BackupFile] = []
        stale: dict[str, list[str]] = {}
        for item in page.items:
            self._media_items[item.media_id] = item
            target = by_bucket.get(item.bucket_id)
            relative = media_relative_path(item)
            existing: BackupFile | None = None
            for row in rows.get(item.media_id, ()):
                if target is not None and row.source_id == target.id and row.relative_path == relative:
                    existing = row
                elif row.state != BackupFileState.FREED:
                    stale.setdefault(row.source_id, []).append(row.relative_path)  # moved or renamed
            if target is None or not target.enabled:
                continue
            decided = self._media_row(target, item, existing, policy, now)
            if decided is not None:
                changed.append(decided)
        for source_id, paths in stale.items():
            removed += await self._files.delete_paths(source_id, tuple(paths))
        if changed:
            await self._files.save_many(tuple(changed))
        return sum(1 for row in changed if row.state == BackupFileState.PENDING), removed

    def _media_row(
        self, source: BackupSource, item: MediaItem, existing: BackupFile | None, policy: BackupPolicy, now: datetime
    ) -> BackupFile | None:
        return decide_file(
            source,
            existing,
            ScannedFile(
                relative_path=media_relative_path(item), size_bytes=item.size_bytes, mtime_ns=item.change_token
            ),
            skip_reason=media_skip_reason(source, item, policy),
            retry_failed=False,
            now=now,
            source_key=item.media_id,
        )
