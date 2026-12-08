"""Change capture routes every op to its row's space and drops spaces this device does not capture (Stage 32)."""

from __future__ import annotations

import json
from pathlib import Path

import pytest
from sqlalchemy import delete, select, update
from sqlalchemy.orm import Session, sessionmaker
from tests.integration.db.support import NOW, migrated_session_factory

from bento.adapters.db.engine import session_scope
from bento.adapters.db.models import (
    AlbumAssetModel,
    AlbumModel,
    AssetModel,
    BlobRefModel,
    DeviceModel,
    FolderModel,
    SyncFieldClockModel,
    SyncOutboxModel,
    SyncPurgedModel,
    SyncStateModel,
    ThumbnailModel,
)
from bento.adapters.sync import install_change_capture
from bento.domain.spaces import PERSONAL_SPACE_ID

DEVICE = "dev_spaces"
OTHER = "spc_x"


@pytest.fixture
def factory(tmp_path: Path) -> sessionmaker[Session]:
    session_factory = migrated_session_factory(tmp_path, session_hooks=False)
    ticks = iter(range(1_000, 10_000_000, 10))
    install_change_capture(session_factory, now_ms=lambda: next(ticks), now=lambda: NOW)
    with session_scope(session_factory) as session:
        session.add(
            SyncStateModel(key="capture", value=json.dumps({"vault_id": "vlt_s", "device_id": DEVICE}), updated_at=NOW)
        )
    return session_factory


def outbox(factory: sessionmaker[Session]) -> list[tuple[str, str, str, str]]:
    with session_scope(factory) as session:
        rows = session.scalars(select(SyncOutboxModel).order_by(SyncOutboxModel.seq))
        return [(row.space_id, row.entity, row.entity_id, row.kind) for row in rows]


def clock_owners(factory: sessionmaker[Session]) -> set[tuple[str, str, str]]:
    with session_scope(factory) as session:
        return {(row.space_id, row.entity, row.entity_id) for row in session.scalars(select(SyncFieldClockModel))}


def clear(factory: sessionmaker[Session]) -> None:
    with session_scope(factory) as session:
        session.execute(delete(SyncOutboxModel))


def folder(folder_id: str, space_id: str | None = None) -> FolderModel:
    row = FolderModel(id=folder_id, name=folder_id, created_at=NOW, updated_at=NOW)
    if space_id is not None:
        row.space_id = space_id
    return row


def asset(asset_id: str, space_id: str | None = None) -> AssetModel:
    row = AssetModel(
        id=asset_id,
        kind="image",
        mode="photos",
        filename=f"{asset_id}.jpg",
        original_filename=f"{asset_id}.jpg",
        mime_type="image/jpeg",
        size_bytes=10,
        sha256="a" * 64,
        processing_state="indexed",
        created_at=NOW,
        updated_at=NOW,
    )
    if space_id is not None:
        row.space_id = space_id
    return row


def album(album_id: str, space_id: str | None = None) -> AlbumModel:
    row = AlbumModel(id=album_id, title=album_id, created_at=NOW, updated_at=NOW)
    if space_id is not None:
        row.space_id = space_id
    return row


def remote_blob(blob_id: str, asset_id: str, space_id: str | None = None) -> BlobRefModel:
    row = BlobRefModel(
        id=blob_id,
        asset_id=asset_id,
        backend="telegram",
        kind="thumbnail",
        object_key=f"vault/{blob_id}",
        size_bytes=9,
        created_at=NOW,
    )
    if space_id is not None:
        row.space_id = space_id
    return row


def test_personal_rows_go_to_the_personal_outbox_and_clocks(factory: sessionmaker[Session]) -> None:
    with session_scope(factory) as session:
        session.add_all([folder("folder_p"), asset("asset_p"), album("album_p")])
    with session_scope(factory) as session:
        session.add(AlbumAssetModel(album_id="album_p", asset_id="asset_p", created_at=NOW))
        session.add(DeviceModel(id="dev_other", name="Phone", platform="android", public_key="k" * 43, added_at=NOW))

    recorded = outbox(factory)
    assert [entry[1:] for entry in recorded] == [
        ("folder", "folder_p", "upsert"),
        ("album", "album_p", "upsert"),
        ("asset", "asset_p", "upsert"),
        ("album_item", "album_p:asset_p", "upsert"),
        ("device", "dev_other", "upsert"),
    ]
    assert {entry[0] for entry in recorded} == {PERSONAL_SPACE_ID}
    owners = clock_owners(factory)
    assert owners and {owner[0] for owner in owners} == {PERSONAL_SPACE_ID}


