"""Asset sources replicate like album items: held until their asset is remote, removed with the asset."""

from __future__ import annotations

import asyncio
from pathlib import Path
from typing import Any

import pytest
from sqlalchemy import select
from sqlalchemy.orm import Session, sessionmaker
from tests.integration.sync.support import SyncClock, SyncDevice, create_vault, join_vault, make_cloud_device

from bento.adapters.repositories.asset_sources import SqlAssetSourceRepository
from bento.domain.asset_sources import AssetSource, AssetSourceKind
from bento.domain.media_buckets import BucketKind
from bento.infrastructure.db.engine import session_scope
from bento.infrastructure.db.models import AssetModel, AssetSourceModel, SyncPurgedModel


@pytest.fixture
def pair(tmp_path: Path) -> tuple[SyncDevice, SyncDevice]:
    clock = SyncClock()
    cloud = tmp_path / "cloud"
    first = make_cloud_device(tmp_path, cloud, "phone", clock)
    second = make_cloud_device(tmp_path, cloud, "laptop", clock)

    async def setup() -> None:
        await create_vault(first)
        await join_vault(second, first)
        await first.sync()
        await second.sync()

    asyncio.run(setup())
    return first, second


async def exchange(*devices: SyncDevice) -> None:
    for device in devices:
        await device.push()
    for device in devices:
        await device.pull()


def sources(factory: sessionmaker[Session]) -> list[tuple[Any, ...]]:
    with session_scope(factory) as session:
        return sorted(
            (row.asset_id, row.device_id, row.kind, row.label, row.bucket_kind, row.added_at.isoformat()[:19])
            for row in session.scalars(select(AssetSourceModel))
        )


def test_asset_sources_follow_their_asset_and_disappear_with_its_purge(pair: tuple[SyncDevice, SyncDevice]) -> None:
    first, second = pair
    repository = SqlAssetSourceRepository(first.factory)

    async def scenario() -> None:
        await first.add_asset("asset_photo", filename="foto.jpg", remote=False)
        await first.store_local_original("asset_photo")
        now = first.clock.now()
        await repository.add(
            AssetSource("asset_photo", first.device_id, AssetSourceKind.PHONE_FOLDER, "Cámara", BucketKind.CAMERA, now)
        )
        await repository.add(AssetSource("asset_photo", first.device_id, AssetSourceKind.UPLOAD, None, None, now))
        await repository.add(
            AssetSource("asset_photo", first.device_id, AssetSourceKind.FOLDER_BACKUP, "C:/Fotos", None, now)
        )
        await exchange(first, second)
        assert sources(second.factory) == []  # held with their asset until the original is remote

        first.clock.advance()
        await first.store_remote_original("asset_photo")
        await exchange(first, second)
        assert sources(second.factory) == sources(first.factory)
        assert [(row[2], row[3]) for row in sources(second.factory)] == [
            ("folder_backup", "C:/Fotos"),
            ("phone_folder", "Cámara"),
            ("upload", ""),
        ]
        assert (await first.adapters.outbox.backlog()).count == 0

        # A late source from the other device converges back.
        first.clock.advance()
        await SqlAssetSourceRepository(second.factory).add(
            AssetSource("asset_photo", second.device_id, AssetSourceKind.SHARE, None, None, first.clock.now())
        )
        await exchange(second, first)
        assert len(sources(first.factory)) == 4
        assert sources(first.factory) == sources(second.factory)

        first.clock.advance()
        first.purge(AssetModel, "asset_photo")
        await exchange(first, second)
        for device in (first, second):
            assert sources(device.factory) == []
            with session_scope(device.factory) as session:
                assert session.get(SyncPurgedModel, ("asset", "asset_photo")) is not None

    asyncio.run(scenario())


def test_snapshot_bootstrap_carries_asset_sources(tmp_path: Path) -> None:
    clock = SyncClock()
    cloud = tmp_path / "cloud"
    first = make_cloud_device(tmp_path, cloud, "phone", clock)
    second = make_cloud_device(tmp_path, cloud, "laptop", clock)

    async def scenario() -> None:
        await create_vault(first)
        await first.sync()
        await first.add_asset("asset_a")
        await first.add_asset("asset_b")
        repository = SqlAssetSourceRepository(first.factory)
        for asset_id in ("asset_a", "asset_b"):
            await repository.add(
                AssetSource(
                    asset_id, first.device_id, AssetSourceKind.PHONE_FOLDER, "WhatsApp Images", None, clock.now()
                )
            )
        await first.sync()
        context = await first.context()
        assert await first.engine.maybe_snapshot(context, force=True)

        await join_vault(second, first)
        await second.sync()
        assert len(sources(second.factory)) == 2
        assert sources(second.factory) == sources(first.factory)

    asyncio.run(scenario())
