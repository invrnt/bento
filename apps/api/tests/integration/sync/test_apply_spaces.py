"""The applier, snapshot source and full-state publisher work per space: batches, clocks, tombstones and rows."""

from __future__ import annotations

import asyncio
import json
from collections.abc import AsyncIterator
from pathlib import Path
from typing import Any

import pytest
from sqlalchemy import select
from sqlalchemy.orm import Session, sessionmaker
from tests.integration.db.support import NOW, FixedClock, migrated_session_factory

from bento.adapters.db.engine import session_scope
from bento.adapters.db.models import (
    AlbumAssetModel,
    AlbumModel,
    AssetModel,
    AssetSourceModel,
    BlobRefModel,
    DeviceModel,
    FolderModel,
    SyncAppliedBatchModel,
    SyncFieldClockModel,
    SyncOutboxModel,
    SyncPurgedModel,
    SyncStateModel,
    ThumbnailModel,
    ThumbnailPackModel,
)
from bento.adapters.sync import SQLiteFullStatePublisher, SQLiteSnapshotSource, SQLiteSyncAdapters, SQLiteSyncApplier
from bento.adapters.sync.index_data import AssetIndexData
from bento.domain.spaces import PERSONAL_SPACE_ID
from bento.domain.sync import SyncEntity, SyncOperation, SyncOpKind
from bento.ports.sync import EntityState

SPACE = "spc_x"
LOCAL = "dev_local"
PEER = "dev_peer"
ISO = NOW.isoformat()

FOLDER_FIELDS = {"name": "Docs", "parent_id": None, "created_at": ISO, "deleted_at": None}
ALBUM_FIELDS = {"title": "Viaje", "created_at": ISO, "deleted_at": None}
ASSET_FIELDS = {
    "kind": "image",
    "mode": "photos",
    "folder_id": None,
    "filename": "a.jpg",
    "original_filename": "a.jpg",
    "mime_type": "image/jpeg",
    "size_bytes": 10,
    "sha256": "a" * 64,
    "favorite": False,
    "created_at": ISO,
    "deleted_at": None,
}
BLOB_FIELDS = {"kind": "original", "size_bytes": 10, "encryption_mode": "none", "format_version": 1}
PACK_FIELDS = {"entry_count": 0, "created_at": ISO}
DEVICE_FIELDS = {"name": "Teléfono", "platform": "android", "public_key": "cHVibGljLWtleQ", "added_at": ISO}


def hlc(ms: int, counter: int = 0, device: str = PEER) -> str:
    return f"{ms:016d}-{counter:06d}-{device}"


def op(
    entity: SyncEntity, entity_id: str, at: str, fields: dict[str, Any] | None = None, *, purge: bool = False
) -> SyncOperation:
    return SyncOperation(
        op_id=f"op-{entity.value}-{entity_id}-{at}",
        hlc=at,
        device_id=PEER,
        entity=entity,
        entity_id=entity_id,
        kind=SyncOpKind.PURGE if purge else SyncOpKind.UPSERT,
        fields={} if purge else dict(fields or {}),
    )


@pytest.fixture
def factory(tmp_path: Path) -> sessionmaker[Session]:
    session_factory = migrated_session_factory(tmp_path, session_hooks=False)
    with session_scope(session_factory) as session:
        session.add(
            SyncStateModel(key="capture", value=json.dumps({"vault_id": "vlt_t", "device_id": LOCAL}), updated_at=NOW)
        )
    return session_factory


def applier(factory: sessionmaker[Session], space_id: str = PERSONAL_SPACE_ID) -> SQLiteSyncApplier:
    return SQLiteSyncApplier(factory, space_id=space_id, now_ms=lambda: 1_000, now=lambda: NOW)


def apply(
    factory: sessionmaker[Session], *operations: SyncOperation, space_id: str = PERSONAL_SPACE_ID, batch: str = "b1"
) -> int:
    return asyncio.run(applier(factory, space_id).apply_batch(batch, 1, operations))


def clocks_of(factory: sessionmaker[Session], entity: SyncEntity, entity_id: str) -> set[tuple[str, str]]:
    with session_scope(factory) as session:
        return {
            (row.space_id, row.field)
            for row in session.scalars(
                select(SyncFieldClockModel).where(
                    SyncFieldClockModel.entity == entity.value, SyncFieldClockModel.entity_id == entity_id
                )
            )
        }


