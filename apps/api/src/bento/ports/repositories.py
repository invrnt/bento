from __future__ import annotations

from datetime import datetime
from typing import Protocol

from bento.domain.asset_sources import AssetSource
from bento.domain.assets import Asset, AssetMode
from bento.domain.drive import DriveItem, DriveSort, Folder, PinnedFolder, SortOrder
from bento.domain.photos import Album, MemoryDay, TimelineFilterSpec, TimelineGroup, TimelineMonth


class AssetRepositoryPort(Protocol):
    async def next_id(self) -> str: ...

    async def get(self, asset_id: str) -> Asset | None: ...

    async def get_by_sha256(self, sha256: str) -> Asset | None: ...

    async def add(self, asset: Asset) -> None: ...

    async def save(self, asset: Asset) -> None: ...

    async def get_by_sha256_any(self, sha256: str) -> Asset | None:
        """Includes trashed assets; prefers a live one."""
        ...

    async def names_in_folder(self, folder_id: str | None) -> frozenset[str]: ...

    async def list_photos_timeline(
        self, *, filter: TimelineFilterSpec, cursor: str | None, limit: int
    ) -> tuple[tuple[TimelineGroup, ...], str | None]:
        """Order `taken_local DESC, id DESC`; cursor `k.<b64 json [taken_local, id]>`."""
        ...

    async def photos_month_index(self, *, filter: TimelineFilterSpec) -> tuple[TimelineMonth, ...]: ...

    async def photo_ids_in_range(
        self, *, filter: TimelineFilterSpec, local_from: str | None, local_to: str | None, limit: int
    ) -> tuple[str, ...]:
        """`taken_local` in `[local_from, local_to)`, newest first."""
        ...

    async def on_this_day(self, *, month_day: str, before_year: int, limit_years: int = 10) -> tuple[MemoryDay, ...]:
        """`month_day` is `MM-DD`."""
        ...


class AssetSourceRepositoryPort(Protocol):
    async def add(self, source: AssetSource) -> None:
        """Idempotent upsert on `(asset_id, device_id, kind, label)`."""
        ...

    async def for_asset(self, asset_id: str) -> tuple[AssetSource, ...]: ...

    async def copy(self, from_asset_id: str, to_asset_id: str) -> None:
        """D4: the edited version inherits every source row of the old asset."""
        ...


class FolderRepositoryPort(Protocol):
    async def next_id(self) -> str: ...

    async def get(self, folder_id: str) -> Folder | None: ...

    async def add(self, folder: Folder) -> None: ...

    async def save(self, folder: Folder) -> None: ...

    async def descendant_ids(self, folder_id: str) -> set[str]: ...

    async def list_items(
        self,
        *,
        folder_id: str | None,
        cursor: str | None = None,
        limit: int = 50,
        sort: DriveSort | None = None,
        order: SortOrder | None = None,
    ) -> tuple[tuple[DriveItem, ...], str | None]: ...


class PinnedFolderRepositoryPort(Protocol):
    """Folder access for pins and quick access (`application/drive_quick_access.py`)."""

    async def get(self, folder_id: str) -> Folder | None:
        """Live folders only."""
        ...

    async def save(self, folder: Folder) -> None: ...

    async def max_pin_position(self) -> float | None: ...

    async def list_pinned(self) -> tuple[PinnedFolder, ...]:
        """Live pinned folders ordered by `pin_position`."""
        ...


class RecentAssetsPort(Protocol):
    async def list_recent(self, *, mode: AssetMode, limit: int, favorite_only: bool = False) -> tuple[Asset, ...]:
        """Live assets of `mode`, `updated_at` descending."""
        ...


class AlbumRepositoryPort(Protocol):
    async def next_id(self) -> str: ...

    async def get(self, album_id: str) -> Album | None: ...

    async def add(self, album: Album) -> None: ...

    async def save(self, album: Album) -> None: ...

    async def list(self, *, cursor: str | None = None, limit: int = 50) -> tuple[tuple[Album, ...], str | None]: ...


class ClockPort(Protocol):
    def now(self) -> datetime: ...
