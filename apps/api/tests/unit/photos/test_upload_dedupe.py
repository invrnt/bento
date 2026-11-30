from __future__ import annotations

import asyncio
from dataclasses import dataclass, field, replace
from datetime import UTC, date, datetime, timedelta
from typing import Any

import pytest

from bento.application.ingestion.metadata import MediaFacts
from bento.application.photo_placement import PhotoPlacementService
from bento.application.upload import LOCAL_DEVICE_ID, UploadAssetCommand, UploadAssetUseCase, source_hint
from bento.domain.asset_sources import AssetSource, AssetSourceKind
from bento.domain.assets import Asset, AssetMetadata, MediaSubtype
from bento.domain.drive import Folder
from bento.domain.errors import DuplicateAssetError
from bento.domain.manifest import ManifestEventType
from bento.domain.photo_layout import Placement, photo_folder_ids
from bento.domain.photo_time import CaptureSource, CaptureTime
from bento.domain.storage import BlobKind, BlobRef, StorageBackend

NOW = datetime(2026, 11, 29, 12, tzinfo=UTC)
SHA = "c" * 64


class Clock:
    def now(self) -> datetime:
        return NOW


@dataclass
class Assets:
    by_id: dict[str, Asset] = field(default_factory=dict)

    async def next_id(self) -> str:
        return f"asset-{len(self.by_id) + 1}"

    async def get(self, asset_id: str) -> Asset | None:
        asset = self.by_id.get(asset_id)
        return asset if asset is not None and not asset.is_deleted else None

    async def get_by_sha256_any(self, sha256: str) -> Asset | None:
        matches = sorted(
            (a for a in self.by_id.values() if a.metadata.sha256 == sha256), key=lambda a: a.is_deleted
        )
        return matches[0] if matches else None

    async def names_in_folder(self, folder_id: str | None) -> frozenset[str]:
        return frozenset(a.filename for a in self.by_id.values() if a.folder_id == folder_id and not a.is_deleted)

    async def add(self, asset: Asset) -> None:
        self.by_id[asset.id] = asset

    async def save(self, asset: Asset) -> None:
        self.by_id[asset.id] = asset


@dataclass
class Folders:
    by_id: dict[str, Folder] = field(default_factory=dict)

    async def get(self, folder_id: str) -> Folder | None:
        return self.by_id.get(folder_id)

    async def save(self, folder: Folder) -> None:
        self.by_id[folder.id] = folder


class BlobStore:
    async def store(self, source_ref: str, *, asset_id: str | None, kind: BlobKind, metadata: AssetMetadata, **_: Any):  # noqa: ANN201
        return BlobRef(
            id=f"blob-{asset_id}",
            asset_id=asset_id,
            backend=StorageBackend.LOCAL,
            kind=kind,
            object_key=source_ref,
            size_bytes=metadata.size_bytes,
            sha256=metadata.sha256,
        )


@dataclass
class Jobs:
    payloads: list[Any] = field(default_factory=list)

    async def enqueue(self, **kwargs: Any) -> None:
        self.payloads.append(kwargs)


@dataclass
class Manifest:
    events: list[tuple[ManifestEventType, str, dict[str, Any]]] = field(default_factory=list)

    async def append(self, *, type, entity_type, entity_id, payload):  # noqa: ANN001, ANN202 - test double
        self.events.append((type, entity_id, payload))


@dataclass
class Sources:
    rows: list[AssetSource] = field(default_factory=list)

    async def add(self, source: AssetSource) -> None:
        self.rows.append(source)


@dataclass
class World:
    assets: Assets = field(default_factory=Assets)
    folders: Folders = field(default_factory=Folders)
    manifest: Manifest = field(default_factory=Manifest)
    sources: Sources = field(default_factory=Sources)

    def use_case(self, *, device: str | None = "dev-1") -> UploadAssetUseCase:
        async def device_id() -> str | None:
            return device

        return UploadAssetUseCase(
            assets=self.assets,
            folders=self.folders,
            blob_store=BlobStore(),
            jobs=Jobs(),
            manifest=self.manifest,
            clock=Clock(),
            placement=PhotoPlacementService(
                folders=self.folders, assets=self.assets, manifest=self.manifest, clock=Clock()
            ),
            sources=self.sources,
            device_id=device_id,
        )


CAPTURE = CaptureTime(
    taken_at=datetime(2026, 3, 2, 3, tzinfo=UTC),
    offset_min=-300,
    taken_local="2026-03-01T22:00:00.000000",
    source=CaptureSource.EXIF_OFFSET,
)


