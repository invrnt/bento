from __future__ import annotations

import asyncio
from dataclasses import dataclass, field, replace
from datetime import UTC, date, datetime
from typing import Any

from bento.application.photo_placement import PhotoPlacementService, local_date_of
from bento.application.photo_versions import PhotoVersionService
from bento.domain.asset_sources import AssetSource
from bento.domain.assets import Asset, AssetKind, AssetMetadata, AssetMode, ProcessingState
from bento.domain.drive import Folder
from bento.domain.manifest import ManifestEntityType, ManifestEventType
from bento.domain.photo_layout import Placement, photo_folder_ids, photo_folder_names
from bento.domain.photo_time import CaptureSource
from bento.domain.photos import Album

NOW = datetime(2026, 11, 29, 12, tzinfo=UTC)


class Clock:
    def now(self) -> datetime:
        return NOW


@dataclass
class Assets:
    by_id: dict[str, Asset] = field(default_factory=dict)

    async def names_in_folder(self, folder_id: str | None) -> frozenset[str]:
        return frozenset(a.filename for a in self.by_id.values() if a.folder_id == folder_id and not a.is_deleted)

    async def save(self, asset: Asset) -> None:
        self.by_id[asset.id] = asset


@dataclass
class Folders:
    by_id: dict[str, Folder] = field(default_factory=dict)

    async def get(self, folder_id: str) -> Folder | None:
        folder = self.by_id.get(folder_id)
        return folder if folder is not None and not folder.is_deleted else None

    async def add(self, folder: Folder) -> None:
        assert folder.id not in self.by_id
        self.by_id[folder.id] = folder

    async def save(self, folder: Folder) -> None:
        self.by_id[folder.id] = folder


@dataclass
class Manifest:
    events: list[tuple[ManifestEventType, ManifestEntityType, str, dict[str, Any]]] = field(default_factory=list)

    async def append(self, *, type, entity_type, entity_id, payload):
        self.events.append((type, entity_type, entity_id, payload))


@dataclass
class Albums:
    by_id: dict[str, Album] = field(default_factory=dict)

    async def list(self, *, cursor: str | None = None, limit: int = 50) -> tuple[tuple[Album, ...], str | None]:
        return tuple(self.by_id.values()), None

    async def save(self, album: Album) -> None:
        self.by_id[album.id] = album


@dataclass
class Sources:
    rows: list[AssetSource] = field(default_factory=list)
    copies: list[tuple[str, str]] = field(default_factory=list)

    async def add(self, source: AssetSource) -> None:
        self.rows.append(source)

    async def for_asset(self, asset_id: str) -> tuple[AssetSource, ...]:
        return tuple(row for row in self.rows if row.asset_id == asset_id)

    async def copy(self, from_asset_id: str, to_asset_id: str) -> None:
        self.copies.append((from_asset_id, to_asset_id))


def photo(
    asset_id: str,
    *,
    filename: str = "IMG_1.jpg",
    folder_id: str | None = None,
    taken_local: str | None = "2026-11-28T23:30:00.000000",
    placement: Placement = Placement.AUTO,
    mode: AssetMode = AssetMode.PHOTOS,
    sha: str = "a",
) -> Asset:
    metadata = AssetMetadata(
        original_filename=filename,
        mime_type="image/jpeg",
        size_bytes=10,
        sha256=sha * 64,
        taken_at=datetime(2026, 11, 29, 4, 30, tzinfo=UTC),
        taken_offset_min=-300,
        taken_local=taken_local,
        taken_source=CaptureSource.EXIF_OFFSET,
    )
    return Asset(
        id=asset_id,
        kind=AssetKind.IMAGE,
        mode=mode,
        folder_id=folder_id,
        filename=filename,
        metadata=metadata,
        processing_state=ProcessingState.INDEXED,
        favorite=False,
        created_at=NOW,
        updated_at=NOW,
        placement=placement,
    )


def service(assets: Assets, folders: Folders, manifest: Manifest) -> PhotoPlacementService:
    return PhotoPlacementService(folders=folders, assets=assets, manifest=manifest, clock=Clock())


def test_folder_for_creates_three_folders_once_with_manifest_events() -> None:
    assets, folders, manifest = Assets(), Folders(), Manifest()
    placement = service(assets, folders, manifest)
    day = date(2026, 11, 28)

    month = asyncio.run(placement.folder_for(day))
    again = asyncio.run(placement.folder_for(day))

    root_id, year_id, month_id = photo_folder_ids(day)
    assert month == again == month_id
    assert [
        (f.name, f.parent_id) for f in (folders.by_id[root_id], folders.by_id[year_id], folders.by_id[month_id])
    ] == [(name, parent) for name, parent in zip(photo_folder_names(day), (None, root_id, year_id), strict=True)]
    assert manifest.events == [
        (ManifestEventType.FOLDER_CREATED, ManifestEntityType.FOLDER, root_id, {"name": "Fotos", "parent_id": None}),
        (ManifestEventType.FOLDER_CREATED, ManifestEntityType.FOLDER, year_id, {"name": "2026", "parent_id": root_id}),
        (
            ManifestEventType.FOLDER_CREATED,
            ManifestEntityType.FOLDER,
            month_id,
            {"name": "2026-11 noviembre", "parent_id": year_id},
        ),
    ]


