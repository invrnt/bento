from __future__ import annotations

from collections.abc import Callable, Iterator
from dataclasses import dataclass
from datetime import datetime
from pathlib import Path
from typing import BinaryIO, Protocol

from bento.domain.backup import (
    BackupFile,
    BackupPolicy,
    BackupSource,
    BackupSuggestion,
    MediaAccess,
    MediaBucket,
    MediaItem,
)


class BackupSourceRepositoryPort(Protocol):
    async def list(self) -> tuple[BackupSource, ...]: ...

    async def get(self, source_id: str) -> BackupSource | None: ...

    async def save(self, source: BackupSource) -> None: ...

    async def delete(self, source_id: str) -> None: ...


class StagedUploadsPort(Protocol):
    async def staged_bytes(self) -> int:
        """Bytes of prepared originals still waiting to reach the remote store (local copies on this device)."""
        ...


class BackupFileRepositoryPort(Protocol):
    async def get(self, source_id: str, relative_path: str) -> BackupFile | None: ...

    async def save(self, file: BackupFile) -> None: ...

    async def pending(self, *, limit: int = 50) -> tuple[BackupFile, ...]: ...

    async def counts(self, source_id: str) -> dict[str, int]:
        """Counts by `BackupFileState` value plus `bytes_pending`."""
        ...


class BackupPolicyRepositoryPort(Protocol):
    async def get(self) -> BackupPolicy: ...

    async def save(self, policy: BackupPolicy) -> None: ...


class BackupSeenBucketsPort(Protocol):
    """`backup_seen_buckets`: which MediaStore buckets the person has already been shown (`is_new`)."""

    async def observe(self, bucket_ids: tuple[str, ...], at: datetime) -> frozenset[str]:
        """Record first sightings; returns the ids first seen after the last acknowledgement (never before any)."""
        ...

    async def acknowledge_all(self) -> int: ...


@dataclass(frozen=True, slots=True)
class MediaReconcileState:
    last_full_at: datetime | None
    access: str | None  # fingerprint of the media permissions seen at the last full reconcile


class MediaStoreCursorPort(Protocol):
    """`media_store_cursor`: the last processed MediaStore generation. One row; `volume` is the bridge's
    `volume_version`, so a version change reads as a missing cursor."""

    async def get(self) -> tuple[str, int] | None: ...

    async def save(self, volume: str, generation: int, at: datetime) -> None:
        """Replaces any other row."""
        ...

    async def clear(self) -> None: ...

    async def reconcile_state(self) -> MediaReconcileState: ...

    async def mark_reconciled(self, at: datetime, access: str) -> None: ...


class FolderWatcherPort(Protocol):
    def watch(self, source_id: str, path: str, on_change: Callable[[str, str], None]) -> None:
        """Calls `on_change(source_id, absolute_path)` from a background thread; debounced by the caller."""
        ...

    def unwatch(self, source_id: str) -> None: ...

    def stop(self) -> None: ...


class BackupSuggestionsPort(Protocol):
    def suggestions(self) -> tuple[BackupSuggestion, ...]: ...


@dataclass(frozen=True, slots=True)
class MediaChanges:
    """One page of `media_changes(since_generation)`: items whose generation is above the cursor."""

    generation: int
    volume_version: str
    items: tuple[MediaItem, ...]
    deleted_ids: tuple[str, ...] = ()


class MediaLibraryPort(Protocol):
    """The phone's media library (Android MediaStore) as a backup source (`api/android-endpoints.md` §3)."""

    def access(self) -> MediaAccess: ...

    def buckets(self) -> tuple[MediaBucket, ...]: ...

    def scan(self, bucket_id: str) -> Iterator[MediaItem]:
        """Every visible item of the bucket (pending and trashed items excluded), paged by the adapter."""
        ...

    def changes(self, since_generation: int) -> MediaChanges:
        """One page (≤ 500 items, never split mid-generation) of items changed after `since_generation`."""
        ...

    def existing(self, media_ids: tuple[str, ...]) -> frozenset[str]:
        """The subset of `media_ids` still present."""
        ...

    def open(self, item: MediaItem, *, require_original: bool) -> BinaryIO:
        """A readable binary file over the item's content (adopted fd; closing it closes the fd)."""
        ...


@dataclass(frozen=True, slots=True)
class ScannedFile:
    relative_path: str
    size_bytes: int
    mtime_ns: int


@dataclass(frozen=True, slots=True)
class PathInfo:
    path: Path
    exists: bool
    is_dir: bool
    readable: bool
    is_root: bool
