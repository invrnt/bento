"""Automatic one-way backup: folder and phone-media sources, incremental scans, debounced watcher events, policy."""

from __future__ import annotations

import asyncio
import threading
import time
from collections.abc import Callable, Iterator
from dataclasses import dataclass, field, replace
from datetime import UTC, datetime, timedelta
from pathlib import Path, PurePosixPath
from typing import TYPE_CHECKING, BinaryIO, Protocol

from bento.application.drive import CreateFolderCommand
from bento.application.ingestion.assets import UploadedAssetFile
from bento.application.upload import LOCAL_DEVICE_ID, DeviceIdResolver, UploadAssetResult
from bento.application.work_budget import WorkBudgetExceeded, check_safe_boundary
from bento.domain.asset_sources import AssetSource, AssetSourceKind
from bento.domain.assets import Asset, AssetMode
from bento.domain.backup import (
    BackupFile,
    BackupFileState,
    BackupPolicy,
    BackupSource,
    BackupSourceKind,
    BackupSourceState,
    BackupSuggestion,
    MediaBucket,
    MediaItem,
)
from bento.domain.drive import Folder
from bento.domain.errors import BackupSourceInvalidError, DomainError, ValidationFailedError
from bento.domain.jobs import JobStatus, JobType
from bento.domain.media_buckets import BucketKind, classify_bucket
from bento.domain.photo_layout import Placement
from bento.domain.spaces import with_space
from bento.ports.backup import (
    BackupPolicyRepositoryPort,
    BackupSeenBucketsPort,
    BackupSourceRepositoryPort,
    BackupSuggestionsPort,
    MediaChanges,
    MediaLibraryPort,
    MediaReconcileState,
    MediaStoreCursorPort,
    PathInfo,
    ScannedFile,
    StagedUploadsPort,
)
from bento.ports.device import NotifierPort
from bento.ports.jobs import JobQueuePort
from bento.ports.repositories import ClockPort

if TYPE_CHECKING:
    from bento.ports.repositories import AssetSourceRepositoryPort

BACKUP_ROOT_FOLDER = "Respaldo"
MEDIA_STORE_PREFIX = "media_store:"
CAMERA_DEFAULT_LABEL = "Cámara"
BACKUP_SCAN_PRIORITY = 5
BACKUP_UPLOAD_PRIORITY = 6
BACKUP_UPLOAD_BATCH = 20
WATCH_DEBOUNCE_SECONDS = 2.0
# Phone library changes: MediaStore already sends one notification per write, and a new camera photo should be in
# Fotos within about 2 s (photo-backup P2), so these wait much less than filesystem bursts.
MEDIA_WATCH_DEBOUNCE_SECONDS = 0.5
WATCH_MAX_DELAY_SECONDS = 30.0
WATCH_MAX_PATHS = 200
MAX_BANDWIDTH_KBPS = 1_000_000
MAX_LABEL_LENGTH = 255
MAX_PATH_LENGTH = 4096
SETTLE_SECONDS = 3.0
"""Files modified more recently than this are still being written; they wait for the next batch."""
STAGING_RETRY_SECONDS = 5
"""How soon a backup run held back by a full staging area looks again (uploads drain it meanwhile)."""
RECONCILE_INTERVAL = timedelta(hours=12)
"""Full MediaStore bucket listing at most this often; incremental `media_changes` in between."""
MAX_CHANGE_PAGES = 200
SKIP_BEFORE_SINCE = "before_since"
SKIP_VIDEOS = "videos_excluded"
SKIP_REASONS = frozenset({SKIP_BEFORE_SINCE, SKIP_VIDEOS})
"""`backup_files.error_code` of SKIPPED rows that are re-evaluated when the source or policy changes."""


class BackupSourceNotFoundError(DomainError):
    def __init__(self, source_id: str) -> None:
        super().__init__("backup_source_not_found", "Backup folder not found", {"source_id": source_id})


