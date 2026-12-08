"""`SQLiteSyncApplier` merge edge cases on a temporary SQLite database: in-batch HLC order, purges inside a batch,
tombstones for unknown entities, per-field snapshot merges, malformed values and keys, asset-scoped ops after a
purge, and the device-local `last_seen_at`."""

from __future__ import annotations

import asyncio
import json
from collections.abc import AsyncIterator
from datetime import datetime, timedelta
from pathlib import Path
from typing import Any

import pytest
from sqlalchemy import select
from sqlalchemy.orm import Session, sessionmaker
from tests.integration.db.support import NOW, migrated_session_factory

from bento.adapters.db.engine import session_scope
from bento.adapters.db.models import (
    AlbumAssetModel,
    AssetModel,
    AssetSourceModel,
    FolderModel,
    SyncFieldClockModel,
    SyncPurgedModel,
    SyncStateModel,
    ThumbnailModel,
)
from bento.adapters.repositories.devices import SQLiteDeviceRepository
from bento.adapters.sync import SQLiteSyncApplier, install_change_capture
from bento.domain.devices import Device, DevicePlatform
from bento.domain.sync import SyncEntity, SyncOperation, SyncOpKind
from bento.ports.sync import EntityState

LOCAL = "dev_local"
PEER = "dev_peer"
ISO = NOW.isoformat()
NOW_MS = 1_000

FOLDER_FIELDS = {"name": "Docs", "parent_id": None, "created_at": ISO, "deleted_at": None}
ASSET_FIELDS = {
    "kind": "image",
    "mode": "photos",
    "folder_id": None,
    "filename": "a.jpg",
    "original_filename": "a.jpg",
    "mime_type": "image/jpeg",
    "size_bytes": 10,
    "sha256": "a" * 64,
    "taken_at": None,
    "exif": {"camera": "x"},
    "favorite": False,
    "created_at": ISO,
    "deleted_at": None,
}


def hlc(ms: int, counter: int = 0, device: str = PEER) -> str:
    return f"{ms:016d}-{counter:06d}-{device}"


def op(
    entity: SyncEntity, entity_id: str, at: str, fields: dict[str, Any] | None = None, *, purge: bool = False
) -> SyncOperation:
    return SyncOperation(
        op_id=f"op-{entity.value}-{entity_id}-{at}",
        hlc=at,
        device_id=at.rsplit("-", 1)[-1],
        entity=entity,
        entity_id=entity_id,
        kind=SyncOpKind.PURGE if purge else SyncOpKind.UPSERT,
        fields={} if purge else dict(fields or {}),
    )


@pytest.fixture
def factory(tmp_path: Path) -> sessionmaker[Session]:
    session_factory = migrated_session_factory(tmp_path)
    install_change_capture(session_factory, now_ms=lambda: NOW_MS, now=lambda: NOW)
    with session_scope(session_factory) as session:
        session.add(
            SyncStateModel(key="capture", value=json.dumps({"vault_id": "vlt_t", "device_id": LOCAL}), updated_at=NOW)
        )
    return session_factory


def applier(factory: sessionmaker[Session]) -> SQLiteSyncApplier:
    return SQLiteSyncApplier(factory, now_ms=lambda: NOW_MS, now=lambda: NOW)


def apply(
    factory: sessionmaker[Session],
    *operations: SyncOperation,
    batch: str | None = None,
    sender: str | None = None,
    sent_at: datetime | None = None,
) -> int:
    batch_id = batch or f"batch-{operations[0].op_id}"
    return asyncio.run(applier(factory).apply_batch(batch_id, 1, operations, sender=sender, sent_at=sent_at))


def apply_snapshot(
    factory: sessionmaker[Session], *states: EntityState, purged: tuple[tuple[str, str, str], ...] = ()
) -> int:
    async def stream() -> AsyncIterator[EntityState]:
        for state in states:
            yield state

    return asyncio.run(applier(factory).apply_snapshot(stream(), purged, source=PEER))


def clock_of(factory: sessionmaker[Session], entity: SyncEntity, entity_id: str, field: str) -> str | None:
    with session_scope(factory) as session:
        row = session.get(SyncFieldClockModel, ("personal", entity.value, entity_id, field))
        return row.hlc if row is not None else None


def folder(factory: sessionmaker[Session], folder_id: str) -> tuple[str, datetime | None, datetime | None] | None:
    with session_scope(factory) as session:
        row = session.get(FolderModel, folder_id)
        return None if row is None else (row.name, row.created_at, row.deleted_at)


def naive(value: datetime | None) -> datetime | None:
    return None if value is None else value.replace(tzinfo=None)


