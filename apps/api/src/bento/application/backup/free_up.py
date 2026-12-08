"""Liberar espacio (phone originals whose upload is verified) and the phone backup summary."""

from __future__ import annotations

import asyncio
from datetime import UTC

from bento.application.backup.base import BackupServiceBase
from bento.application.backup.models import BackupSourceNotFoundError, FreeUpSpaceItem, FreeUpSpacePreview
from bento.domain.backup import BackupFile, BackupSourceKind


class FreeUpSpaceMixin(BackupServiceBase):
    async def free_up_space_preview(self, source_id: str | None = None) -> FreeUpSpacePreview:
        """Phone originals whose upload is verified: remote copy confirmed and sha256 equal to the local hash."""
        if self._media is None or self._media_catalog is None:
            return FreeUpSpacePreview(items=())
        candidates = await self._verified_media_files(await self._media_source_ids(source_id))
        present = await asyncio.to_thread(self._media.existing, tuple(file.source_key or "" for file in candidates))
        return FreeUpSpacePreview(
            items=tuple(
                FreeUpSpaceItem(
                    asset_id=file.asset_id or "", media_id=file.source_key or "", size_bytes=file.size_bytes
                )
                for file in candidates
                if file.source_key in present
            )
        )

    async def free_up_space_confirm(self, media_ids: tuple[str, ...]) -> int:
        """Kotlin deleted these originals through `MediaStore.createDeleteRequest`; assets and thumbnails stay."""
        if self._media_catalog is None or not media_ids:
            return 0
        # Only verified items count: an id that was not uploaded and verified is ignored. (They are gone from
        # MediaStore by now, so presence is not checked here.)
        source_ids = await self._media_source_ids(None)
        verified = {file.source_key for file in await self._verified_media_files(source_ids)}
        accepted = tuple(media_id for media_id in media_ids if media_id in verified)
        return await self._media_catalog.mark_freed(source_ids, accepted)

    async def _verified_media_files(self, source_ids: tuple[str, ...]) -> list[BackupFile]:
        assert self._media_catalog is not None
        files = await self._media_catalog.done_media_files(source_ids)
        verified = await self._media_catalog.verified_originals(
            tuple(sorted({f.asset_id for f in files if f.asset_id}))
        )
        return [
            file
            for file in files
            if file.asset_id and file.source_key and file.sha256 and verified.get(file.asset_id) == file.sha256
        ]

    async def media_summary(self) -> dict[str, object]:
        today = self._clock.now().astimezone(UTC).replace(hour=0, minute=0, second=0, microsecond=0)
        uploaded_today, last_backup_at = (
            await self._media_catalog.summary(today) if self._media_catalog is not None else (0, None)
        )
        access = None
        if self._media is not None:
            try:
                access = await asyncio.to_thread(self._media.access)
            except Exception:  # noqa: BLE001
                access = None
        return {
            "uploaded_today": uploaded_today,
            "last_backup_at": last_backup_at,
            "partial_access": bool(access and access.partial and not access.full),
            "location_access": True if self._media is None else bool(access and access.location),
        }

    async def _media_source_ids(self, source_id: str | None) -> tuple[str, ...]:
        sources = [s for s in await self._sources.list() if s.kind == BackupSourceKind.MEDIA_STORE]
        if source_id is not None:
            sources = [s for s in sources if s.id == source_id]
            if not sources:
                raise BackupSourceNotFoundError(source_id)
        return tuple(source.id for source in sources)
