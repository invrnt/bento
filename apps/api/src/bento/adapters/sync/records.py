"""Sync bookkeeping rows written inside a caller's session: HLC, outbox ops, field clocks, purge tombstones."""

from __future__ import annotations

import json
import logging
import time
import uuid
from collections.abc import Callable
from dataclasses import dataclass
from datetime import UTC, datetime
from typing import Any

from sqlalchemy import delete, inspect, select, text
from sqlalchemy.exc import OperationalError
from sqlalchemy.orm import Session

from bento.adapters.db.models import (
    AssetModel,
    SpaceSyncStateModel,
    SyncFieldClockModel,
    SyncOutboxModel,
    SyncPurgedModel,
    SyncStateModel,
)
from bento.domain.errors import ValidationFailedError
from bento.domain.spaces import PERSONAL_SPACE_ID
from bento.domain.sync import (
    MAX_CLOCK_SKEW_MS,
    Hlc,
    SyncEntity,
    SyncOperation,
    SyncOpKind,
    hlc_receive,
    hlc_tick,
    hlc_within,
)
from bento.domain.sync_state import CAPTURE, LAST_HLC, is_space_scoped
from bento.domain.vault import canonical_json

LOGGER = logging.getLogger("bento.sync.records")

NowMs = Callable[[], int]
Now = Callable[[], datetime]


def system_now_ms() -> int:
    return time.time_ns() // 1_000_000


def system_now() -> datetime:
    return datetime.now(UTC)


@dataclass(frozen=True, slots=True)
class CaptureConfig:
    vault_id: str
    device_id: str

    @classmethod
    def parse(cls, raw: str | None) -> CaptureConfig | None:
        if not raw:
            return None
        try:
            data = json.loads(raw)
            vault_id, device_id = data["vault_id"], data["device_id"]
        except (ValueError, KeyError, TypeError):
            return None
        if not isinstance(vault_id, str) or not isinstance(device_id, str) or not device_id.startswith("dev_"):
            return None
        return cls(vault_id=vault_id, device_id=device_id)


def load_capture_config(session: Session) -> CaptureConfig | None:
    with session.no_autoflush:
        try:
            row = session.get(SyncStateModel, CAPTURE)
        except OperationalError:
            # Databases older than migration 0004 have no sync tables: nothing to capture.
            return None
    return CaptureConfig.parse(row.value if row is not None else None)


_TAKE_WRITE_LOCK = text("UPDATE sync_state SET key = key WHERE 0 = 1")


def begin_write(session: Session) -> None:
    """Take the database write lock now, before reading rows this transaction rewrites from what it read.

    The API and the worker are separate processes on one SQLite file, and the sqlite3 driver only opens a
    transaction at the first INSERT/UPDATE/DELETE, so plain reads see whatever the other process commits
    meanwhile. Sync bookkeeping is read-modify-write (`last_hlc`, field clocks, other `sync_state` keys): read
    unlocked, two processes both insert the first `last_hlc` row (IntegrityError) or tick the same HLC. This
    no-op UPDATE starts the transaction and holds the lock until commit; the other writer waits its busy timeout.
    """
    session.execute(_TAKE_WRITE_LOCK)


StateRow = SyncStateModel | SpaceSyncStateModel


def state_row(session: Session, key: str, *, space_id: str = PERSONAL_SPACE_ID) -> StateRow | None:
    """The row holding `key`: `space_sync_state` of `space_id` for space-scoped keys, else `sync_state`."""
    if is_space_scoped(key):
        return session.get(SpaceSyncStateModel, (space_id, key))
    return session.get(SyncStateModel, key)


def get_state(session: Session, key: str, *, space_id: str = PERSONAL_SPACE_ID) -> str | None:
    row = state_row(session, key, space_id=space_id)
    return row.value if row is not None else None