def test_ops_of_one_batch_apply_in_clock_order_whatever_order_they_arrive_in(
    factory: sessionmaker[Session],
) -> None:
    apply(
        factory,
        op(SyncEntity.FOLDER, "folder_1", hlc(30), {"name": "C"}),
        op(SyncEntity.FOLDER, "folder_1", hlc(10), FOLDER_FIELDS),
        op(SyncEntity.FOLDER, "folder_1", hlc(20), {"name": "B"}),
    )
    row = folder(factory, "folder_1")
    assert row is not None and row[0] == "C"
    assert clock_of(factory, SyncEntity.FOLDER, "folder_1", "name") == hlc(30)
    assert clock_of(factory, SyncEntity.FOLDER, "folder_1", "created_at") == hlc(10)


def test_a_purge_inside_a_batch_undoes_older_upserts_and_ignores_newer_ones(factory: sessionmaker[Session]) -> None:
    apply(
        factory,
        op(SyncEntity.ASSET, "asset_1", hlc(30), {"filename": "zombie.jpg"}),
        op(SyncEntity.ASSET, "asset_1", hlc(20), purge=True),
        op(SyncEntity.ASSET, "asset_1", hlc(10), ASSET_FIELDS),
    )
    with session_scope(factory) as session:
        assert session.get(AssetModel, "asset_1") is None
        tombstone = session.get(SyncPurgedModel, ("personal", "asset", "asset_1"))
        assert tombstone is not None and tombstone.hlc == hlc(20)


@pytest.mark.xfail(
    strict=True,
    reason="Apply sessions do not autoflush: field clocks set by an upsert earlier in the same batch are still "
    "pending when `purge` bulk-deletes the entity's clocks, so the following flush inserts them and orphan clock "
    "rows outlive the purged entity (harmless while the tombstone blocks every later op, but they leak).",
)
def test_a_purge_inside_a_batch_leaves_no_field_clocks(factory: sessionmaker[Session]) -> None:
    apply(
        factory,
        op(SyncEntity.ASSET, "asset_1", hlc(10), ASSET_FIELDS),
        op(SyncEntity.ASSET, "asset_1", hlc(20), purge=True),
    )
    with session_scope(factory) as session:
        clocks = session.scalars(select(SyncFieldClockModel).where(SyncFieldClockModel.entity_id == "asset_1"))
        assert list(clocks) == []


def test_a_purge_of_an_entity_never_seen_here_is_a_tombstone_for_ops_and_snapshots(
    factory: sessionmaker[Session],
) -> None:
    assert apply(factory, op(SyncEntity.FOLDER, "folder_x", hlc(5), purge=True)) == 1
    assert apply(factory, op(SyncEntity.FOLDER, "folder_x", hlc(50), FOLDER_FIELDS)) == 0
    clocks = {name: hlc(60) for name in FOLDER_FIELDS}
    assert apply_snapshot(factory, EntityState(SyncEntity.FOLDER, "folder_x", dict(FOLDER_FIELDS), clocks)) == 0
    assert folder(factory, "folder_x") is None


def test_snapshot_tombstones_apply_before_states_and_are_terminal(factory: sessionmaker[Session]) -> None:
    apply(factory, op(SyncEntity.FOLDER, "folder_1", hlc(10), FOLDER_FIELDS))
    clocks = {name: hlc(40) for name in FOLDER_FIELDS}
    applied = apply_snapshot(
        factory,
        EntityState(SyncEntity.FOLDER, "folder_1", {**FOLDER_FIELDS, "name": "Revived"}, clocks),
        purged=(("folder", "folder_1", hlc(20)),),
    )
    assert applied == 0
    assert folder(factory, "folder_1") is None


def test_snapshot_states_merge_field_by_field_and_unclocked_fields_only_fill_fresh_rows(
    factory: sessionmaker[Session],
) -> None:
    apply(factory, op(SyncEntity.FOLDER, "folder_1", hlc(20), FOLDER_FIELDS))
    later = (NOW + timedelta(days=1)).isoformat()
    apply_snapshot(
        factory,
        EntityState(
            SyncEntity.FOLDER,
            "folder_1",
            {"name": "Old", "deleted_at": ISO, "created_at": later},
            {"name": hlc(10), "deleted_at": hlc(30)},
        ),
        EntityState(SyncEntity.FOLDER, "folder_2", {"name": "Fresh", "created_at": ISO}, {}),
    )

    existing = folder(factory, "folder_1")
    assert existing is not None
    name, created_at, deleted_at = existing
    assert name == "Docs"  # the snapshot's clock is older
    assert deleted_at is not None  # newer clock wins
    assert naive(created_at) == naive(NOW)  # no clock, existing row: kept
    assert clock_of(factory, SyncEntity.FOLDER, "folder_1", "deleted_at") == hlc(30)
    assert clock_of(factory, SyncEntity.FOLDER, "folder_1", "name") == hlc(20)

    fresh = folder(factory, "folder_2")
    assert fresh is not None and fresh[0] == "Fresh"
    # Values without clocks carry no clock, so any genuine op overrides them.
    assert clock_of(factory, SyncEntity.FOLDER, "folder_2", "name") is None
    apply(factory, op(SyncEntity.FOLDER, "folder_2", hlc(1), {"name": "Renamed"}))
    assert folder(factory, "folder_2")[0] == "Renamed"  # type: ignore[index]


