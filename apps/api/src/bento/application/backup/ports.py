"""Ports the backup service needs beyond `bento.ports.backup`: scanner, file store, job state, ingestion, assets."""

from __future__ import annotations

from collections.abc import Iterator
from datetime import datetime
from pathlib import Path
from typing import BinaryIO, Protocol

from bento.application.drive import CreateFolderCommand
from bento.application.ingestion.assets import UploadedAssetFile
from bento.application.upload import UploadAssetResult
from bento.domain.assets import Asset
from bento.domain.backup import BackupFile
from bento.domain.drive import Folder
from bento.domain.jobs import JobType
from bento.ports.backup import PathInfo, ScannedFile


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