def test_batches_are_idempotent_per_space(factory: sessionmaker[Session]) -> None:
    assert apply(factory, op(SyncEntity.ASSET, "asset_p", hlc(10), ASSET_FIELDS)) > 0
    assert apply(factory, op(SyncEntity.ASSET, "asset_p", hlc(11), {"filename": "b.jpg"})) == 0

    assert apply(factory, op(SyncEntity.ASSET, "asset_x", hlc(12), ASSET_FIELDS), space_id=SPACE) > 0
    assert apply(factory, op(SyncEntity.ASSET, "asset_x", hlc(13), {"filename": "c.jpg"}), space_id=SPACE) == 0

    with session_scope(factory) as session:
        applied = {(row.space_id, row.batch_id) for row in session.scalars(select(SyncAppliedBatchModel))}
        assert applied == {(PERSONAL_SPACE_ID, "b1"), (SPACE, "b1")}
        personal = session.get(AssetModel, "asset_p")
        shared = session.get(AssetModel, "asset_x")
        assert personal is not None and (personal.filename, personal.space_id) == ("a.jpg", PERSONAL_SPACE_ID)
        assert shared is not None and (shared.filename, shared.space_id) == ("a.jpg", SPACE)


def test_rows_created_by_a_space_applier_belong_to_it_with_its_clocks(factory: sessionmaker[Session]) -> None:
    applied = apply(
        factory,
        op(SyncEntity.FOLDER, "folder_x", hlc(10), FOLDER_FIELDS),
        op(SyncEntity.ASSET, "asset_x", hlc(11), ASSET_FIELDS),
        op(SyncEntity.ALBUM, "album_x", hlc(12), ALBUM_FIELDS),
        op(SyncEntity.BLOB, "blob_x", hlc(13), {**BLOB_FIELDS, "asset_id": "asset_x"}),
        op(SyncEntity.THUMBNAIL_PACK, "pack_x", hlc(14), PACK_FIELDS),
        op(SyncEntity.ALBUM_ITEM, "album_x:asset_x", hlc(15), {"album_id": "album_x", "asset_id": "asset_x"}),
        space_id=SPACE,
    )

    assert applied > 0
    with session_scope(factory) as session:
        for model, row_id in (
            (FolderModel, "folder_x"),
            (AssetModel, "asset_x"),
            (AlbumModel, "album_x"),
            (BlobRefModel, "blob_x"),
            (ThumbnailPackModel, "pack_x"),
        ):
            row = session.get(model, row_id)
            assert row is not None and row.space_id == SPACE, model
        assert session.get(AlbumAssetModel, ("album_x", "asset_x")) is not None
        spaces = set(session.scalars(select(SyncFieldClockModel.space_id)))
    assert spaces == {SPACE}
    assert (SPACE, "filename") in clocks_of(factory, SyncEntity.ASSET, "asset_x")


def test_a_space_op_never_changes_a_row_of_another_space(factory: sessionmaker[Session]) -> None:
    apply(
        factory,
        op(SyncEntity.ASSET, "asset_p", hlc(10), ASSET_FIELDS),
        op(SyncEntity.FOLDER, "folder_p", hlc(10), FOLDER_FIELDS),
        op(SyncEntity.ALBUM, "album_p", hlc(10), ALBUM_FIELDS),
    )

    applied = apply(
        factory,
        op(SyncEntity.ASSET, "asset_p", hlc(20), {"filename": "pirata.jpg", "favorite": True}),
        op(SyncEntity.FOLDER, "folder_p", hlc(20), {"name": "Pirata"}),
        op(SyncEntity.THUMBNAIL, "thumb_x", hlc(20), {"asset_id": "asset_p", "blob_id": None}),
        op(SyncEntity.ALBUM_ITEM, "album_p:asset_p", hlc(20), {"album_id": "album_p", "asset_id": "asset_p"}),
        op(SyncEntity.ASSET_SOURCE, f"asset_p:{PEER}:camera:", hlc(20), {"added_at": ISO}),
        op(SyncEntity.ALBUM, "album_p", hlc(21), purge=True),
        space_id=SPACE,
    )

    assert applied == 0
    with session_scope(factory) as session:
        asset = session.get(AssetModel, "asset_p")
        assert asset is not None and (asset.filename, asset.favorite, asset.space_id) == (
            "a.jpg",
            False,
            PERSONAL_SPACE_ID,
        )
        folder = session.get(FolderModel, "folder_p")
        assert folder is not None and folder.name == "Docs"
        assert session.get(AlbumModel, "album_p") is not None
        assert session.get(ThumbnailModel, "thumb_x") is None
        assert session.get(AlbumAssetModel, ("album_p", "asset_p")) is None
        assert list(session.scalars(select(AssetSourceModel))) == []
        assert list(session.scalars(select(SyncPurgedModel))) == []
    assert all(space == PERSONAL_SPACE_ID for space, _ in clocks_of(factory, SyncEntity.ASSET, "asset_p"))