class FolderScannerPort(Protocol):
    def inspect(self, raw_path: str) -> PathInfo:
        """Resolve a user-supplied absolute path (symlinks resolved). Raises `ValueError` for malformed input."""
        ...

    def scan(self, root: Path, *, start: str | None = None, exclude: tuple[Path, ...] = ()) -> Iterator[ScannedFile]:
        """Regular files under `root` (or `root/start`), skipping hidden/system/temp files; symlinks are not followed."""
        ...

    def stat(self, root: Path, relative_path: str) -> ScannedFile | None:
        """A single eligible regular file, or None (missing, ignored, symlink, directory)."""
        ...

    def sha256(self, root: Path, relative_path: str) -> str:
        """Content hash of an eligible file; raises `OSError` when unreadable."""
        ...

    def is_directory(self, root: Path, relative_path: str) -> bool: ...

    def relative(self, root: Path, absolute_path: str) -> str | None:
        """POSIX path relative to `root` when inside it and not ignored."""
        ...


class BackupFileStorePort(Protocol):
    async def pending(self, *, limit: int = 50) -> tuple[BackupFile, ...]:
        """Pending or interrupted (`uploading`) files of enabled sources."""
        ...

    async def counts(self, source_id: str) -> dict[str, int]: ...

    async def snapshot(self, source_id: str) -> dict[str, BackupFile]: ...

    async def save_many(self, files: tuple[BackupFile, ...]) -> None: ...

    async def delete_paths(
        self, source_id: str, relative_paths: tuple[str, ...], *, prefixes: tuple[str, ...] = ()
    ) -> int: ...

    async def by_source_keys(self, source_ids: tuple[str, ...], keys: tuple[str, ...]) -> tuple[BackupFile, ...]: ...

    async def delete_source_keys(self, source_ids: tuple[str, ...], keys: tuple[str, ...]) -> int:
        """Drop rows of removed phone items (FREED rows stay)."""
        ...

    async def requeue_failed(self, source_id: str, at: datetime) -> int: ...


class BackupJobsPort(Protocol):
    async def has_waiting(self, type: JobType, *, source_id: str | None = None) -> bool:
        """A queued or retrying (not running) job of this type, optionally for one source."""
        ...

    async def has_parked_retry(self, source_id: str) -> bool:
        """A retryable FAILED `backup_scan` job that re-queues this source's failed files."""
        ...

    async def scanning_source_ids(self) -> set[str]: ...


class BackupFolderLookupPort(Protocol):
    async def find_child(self, parent_id: str | None, name: str) -> str | None: ...


class FolderCreatorPort(Protocol):
    async def create_folder(self, command: CreateFolderCommand) -> Folder: ...


class BackupIngestionPort(Protocol):
    async def upload_file(self, file: UploadedAssetFile) -> UploadAssetResult: ...


class BackupAssetsPort(Protocol):
    """The subset of `AssetRepositoryPort` backup dedupe needs."""

    async def get(self, asset_id: str) -> Asset | None: ...

    async def get_by_sha256_any(self, sha256: str) -> Asset | None:
        """Includes trashed assets; prefers a live one."""
        ...


class PhotoVersionsPort(Protocol):
    """D4 (`application/photo_versions.py`): the edited asset inherits the old one's state; the old one goes
    to the Papelera with `replaced_by`."""

    async def replace_with_edit(self, old: Asset, new: Asset) -> Asset: ...


class MediaStagingPort(Protocol):
    """Streams phone media once: copied into a staging file while hashed."""

    def stage_hashing(self, stream: BinaryIO, filename: str) -> tuple[Path, str]: ...


class MediaBackupCatalogPort(Protocol):
    async def done_media_files(self, source_ids: tuple[str, ...]) -> tuple[BackupFile, ...]: ...

    async def verified_originals(self, asset_ids: tuple[str, ...]) -> dict[str, str]:
        """Asset id -> plaintext sha256 for assets whose original has a confirmed remote copy."""
        ...

    async def mark_freed(self, source_ids: tuple[str, ...], media_ids: tuple[str, ...]) -> int: ...

    async def summary(self, since: datetime) -> tuple[int, datetime | None]:
        """(files done since `since`, last time any file finished)."""
        ...


@dataclass(frozen=True, slots=True)
class FreeUpSpaceItem:
    asset_id: str
    media_id: str
    size_bytes: int