def test_malformed_values_are_skipped_field_by_field_without_a_clock(factory: sessionmaker[Session]) -> None:
    written = apply(factory, op(SyncEntity.FOLDER, "folder_1", hlc(10), {"name": "Ok", "created_at": "not a date"}))
    assert written == 1
    row = folder(factory, "folder_1")
    assert row is not None and row[0] == "Ok"
    assert clock_of(factory, SyncEntity.FOLDER, "folder_1", "created_at") is None

    apply(factory, op(SyncEntity.ASSET, "asset_1", hlc(10), ASSET_FIELDS))
    assert apply(factory, op(SyncEntity.ASSET, "asset_1", hlc(20), {"favorite": "yes", "filename": "b.jpg"})) == 1
    with session_scope(factory) as session:
        asset = session.get(AssetModel, "asset_1")
        assert asset is not None and (asset.favorite, asset.filename) == (False, "b.jpg")
    assert clock_of(factory, SyncEntity.ASSET, "asset_1", "favorite") == hlc(10)

    # A required field set to null is never written (the row keeps its value and its clock).
    assert apply(factory, op(SyncEntity.FOLDER, "folder_1", hlc(30), {"name": None})) == 0
    assert folder(factory, "folder_1")[0] == "Ok"  # type: ignore[index]


@pytest.mark.parametrize(
    ("entity", "key", "fields"),
    [
        (SyncEntity.ALBUM_ITEM, "no-separator", {"album_id": "album_1", "asset_id": "asset_1", "removed": False}),
        (SyncEntity.ALBUM_ITEM, "album_1:", {"removed": False}),
        (SyncEntity.ASSET_SOURCE, "asset_1", {"bucket_kind": "camera"}),
    ],
)
def test_ops_with_malformed_composite_keys_write_nothing(
    factory: sessionmaker[Session], entity: SyncEntity, key: str, fields: dict[str, Any]
) -> None:
    assert apply(factory, op(entity, key, hlc(10), fields)) == 0
    with session_scope(factory) as session:
        assert list(session.scalars(select(AlbumAssetModel))) == []
        assert list(session.scalars(select(AssetSourceModel))) == []
        assert list(session.scalars(select(SyncFieldClockModel).where(SyncFieldClockModel.entity_id == key))) == []


def test_asset_scoped_ops_for_a_purged_asset_create_no_rows(factory: sessionmaker[Session]) -> None:
    apply(factory, op(SyncEntity.ASSET, "asset_1", hlc(10), ASSET_FIELDS))
    apply(factory, op(SyncEntity.ASSET, "asset_1", hlc(20), purge=True))
    apply(
        factory,
        op(SyncEntity.THUMBNAIL, "thumb_1", hlc(30), {"asset_id": "asset_1", "blob_id": "blob_t", "width": 1}),
        op(
            SyncEntity.ALBUM_ITEM,
            "album_1:asset_1",
            hlc(31),
            {"album_id": "album_1", "asset_id": "asset_1", "created_at": ISO, "removed": False},
        ),
    )
    with session_scope(factory) as session:
        assert session.get(ThumbnailModel, "thumb_1") is None
        assert list(session.scalars(select(AlbumAssetModel))) == []


def test_last_seen_at_is_local_moves_only_forward_and_ignores_unknown_senders(factory: sessionmaker[Session]) -> None:
    devices = SQLiteDeviceRepository(factory)
    asyncio.run(
        devices.save(Device(id=PEER, name="Phone", platform=DevicePlatform.ANDROID, public_key="a2V5", added_at=NOW))
    )
    later = NOW + timedelta(hours=2)
    apply(factory, op(SyncEntity.FOLDER, "folder_1", hlc(10), FOLDER_FIELDS), sender=PEER, sent_at=later)
    apply(factory, op(SyncEntity.FOLDER, "folder_2", hlc(11), FOLDER_FIELDS), sender=PEER, sent_at=NOW)
    apply(factory, op(SyncEntity.FOLDER, "folder_3", hlc(12), FOLDER_FIELDS), sender="dev_unknown", sent_at=later)

    peer = asyncio.run(devices.get(PEER))
    assert peer is not None and naive(peer.last_seen_at) == naive(later)
    assert asyncio.run(devices.get("dev_unknown")) is None
    with session_scope(factory) as session:
        device_clocks = session.scalars(select(SyncFieldClockModel).where(SyncFieldClockModel.entity == "device"))
        assert "last_seen_at" not in {clock.field for clock in device_clocks}
