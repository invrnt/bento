"""D4: a phone photo edited in place becomes one item.

The new asset (already ingested) inherits favorite, albums, folder, placement and capture time of the old one;
the old asset goes to the Papelera with `replaced_by` pointing at the new one (restorable for the trash retention).
"""

from __future__ import annotations

from dataclasses import replace

from bento.domain.assets import Asset
from bento.domain.manifest import ManifestEntityType, ManifestEventType
from bento.domain.photo_layout import unique_filename
from bento.ports.manifest import ManifestJournalPort
from bento.ports.repositories import (
    AlbumRepositoryPort,
    AssetRepositoryPort,
    AssetSourceRepositoryPort,
    ClockPort,
)

_ALBUM_PAGE = 200


class PhotoVersionService:
    def __init__(
        self,
        *,
        assets: AssetRepositoryPort,
        albums: AlbumRepositoryPort,
        sources: AssetSourceRepositoryPort,
        manifest: ManifestJournalPort,
        clock: ClockPort,
    ) -> None:
        self._assets = assets
        self._albums = albums
        self._sources = sources
        self._manifest = manifest
        self._clock = clock

    async def replace_with_edit(self, old: Asset, new: Asset) -> Asset:
        """Returns the new asset as saved. `old` and `new` must be different assets."""
        if old.id == new.id:
            return new
        now = self._clock.now()
        taken = set(await self._assets.names_in_folder(old.folder_id))
        taken.discard(old.filename)
        if new.folder_id == old.folder_id:
            taken.discard(new.filename)
        metadata = replace(
            new.metadata,
            taken_at=old.metadata.taken_at,
            taken_offset_min=old.metadata.taken_offset_min,
            taken_local=old.metadata.taken_local,
            taken_source=old.metadata.taken_source,
        )
        inherited = replace(
            new,
            favorite=old.favorite,
            folder_id=old.folder_id,
            placement=old.placement,
            # The edit is the same item: it keeps the old name (ingestion renamed it "… (2)" while the old one
            # still held it), including a rename made in Bento.
            filename=unique_filename(old.filename, taken),
            metadata=metadata,
            updated_at=now,
        )
        await self._assets.save(inherited)
        await self._manifest.append(
            type=ManifestEventType.ASSET_UPDATED,
            entity_type=ManifestEntityType.ASSET,
            entity_id=inherited.id,
            payload={
                "folder_id": inherited.folder_id,
                "filename": inherited.filename,
                "favorite": inherited.favorite,
                "placement": inherited.placement.value,
            },
        )
        await self._copy_albums(old.id, inherited.id)
        await self._sources.copy(old.id, inherited.id)
        if not old.is_deleted:
            trashed = replace(old.mark_deleted(now), replaced_by=inherited.id)
            await self._assets.save(trashed)
            await self._manifest.append(
                type=ManifestEventType.ASSET_DELETED,
                entity_type=ManifestEntityType.ASSET,
                entity_id=trashed.id,
                payload={"replaced_by": inherited.id},
            )
        elif old.replaced_by != inherited.id:
            await self._assets.save(replace(old, replaced_by=inherited.id, updated_at=now))
        return inherited

    async def _copy_albums(self, old_id: str, new_id: str) -> None:
        cursor: str | None = None
        while True:
            albums, cursor = await self._albums.list(cursor=cursor, limit=_ALBUM_PAGE)
            for album in albums:
                if old_id not in album.asset_ids:
                    continue
                now = self._clock.now()
                updated = album.add_asset(new_id, now)
                if album.cover_asset_id == old_id:
                    updated = updated.with_cover(new_id, now)
                await self._albums.save(updated)
            if cursor is None:
                return
