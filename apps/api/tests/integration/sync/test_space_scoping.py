"""Stage 32: sync state, outbox and the engine's vault reset are scoped to one space."""

from __future__ import annotations

import asyncio
import json
from pathlib import Path

import pytest
from sqlalchemy import select
from tests.integration.db.support import NOW, FixedClock, migrated_session_factory
from tests.integration.sync.support import SyncClock, create_vault, make_cloud_device

from bento.adapters.db.engine import session_scope
from bento.adapters.db.models import SpaceSyncStateModel, SyncOutboxModel, SyncStateModel
from bento.adapters.sync.records import put_state
from bento.adapters.sync.store import SQLiteSyncOutbox, SQLiteSyncStateStore
from bento.application.spaces import SpaceSessions
from bento.domain.spaces import PERSONAL_SPACE_ID, SpaceNotFoundError
from bento.domain.sync import Hlc, SyncEntity, SyncOperation, SyncOpKind
from bento.domain.sync_state import CAPTURE, CURSOR, LAST_HLC, LOOP, OPS_SINCE_SNAPSHOT

SHARED = "spc_test_shared_space_0001"


def test_space_scoped_keys_live_in_space_sync_state_per_space(tmp_path: Path) -> None:
    async def scenario() -> None:
        factory = migrated_session_factory(tmp_path)
        clock = FixedClock()
        personal = SQLiteSyncStateStore(factory, now=clock.now)
        shared = SQLiteSyncStateStore(factory, space_id=SHARED, now=clock.now)

        await personal.set_value(CURSOR, "10")
        await shared.set_value(CURSOR, "99")
        await personal.set_value("vault.layout", "{}")
        await personal.set_value(LAST_HLC, "device-wide")

        assert await personal.get_value(CURSOR) == "10"
        assert await shared.get_value(CURSOR) == "99"
        assert await shared.get_value("vault.layout") is None
        # Device-wide keys are shared by every space's store.
        assert await shared.get_value(LAST_HLC) == "device-wide"
        with session_scope(factory) as session:
            assert session.get(SyncStateModel, CURSOR) is None
            assert session.get(SyncStateModel, "vault.layout") is None
            row = session.get(SpaceSyncStateModel, (PERSONAL_SPACE_ID, "vault.layout"))
            assert row is not None and row.updated_at.replace(tzinfo=NOW.tzinfo) == NOW
            assert session.get(SyncStateModel, LAST_HLC) is not None

        await shared.delete_value(CURSOR)
        assert await shared.get_value(CURSOR) is None
        assert await personal.get_value(CURSOR) == "10"

    asyncio.run(scenario())


def test_applied_batches_are_idempotent_per_space(tmp_path: Path) -> None:
    async def scenario() -> None:
        from bento.adapters.db.models import SyncAppliedBatchModel

        factory = migrated_session_factory(tmp_path)
        with session_scope(factory) as session:
            session.add(SyncAppliedBatchModel(space_id=PERSONAL_SPACE_ID, batch_id="b1", message_id=5, applied_at=NOW))
        assert await SQLiteSyncStateStore(factory).is_batch_applied("b1")
        assert not await SQLiteSyncStateStore(factory, space_id=SHARED).is_batch_applied("b1")

    asyncio.run(scenario())


def test_outbox_reads_and_clears_only_its_space(tmp_path: Path) -> None:
    async def scenario() -> None:
        factory = migrated_session_factory(tmp_path, session_hooks=False)
        with session_scope(factory) as session:
            for index, space_id in enumerate((PERSONAL_SPACE_ID, SHARED, PERSONAL_SPACE_ID)):
                session.add(_outbox_row(f"op{index}", space_id))
        personal = SQLiteSyncOutbox(factory)
        shared = SQLiteSyncOutbox(factory, space_id=SHARED)

        assert [entry.operation.op_id for entry in await personal.page()] == ["op0", "op2"]
        assert [entry.operation.op_id for entry in await shared.page()] == ["op1"]
        assert (await shared.backlog()).count == 1
        await personal.remove(tuple(entry.seq for entry in await shared.page()))  # another space's seqs: no-op
        assert (await shared.backlog()).count == 1

        await personal.clear()
        assert (await personal.backlog()).count == 0
        assert [entry.operation.op_id for entry in await shared.page()] == ["op1"]

    asyncio.run(scenario())


