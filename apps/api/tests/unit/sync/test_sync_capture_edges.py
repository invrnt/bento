"""Change capture edge cases on a temporary SQLite database: flush boundaries, bulk deletes committed without a
flush, rollbacks, and bulk album item deletes."""

from __future__ import annotations

import asyncio
import json
from pathlib import Path
from typing import Any

import pytest
from sqlalchemy import delete, select
from sqlalchemy.orm import Session, sessionmaker
from tests.integration.db.support import NOW, make_asset, migrated_session_factory

from bento.adapters.db.engine import session_scope
from bento.adapters.db.models import AlbumAssetModel, FolderModel, SyncOutboxModel, SyncPurgedModel, SyncStateModel
from bento.adapters.repositories import SQLiteAlbumRepository, SQLiteAssetRepository
from bento.adapters.sync import install_change_capture
from bento.domain.photos import Album

DEVICE = "dev_capture"


def folder_fields(name: str) -> dict[str, Any]:
    return {"name": name, "parent_id": None, "created_at": NOW.isoformat(), "deleted_at": None}


@pytest.fixture
def factory(tmp_path: Path) -> sessionmaker[Session]:
    session_factory = migrated_session_factory(tmp_path)
    ticks = iter(range(1_000, 10_000_000, 10))
    install_change_capture(session_factory, now_ms=lambda: next(ticks), now=lambda: NOW)
    with session_scope(session_factory) as session:
        session.add(
            SyncStateModel(key="capture", value=json.dumps({"vault_id": "vlt_t", "device_id": DEVICE}), updated_at=NOW)
        )
    return session_factory


def ops(factory: sessionmaker[Session]) -> list[tuple[str, str, str, dict[str, Any]]]:
    with session_scope(factory) as session:
        rows = session.scalars(select(SyncOutboxModel).order_by(SyncOutboxModel.seq))
        return [(row.entity, row.entity_id, row.kind, dict(row.fields_json)) for row in rows]


def clear(factory: sessionmaker[Session]) -> None:
    with session_scope(factory) as session:
        session.query(SyncOutboxModel).delete()


def add_folder(factory: sessionmaker[Session], folder_id: str, name: str = "A") -> None:
    with session_scope(factory) as session:
        session.add(FolderModel(id=folder_id, name=name, created_at=NOW, updated_at=NOW))


def test_changes_before_one_flush_are_one_upsert_with_the_final_values(factory: sessionmaker[Session]) -> None:
    with session_scope(factory) as session:
        row = FolderModel(id="folder_1", name="A", created_at=NOW, updated_at=NOW)
        session.add(row)
        row.name = "B"
    assert ops(factory) == [("folder", "folder_1", "upsert", folder_fields("B"))]

    clear(factory)
    with session_scope(factory) as session:
        row = FolderModel(id="folder_2", name="A", created_at=NOW, updated_at=NOW)
        session.add(row)
        session.flush()
        row.name = "B"
    assert ops(factory) == [
        ("folder", "folder_2", "upsert", folder_fields("A")),
        ("folder", "folder_2", "upsert", {"name": "B"}),
    ]


def test_bulk_deletes_committed_without_a_flush_are_purged(factory: sessionmaker[Session]) -> None:
    add_folder(factory, "folder_1")
    clear(factory)
    with session_scope(factory) as session:
        session.execute(delete(FolderModel).where(FolderModel.id == "folder_1"))

    assert ops(factory) == [("folder", "folder_1", "purge", {})]
    with session_scope(factory) as session:
        assert session.get(SyncPurgedModel, ("personal", "folder", "folder_1")) is not None


def test_a_rollback_drops_its_ops_and_its_pending_bulk_changes(factory: sessionmaker[Session]) -> None:
    add_folder(factory, "folder_1")
    clear(factory)

    session = factory()
    try:
        session.execute(delete(FolderModel).where(FolderModel.id == "folder_1"))
        session.add(FolderModel(id="folder_2", name="B", created_at=NOW, updated_at=NOW))
        session.flush()
        session.rollback()

        session.add(FolderModel(id="folder_3", name="C", created_at=NOW, updated_at=NOW))
        session.commit()
    finally:
        session.close()

    assert ops(factory) == [("folder", "folder_3", "upsert", folder_fields("C"))]
    with session_scope(factory) as check:
        assert check.get(FolderModel, "folder_1") is not None
        assert check.get(FolderModel, "folder_2") is None
        assert check.get(SyncPurgedModel, ("personal", "folder", "folder_1")) is None


def test_bulk_album_item_deletes_are_published_as_removals(factory: sessionmaker[Session]) -> None:
    async def scenario() -> None:
        await SQLiteAssetRepository(factory).add(make_asset("asset_a"))
        await SQLiteAlbumRepository(factory).add(
            Album(id="album_1", title="Viaje", asset_ids=frozenset({"asset_a"}), created_at=NOW, updated_at=NOW)
        )

    asyncio.run(scenario())
    clear(factory)
    with session_scope(factory) as session:
        session.execute(delete(AlbumAssetModel).where(AlbumAssetModel.album_id == "album_1"))

    assert ops(factory) == [
        ("album_item", "album_1:asset_a", "upsert", {"removed": True, "album_id": "album_1", "asset_id": "asset_a"})
    ]
