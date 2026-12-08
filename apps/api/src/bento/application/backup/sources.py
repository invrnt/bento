"""Backup sources: folders and phone buckets, their settings, suggestions and progress."""

from __future__ import annotations

import asyncio
from dataclasses import replace

from bento.application.backup.base import BackupServiceBase
from bento.application.backup.constants import CAMERA_DEFAULT_LABEL, MAX_PATH_LENGTH, MEDIA_STORE_PREFIX
from bento.application.backup.models import UNSET, BackupSourceNotFoundError, _Unset
from bento.application.backup.rules import clean_label, default_label, validate_since, validate_source_path
from bento.domain.backup import (
    BackupFileState,
    BackupPolicy,
    BackupSource,
    BackupSourceKind,
    BackupSourceState,
    BackupSuggestion,
    MediaBucket,
)
from bento.domain.errors import BackupSourceInvalidError, ValidationFailedError
from bento.domain.media_buckets import BucketKind, classify_bucket


class BackupSourcesMixin(BackupServiceBase):
    async def list_sources(self) -> tuple[BackupSource, ...]:
        sources = await self._sources.list()
        policy = await self._policy.get()
        scanning = await self._job_state.scanning_source_ids()
        return tuple([await self._with_progress(source, policy, scanning) for source in sources])

    async def get_source(self, source_id: str) -> BackupSource:
        source = await self._require(source_id)
        return await self._with_progress(source, await self._policy.get(), await self._job_state.scanning_source_ids())

    async def add_source(
        self, raw_path: str, label: str | None = None, *, since_ms: int | None = None, one_shot: bool = False
    ) -> BackupSource:
        if not raw_path or "\x00" in raw_path or len(raw_path) > MAX_PATH_LENGTH:
            raise BackupSourceInvalidError("invalid_path")
        validate_since(since_ms)
        try:
            info = self._scanner.inspect(raw_path)
        except ValueError as exc:
            raise BackupSourceInvalidError("not_absolute" if "absolute" in str(exc) else "invalid_path") from exc
        path = validate_source_path(info, data_dir=self._data_dir, existing=await self._sources.list())
        now = self._clock.now()
        source = BackupSource(
            id=self._new_id(),
            path=str(path),
            label=clean_label(label) or default_label(path),
            enabled=True,
            created_at=now,
            updated_at=now,
            since_ms=since_ms,
            one_shot=one_shot,
        )
        await self._sources.save(source)
        await self.enqueue_scan(source.id)
        return await self.get_source(source.id)

    async def import_once(self, raw_path: str, label: str | None = None) -> BackupSource:
        """ "Importar una carpeta una vez": scanned once, never watched, removed when its files are in (kept)."""
        return await self.add_source(raw_path, label, one_shot=True)

    async def add_media_source(
        self, bucket_id: str, label: str | None = None, *, since_ms: int | None = None
    ) -> BackupSource:
        """Back up a MediaStore bucket (Android); its media lands in the photo layout."""
        if self._media is None:
            raise BackupSourceInvalidError("media_store_unavailable")
        bucket_id = (bucket_id or "").strip()
        if not bucket_id or len(bucket_id) > 64:
            raise BackupSourceInvalidError("invalid_bucket")
        validate_since(since_ms)
        buckets = {bucket.bucket_id: bucket for bucket in await asyncio.to_thread(self._media.buckets)}
        bucket = buckets.get(bucket_id)
        if bucket is None:
            raise BackupSourceInvalidError("not_found")
        if any(source.path == f"{MEDIA_STORE_PREFIX}{bucket_id}" for source in await self._sources.list()):
            raise BackupSourceInvalidError("duplicate")
        source = await self._create_media_source(bucket, label=label, since_ms=since_ms)
        await self.enqueue_scan(source.id)
        return await self.get_source(source.id)

    async def _create_media_source(
        self, bucket: MediaBucket, *, label: str | None = None, since_ms: int | None = None
    ) -> BackupSource:
        now = self._clock.now()
        kind = classify_bucket(bucket.relative_path, bucket.name)
        fallback = CAMERA_DEFAULT_LABEL if kind == BucketKind.CAMERA else "Fotos"
        source = BackupSource(
            id=self._new_id(),
            path=f"{MEDIA_STORE_PREFIX}{bucket.bucket_id}",
            label=clean_label(label) or clean_label(bucket.name) or fallback,
            enabled=True,
            created_at=now,
            updated_at=now,
            kind=BackupSourceKind.MEDIA_STORE,
            bucket_id=bucket.bucket_id,
            since_ms=since_ms,
            bucket_kind=kind,
        )
        await self._sources.save(source)
        return source

    async def update_source(
        self,
        source_id: str,
        *,
        enabled: bool | None = None,
        label: str | None = None,
        since_ms: int | _Unset | None = UNSET,
    ) -> BackupSource:
        source = await self._require(source_id)
        changes: dict[str, object] = {}
        if label is not None:
            cleaned = clean_label(label)
            if not cleaned:
                raise ValidationFailedError("Backup folder label is required")
            changes["label"] = cleaned
        if enabled is not None and enabled != source.enabled:
            changes["enabled"] = enabled
            if enabled:
                changes["last_scan_at"] = None  # changes made while it was off are not in the cursor diff
        if not isinstance(since_ms, _Unset) and since_ms != source.since_ms:
            validate_since(since_ms)
            changes["since_ms"] = since_ms
            changes["last_scan_at"] = None  # re-evaluate every item against the new start point
        if changes:
            source = replace(source, updated_at=self._clock.now(), **changes)  # type: ignore[arg-type]
            await self._sources.save(source)
            if source.enabled and ("enabled" in changes or "since_ms" in changes):
                await self.enqueue_scan(source.id)
        return await self.get_source(source.id)

    async def remove_source(self, source_id: str) -> None:
        """Stops backing up the folder. Files already in Bento stay (one-way backup).

        Removing a camera bucket also turns `camera_auto` off, or the next scan would add it back."""
        source = await self._require(source_id)
        await self._sources.delete(source_id)
        if source.kind == BackupSourceKind.MEDIA_STORE and source.bucket_kind == BucketKind.CAMERA:
            policy = await self._policy.get()
            if policy.camera_auto:
                await self._policy.save(replace(policy, camera_auto=False))

    async def request_scan(self, source_id: str) -> BackupSource:
        await self._require(source_id)
        await self.enqueue_scan(source_id, retry_failed=True)
        return await self.get_source(source_id)

    async def suggestions(self) -> tuple[BackupSuggestion, ...]:
        items = await asyncio.to_thread(self._suggestions.suggestions)
        bucket_ids = tuple(item.bucket_id for item in items if item.bucket_id)
        if self._seen_buckets is None or not bucket_ids:
            return items
        new = await self._seen_buckets.observe(bucket_ids, self._clock.now())
        covered = {source.bucket_id for source in await self._sources.list() if source.bucket_id}
        return tuple(
            replace(item, is_new=bool(item.bucket_id) and item.bucket_id in new and item.bucket_id not in covered)
            for item in items
        )

    async def acknowledge_suggestions(self) -> int:
        """ "Revisar" done: every bucket listed so far stops being new."""
        if self._seen_buckets is None:
            return 0
        await self.suggestions()  # record buckets that were never listed before the acknowledgement
        return await self._seen_buckets.acknowledge_all()

    async def pending_files(self) -> int:
        total = 0
        for source in await self._sources.list():
            if source.enabled:
                counts = await self._files.counts(source.id)
                total += counts.get(BackupFileState.PENDING.value, 0) + counts.get(BackupFileState.UPLOADING.value, 0)
        return total

    async def _require(self, source_id: str) -> BackupSource:
        source = await self._sources.get(source_id)
        if source is None:
            raise BackupSourceNotFoundError(source_id)
        return source

    async def _with_progress(self, source: BackupSource, policy: BackupPolicy, scanning: set[str]) -> BackupSource:
        counts = await self._files.counts(source.id)
        # SKIPPED rows (videos off, before the start point) are neither done nor part of the total.
        done = counts.get(BackupFileState.DONE.value, 0) + counts.get(BackupFileState.FREED.value, 0)
        pending = counts.get(BackupFileState.PENDING.value, 0) + counts.get(BackupFileState.UPLOADING.value, 0)
        total = sum(counts.get(state.value, 0) for state in BackupFileState if state != BackupFileState.SKIPPED)
        if not source.enabled or policy.effective_paused:
            state = BackupSourceState.PAUSED
        elif source.error_code:
            state = BackupSourceState.ERROR
        elif source.id in scanning:
            state = BackupSourceState.SCANNING
        elif pending:
            state = BackupSourceState.UPLOADING
        else:
            state = BackupSourceState.IDLE
        return replace(
            source,
            state=state,
            files_total=total,
            files_done=done,
            files_pending=pending,
            bytes_pending=counts.get("bytes_pending", 0),
        )