def command(**overrides: Any) -> UploadAssetCommand:
    values: dict[str, Any] = {
        "source_ref": "/tmp/x",
        "original_filename": "IMG_1.jpg",
        "mime_type": "image/jpeg",
        "size_bytes": 10,
        "sha256": SHA,
        "capture": CAPTURE,
    }
    values.update(overrides)
    return UploadAssetCommand(**values)


def run(world: World, cmd: UploadAssetCommand, **kwargs: Any):  # noqa: ANN201
    return asyncio.run(world.use_case(**kwargs).execute(cmd))


def test_photo_without_folder_goes_to_layout_with_capture_and_facts() -> None:
    world = World()
    facts = MediaFacts(
        width=4000,
        height=3000,
        duration_ms=None,
        gps_lat=4.6,
        gps_lon=-74.1,
        camera_make="Google",
        camera_model="Pixel 8",
        media_subtype=MediaSubtype.PHOTO,
        motion_video_bytes=None,
        orientation=1,
    )
    result = run(world, command(facts=facts, source=source_hint(AssetSourceKind.UPLOAD)))

    asset = result.asset
    assert result.duplicate is False
    assert asset.folder_id == photo_folder_ids(date(2026, 3, 1))[2]
    assert asset.placement == Placement.AUTO
    assert asset.metadata.taken_local == CAPTURE.taken_local
    assert asset.metadata.taken_source == CaptureSource.EXIF_OFFSET
    assert (asset.metadata.width, asset.metadata.camera_model) == (4000, "Pixel 8")
    assert world.sources.rows == [
        AssetSource(
            asset_id=asset.id, device_id="dev-1", kind=AssetSourceKind.UPLOAD, label=None, bucket_kind=None, added_at=NOW
        )
    ]


def test_folder_given_is_manual_with_unique_name() -> None:
    world = World()
    world.folders.by_id["folder_mine"] = Folder(id="folder_mine", name="Mías", parent_id=None, created_at=NOW, updated_at=NOW)
    run(world, command(folder_id="folder_mine", sha256="d" * 64))
    result = run(world, command(folder_id="folder_mine"))
    assert (result.asset.folder_id, result.asset.placement) == ("folder_mine", Placement.MANUAL)
    assert result.asset.filename == "IMG_1 (2).jpg"


def test_drive_file_without_folder_stays_at_root() -> None:
    world = World()
    result = run(world, command(original_filename="a.pdf", mime_type="application/pdf", capture=None))
    assert result.asset.folder_id is None


def test_live_duplicate_returns_existing_and_links_source() -> None:
    world = World()
    first = run(world, command())
    again = run(world, command(source=source_hint(AssetSourceKind.SHARE)), device=None)
    assert again.duplicate is True and again.asset == first.asset and again.blob_ref is None
    assert world.sources.rows[-1].device_id == LOCAL_DEVICE_ID
    with pytest.raises(DuplicateAssetError):
        run(world, command(allow_duplicate=False))


@pytest.mark.parametrize("kind", [AssetSourceKind.UPLOAD, AssetSourceKind.SHARE])
def test_trashed_duplicate_is_restored_for_uploads(kind: AssetSourceKind) -> None:
    world = World()
    first = run(world, command())
    world.assets.by_id[first.asset.id] = first.asset.mark_deleted(NOW - timedelta(days=1))

    result = run(world, command(source=source_hint(kind)))

    assert result.duplicate is True
    assert result.asset.id == first.asset.id and result.asset.deleted_at is None
    assert world.assets.by_id[first.asset.id].deleted_at is None
    assert world.manifest.events[-1][0] == ManifestEventType.ASSET_UPDATED
    assert world.sources.rows[-1].kind == kind


@pytest.mark.parametrize("kind", [AssetSourceKind.PHONE_FOLDER, AssetSourceKind.FOLDER_BACKUP])
def test_trashed_duplicate_is_only_linked_for_backups(kind: AssetSourceKind) -> None:
    world = World()
    first = run(world, command())
    trashed = first.asset.mark_deleted(NOW)
    world.assets.by_id[first.asset.id] = trashed

    result = run(world, command(source=source_hint(kind, label="Cámara")))

    assert result.duplicate is True and result.asset.is_deleted
    assert world.assets.by_id[first.asset.id] == trashed
    assert len(world.assets.by_id) == 1
    assert world.sources.rows[-1].label == "Cámara"


def test_restored_asset_whose_folder_is_gone_is_placed_again() -> None:
    world = World()
    first = run(world, command())
    world.assets.by_id[first.asset.id] = replace(first.asset.mark_deleted(NOW), folder_id="folder_gone")
    result = run(world, command())
    assert result.asset.folder_id == photo_folder_ids(date(2026, 3, 1))[2]
