from __future__ import annotations

import asyncio
from dataclasses import replace
from datetime import UTC, datetime, timedelta
from pathlib import Path

from bento.adapters.repositories import SQLiteAssetRepository
from bento.adapters.repositories.asset_sources import SqlAssetSourceRepository
from bento.adapters.repositories.mappers import asset_from_model, asset_to_model
from bento.adapters.sync.mapping import ASSET, ASSET_SOURCE, entity_key, from_wire, split_composite_key
from bento.domain.asset_sources import AssetSource, AssetSourceKind
from bento.domain.assets import AssetKind, AssetMode, MediaSubtype
from bento.domain.media_buckets import BucketKind
from bento.domain.photo_layout import Placement
from bento.domain.photo_time import CaptureSource, CaptureTime
from bento.infrastructure.db.models import AssetSourceModel

from tests.integration.db.support import NOW, make_asset, migrated_session_factory


def _source(asset_id: str = "asset_1", **changes: object) -> AssetSource:
    values: dict[str, object] = {
        "asset_id": asset_id,
        "device_id": "dev_phone",
        "kind": AssetSourceKind.PHONE_FOLDER,
        "label": "Cámara",
        "bucket_kind": BucketKind.CAMERA,
        "added_at": NOW,
    }
    values.update(changes)
    return AssetSource(**values)  # type: ignore[arg-type]


def test_add_is_idempotent_and_copy_carries_every_row(tmp_path: Path) -> None:
    async def scenario() -> None:
        factory = migrated_session_factory(tmp_path)
        assets = SQLiteAssetRepository(factory)
        for asset_id, sha in (("asset_1", "a"), ("asset_2", "b")):
            await assets.add(make_asset(asset_id, sha256=sha * 64, kind=AssetKind.IMAGE, mode=AssetMode.PHOTOS))
        sources = SqlAssetSourceRepository(factory)

        await sources.add(_source(bucket_kind=None))
        await sources.add(_source(added_at=NOW + timedelta(hours=1)))  # same key: kept, bucket kind filled
        await sources.add(_source(kind=AssetSourceKind.UPLOAD, label=None, bucket_kind=None, device_id="dev_pc"))

        stored = await sources.for_asset("asset_1")
        assert len(stored) == 2
        phone = next(item for item in stored if item.kind is AssetSourceKind.PHONE_FOLDER)
        assert phone.added_at == NOW and phone.bucket_kind is BucketKind.CAMERA and phone.label == "Cámara"
        upload = next(item for item in stored if item.kind is AssetSourceKind.UPLOAD)
        assert upload.label is None and upload.device_id == "dev_pc"

        await sources.copy("asset_1", "asset_2")
        await sources.copy("asset_1", "asset_2")
        copied = await sources.for_asset("asset_2")
        assert {(item.device_id, item.kind, item.label) for item in copied} == {
            ("dev_phone", AssetSourceKind.PHONE_FOLDER, "Cámara"),
            ("dev_pc", AssetSourceKind.UPLOAD, None),
        }
        assert await sources.for_asset("missing") == ()

    asyncio.run(scenario())


def test_asset_mapper_round_trips_the_new_fields() -> None:
    capture = CaptureTime(
        taken_at=datetime(2026, 11, 29, 2, 30, tzinfo=UTC),
        offset_min=-300,
        taken_local="2026-11-28T21:30:00.000000",
        source=CaptureSource.EXIF_GPS,
    )
    asset = make_asset(kind=AssetKind.IMAGE, mode=AssetMode.PHOTOS).edit_capture(capture, NOW)
    asset = asset.rotate(90, NOW).move_to("folder_1", NOW)
    asset = replace(
        asset,
        replaced_by="asset_9",
        metadata=replace(
            asset.metadata,
            width=4000,
            height=3000,
            duration_ms=1500,
            gps_lat=4.6,
            gps_lon=-74.08,
            camera_make="Google",
            camera_model="Pixel 9",
            media_subtype=MediaSubtype.MOTION_PHOTO,
            motion_video_bytes=123456,
            thumbhash="1QcSHQRnh493V4dIh4eXh1h4kJUI",
        ),
    )
    assert asset_from_model(asset_to_model(asset)) == asset
    assert asset.placement is Placement.MANUAL


def test_unknown_synced_enum_values_read_as_absent() -> None:
    model = asset_to_model(make_asset(kind=AssetKind.IMAGE, mode=AssetMode.PHOTOS))
    model.media_subtype = "hologram"
    model.taken_source = "future"
    model.placement = "weird"
    restored = asset_from_model(model)
    assert restored.metadata.media_subtype is None
    assert restored.metadata.taken_source is None
    assert restored.placement is Placement.AUTO


def test_sync_mapping_keys_and_wire_values() -> None:
    row = AssetSourceModel(asset_id="asset_1", device_id="dev_1", kind="phone_folder", label="a:b", added_at=NOW)
    key = entity_key(ASSET_SOURCE, row)
    assert key == "asset_1:dev_1:phone_folder:a:b"
    assert split_composite_key(ASSET_SOURCE, key) == ("asset_1", "dev_1", "phone_folder", "a:b")
    assert split_composite_key(ASSET_SOURCE, "asset_1:dev_1:upload:") == ("asset_1", "dev_1", "upload", "")
    assert from_wire(ASSET, "gps_lat", 4) == 4.0
    assert from_wire(ASSET, "rotation", 90) == 90
    assert from_wire(ASSET, "duration_ms", None) is None
    assert set(ASSET.columns) >= {"taken_local", "placement", "rotation", "replaced_by", "thumbhash"}