def test_folder_for_keeps_renamed_folders_and_revives_trashed_ones() -> None:
    day = date(2026, 1, 5)
    root_id, year_id, _ = photo_folder_ids(day)
    folders = Folders(
        {
            root_id: Folder(id=root_id, name="Mis fotos", parent_id=None, created_at=NOW, updated_at=NOW),
            year_id: Folder(id=year_id, name="2026", parent_id=root_id, created_at=NOW, updated_at=NOW, deleted_at=NOW),
        }
    )
    manifest = Manifest()
    asyncio.run(service(Assets(), folders, manifest).folder_for(day))
    assert folders.by_id[root_id].name == "Mis fotos"
    assert folders.by_id[year_id].deleted_at is None
    assert [event[2] for event in manifest.events] == [year_id, photo_folder_ids(day)[2]]


def test_place_new_uses_local_date_and_unique_name() -> None:
    month_id = photo_folder_ids(date(2026, 11, 28))[2]
    assets = Assets({"x": photo("x", folder_id=month_id)})
    placed = asyncio.run(service(assets, Folders(), Manifest()).place_new(photo("new")))
    assert placed.folder_id == month_id  # local date, not the UTC date (29th)
    assert placed.filename == "IMG_1 (2).jpg"
    assert placed.placement == Placement.AUTO
    assert "new" not in assets.by_id  # not persisted by place_new


def test_place_new_leaves_manual_and_drive_assets() -> None:
    placement = service(Assets(), Folders(), Manifest())
    manual = photo("m", placement=Placement.MANUAL)
    drive = photo("d", mode=AssetMode.DRIVE)
    assert asyncio.run(placement.place_new(manual)) is manual
    assert asyncio.run(placement.place_new(drive)) is drive


def test_local_date_falls_back_to_utc_then_creation() -> None:
    assert local_date_of(photo("a", taken_local=None)) == date(2026, 11, 29)
    bare = replace(photo("b", taken_local=None), metadata=replace(photo("b").metadata, taken_local=None, taken_at=None))
    assert local_date_of(bare) == NOW.date()


def test_replace_after_date_edit_moves_auto_only() -> None:
    old_month = photo_folder_ids(date(2026, 11, 28))[2]
    assets, folders, manifest = Assets(), Folders(), Manifest()
    placement = service(assets, folders, manifest)
    edited = photo("a", folder_id=old_month, taken_local="2025-03-01T10:00:00.000000")

    moved = asyncio.run(placement.replace_after_date_edit(edited))

    assert moved.folder_id == photo_folder_ids(date(2025, 3, 1))[2]
    assert assets.by_id["a"] == moved
    assert manifest.events[-1] == (
        ManifestEventType.ASSET_UPDATED,
        ManifestEntityType.ASSET,
        "a",
        {"folder_id": moved.folder_id, "filename": "IMG_1.jpg"},
    )
    manual = photo("m", folder_id="folder_mine", placement=Placement.MANUAL, taken_local="2020-01-01T00:00:00.000000")
    assert asyncio.run(placement.replace_after_date_edit(manual)) is manual


def test_replace_with_edit_keeps_the_old_name_instead_of_the_collision_suffix() -> None:
    old = replace(photo("old", folder_id="folder_mine"), filename="IMG_1.jpg")
    new = replace(photo("new", folder_id="folder_mine", sha="b"), filename="IMG_1 (2).jpg")
    assets = Assets({"old": old, "new": new})
    versions = PhotoVersionService(
        assets=assets, albums=Albums({}), sources=Sources(), manifest=Manifest(), clock=Clock()
    )

    result = asyncio.run(versions.replace_with_edit(old, new))

    assert result.filename == "IMG_1.jpg"


def test_replace_with_edit_inherits_and_trashes_old() -> None:
    old = replace(photo("old", folder_id="folder_mine", placement=Placement.MANUAL), favorite=True)
    new = replace(
        photo("new", folder_id="fld_other", sha="b", taken_local="2026-11-30T08:00:00.000000"),
        metadata=replace(photo("new", sha="b").metadata, taken_local="2026-11-30T08:00:00.000000", width=4000),
    )
    assets = Assets({"old": old, "new": new})
    album = Album(
        id="al", title="Viaje", asset_ids=frozenset({"old"}), created_at=NOW, updated_at=NOW, cover_asset_id="old"
    )
    albums, sources, manifest = Albums({"al": album}), Sources(), Manifest()
    versions = PhotoVersionService(assets=assets, albums=albums, sources=sources, manifest=manifest, clock=Clock())

    result = asyncio.run(versions.replace_with_edit(old, new))

    assert result.favorite is True
    assert (result.folder_id, result.placement, result.filename) == ("folder_mine", Placement.MANUAL, "IMG_1.jpg")
    assert result.metadata.taken_local == old.metadata.taken_local
    assert result.metadata.taken_source == old.metadata.taken_source
    assert result.metadata.width == 4000
    assert albums.by_id["al"].asset_ids == {"old", "new"}
    assert albums.by_id["al"].cover_asset_id == "new"
    assert sources.copies == [("old", "new")]
    trashed = assets.by_id["old"]
    assert trashed.deleted_at == NOW and trashed.replaced_by == "new"
    assert manifest.events[-1][:3] == (ManifestEventType.ASSET_DELETED, ManifestEntityType.ASSET, "old")