def test_put_state_routes_by_key_inside_a_session(tmp_path: Path) -> None:
    factory = migrated_session_factory(tmp_path)
    with session_scope(factory) as session:
        put_state(session, OPS_SINCE_SNAPSHOT, "3", NOW, space_id=SHARED)
        put_state(session, LOOP, "{}", NOW)
    with session_scope(factory) as session:
        assert session.get(SpaceSyncStateModel, (SHARED, OPS_SINCE_SNAPSHOT)) is not None
        assert session.get(SpaceSyncStateModel, (PERSONAL_SPACE_ID, LOOP)) is not None
        assert session.get(SyncStateModel, LOOP) is None


def test_personal_vault_change_resets_only_the_personal_space(tmp_path: Path) -> None:
    async def scenario() -> None:
        clock = SyncClock()
        device = make_cloud_device(tmp_path, tmp_path / "cloud", "a", clock)
        await create_vault(device)
        context = await device.context()
        with session_scope(device.factory) as session:
            # This device was attached to another vault before.
            put_state(
                session, CAPTURE, json.dumps({"vault_id": "vlt_previous", "device_id": device.device_id}), clock.now()
            )
            put_state(session, CURSOR, "41", clock.now())
            put_state(session, CURSOR, "77", clock.now(), space_id=SHARED)
            session.add(_outbox_row("old_personal", PERSONAL_SPACE_ID))
            session.add(_outbox_row("shared_pending", SHARED))

        await device.engine.prepare(context)

        with session_scope(device.factory) as session:
            op_ids = {row.op_id: row.space_id for row in session.scalars(select(SyncOutboxModel))}
            assert "old_personal" not in op_ids
            assert op_ids["shared_pending"] == SHARED
            shared_cursor = session.get(SpaceSyncStateModel, (SHARED, CURSOR))
            assert shared_cursor is not None and shared_cursor.value == "77"
            personal_cursor = session.get(SpaceSyncStateModel, (PERSONAL_SPACE_ID, CURSOR))
            assert personal_cursor is None or personal_cursor.value != "41"
            capture = json.loads(session.get(SyncStateModel, CAPTURE).value)  # type: ignore[union-attr]
            assert capture["vault_id"] == context.layout.vault_id

    asyncio.run(scenario())


def test_space_sessions_expose_only_the_personal_space() -> None:
    async def scenario() -> None:
        sessions = SpaceSessions(_NoVault())
        assert [space.space_id for space in await sessions.spaces()] == [PERSONAL_SPACE_ID]
        assert await sessions.current(PERSONAL_SPACE_ID) is None
        assert await sessions.current(SHARED) is None
        with pytest.raises(SpaceNotFoundError):
            await sessions.require(SHARED)

    asyncio.run(scenario())


class _NoVault:
    async def current(self) -> None:
        return None


def _outbox_row(op_id: str, space_id: str) -> SyncOutboxModel:
    operation = SyncOperation(
        op_id=op_id,
        hlc=Hlc(1_700_000_000_000, 0, "dev_test").format(),
        device_id="dev_test",
        entity=SyncEntity.FOLDER,
        entity_id=f"folder_{op_id}",
        kind=SyncOpKind.UPSERT,
        fields={"name": op_id},
    )
    return SyncOutboxModel(
        op_id=operation.op_id,
        hlc=operation.hlc,
        entity=operation.entity.value,
        entity_id=operation.entity_id,
        kind=operation.kind.value,
        fields_json=operation.fields,
        size_bytes=10,
        created_at=NOW,
        space_id=space_id,
    )