@dataclass(frozen=True, slots=True)
class FreeUpSpacePreview:
    items: tuple[FreeUpSpaceItem, ...]

    @property
    def total_bytes(self) -> int:
        return sum(item.size_bytes for item in self.items)


@dataclass(frozen=True, slots=True)
class ScanSummary:
    queued: int = 0
    removed: int = 0
    skipped: bool = False
    full: bool = False


class _Unset:
    pass


UNSET = _Unset()
"""Marker for optional PATCH fields where None is a value (`since_ms=None` = back up everything)."""


def validate_source_path(
    info: PathInfo,
    *,
    data_dir: Path,
    existing: tuple[BackupSource, ...],
    ignore_id: str | None = None,
) -> Path:
    if not info.exists:
        raise BackupSourceInvalidError("not_found")
    if not info.is_dir:
        raise BackupSourceInvalidError("not_directory")
    if info.is_root:
        raise BackupSourceInvalidError("filesystem_root")
    if not info.readable:
        raise BackupSourceInvalidError("not_readable")
    path = info.path
    resolved_data_dir = data_dir.resolve()
    if path == resolved_data_dir or path.is_relative_to(resolved_data_dir):
        raise BackupSourceInvalidError("inside_data_dir")
    for source in existing:
        if source.id == ignore_id or source.kind != BackupSourceKind.FOLDER:
            continue
        other = Path(source.path)
        if path == other:
            raise BackupSourceInvalidError("duplicate")
        if path.is_relative_to(other) or other.is_relative_to(path):
            raise BackupSourceInvalidError("overlap")
    return path


def default_label(path: Path) -> str:
    return (path.name or str(path)).strip()[:MAX_LABEL_LENGTH] or "Carpeta"


def needs_upload(existing: BackupFile | None, scanned: ScannedFile, *, retry_failed: bool) -> bool:
    if existing is None:
        return True
    if existing.size_bytes != scanned.size_bytes or existing.mtime_ns != scanned.mtime_ns:
        return True
    return retry_failed and existing.state == BackupFileState.FAILED


def media_skip_reason(source: BackupSource, item: MediaItem, policy: BackupPolicy) -> str | None:
    """Why a phone item is recorded as SKIPPED instead of backed up, or None."""
    if not policy.include_videos and item.mime_type.lower().startswith("video/"):
        return SKIP_VIDEOS
    if source.since_ms is not None:
        when = item.date_taken_ms or (item.date_modified_s or 0) * 1000
        if when and when < source.since_ms:
            return SKIP_BEFORE_SINCE
    return None


def folder_skip_reason(source: BackupSource, scanned: ScannedFile) -> str | None:
    if source.since_ms is not None and scanned.mtime_ns // 1_000_000 < source.since_ms:
        return SKIP_BEFORE_SINCE
    return None


def decide_file(
    source: BackupSource,
    existing: BackupFile | None,
    scanned: ScannedFile,
    *,
    skip_reason: str | None,
    retry_failed: bool,
    now: datetime,
    source_key: str | None = None,
) -> BackupFile | None:
    """The row to write for a scanned file, or None when the stored row already says it all.

    FREED rows are final; a DONE row is never downgraded to SKIPPED; SKIPPED rows whose reason no longer
    applies (videos turned on, earlier start date) become PENDING. A PENDING row for a changed file keeps the
    previous `asset_id`/`sha256` so the upload can tell an in-place edit (D4) from a new file."""
    if existing is not None and existing.state == BackupFileState.FREED:
        return None
    if skip_reason is not None:
        if existing is not None and existing.state == BackupFileState.DONE:
            return None
        if (
            existing is not None
            and existing.state == BackupFileState.SKIPPED
            and existing.error_code == skip_reason
            and existing.mtime_ns == scanned.mtime_ns
            and existing.size_bytes == scanned.size_bytes
        ):
            return None
        return BackupFile(
            source_id=source.id,
            relative_path=scanned.relative_path,
            size_bytes=scanned.size_bytes,
            mtime_ns=scanned.mtime_ns,
            state=BackupFileState.SKIPPED,
            updated_at=now,
            error_code=skip_reason,
            source_key=source_key,
        )
    revived = existing is not None and existing.state == BackupFileState.SKIPPED and existing.error_code in SKIP_REASONS
    if not revived and not needs_upload(existing, scanned, retry_failed=retry_failed):
        return None
    return BackupFile(
        source_id=source.id,
        relative_path=scanned.relative_path,
        size_bytes=scanned.size_bytes,
        mtime_ns=scanned.mtime_ns,
        state=BackupFileState.PENDING,
        updated_at=now,
        sha256=existing.sha256 if existing is not None else None,
        asset_id=existing.asset_id if existing is not None else None,
        source_key=source_key,
    )


