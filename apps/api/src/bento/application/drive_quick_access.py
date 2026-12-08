"""Pinned folders and the Drive "Acceso rápido" (`docs/design/drive-explorer.md` § Backend)."""

from __future__ import annotations

from dataclasses import dataclass

from bento.domain.assets import Asset, AssetMode
from bento.domain.drive import Folder, PinnedFolder, next_pin_position
from bento.domain.errors import FolderNotFoundError
from bento.ports.repositories import PinnedFolderRepositoryPort, RecentAssetsPort

QUICK_ACCESS_DEFAULT_LIMIT = 8
QUICK_ACCESS_MAX_LIMIT = 50


@dataclass(frozen=True, slots=True)
class QuickAccess:
    pinned: tuple[PinnedFolder, ...]
    recent: tuple[Asset, ...]
    starred: tuple[Asset, ...]


def clamp_quick_access_limit(value: int) -> int:
    return min(max(value, 1), QUICK_ACCESS_MAX_LIMIT)


class DriveQuickAccessUseCases:
    def __init__(self, *, folders: PinnedFolderRepositoryPort, assets: RecentAssetsPort) -> None:
        self._folders = folders
        self._assets = assets

    async def pin(self, folder_id: str, position: float | None = None) -> Folder:
        """Pin (or move a pin) to `position`; without one, after the last pinned folder. Deleted: not found."""
        folder = await self._require_folder(folder_id)
        if position is None:
            if folder.pin_position is not None:
                return folder
            position = next_pin_position(_present(await self._folders.max_pin_position()))
        updated = folder.pin(position)
        if updated != folder:
            await self._folders.save(updated)
        return updated

    async def unpin(self, folder_id: str) -> Folder:
        folder = await self._require_folder(folder_id)
        if folder.pin_position is None:
            return folder
        updated = folder.unpin()
        await self._folders.save(updated)
        return updated

    async def quick_access(
        self, *, recent_limit: int = QUICK_ACCESS_DEFAULT_LIMIT, starred_limit: int = QUICK_ACCESS_DEFAULT_LIMIT
    ) -> QuickAccess:
        """Live pinned folders by position; live Drive-mode assets, most recently updated first (starred: favorites)."""
        return QuickAccess(
            pinned=await self._folders.list_pinned(),
            recent=await self._assets.list_recent(mode=AssetMode.DRIVE, limit=clamp_quick_access_limit(recent_limit)),
            starred=await self._assets.list_recent(
                mode=AssetMode.DRIVE, limit=clamp_quick_access_limit(starred_limit), favorite_only=True
            ),
        )

    async def _require_folder(self, folder_id: str) -> Folder:
        folder = await self._folders.get(folder_id)
        if folder is None or folder.is_deleted:
            raise FolderNotFoundError(folder_id)
        return folder


def _present(value: float | None) -> tuple[float, ...]:
    return () if value is None else (value,)