def test_a_space_purge_leaves_the_personal_row(factory: sessionmaker[Session]) -> None:
    apply(factory, op(SyncEntity.ASSET, "asset_p", hlc(10), ASSET_FIELDS))

    assert apply(factory, op(SyncEntity.ASSET, "asset_p", hlc(20), purge=True), space_id=SPACE) == 0

    with session_scope(factory) as session:
        assert session.get(AssetModel, "asset_p") is not None


def test_tombstones_are_per_space(factory: sessionmaker[Session]) -> None:
    apply(factory, op(SyncEntity.ASSET, "asset_x", hlc(10), ASSET_FIELDS), space_id=SPACE, batch="b1")
    apply(factory, op(SyncEntity.ASSET, "asset_x", hlc(11), purge=True), space_id=SPACE, batch="b2")
    apply(factory, op(SyncEntity.ALBUM, "album_p", hlc(12), purge=True), batch="b3")

    with session_scope(factory) as session:
        purged = {(row.space_id, row.entity, row.entity_id) for row in session.scalars(select(SyncPurgedModel))}
        assert session.get(AssetModel, "asset_x") is None
    assert purged == {(SPACE, "asset", "asset_x"), (PERSONAL_SPACE_ID, "album", "album_p")}
    # The personal space has no tombstone for asset_x: the same id is a new asset there.
    assert apply(factory, op(SyncEntity.ASSET, "asset_x", hlc(13), ASSET_FIELDS), batch="b4") > 0


def test_device_ops_apply_only_in_the_personal_space(factory: sessionmaker[Session]) -> None:
    assert apply(factory, op(SyncEntity.DEVICE, "dev_phone", hlc(10), DEVICE_FIELDS), space_id=SPACE) == 0
    with session_scope(factory) as session:
        assert session.get(DeviceModel, "dev_phone") is None

    assert apply(factory, op(SyncEntity.DEVICE, "dev_phone", hlc(11), DEVICE_FIELDS)) > 0
    with session_scope(factory) as session:
        assert session.get(DeviceModel, "dev_phone") is not None


def test_snapshot_states_are_ignored_for_devices_outside_personal(factory: sessionmaker[Session]) -> None:
    async def states() -> AsyncIterator[EntityState]:
        yield EntityState(SyncEntity.DEVICE, "dev_phone", DEVICE_FIELDS, {name: hlc(10) for name in DEVICE_FIELDS})
        yield EntityState(SyncEntity.ALBUM, "album_x", ALBUM_FIELDS, {name: hlc(10) for name in ALBUM_FIELDS})

    applied = asyncio.run(applier(factory, SPACE).apply_snapshot(states(), (("device", "dev_old", hlc(5)),)))

    assert applied > 0
    with session_scope(factory) as session:
        assert session.get(DeviceModel, "dev_phone") is None
        album = session.get(AlbumModel, "album_x")
        assert album is not None and album.space_id == SPACE
        assert list(session.scalars(select(SyncPurgedModel))) == []


def seed_space(session: Session, space_id: str, suffix: str) -> None:
    """Rows of one space as a device holds them after sync: a remote original makes the asset publishable."""
    asset_id, album_id = f"asset_{suffix}", f"album_{suffix}"
    session.add(FolderModel(id=f"folder_{suffix}", name="Docs", created_at=NOW, updated_at=NOW, space_id=space_id))
    session.add(
        AssetModel(
            id=asset_id,
            kind="image",
            mode="photos",
            filename="a.jpg",
            original_filename="a.jpg",
            mime_type="image/jpeg",
            size_bytes=10,
            sha256="a" * 64,
            processing_state="indexed",
            favorite=False,
            created_at=NOW,
            updated_at=NOW,
            space_id=space_id,
        )
    )
    session.add(AlbumModel(id=album_id, title="Viaje", created_at=NOW, updated_at=NOW, space_id=space_id))
    session.flush()
    session.add(
        BlobRefModel(
            id=f"blob_{suffix}",
            asset_id=asset_id,
            backend="telegram",
            kind="original",
            object_key=f"vault/blob_{suffix}",
            size_bytes=10,
            encryption_mode="none",
            format_version=1,
            created_at=NOW,
            space_id=space_id,
        )
    )
    session.flush()
    session.add(ThumbnailModel(id=f"thumb_{suffix}", asset_id=asset_id, blob_ref_id=f"blob_{suffix}", created_at=NOW))
    session.add(
        ThumbnailPackModel(id=f"pack_{suffix}", blob_ref_id=f"blob_{suffix}", created_at=NOW, space_id=space_id)
    )
    session.add(AlbumAssetModel(album_id=album_id, asset_id=asset_id, created_at=NOW))
    session.add(AssetSourceModel(asset_id=asset_id, device_id=PEER, kind="camera", label="", added_at=NOW))
    session.add(
        SyncFieldClockModel(space_id=space_id, entity="asset", entity_id=asset_id, field="filename", hlc=hlc(10))
    )
    session.add(
        SyncPurgedModel(space_id=space_id, entity="asset", entity_id=f"gone_{suffix}", hlc=hlc(9), purged_at=NOW)
    )