def access_fingerprint(full: bool, partial: bool, location: bool) -> str:
    return f"{int(full)}{int(partial)}{int(location)}"


def needs_full_reconcile(
    *,
    requested: bool,
    cursor: tuple[str, int] | None,
    volume_version: str,
    state: MediaReconcileState,
    access: str,
    now: datetime,
    interval: timedelta = RECONCILE_INTERVAL,
) -> bool:
    """Full bucket listing when asked, with no cursor, on a volume version change, after a media-permission
    change, or when the last one is older than `interval` (also covers "app open after > 12 h")."""
    return (
        requested
        or cursor is None
        or cursor[0] != volume_version
        or state.access != access
        or state.last_full_at is None
        or now - state.last_full_at >= interval
    )


class ScanDebouncer:
    """Coalesces watcher events per source; a source is due `delay` seconds after its last event
    (`media_delay` for phone library paths, `media_store:…`) or `max_delay` after its first one while events keep
    arriving. Thread-safe."""

    def __init__(
        self,
        *,
        delay: float = WATCH_DEBOUNCE_SECONDS,
        media_delay: float = MEDIA_WATCH_DEBOUNCE_SECONDS,
        max_delay: float = WATCH_MAX_DELAY_SECONDS,
        max_paths: int = WATCH_MAX_PATHS,
        clock: Callable[[], float] = time.monotonic,
    ) -> None:
        self._delay = delay
        self._media_delay = media_delay
        self._max_delay = max_delay
        self._max_paths = max_paths
        self._clock = clock
        self._lock = threading.Lock()
        self._pending: dict[str, _PendingEvents] = {}

    def add(self, source_id: str, absolute_path: str) -> None:
        now = self._clock()
        with self._lock:
            pending = self._pending.get(source_id)
            if pending is None:
                delay = self._media_delay if absolute_path.startswith(MEDIA_STORE_PREFIX) else self._delay
                pending = self._pending[source_id] = _PendingEvents(first_at=now, last_at=now, delay=delay)
            pending.last_at = now
            if pending.paths is not None:
                pending.paths.add(absolute_path)
                if len(pending.paths) > self._max_paths:
                    pending.paths = None

    def due(self) -> list[tuple[str, tuple[str, ...] | None]]:
        """Pop sources ready to scan: `(source_id, changed paths)`; None paths means a full scan."""
        now = self._clock()
        ready: list[tuple[str, tuple[str, ...] | None]] = []
        with self._lock:
            for source_id, pending in list(self._pending.items()):
                if now - pending.last_at >= pending.delay or now - pending.first_at >= self._max_delay:
                    del self._pending[source_id]
                    ready.append((source_id, None if pending.paths is None else tuple(sorted(pending.paths))))
        return ready

    def next_due_in(self) -> float | None:
        """Seconds until the earliest pending source is due (0 when one already is); None when nothing is pending."""
        now = self._clock()
        with self._lock:
            waits = [
                min(pending.last_at + pending.delay, pending.first_at + self._max_delay) - now
                for pending in self._pending.values()
            ]
        return max(0.0, min(waits)) if waits else None

    def discard(self, source_id: str) -> None:
        with self._lock:
            self._pending.pop(source_id, None)


@dataclass(slots=True)
class _PendingEvents:
    first_at: float
    last_at: float
    delay: float
    paths: set[str] | None = field(default_factory=set)