def test_rows_of_another_space_produce_no_ops_or_clocks(factory: sessionmaker[Session]) -> None:
    with session_scope(factory) as session:
        session.add_all([folder("folder_x", OTHER), asset("asset_x", OTHER), album("album_x", OTHER)])
    with session_scope(factory) as session:
        session.get_one(FolderModel, "folder_x").name = "Renamed"
        session.get_one(AssetModel, "asset_x").favorite = True
    with session_scope(factory) as session:
        session.delete(session.get_one(AlbumModel, "album_x"))

    assert outbox(factory) == []
    assert clock_owners(factory) == set()
    with session_scope(factory) as session:
        assert list(session.scalars(select(SyncPurgedModel))) == []
        assert session.get(SyncStateModel, "last_hlc") is None


def test_album_items_follow_their_albums_space(factory: sessionmaker[Session]) -> None:
    with session_scope(factory) as session:
        session.add_all([asset("asset_1"), album("album_p"), album("album_x", OTHER)])
    clear(factory)
    with session_scope(factory) as session:
        session.add(AlbumAssetModel(album_id="album_p", asset_id="asset_1", created_at=NOW))
        session.add(AlbumAssetModel(album_id="album_x", asset_id="asset_1", created_at=NOW))
    assert outbox(factory) == [(PERSONAL_SPACE_ID, "album_item", "album_p:asset_1", "upsert")]

    clear(factory)
    with session_scope(factory) as session:
        session.delete(session.get_one(AlbumAssetModel, ("album_p", "asset_1")))
        session.delete(session.get_one(AlbumAssetModel, ("album_x", "asset_1")))
    assert outbox(factory) == [(PERSONAL_SPACE_ID, "album_item", "album_p:asset_1", "upsert")]

    with session_scope(factory) as session:
        session.add(AlbumAssetModel(album_id="album_p", asset_id="asset_1", created_at=NOW))
        session.add(AlbumAssetModel(album_id="album_x", asset_id="asset_1", created_at=NOW))
    clear(factory)
    with session_scope(factory) as session:
        session.execute(delete(AlbumAssetModel).where(AlbumAssetModel.asset_id == "asset_1"))
    assert outbox(factory) == [(PERSONAL_SPACE_ID, "album_item", "album_p:asset_1", "upsert")]


def test_bulk_updates_and_deletes_keep_the_rows_space(factory: sessionmaker[Session]) -> None:
    with session_scope(factory) as session:
        session.add_all([asset("asset_p"), asset("asset_x", OTHER)])
    clear(factory)
    ids = ["asset_p", "asset_x"]
    with session_scope(factory) as session:
        session.execute(update(AssetModel).where(AssetModel.id.in_(ids)).values(favorite=True))
    assert outbox(factory) == [(PERSONAL_SPACE_ID, "asset", "asset_p", "upsert")]

    clear(factory)
    with session_scope(factory) as session:
        session.execute(delete(AssetModel).where(AssetModel.id.in_(ids)))
    assert outbox(factory) == [(PERSONAL_SPACE_ID, "asset", "asset_p", "purge")]
    with session_scope(factory) as session:
        purged = {(row.space_id, row.entity, row.entity_id) for row in session.scalars(select(SyncPurgedModel))}
    assert purged == {(PERSONAL_SPACE_ID, "asset", "asset_p")}
    assert {owner for owner in clock_owners(factory) if owner[2] in ids} == set()


def test_thumbnails_follow_their_assets_space(factory: sessionmaker[Session]) -> None:
    with session_scope(factory) as session:
        session.add_all([asset("asset_p"), asset("asset_x", OTHER)])
    with session_scope(factory) as session:
        session.add_all([remote_blob("blob_p", "asset_p"), remote_blob("blob_x", "asset_x", OTHER)])
    clear(factory)
    with session_scope(factory) as session:
        session.add(ThumbnailModel(id="thumb_p", asset_id="asset_p", blob_ref_id="blob_p", created_at=NOW))
        session.add(ThumbnailModel(id="thumb_x", asset_id="asset_x", blob_ref_id="blob_x", created_at=NOW))
    assert outbox(factory) == [(PERSONAL_SPACE_ID, "thumbnail", "thumb_p", "upsert")]
    assert {owner[2] for owner in clock_owners(factory)} == {"asset_p", "blob_p", "thumb_p"}