@pytest.fixture
def seeded(factory: sessionmaker[Session]) -> sessionmaker[Session]:
    with session_scope(factory) as session:
        seed_space(session, PERSONAL_SPACE_ID, "p")
        seed_space(session, SPACE, "x")
        session.add(
            DeviceModel(id="dev_phone", name="Teléfono", platform="android", public_key="cHVibGljLWtleQ", added_at=NOW)
        )
    return factory


def snapshot(factory: sessionmaker[Session], space_id: str) -> tuple[list[EntityState], tuple[Any, ...]]:
    source = SQLiteSnapshotSource(factory, index=AssetIndexData(factory, FixedClock()), space_id=space_id)

    async def collect() -> tuple[list[EntityState], tuple[Any, ...]]:
        return [state async for state in source.iter_states()], await source.purged()

    return asyncio.run(collect())


def expected(suffix: str) -> set[tuple[str, str]]:
    return {
        ("folder", f"folder_{suffix}"),
        ("album", f"album_{suffix}"),
        ("asset", f"asset_{suffix}"),
        ("blob", f"blob_{suffix}"),
        ("thumbnail", f"thumb_{suffix}"),
        ("thumbnail_pack", f"pack_{suffix}"),
        ("album_item", f"album_{suffix}:asset_{suffix}"),
        ("asset_source", f"asset_{suffix}:{PEER}:camera:"),
    }


def test_snapshot_source_reads_only_its_space(seeded: sessionmaker[Session]) -> None:
    personal_states, personal_purged = snapshot(seeded, PERSONAL_SPACE_ID)
    shared_states, shared_purged = snapshot(seeded, SPACE)

    assert {(state.entity.value, state.entity_id) for state in personal_states} == expected("p") | {
        ("device", "dev_phone")
    }
    assert {(state.entity.value, state.entity_id) for state in shared_states} == expected("x")
    assert personal_purged == (("asset", "gone_p", hlc(9)),)
    assert shared_purged == (("asset", "gone_x", hlc(9)),)
    shared_asset = next(state for state in shared_states if state.entity == SyncEntity.ASSET)
    assert shared_asset.clocks == {"filename": hlc(10)}


def test_full_state_publisher_writes_only_its_space_to_its_outbox(seeded: sessionmaker[Session]) -> None:
    publisher = SQLiteFullStatePublisher(
        seeded, index=AssetIndexData(seeded, FixedClock()), space_id=SPACE, now_ms=lambda: 1_000, now=lambda: NOW
    )

    count = asyncio.run(publisher.publish_full_state())

    with session_scope(seeded) as session:
        rows = list(session.scalars(select(SyncOutboxModel)))
        published = {(row.entity, row.entity_id) for row in rows}
        clock_spaces = set(
            session.scalars(select(SyncFieldClockModel.space_id).where(SyncFieldClockModel.entity_id == "blob_x"))
        )
    assert count == len(rows)
    assert {row.space_id for row in rows} == {SPACE}
    assert published == expected("x")
    assert clock_spaces == {SPACE}


def test_adapter_bundle_is_built_for_one_space(factory: sessionmaker[Session]) -> None:
    adapters = SQLiteSyncAdapters.create(factory, FixedClock(), space_id=SPACE)

    assert adapters.space_id == SPACE
    assert adapters.state.space_id == SPACE
    assert adapters.applier.space_id == SPACE
    assert adapters.snapshots.space_id == SPACE
    assert adapters.publisher.space_id == SPACE
    assert SQLiteSyncAdapters.create(factory, FixedClock()).applier.space_id == PERSONAL_SPACE_ID