def put_state(session: Session, key: str, value: str, now: datetime, *, space_id: str = PERSONAL_SPACE_ID) -> StateRow:
    begin_write(session)
    row = state_row(session, key, space_id=space_id)
    if row is None:
        if is_space_scoped(key):
            row = SpaceSyncStateModel(space_id=space_id, key=key, value=value, updated_at=now)
        else:
            row = SyncStateModel(key=key, value=value, updated_at=now)
        session.add(row)
    else:
        row.value = value
        row.updated_at = now
    return row


def delete_state(session: Session, key: str, *, space_id: str = PERSONAL_SPACE_ID) -> None:
    if is_space_scoped(key):
        session.execute(
            delete(SpaceSyncStateModel).where(SpaceSyncStateModel.space_id == space_id, SpaceSyncStateModel.key == key)
        )
    else:
        session.execute(delete(SyncStateModel).where(SyncStateModel.key == key))


def asset_space(session: Session, asset_id: str | None) -> str:
    """Space of an asset (and of its child rows); the personal space when the asset is unknown here."""
    if not asset_id:
        return PERSONAL_SPACE_ID
    with session.no_autoflush:
        space_id = session.scalar(select(AssetModel.space_id).where(AssetModel.id == asset_id))
    return space_id or PERSONAL_SPACE_ID


def op_size(operation: SyncOperation) -> int:
    return len(canonical_json(operation.to_dict()))


def trusted_clock(value: str, now_ms: int) -> bool:
    """A stored field clock or device HLC is usable: well formed and not beyond the local clock plus skew.

    Anything else (written before remote clocks were bounded, or corrupted) is ignored and overwritten, so a
    poisoned clock can never freeze an entity or make local ticks fail.
    """
    return hlc_within(value, now_ms + MAX_CLOCK_SKEW_MS)


class HlcCursor:
    """The device HLC inside one transaction: loaded once, ticked per op, stored back on every change.

    A stored HLC that is malformed or ahead of the wall clock by more than the allowed skew is clamped to the
    wall clock (and repaired on the next store).
    """

    def __init__(self, session: Session, device_id: str, *, now_ms: NowMs, now: Now) -> None:
        self._session = session
        self._device_id = device_id
        self._now_ms = now_ms
        self._now = now
        self._last: Hlc | None = None
        self._row: StateRow | None = None

    def current(self, now_ms: int | None = None) -> Hlc:
        if self._last is None:
            with self._session.no_autoflush:
                begin_write(self._session)
                row = self._session.get(SyncStateModel, LAST_HLC)
            self._row = row
            stored = _parse_hlc(row.value) if row is not None else None
            if row is not None and stored is not None and now_ms is None:
                now_ms = self._now_ms()
            if row is not None and (stored is None or not trusted_clock(row.value, now_ms or 0)):
                LOGGER.warning("Integrity: reset an untrusted device HLC to the wall clock")
                stored = None
            base = stored or Hlc.zero(self._device_id)
            self._last = Hlc(base.physical_ms, base.counter, self._device_id)
        return self._last

    def tick(self, *, after: str = "") -> str:
        """Next local HLC, strictly greater than the stored one and than `after` (an existing, trusted field clock)."""
        now_ms = self._now_ms()
        candidate = hlc_tick(self.current(now_ms), now_ms)
        floor = _parse_hlc(after) if after and trusted_clock(after, now_ms) else None
        if floor is not None and candidate.format() <= after:
            candidate = hlc_receive(candidate, floor, now_ms)
        return self._store(candidate)

    def observe(self, remote: str) -> str:
        parsed = _parse_hlc(remote)
        now_ms = self._now_ms()
        if parsed is None or not trusted_clock(remote, now_ms):
            return self.current(now_ms).format()
        return self._store(hlc_receive(self.current(now_ms), parsed, now_ms))

    def _store(self, value: Hlc) -> str:
        self._last = value
        formatted = value.format()
        if self._row is None:
            with self._session.no_autoflush:
                self._row = put_state(self._session, LAST_HLC, formatted, self._now())
        else:
            self._row.value = formatted
            self._row.updated_at = self._now()
        return formatted