class BackupService:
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
        self._media_items: dict[str, MediaItem] = {}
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

    # Sources -----------------------------------------------------------------------------------------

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
        _validate_since(since_ms)
        try:
            info = self._scanner.inspect(raw_path)
        except ValueError as exc:
            raise BackupSourceInvalidError("not_absolute" if "absolute" in str(exc) else "invalid_path") from exc
        path = validate_source_path(info, data_dir=self._data_dir, existing=await self._sources.list())
        now = self._clock.now()
        source = BackupSource(
            id=self._new_id(),
            path=str(path),
            label=_clean_label(label) or default_label(path),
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
        _validate_since(since_ms)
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
            label=_clean_label(label) or _clean_label(bucket.name) or fallback,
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
            cleaned = _clean_label(label)
            if not cleaned:
                raise ValidationFailedError("Backup folder label is required")
            changes["label"] = cleaned
        if enabled is not None and enabled != source.enabled:
            changes["enabled"] = enabled
            if enabled:
                changes["last_scan_at"] = None  # changes made while it was off are not in the cursor diff
        if not isinstance(since_ms, _Unset) and since_ms != source.since_ms:
            _validate_since(since_ms)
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

    # Worker work -------------------------------------------------------------------------------------

    async def scan_source(
        self,
        source_id: str,
        *,
        paths: tuple[str, ...] | None = None,
        retry_failed: bool = False,
        full: bool = False,
    ) -> ScanSummary:
        if (await self._policy.get()).effective_paused:
            return ScanSummary(skipped=True)
        if source_id == MEDIA_SYNC_SOURCE_ID:
            if self._media is None:
                return ScanSummary(skipped=True)
            return await self._scan_media(None, retry_failed=False, full=full)
        source = await self._sources.get(source_id)
        if source is None or not source.enabled:
            return ScanSummary(skipped=True)
        if source.kind == BackupSourceKind.MEDIA_STORE:
            return await self._scan_media(source, retry_failed=retry_failed, full=full)
        root = Path(source.path)
        try:
            info = await asyncio.to_thread(self._scanner.inspect, source.path)
        except ValueError:
            info = PathInfo(path=root, exists=False, is_dir=False, readable=False, is_root=False)
        if not (info.exists and info.is_dir and info.readable):
            await self._sources.save(replace(source, error_code="source_unavailable", updated_at=self._clock.now()))
            return ScanSummary(skipped=True)

        known = await self._files.snapshot(source_id)
        exclude = (self._data_dir.resolve(),)
        changed: list[BackupFile] = []
        vanished: list[str] = []
        vanished_prefixes: list[str] = []
        now = self._clock.now()

        def consider(item: ScannedFile) -> None:
            row = decide_file(
                source,
                known.get(item.relative_path),
                item,
                skip_reason=folder_skip_reason(source, item),
                retry_failed=retry_failed,
                now=now,
            )
            if row is not None:
                changed.append(row)

        if paths is None:
            scanned = sorted(
                await asyncio.to_thread(lambda: list(self._scanner.scan(root, exclude=exclude))),
                key=lambda item: (item.mtime_ns, item.relative_path),
                reverse=True,
            )
            for item in scanned:
                consider(item)
            seen = {item.relative_path for item in scanned}
            vanished = [relative for relative in known if relative not in seen]
        else:
            for absolute in paths:
                relative = self._scanner.relative(root, absolute)
                if relative is None or _excluded(root / relative, exclude):
                    continue
                item = await asyncio.to_thread(self._scanner.stat, root, relative)
                if item is not None:
                    consider(item)
                elif await asyncio.to_thread(self._scanner.is_directory, root, relative):
                    for nested in await asyncio.to_thread(
                        lambda rel=relative: list(self._scanner.scan(root, start=rel, exclude=exclude))
                    ):
                        consider(nested)
                else:
                    vanished.append(relative)
                    vanished_prefixes.append(relative)

        if changed:
            await self._files.save_many(tuple(changed))
        removed = 0
        if vanished:
            removed = await self._files.delete_paths(source_id, tuple(vanished), prefixes=tuple(vanished_prefixes))
        source = replace(source, last_scan_at=now, error_code=None, updated_at=now)
        await self._sources.save(source)
        counts = await self._files.counts(source_id)
        if counts.get(BackupFileState.PENDING.value, 0) or counts.get(BackupFileState.UPLOADING.value, 0):
            await self.ensure_upload_job()
        else:
            await self._finish_one_shot(source, counts)
        return ScanSummary(queued=sum(1 for row in changed if row.state == BackupFileState.PENDING), removed=removed)

    async def upload_pending(self, *, limit: int = BACKUP_UPLOAD_BATCH) -> int:
        """Ingest a batch of pending files; re-enqueues itself while work remains."""
        if self._ingestion is None:
            raise RuntimeError("Backup ingestion is not configured")
        if (await self._policy.get()).effective_paused:
            return 0
        batch = await self._files.pending(limit=limit)
        sources = {source.id: source for source in await self._sources.list()}
        policy = await self._policy.get()
        processed = 0
        unsettled = 0
        failed = 0
        failed_sources: set[str] = set()
        touched: set[str] = set()
        staging_full = False
        for file in batch:
            source = sources.get(file.source_id)
            if source is None or not source.enabled:
                continue
            check_safe_boundary()  # bounded runs stop between files; the rest stays pending
            if await self._staging_full():
                staging_full = True
                break
            touched.add(source.id)
            outcome = await self._upload_one(source, file, policy)
            if outcome is None:
                unsettled += 1
                continue
            processed += 1
            if outcome == BackupFileState.FAILED:
                failed += 1
                failed_sources.add(source.id)
        for source_id in sorted(failed_sources):
            await self.park_failed_files(source_id)
        for source_id in sorted(touched):
            source = sources[source_id]
            if source.one_shot:
                await self._finish_one_shot(source, await self._files.counts(source_id))
        if batch and await self._files.pending(limit=1):
            if staging_full:
                delay = STAGING_RETRY_SECONDS
            else:
                delay = self._settle_seconds if unsettled and not processed else 0
            await self.ensure_upload_job(delay_seconds=delay)
        return processed

    async def _staging_full(self) -> bool:
        """Prepared originals wait in the local blob store until they reach Telegram: stop preparing more once they
        fill the staging budget (a share of free space), so a big first backup never copies the whole library.
        One file always fits when nothing is staged."""
        if self._staged is None or self._staging_budget is None:
            return False
        staged = await self._staged.staged_bytes()
        return staged > 0 and staged >= self._staging_budget()

    async def _finish_one_shot(self, source: BackupSource, counts: dict[str, int]) -> None:
        """A one-shot import is removed once scanned with nothing left to upload; failures keep it for retry."""
        if not source.one_shot or source.last_scan_at is None:
            return
        busy = sum(
            counts.get(state.value, 0)
            for state in (BackupFileState.PENDING, BackupFileState.UPLOADING, BackupFileState.FAILED)
        )
        if not busy:
            await self._sources.delete(source.id)

    async def _upload_one(self, source: BackupSource, file: BackupFile, policy: BackupPolicy) -> BackupFileState | None:
        """Resulting state, or None when the file is still being written and must wait."""
        assert self._ingestion is not None
        if source.kind == BackupSourceKind.MEDIA_STORE:
            return await self._upload_media(source, file, policy)
        root = Path(source.path)
        current = await asyncio.to_thread(self._scanner.stat, root, file.relative_path)
        if current is None:
            await self._files.delete_paths(source.id, (file.relative_path,))
            return BackupFileState.SKIPPED
        if self._wall_clock() - current.mtime_ns / 1_000_000_000 < self._settle_seconds:
            return None
        uploading = replace(
            file,
            size_bytes=current.size_bytes,
            mtime_ns=current.mtime_ns,
            state=BackupFileState.UPLOADING,
            error_code=None,
            updated_at=self._clock.now(),
        )
        await self._files.save_many((uploading,))
        relative = PurePosixPath(file.relative_path)
        try:
            known = None
            if self._assets is not None:
                sha256 = await asyncio.to_thread(self._scanner.sha256, root, file.relative_path)
                known = await self._assets.get_by_sha256_any(sha256)
            if known is not None:
                asset_id, sha256 = await self._link_known(known, AssetSourceKind.FOLDER_BACKUP, source)
            else:
                result = await self._ingestion.upload_file(
                    UploadedAssetFile(
                        source_path=root.joinpath(*relative.parts),
                        original_filename=relative.name,
                        allow_duplicate=True,
                        # Drive-mode files keep `Respaldo/<source>/<dirs>`; photos follow the date layout (AUTO).
                        folder_resolver=lambda mode: self._folder_for(source, relative.parent, mode),
                        file_mtime=datetime.fromtimestamp(current.mtime_ns / 1_000_000_000, tz=UTC),
                        source=await self._asset_source("", AssetSourceKind.FOLDER_BACKUP, source),
                        placement=None,
                    )
                )
                asset_id, sha256 = await self._ingested(result, AssetSourceKind.FOLDER_BACKUP, source)
        except DomainError as exc:
            await self._files.save_many((replace(uploading, state=BackupFileState.FAILED, error_code=exc.code[:64]),))
            return BackupFileState.FAILED
        except OSError:
            await self._files.save_many(
                (replace(uploading, state=BackupFileState.FAILED, error_code="source_unreadable"),)
            )
            return BackupFileState.FAILED
        # The row keeps the stat taken before ingestion, so a file edited meanwhile is picked up by the next scan.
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

    async def _folder_for(self, source: BackupSource, relative_dir: PurePosixPath, mode: AssetMode) -> str | None:
        if mode == AssetMode.PHOTOS or self._folders is None or self._folder_creator is None:
            return None
        names = [BACKUP_ROOT_FOLDER, source.label, *(part for part in relative_dir.parts if part not in {"", "."})]
        parent_id: str | None = None
        for raw_name in names:
            name = raw_name.strip()[:255] or "_"
            existing = await self._folders.find_child(parent_id, name)
            if existing is None:
                existing = (
                    await self._folder_creator.create_folder(CreateFolderCommand(name=name, parent_id=parent_id))
                ).id
            parent_id = existing
        return parent_id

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

    # Phone media (MediaStore) ------------------------------------------------------------------------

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
            relative = _media_relative_path(item)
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
            relative = _media_relative_path(item)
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
                relative_path=_media_relative_path(item), size_bytes=item.size_bytes, mtime_ns=item.change_token
            ),
            skip_reason=media_skip_reason(source, item, policy),
            retry_failed=False,
            now=now,
            source_key=item.media_id,
        )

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
                _with_stream,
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

    async def pending_files(self) -> int:
        total = 0
        for source in await self._sources.list():
            if source.enabled:
                counts = await self._files.counts(source.id)
                total += counts.get(BackupFileState.PENDING.value, 0) + counts.get(BackupFileState.UPLOADING.value, 0)
        return total

    async def _media_source_ids(self, source_id: str | None) -> tuple[str, ...]:
        sources = [s for s in await self._sources.list() if s.kind == BackupSourceKind.MEDIA_STORE]
        if source_id is not None:
            sources = [s for s in sources if s.id == source_id]
            if not sources:
                raise BackupSourceNotFoundError(source_id)
        return tuple(source.id for source in sources)

    # Helpers -----------------------------------------------------------------------------------------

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


MEDIA_SYNC_SOURCE_ID = "media_store:sync"
"""`backup_scan` payload `source_id` of a phone sync with no source yet (camera auto on an empty roll)."""


def _validate_since(since_ms: int | None) -> None:
    if since_ms is not None and since_ms < 0:
        raise ValidationFailedError("Backup start point is out of range", {"minimum": 0})


def _clean_label(label: str | None) -> str | None:
    if label is None:
        return None
    cleaned = " ".join(label.replace("/", " ").replace("\\", " ").split())[:MAX_LABEL_LENGTH]
    return cleaned or None


def _excluded(path: Path, exclude: tuple[Path, ...]) -> bool:
    return any(path == item or path.is_relative_to(item) for item in exclude)


def _media_relative_path(item: MediaItem) -> str:
    name = item.display_name.replace("/", "_").replace("\x00", "").strip() or item.media_id
    return name[:MAX_LABEL_LENGTH]


def _with_stream(
    media: MediaLibraryPort, item: MediaItem, require_original: bool, use: Callable[[BinaryIO], object]
) -> object:
    with media.open(item, require_original=require_original) as stream:
        return use(stream)
