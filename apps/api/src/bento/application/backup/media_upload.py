"""Uploading one phone item: staged while hashed, deduped or ingested local-first, in-place edits replaced (D4)."""

from __future__ import annotations

import asyncio
from collections.abc import Callable
from dataclasses import replace
from typing import BinaryIO

from bento.application.backup.base import BackupServiceBase
from bento.application.backup.rules import media_skip_reason
from bento.application.ingestion.assets import UploadedAssetFile
from bento.domain.asset_sources import AssetSourceKind
from bento.domain.assets import Asset
from bento.domain.backup import BackupFile, BackupFileState, BackupPolicy, BackupSource, MediaItem
from bento.domain.errors import DomainError
from bento.domain.photo_layout import Placement
from bento.ports.backup import MediaLibraryPort


class MediaUploadMixin(BackupServiceBase):
    async def _upload_media(self, source: BackupSource, file: BackupFile, policy: BackupPolicy) -> BackupFileState:
        """One read per item: the fd is copied into staging while hashed. Known bytes are linked (no upload);
        otherwise the staged file is ingested local-first (`origin=device`) into the photo layout. An in-place
        phone edit (same MediaStore id, new bytes) replaces the previous asset (D4)."""
        assert self._ingestion is not None
        if self._media is None or self._media_staging is None or file.source_key is None:
            await self._files.save_many((replace(file, state=BackupFileState.FAILED, error_code="source_unavailable"),))
            return BackupFileState.FAILED
        item = await self._media_item(source, file.source_key)
        if item is None:
            await self._files.delete_paths(source.id, (file.relative_path,))
            return BackupFileState.SKIPPED
        reason = media_skip_reason(source, item, policy)
        if reason is not None:
            await self._files.save_many(
                (replace(file, state=BackupFileState.SKIPPED, error_code=reason, updated_at=self._clock.now()),)
            )
            return BackupFileState.SKIPPED
        uploading = replace(
            file,
            size_bytes=item.size_bytes,
            mtime_ns=item.change_token,
            state=BackupFileState.UPLOADING,
            error_code=None,
            updated_at=self._clock.now(),
        )
        await self._files.save_many((uploading,))
        require_original = await asyncio.to_thread(self._location_access)
        staging = self._media_staging
        media = self._media
        try:
            staged, sha256 = await asyncio.to_thread(
                with_stream,
                media,
                item,
                require_original,
                lambda stream: staging.stage_hashing(stream, item.display_name),
            )
            try:
                known = await self._assets.get_by_sha256_any(sha256) if self._assets is not None else None
                new_asset: Asset | None = None
                if known is not None:
                    asset_id, sha256 = await self._link_known(known, AssetSourceKind.PHONE_FOLDER, source)
                    new_asset = None if known.is_deleted else known
                else:
                    result = await self._ingestion.upload_file(
                        UploadedAssetFile(
                            source_path=staged,
                            original_filename=item.display_name,
                            declared_mime_type=item.mime_type,
                            allow_duplicate=True,
                            mediastore_taken_ms=item.date_taken_ms,
                            width=item.width,
                            height=item.height,
                            duration_ms=item.duration_ms,
                            source=await self._asset_source("", AssetSourceKind.PHONE_FOLDER, source),
                            placement=Placement.AUTO,
                        )
                    )
                    asset_id, sha256 = await self._ingested(result, AssetSourceKind.PHONE_FOLDER, source)
                    new_asset = None if result.asset.is_deleted else result.asset
            finally:
                staged.unlink(missing_ok=True)
            if new_asset is not None:
                await self._replace_edited(file, new_asset)
        except DomainError as exc:
            await self._files.save_many((replace(uploading, state=BackupFileState.FAILED, error_code=exc.code[:64]),))
            return BackupFileState.FAILED
        except Exception:  # noqa: BLE001 - unreadable content, revoked permission, bridge failure
            await self._files.save_many(
                (replace(uploading, state=BackupFileState.FAILED, error_code="source_unreadable"),)
            )
            return BackupFileState.FAILED
        await self._files.save_many(
            (
                replace(
                    uploading,
                    state=BackupFileState.DONE,
                    sha256=sha256,
                    asset_id=asset_id,
                    updated_at=self._clock.now(),
                ),
            )
        )
        return BackupFileState.DONE

    async def _replace_edited(self, file: BackupFile, new_asset: Asset) -> None:
        """D4: the row backed up `file.asset_id` before; the phone now has different bytes under the same id."""
        if self._versions is None or self._assets is None or not file.asset_id or file.asset_id == new_asset.id:
            return
        if file.sha256 is not None and file.sha256 == new_asset.metadata.sha256:
            return
        old = await self._assets.get(file.asset_id)
        if old is None or old.is_deleted:
            return
        await self._versions.replace_with_edit(old, new_asset)

    async def _media_item(self, source: BackupSource, media_id: str) -> MediaItem | None:
        item = self._media_items.get(media_id)
        if item is None or item.bucket_id != source.bucket_id:
            if self._media is None or source.bucket_id is None:
                return None
            bucket_id = source.bucket_id
            for scanned in await asyncio.to_thread(lambda: list(self._media.scan(bucket_id))):  # type: ignore[union-attr]
                self._media_items[scanned.media_id] = scanned
            item = self._media_items.get(media_id)
            if item is not None and item.bucket_id != source.bucket_id:
                return None
        return item

    def _location_access(self) -> bool:
        try:
            return bool(self._media is not None and self._media.access().location)
        except Exception:  # noqa: BLE001
            return False


def with_stream(
    media: MediaLibraryPort, item: MediaItem, require_original: bool, use: Callable[[BinaryIO], object]
) -> object:
    with media.open(item, require_original=require_original) as stream:
        return use(stream)
