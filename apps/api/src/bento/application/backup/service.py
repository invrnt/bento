"""`BackupService`: the backup use cases, assembled from one mixin per responsibility over shared ports."""

from __future__ import annotations

import asyncio
import time
from collections.abc import Callable
from datetime import timedelta
from pathlib import Path
from typing import TYPE_CHECKING

from bento.application.backup.constants import RECONCILE_INTERVAL, SETTLE_SECONDS
from bento.application.backup.folders import FolderBackupMixin
from bento.application.backup.free_up import FreeUpSpaceMixin
from bento.application.backup.media_sync import MediaSyncMixin
from bento.application.backup.media_upload import MediaUploadMixin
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
from bento.application.backup.scheduling import BackupSchedulingMixin
from bento.application.backup.sources import BackupSourcesMixin
from bento.application.upload import DeviceIdResolver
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
    from bento.ports.repositories import AssetSourceRepositoryPort


class BackupService(
    BackupSourcesMixin,
    BackupSchedulingMixin,
    FolderBackupMixin,
    MediaSyncMixin,
    MediaUploadMixin,
    FreeUpSpaceMixin,
):
    """Automatic one-way backup: folder and phone-media sources, incremental scans, uploads, policy.

    Parts: `sources.py` (sources, suggestions, progress), `scheduling.py` (policy, scan/upload jobs), `folders.py`
    (folder scans, upload batches), `media_sync.py` (MediaStore sync), `media_upload.py` (one phone item),
    `free_up.py` (Liberar espacio, phone summary); shared state and dedupe helpers in `base.py`."""

    def __init__(
        self,
        *,
        sources: BackupSourceRepositoryPort,
        files: BackupFileStorePort,
        policy: BackupPolicyRepositoryPort,
        suggestions: BackupSuggestionsPort,
        scanner: FolderScannerPort,
        jobs: JobQueuePort,
        job_state: BackupJobsPort,
        clock: ClockPort,
        data_dir: Path,
        new_id: Callable[[], str],
        ingestion: BackupIngestionPort | None = None,
        folders: BackupFolderLookupPort | None = None,
        folder_creator: FolderCreatorPort | None = None,
        settle_seconds: float = SETTLE_SECONDS,
        wall_clock: Callable[[], float] = time.time,
        media: MediaLibraryPort | None = None,
        media_staging: MediaStagingPort | None = None,
        media_catalog: MediaBackupCatalogPort | None = None,
        media_cursor: MediaStoreCursorPort | None = None,
        seen_buckets: BackupSeenBucketsPort | None = None,
        assets: BackupAssetsPort | None = None,
        asset_sources: AssetSourceRepositoryPort | None = None,
        versions: PhotoVersionsPort | None = None,
        device_id: DeviceIdResolver | None = None,
        notifier: NotifierPort | None = None,
        reconcile_interval: timedelta = RECONCILE_INTERVAL,
        staged: StagedUploadsPort | None = None,
        staging_budget: Callable[[], int] | None = None,
    ) -> None:
        self._notifier = notifier
        self._staged = staged
        self._staging_budget = staging_budget
        self._media = media
        self._media_staging = media_staging
        self._media_catalog = media_catalog
        self._media_cursor = media_cursor
        self._seen_buckets = seen_buckets
        self._assets = assets
        self._asset_sources = asset_sources
        self._versions = versions
        self._device_id = device_id
        self._reconcile_interval = reconcile_interval
        self._media_items = {}
        self._media_lock = asyncio.Lock()
        self._settle_seconds = settle_seconds
        self._wall_clock = wall_clock
        self._sources = sources
        self._files = files
        self._policy = policy
        self._suggestions = suggestions
        self._scanner = scanner
        self._jobs = jobs
        self._job_state = job_state
        self._clock = clock
        self._data_dir = data_dir
        self._new_id = new_id
        self._ingestion = ingestion
        self._folders = folders
        self._folder_creator = folder_creator
