"""Photo layout placement (D1): photo-mode media lands in `Fotos/<YYYY>/<YYYY-MM mes>`.

The three folders have deterministic ids (`domain/photo_layout.py`), so devices creating the same month converge
through sync. Only `AUTO`-placed photo-mode assets are ever placed by Bento; a person's choice (`MANUAL`) wins.
"""

from __future__ import annotations

from datetime import date

from bento.domain.assets import Asset, AssetMode
from bento.domain.drive import Folder
from bento.domain.manifest import ManifestEntityType, ManifestEventType
from bento.domain.photo_layout import Placement, photo_folder_ids, photo_folder_names, unique_filename
from bento.ports.manifest import ManifestJournalPort
from bento.ports.repositories import AssetRepositoryPort, ClockPort, FolderRepositoryPort


class PhotoPlacementService:
    def __init__(
        self,
        *,
        folders: FolderRepositoryPort,
        assets: AssetRepositoryPort,
        manifest: ManifestJournalPort,
        clock: ClockPort,
    ) -> None:
        self._folders = folders
        self._assets = assets
        self._manifest = manifest
        self._clock = clock

    async def folder_for(self, local_date: date) -> str:
        """Ensure `Fotos`, the year and the month folder exist; returns the month folder id.

        Existing folders are left as they are (a person may rename them). A trashed layout folder is brought back
        (`save` upserts) so the deterministic id stays the one every device uses.
        """
        parent_id: str | None = None
        for folder_id, name in zip(photo_folder_ids(local_date), photo_folder_names(local_date), strict=True):
            if await self._folders.get(folder_id) is None:
                now = self._clock.now()
                folder = Folder(id=folder_id, name=name, parent_id=parent_id, created_at=now, updated_at=now)
                await self._folders.save(folder)
                await self._manifest.append(
                    type=ManifestEventType.FOLDER_CREATED,
                    entity_type=ManifestEntityType.FOLDER,
                    entity_id=folder.id,
                    payload={"name": folder.name, "parent_id": folder.parent_id},
                )
            parent_id = folder_id
        assert parent_id is not None
        return parent_id

    async def place_new(self, asset: Asset) -> Asset:
        """A new (not yet stored) AUTO photo-mode asset -> month folder + unique filename. Does not persist the
        asset (the caller adds it); other assets are returned unchanged."""
        if not _auto_photo(asset):
            return asset
        folder_id = await self.folder_for(local_date_of(asset))
        return await self._moved(asset, folder_id)

    async def replace_after_date_edit(self, asset: Asset) -> Asset:
        """After a capture-time edit, move an AUTO photo-mode asset to its new month (saved + manifest event).
        MANUAL assets, drive-mode assets and assets already in the right month are returned unchanged."""
        if not _auto_photo(asset):
            return asset
        folder_id = await self.folder_for(local_date_of(asset))
        if folder_id == asset.folder_id:
            return asset
        moved = await self._moved(asset, folder_id)
        await self._assets.save(moved)
        await self._manifest.append(
            type=ManifestEventType.ASSET_UPDATED,
            entity_type=ManifestEntityType.ASSET,
            entity_id=moved.id,
            payload={"folder_id": moved.folder_id, "filename": moved.filename},
        )
        return moved

    async def _moved(self, asset: Asset, folder_id: str) -> Asset:
        if folder_id == asset.folder_id:
            return asset
        filename = unique_filename(asset.filename, await self._assets.names_in_folder(folder_id))
        moved = asset.move_to(folder_id, self._clock.now(), placement=Placement.AUTO)
        return moved if filename == asset.filename else moved.rename(filename, moved.updated_at)


def local_date_of(asset: Asset) -> date:
    """The capture's local date (`taken_local`), else the UTC capture date, else the creation date."""
    metadata = asset.metadata
    if metadata.taken_local:
        return date.fromisoformat(metadata.taken_local[:10])
    if metadata.taken_at is not None:
        return metadata.taken_at.date()
    return asset.created_at.date()


def _auto_photo(asset: Asset) -> bool:
    return asset.mode == AssetMode.PHOTOS and asset.placement == Placement.AUTO
