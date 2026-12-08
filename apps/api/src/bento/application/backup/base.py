"""State shared by the `BackupService` parts, plus the dedupe/provenance helpers folder and phone uploads both use.

`BackupService` (`service.py`) is assembled from mixins that each own one responsibility; they all read and write
the same attributes declared here, so a test or caller that swaps one (`_ingestion`, `_settle_seconds`) affects every
part."""

from __future__ import annotations

import asyncio
from collections.abc import Callable
from datetime import timedelta
from pathlib import Path
from typing import TYPE_CHECKING

from bento.application.backup.ports import (
    BackupAssetsPort,
    BackupFileStorePort,
    BackupFolderLookupPort,
    BackupIngestionPort,
    BackupJobsPort,
    FolderCreatorPort,
    FolderScannerPort,
    MediaBackupCatalogPort,
    MediaStagingPort,
    PhotoVersionsPort,
)
from bento.application.upload import LOCAL_DEVICE_ID, DeviceIdResolver, UploadAssetResult
from bento.domain.asset_sources import AssetSource, AssetSourceKind
from bento.domain.assets import Asset
from bento.domain.backup import BackupFile, BackupFileState, BackupPolicy, BackupSource, MediaBucket, MediaItem
from bento.ports.backup import (
    BackupPolicyRepositoryPort,
    BackupSeenBucketsPort,
    BackupSourceRepositoryPort,
    BackupSuggestionsPort,
    MediaLibraryPort,
    MediaStoreCursorPort,
    StagedUploadsPort,
)
from bento.ports.device import NotifierPort
from bento.ports.jobs import JobQueuePort
from bento.ports.repositories import ClockPort

if TYPE_CHECKING:
    from bento.application.backup.models import ScanSummary
    from bento.ports.repositories import AssetSourceRepositoryPort


class BackupServiceBase:
    _notifier: NotifierPort | None
    _staged: StagedUploadsPort | None
    _staging_budget: Callable[[], int] | None
    _media: MediaLibraryPort | None
    _media_staging: MediaStagingPort | None
    _media_catalog: MediaBackupCatalogPort | None
    _media_cursor: MediaStoreCursorPort | None
    _seen_buckets: BackupSeenBucketsPort | None
    _assets: BackupAssetsPort | None
    _asset_sources: AssetSourceRepositoryPort | None
    _versions: PhotoVersionsPort | None
    _device_id: DeviceIdResolver | None
    _reconcile_interval: timedelta
    _media_items: dict[str, MediaItem]
    _media_lock: asyncio.Lock
    _settle_seconds: float
    _wall_clock: Callable[[], float]
    _sources: BackupSourceRepositoryPort
    _files: BackupFileStorePort
    _policy: BackupPolicyRepositoryPort
    _suggestions: BackupSuggestionsPort
    _scanner: FolderScannerPort
    _jobs: JobQueuePort
    _job_state: BackupJobsPort
    _clock: ClockPort
    _data_dir: Path
    _new_id: Callable[[], str]
    _ingestion: BackupIngestionPort | None
    _folders: BackupFolderLookupPort | None
    _folder_creator: FolderCreatorPort | None

    if TYPE_CHECKING:
        # Implemented by the mixins `BackupService` combines; declared here so each part can call the others.
        async def get_source(self, source_id: str) -> BackupSource: ...

        async def _create_media_source(
            self, bucket: MediaBucket, *, label: str | None = None, since_ms: int | None = None
        ) -> BackupSource: ...

        async def enqueue_scan(
            self,
            source_id: str,
            *,
            paths: tuple[str, ...] | None = None,
            retry_failed: bool = False,
            full: bool = False,
        ) -> bool: ...

        async def ensure_upload_job(self, *, delay_seconds: float = 0) -> bool: ...

        async def park_failed_files(self, source_id: str) -> bool: ...

        async def _scan_media(self, source: BackupSource | None, *, retry_failed: bool, full: bool) -> ScanSummary: ...

        async def _upload_media(
            self, source: BackupSource, file: BackupFile, policy: BackupPolicy
        ) -> BackupFileState: ...

    # Dedupe and sources --------------------------------------------------------------------------------

    async def _current_device_id(self) -> str:
        return (await self._device_id() if self._device_id is not None else None) or LOCAL_DEVICE_ID

    async def _asset_source(self, asset_id: str, kind: AssetSourceKind, source: BackupSource) -> AssetSource:
        return AssetSource(
            asset_id=asset_id,
            device_id=await self._current_device_id(),
            kind=kind,
            label=source.label or None,
            bucket_kind=source.bucket_kind,
            added_at=self._clock.now(),
        )

    async def _link_known(self, known: Asset, kind: AssetSourceKind, source: BackupSource) -> tuple[str, str]:
        """Same bytes already in the vault: a live asset gains this source; a trashed one is only linked
        (backup never restores a deliberate delete, nor duplicates it)."""
        if not known.is_deleted and self._asset_sources is not None:
            await self._asset_sources.add(await self._asset_source(known.id, kind, source))
        return known.id, known.metadata.sha256

    async def _ingested(
        self, result: UploadAssetResult, kind: AssetSourceKind, source: BackupSource
    ) -> tuple[str, str]:
        if result.duplicate and not result.asset.is_deleted and self._asset_sources is not None:
            await self._asset_sources.add(await self._asset_source(result.asset.id, kind, source))
        return result.asset.id, result.asset.metadata.sha256