class OpWriter:
    """Adds outbox rows and local field clocks/tombstones for local ops, in the caller's transaction.

    Every op belongs to one space (`space_id`): its outbox row, field clocks and purge tombstone are that space's.
    """

    def __init__(
        self, session: Session, config: CaptureConfig, *, now_ms: NowMs = system_now_ms, now: Now = system_now
    ) -> None:
        self._session = session
        self._config = config
        self._now = now
        self._now_ms = now_ms
        self.hlc = HlcCursor(session, config.device_id, now_ms=now_ms, now=now)
        self._clocks: dict[tuple[str, str, str], dict[str, SyncFieldClockModel]] = {}
        self._purged: set[tuple[str, str, str]] = set()
        self.count = 0

    def emit(
        self,
        entity: SyncEntity,
        entity_id: str,
        kind: SyncOpKind,
        fields: dict[str, Any],
        *,
        space_id: str = PERSONAL_SPACE_ID,
    ) -> SyncOperation:
        clocks = self._clock_rows(space_id, entity, entity_id)
        now_ms = self._now_ms()
        newest = max((row.hlc for row in clocks.values() if trusted_clock(row.hlc, now_ms)), default="")
        operation = SyncOperation(
            op_id=str(uuid.uuid4()),
            hlc=self.hlc.tick(after=newest),
            device_id=self._config.device_id,
            entity=entity,
            entity_id=entity_id,
            kind=kind,
            fields=fields,
        )
        self.write(operation, space_id=space_id)
        return operation

    def write(self, operation: SyncOperation, *, space_id: str = PERSONAL_SPACE_ID) -> None:
        now = self._now()
        with self._session.no_autoflush:
            self._session.add(
                SyncOutboxModel(
                    op_id=operation.op_id,
                    hlc=operation.hlc,
                    entity=operation.entity.value,
                    entity_id=operation.entity_id,
                    kind=operation.kind.value,
                    fields_json=operation.fields,
                    size_bytes=op_size(operation),
                    created_at=now,
                    space_id=space_id,
                )
            )
            clocks = self._clock_rows(space_id, operation.entity, operation.entity_id)
            now_ms = self._now_ms()
            if operation.kind == SyncOpKind.UPSERT:
                for name in operation.fields:
                    row = clocks.get(name)
                    if row is None:
                        row = SyncFieldClockModel(
                            space_id=space_id,
                            entity=operation.entity.value,
                            entity_id=operation.entity_id,
                            field=name,
                            hlc=operation.hlc,
                        )
                        self._session.add(row)
                        clocks[name] = row
                    elif row.hlc < operation.hlc or not trusted_clock(row.hlc, now_ms):
                        row.hlc = operation.hlc
            else:
                for row in clocks.values():
                    if inspect(row).pending:
                        self._session.expunge(row)
                    else:
                        self._session.delete(row)
                clocks.clear()
                key = (space_id, operation.entity.value, operation.entity_id)
                if key not in self._purged and self._session.get(SyncPurgedModel, key) is None:
                    self._purged.add(key)
                    self._session.add(
                        SyncPurgedModel(
                            space_id=space_id,
                            entity=operation.entity.value,
                            entity_id=operation.entity_id,
                            hlc=operation.hlc,
                            purged_at=now,
                        )
                    )
        self.count += 1

    def _clock_rows(self, space_id: str, entity: SyncEntity, entity_id: str) -> dict[str, SyncFieldClockModel]:
        key = (space_id, entity.value, entity_id)
        cached = self._clocks.get(key)
        if cached is None:
            with self._session.no_autoflush:
                if not self._clocks:
                    begin_write(self._session)
                cached = {
                    row.field: row
                    for row in self._session.scalars(
                        select(SyncFieldClockModel).where(
                            SyncFieldClockModel.space_id == space_id,
                            SyncFieldClockModel.entity == entity.value,
                            SyncFieldClockModel.entity_id == entity_id,
                        )
                    )
                }
            self._clocks[key] = cached
        return cached


def _parse_hlc(value: str) -> Hlc | None:
    try:
        return Hlc.parse(value)
    except ValidationFailedError:
        return None
