"""SQLite adapters of the sync engine (change capture, outbox, apply, snapshots)."""

from __future__ import annotations

from dataclasses import dataclass

from sqlalchemy.orm import Session, sessionmaker

from bento.adapters.sync.apply import SQLiteSyncApplier
from bento.adapters.sync.capture import SYNC_APPLY, ChangeCapture, configure_change_capture, install_change_capture
from bento.adapters.sync.index_data import ActiveSpaceResolver, AssetIndexData
from bento.adapters.sync.records import Now, NowMs, system_now, system_now_ms
from bento.adapters.sync.snapshot_source import SQLiteFullStatePublisher, SQLiteSnapshotSource
from bento.adapters.sync.store import SQLiteHlcSource, SQLiteHoldState, SQLiteSyncOutbox, SQLiteSyncStateStore
from bento.domain.spaces import PERSONAL_SPACE_ID
from bento.ports.indexing import SyncIndexTriggerPort
from bento.ports.repositories import ClockPort


@dataclass(frozen=True, slots=True)
class SQLiteSyncAdapters:
    """Every SQLite-side sync adapter over one session factory, for one space (`space_id`).

    State, outbox, applier, snapshots and publisher are that space's; the HLC, holds and index are device-wide."""

    state: SQLiteSyncStateStore
    outbox: SQLiteSyncOutbox
    hlc: SQLiteHlcSource
    holds: SQLiteHoldState
    applier: SQLiteSyncApplier
    snapshots: SQLiteSnapshotSource
    publisher: SQLiteFullStatePublisher
    index: AssetIndexData
    space_id: str = PERSONAL_SPACE_ID

    @classmethod
    def create(
        cls,
        session_factory: sessionmaker[Session],
        clock: ClockPort,
        *,
        space_id: str = PERSONAL_SPACE_ID,
        vector_dimensions: int | None = None,
        legacy_provider: str | None = None,
        active_space: ActiveSpaceResolver | None = None,
        on_applied: SyncIndexTriggerPort | None = None,
        now_ms: NowMs = system_now_ms,
        now: Now = system_now,
    ) -> SQLiteSyncAdapters:
        """`legacy_provider`/`active_space` name this device's active embedding space when no managed space is
        active in `embedding_spaces` (see `AssetIndexData`): peer vectors in that space are indexed."""
        index = AssetIndexData(
            session_factory,
            clock,
            vector_dimensions=vector_dimensions,
            legacy_provider=legacy_provider,
            active_space=active_space,
        )
        return cls(
            state=SQLiteSyncStateStore(session_factory, space_id=space_id, now=now),
            outbox=SQLiteSyncOutbox(session_factory, space_id=space_id, now_ms=now_ms, now=now),
            hlc=SQLiteHlcSource(session_factory, now_ms=now_ms, now=now),
            holds=SQLiteHoldState(session_factory),
            applier=SQLiteSyncApplier(
                session_factory, space_id=space_id, index=index, on_applied=on_applied, now_ms=now_ms, now=now
            ),
            snapshots=SQLiteSnapshotSource(session_factory, index=index, space_id=space_id),
            publisher=SQLiteFullStatePublisher(session_factory, index=index, space_id=space_id, now_ms=now_ms, now=now),
            index=index,
            space_id=space_id,
        )


__all__ = [
    "SYNC_APPLY",
    "ActiveSpaceResolver",
    "AssetIndexData",
    "ChangeCapture",
    "SQLiteFullStatePublisher",
    "SQLiteHlcSource",
    "SQLiteHoldState",
    "SQLiteSnapshotSource",
    "SQLiteSyncAdapters",
    "SQLiteSyncApplier",
    "SQLiteSyncOutbox",
    "SQLiteSyncStateStore",
    "configure_change_capture",
    "install_change_capture",
]
