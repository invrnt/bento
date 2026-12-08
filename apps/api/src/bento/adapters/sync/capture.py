"""SQLAlchemy change capture for synced models (architecture § Change capture).

`before_flush` diffs inserts/updates/deletes of tracked models and adds outbox rows, field clocks, and the
advanced HLC to the same transaction. ORM bulk `update()`/`delete()` statements on tracked models are
recorded in `do_orm_execute` and emitted at the next flush (or before commit when nothing else flushes).
Raw SQL text statements are not captured. Sessions with `info["sync_apply"]` (remote ops) are skipped, and
nothing is captured until the vault is ready on this device (`sync_state["capture"]`).

Every op goes to the outbox of its row's space (architecture/shared-spaces.md § Sync engine): the row's own
`space_id`, or its parent's for album items (album), thumbnails and asset sources (asset); devices are personal.
Ops of spaces this device does not capture are dropped.
"""

from __future__ import annotations

import logging
import weakref
from collections.abc import Iterable
from dataclasses import dataclass, field
from typing import Any

from sqlalchemy import event, inspect, select, tuple_
from sqlalchemy.orm import ORMExecuteState, Session, sessionmaker
from sqlalchemy.orm.attributes import InstrumentedAttribute

from bento.adapters.db.engine import add_session_factory_hook, remove_session_factory_hook
from bento.adapters.db.models import (
    AlbumModel,
    AssetModel,
    BlobPartModel,
    BlobRefModel,
    ThumbnailPackEntryModel,
)
from bento.adapters.sync.mapping import (
    ALBUM_ITEM,
    ASSET_IDS_FIELD,
    ASSET_SOURCE,
    BLOB,
    BLOB_PARTS_TABLE,
    BY_MODEL,
    BY_TABLE,
    ORDER,
    PARTS_FIELD,
    REMOVED_FIELD,
    TELEGRAM_BACKEND,
    THUMBNAIL,
    THUMBNAIL_PACK,
    TRACKED_MODELS,
    TrackedModel,
    asset_ids_to_wire,
    composite_key,
    entity_key,
    model_fields,
    parts_to_wire,
    same_value,
    split_composite_key,
    to_wire,
)
from bento.adapters.sync.records import (
    CaptureConfig,
    Now,
    NowMs,
    OpWriter,
    load_capture_config,
    system_now,
    system_now_ms,
)
from bento.domain.spaces import PERSONAL_SPACE_ID
from bento.domain.sync import SyncEntity, SyncOpKind

LOGGER = logging.getLogger("bento.sync.capture")

SYNC_APPLY = "sync_apply"
"""`Session.info` flag of sessions applying remote ops; they are never captured."""

_INSTALLED: weakref.WeakSet[sessionmaker[Session]] = weakref.WeakSet()
_PENDING = "_sync_capture_pending"
_CONFIG = "_sync_capture_config"
_UNSET = object()
_BACKEND = "_backend"
_SPACE = "_space"
_PERSONAL_ONLY = frozenset({PERSONAL_SPACE_ID})

_PARENTS: dict[SyncEntity, tuple[type[Any], str]] = {
    ALBUM_ITEM.entity: (AlbumModel, "album_id"),
    THUMBNAIL.entity: (AssetModel, "asset_id"),
    ASSET_SOURCE.entity: (AssetModel, "asset_id"),
}
"""Child entities without a `space_id` column → (parent model, synced field holding the parent id)."""


@dataclass(slots=True)
class _Planned:
    tracked: TrackedModel
    key: str
    kind: SyncOpKind
    fields: dict[str, Any]
    space_id: str | None = None
    """The row's own space; None for child rows, whose space is their parent's (`parent_id`), else personal."""
    parent_id: str | None = None


@dataclass(frozen=True, slots=True)
class _Deleted:
    backend: str | None
    """Committed backend of a blob ref (None for other tables)."""
    space_id: str


@dataclass(slots=True)
class _Pending:
    """Bulk DML seen earlier in the transaction, not yet turned into ops."""

    deleted: dict[str, dict[str, _Deleted]] = field(default_factory=dict)
    """Table → entity key → what the row was before the delete ran."""
    updates: list[_Planned] = field(default_factory=list)
    full_blobs: set[str] = field(default_factory=set)
    parts_touched: set[str] = field(default_factory=set)

    def __bool__(self) -> bool:
        return bool(self.deleted or self.updates or self.full_blobs or self.parts_touched)


class ChangeCapture:
    def __init__(self, *, now_ms: NowMs = system_now_ms, now: Now = system_now) -> None:
        self._now_ms = now_ms
        self._now = now

    def install(self, factory: sessionmaker[Session]) -> None:
        if factory in _INSTALLED:
            return
        _INSTALLED.add(factory)
        event.listen(factory, "before_flush", self.before_flush)
        event.listen(factory, "before_commit", self.before_commit)
        event.listen(factory, "do_orm_execute", self.do_orm_execute)
        event.listen(factory, "after_commit", self.reset)
        event.listen(factory, "after_rollback", self.reset)

    # Events

    def before_flush(self, session: Session, flush_context: Any, instances: Any) -> None:
        del flush_context, instances
        if session.info.get(SYNC_APPLY):
            return
        tracked_changes = _has_tracked_changes(session)
        pending: _Pending | None = session.info.get(_PENDING)
        if not tracked_changes and not pending:
            return
        config = self._config(session)
        session.info.pop(_PENDING, None)
        if config is None:
            return
        self._emit(session, config, pending or _Pending(), orm=True)

    def before_commit(self, session: Session) -> None:
        if session.info.get(SYNC_APPLY) or not session.info.get(_PENDING):
            return
        if session.new or session.dirty or session.deleted:
            return  # the commit's flush runs `before_flush`, which emits the pending ops
        config = self._config(session)
        pending: _Pending = session.info.pop(_PENDING)
        if config is not None:
            self._emit(session, config, pending, orm=False)

    def do_orm_execute(self, state: ORMExecuteState) -> Any:
        session = state.session
        if session.info.get(SYNC_APPLY) or not (state.is_delete or state.is_update):
            return None
        table = getattr(getattr(state.statement, "table", None), "name", None)
        if table not in BY_TABLE and table != BLOB_PARTS_TABLE:
            return None
        if self._config(session) is None:
            return None
        pending: _Pending = session.info.setdefault(_PENDING, _Pending())
        where = getattr(state.statement, "whereclause", None)
        if table == BLOB_PARTS_TABLE:
            pending.parts_touched.update(_select_values(session, BlobPartModel.blob_ref_id, where))
            return None
        tracked = BY_TABLE[table]
        if state.is_delete:
            with session.no_autoflush:
                deleted = _bulk_delete_keys(session, tracked, where)
            pending.deleted.setdefault(tracked.table, {}).update(deleted)
            return None
        before = _bulk_rows(session, tracked, where)
        result = state.invoke_statement()
        if before:
            after = _rows_by_key(session, tracked, before.keys())
            for key, old in before.items():
                new = after.get(key)
                if new is not None:
                    self._record_bulk_update(tracked, key, old, new, pending)
        return result

    def reset(self, session: Session) -> None:
        session.info.pop(_PENDING, None)
        session.info.pop(_CONFIG, None)

    # Emission

    def _config(self, session: Session) -> CaptureConfig | None:
        cached = session.info.get(_CONFIG, _UNSET)
        if cached is _UNSET:
            cached = load_capture_config(session)
            session.info[_CONFIG] = cached
        return cached  # type: ignore[return-value]

    def _captured_spaces(self, session: Session) -> frozenset[str]:
        """Spaces whose changes this device captures: the personal one once the vault is ready here.

        Shared spaces cannot be mounted yet, so their ops are dropped."""
        return _PERSONAL_ONLY if self._config(session) is not None else frozenset()

    def _emit(self, session: Session, config: CaptureConfig, pending: _Pending, *, orm: bool) -> None:
        planned = list(pending.updates)
        with session.no_autoflush:
            if orm:
                planned.extend(_orm_changes(session, pending))
            planned.extend(_pending_deletes(session, pending, planned))
            planned.extend(_pending_blob_updates(session, pending, planned))
            routed = _resolve_spaces(session, planned)
        captured = self._captured_spaces(session)
        routed = [(space_id, item) for space_id, item in routed if space_id in captured]
        if not routed:
            return
        writer = OpWriter(session, config, now_ms=self._now_ms, now=self._now)
        for space_id, item in sorted(routed, key=lambda entry: ORDER[entry[1].tracked.entity]):
            writer.emit(item.tracked.entity, item.key, item.kind, item.fields, space_id=space_id)

    def _record_bulk_update(
        self, tracked: TrackedModel, key: str, old: dict[str, Any], new: dict[str, Any], pending: _Pending
    ) -> None:
        if tracked is BLOB:
            if new[_BACKEND] != TELEGRAM_BACKEND:
                return
            if old[_BACKEND] != TELEGRAM_BACKEND:
                pending.full_blobs.add(key)
                return
        changed = {
            name: to_wire(tracked, name, new[name]) for name in tracked.columns if not same_value(old[name], new[name])
        }
        if changed:
            for name in tracked.identity_fields:
                changed.setdefault(name, to_wire(tracked, name, new[name]))
            space_id, parent_id = _values_space(tracked, new)
            pending.updates.append(_Planned(tracked, key, SyncOpKind.UPSERT, changed, space_id, parent_id))


_capture = ChangeCapture()


def install_change_capture(
    factory: sessionmaker[Session], *, now_ms: NowMs | None = None, now: Now | None = None
) -> None:
    """Install capture on one session factory (idempotent per factory)."""
    if now_ms is None and now is None:
        _capture.install(factory)
        return
    ChangeCapture(now_ms=now_ms or system_now_ms, now=now or system_now).install(factory)


def configure_change_capture(enabled: bool) -> None:
    """Process-wide switch used by the API and worker composition: every session factory created afterwards
    gets change capture when the storage backend can sync (`telegram`/`fake`)."""
    if enabled:
        add_session_factory_hook(install_change_capture)
    else:
        remove_session_factory_hook(install_change_capture)


# ORM change collection


def _has_tracked_changes(session: Session) -> bool:
    return any(_is_tracked(obj) for obj in (*session.new, *session.dirty, *session.deleted))


def _is_tracked(obj: object) -> bool:
    return type(obj) in BY_MODEL or isinstance(obj, BlobPartModel)


def _orm_changes(session: Session, pending: _Pending) -> list[_Planned]:
    planned: list[_Planned] = []
    parts_parents: set[str] = set()
    handled_blobs: set[str] = set()

    for obj in list(session.new):
        if isinstance(obj, BlobPartModel):
            if obj.blob_ref_id:
                parts_parents.add(obj.blob_ref_id)
            continue
        tracked = BY_MODEL.get(type(obj))
        if tracked is None:
            continue
        key = entity_key(tracked, obj)
        if (
            tracked.key_fields
            and pending.deleted.get(tracked.table, {}).pop(key, _UNSET) is not _UNSET
            and tracked is ALBUM_ITEM
        ):
            continue  # deleted and re-added in one transaction: unchanged
        if tracked is BLOB:
            handled_blobs.add(key)
            if obj.backend != TELEGRAM_BACKEND:
                continue
        if tracked in (THUMBNAIL, THUMBNAIL_PACK) and not _is_remote_thumbnail_blob(session, obj.blob_ref_id):
            continue
        fields = _full_fields(session, tracked, obj)
        planned.append(_Planned(tracked, key, SyncOpKind.UPSERT, fields, *_row_space(tracked, obj)))

    for obj in list(session.dirty):
        if isinstance(obj, BlobPartModel):
            if obj.blob_ref_id and session.is_modified(obj):
                parts_parents.add(obj.blob_ref_id)
            continue
        tracked = BY_MODEL.get(type(obj))
        if tracked is None or not session.is_modified(obj, include_collections=True):
            continue
        key = entity_key(tracked, obj)
        if tracked is BLOB:
            handled_blobs.add(key)
        fields = _update_fields(session, tracked, obj)
        if fields:
            planned.append(_Planned(tracked, key, SyncOpKind.UPSERT, fields, *_row_space(tracked, obj)))

    for obj in list(session.deleted):
        if isinstance(obj, BlobPartModel):
            parent = _committed(obj, "blob_ref_id")
            if parent:
                parts_parents.add(parent)
            continue
        tracked = BY_MODEL.get(type(obj))
        if tracked is None:
            continue
        key = entity_key(tracked, obj)
        if tracked is BLOB:
            handled_blobs.add(key)
            if _committed(obj, "backend") != TELEGRAM_BACKEND:
                continue
        if tracked in (THUMBNAIL, THUMBNAIL_PACK) and not _is_remote_thumbnail_blob(
            session, _committed(obj, "blob_ref_id")
        ):
            continue
        planned.append(_deletion(tracked, key, *_row_space(tracked, obj, deleted=True)))

    pending.parts_touched.update(parts_parents - handled_blobs)
    return planned


def _full_fields(session: Session, tracked: TrackedModel, obj: Any, *, parts_from_db: bool = False) -> dict[str, Any]:
    fields = model_fields(tracked, obj)
    if tracked is ALBUM_ITEM:
        fields[REMOVED_FIELD] = False
    if tracked is BLOB:
        fields[PARTS_FIELD] = parts_to_wire(_current_parts(session, obj, from_db=parts_from_db))
    if tracked is THUMBNAIL_PACK:
        pending_entries = [
            item for item in session.new if isinstance(item, ThumbnailPackEntryModel) and item.pack_id == obj.id
        ]
        entries = list(obj.entries) + pending_entries
        fields[ASSET_IDS_FIELD] = asset_ids_to_wire(entries)
    return fields


def _is_remote_thumbnail_blob(session: Session, blob_ref_id: str | None) -> bool:
    if not blob_ref_id or str(blob_ref_id).startswith("local_"):
        return False
    for pending in (*session.new, *session.dirty):
        if isinstance(pending, BlobRefModel) and pending.id == blob_ref_id:
            return pending.backend == TELEGRAM_BACKEND
    row = session.get(BlobRefModel, blob_ref_id)
    return row is not None and row.backend == TELEGRAM_BACKEND


def _update_fields(session: Session, tracked: TrackedModel, obj: Any) -> dict[str, Any] | None:
    state = inspect(obj)
    if tracked is BLOB:
        if obj.backend != TELEGRAM_BACKEND:
            return None
        if _committed(obj, "backend") != TELEGRAM_BACKEND:
            return _full_fields(session, tracked, obj)  # became remote: peers have never seen it
    if tracked in (THUMBNAIL, THUMBNAIL_PACK):
        if not _is_remote_thumbnail_blob(session, obj.blob_ref_id):
            return None
        if not _is_remote_thumbnail_blob(session, _committed(obj, "blob_ref_id")):
            return _full_fields(session, tracked, obj)  # swapped from local_* to remote blob: peers never saw it
    changed: dict[str, Any] = {}
    for name, attribute in tracked.columns.items():
        history = state.attrs[attribute].history
        if not history.has_changes():
            continue
        current = getattr(obj, attribute)
        if history.deleted and same_value(history.deleted[0], current):
            continue
        changed[name] = to_wire(tracked, name, current)
    if tracked is BLOB and state.attrs.parts.history.has_changes():
        changed[PARTS_FIELD] = parts_to_wire(_current_parts(session, obj))
    if not changed:
        return None
    for name in tracked.identity_fields:
        changed.setdefault(name, to_wire(tracked, name, getattr(obj, tracked.columns[name])))
    return changed


def _deletion(tracked: TrackedModel, key: str, space_id: str | None, parent_id: str | None = None) -> _Planned:
    if tracked is ALBUM_ITEM:
        album_id, _, asset_id = key.partition(":")
        fields = {REMOVED_FIELD: True, "album_id": album_id, "asset_id": asset_id}
        return _Planned(tracked, key, SyncOpKind.UPSERT, fields, space_id, parent_id)
    return _Planned(tracked, key, SyncOpKind.PURGE, {}, space_id, parent_id)


def _pending_deletes(session: Session, pending: _Pending, planned: list[_Planned]) -> list[_Planned]:
    del session, planned
    deletions: list[_Planned] = []
    for table, keys in pending.deleted.items():
        tracked = BY_TABLE[table]
        for key, deleted in sorted(keys.items()):
            if tracked is BLOB and deleted.backend != TELEGRAM_BACKEND:
                continue
            deletions.append(_deletion(tracked, key, deleted.space_id))
            if tracked is BLOB:
                pending.parts_touched.discard(key)
                pending.full_blobs.discard(key)
    return deletions


def _pending_blob_updates(session: Session, pending: _Pending, planned: list[_Planned]) -> list[_Planned]:
    """Blob refs that became remote through bulk updates, and parents whose parts changed on their own."""
    already = {item.key for item in planned if item.tracked is BLOB}
    updates: list[_Planned] = []
    for blob_id in sorted((pending.full_blobs | pending.parts_touched) - already):
        blob = session.get(BlobRefModel, blob_id)
        if blob is None or blob.backend != TELEGRAM_BACKEND:
            continue
        if blob_id in pending.full_blobs:
            fields = _full_fields(session, BLOB, blob, parts_from_db=True)
        else:
            fields = {
                PARTS_FIELD: parts_to_wire(_current_parts(session, blob, from_db=True)),
                "asset_id": blob.asset_id,
                "kind": blob.kind,
            }
        updates.append(_Planned(BLOB, blob_id, SyncOpKind.UPSERT, fields, blob.space_id or PERSONAL_SPACE_ID))
    return updates


def _current_parts(session: Session, blob: BlobRefModel, *, from_db: bool = False) -> list[BlobPartModel]:
    state = inspect(blob)
    if not from_db and "parts" in state.dict:
        parts = list(blob.parts)
    else:
        parts = list(session.scalars(select(BlobPartModel).where(BlobPartModel.blob_ref_id == blob.id)))
    parts.extend(
        obj
        for obj in session.new
        if isinstance(obj, BlobPartModel) and obj.blob_ref_id == blob.id and all(obj is not part for part in parts)
    )
    by_index: dict[int, BlobPartModel] = {}
    for part in parts:
        if part not in session.deleted:
            by_index[part.part_index] = part
    return [by_index[index] for index in sorted(by_index)]


def _committed(obj: Any, attribute: str) -> Any:
    history = inspect(obj).attrs[attribute].history
    if history.deleted:
        return history.deleted[0]
    return getattr(obj, attribute)


# Spaces


def _own_space_column(tracked: TrackedModel) -> InstrumentedAttribute[str] | None:
    column = getattr(tracked.model, "space_id", None)
    return column if isinstance(column, InstrumentedAttribute) else None


def _parent_column(tracked: TrackedModel) -> InstrumentedAttribute[Any] | None:
    parent = _PARENTS.get(tracked.entity)
    return getattr(tracked.model, tracked.columns[parent[1]]) if parent is not None else None


def _row_space(tracked: TrackedModel, obj: Any, *, deleted: bool = False) -> tuple[str | None, str | None]:
    """(space_id, parent_id) of an ORM row; a deleted row's committed values. A pending insert without a
    `space_id` yet gets the column default (personal) at flush."""
    parent = _PARENTS.get(tracked.entity)
    if parent is not None:
        attribute = tracked.columns[parent[1]]
        parent_id = _committed(obj, attribute) if deleted else getattr(obj, attribute)
        return None, (str(parent_id) if parent_id else None)
    if _own_space_column(tracked) is not None:
        space_id = _committed(obj, "space_id") if deleted else obj.space_id
        return space_id or PERSONAL_SPACE_ID, None
    return PERSONAL_SPACE_ID, None


def _values_space(tracked: TrackedModel, values: dict[str, Any]) -> tuple[str | None, str | None]:
    """(space_id, parent_id) of a row read by the bulk DML helpers (`_as_dict`)."""
    parent = _PARENTS.get(tracked.entity)
    if parent is not None:
        parent_id = values.get(parent[1])
        return None, (str(parent_id) if parent_id else None)
    return values.get(_SPACE) or PERSONAL_SPACE_ID, None


def _resolve_spaces(session: Session, planned: list[_Planned]) -> list[tuple[str, _Planned]]:
    """Each op with its space; child rows take their parent's (one query per parent table)."""
    wanted: dict[type[Any], set[str]] = {}
    for item in planned:
        if item.space_id is None and item.parent_id is not None:
            wanted.setdefault(_PARENTS[item.tracked.entity][0], set()).add(item.parent_id)
    found = {model: _parent_spaces(session, model, ids) for model, ids in wanted.items()}
    routed: list[tuple[str, _Planned]] = []
    for item in planned:
        space_id = item.space_id
        if space_id is None and item.parent_id is not None:
            space_id = found[_PARENTS[item.tracked.entity][0]].get(item.parent_id)
        routed.append((space_id or PERSONAL_SPACE_ID, item))
    return routed


def _parent_spaces(session: Session, model: type[Any], ids: set[str]) -> dict[str, str]:
    """Space of each parent row: pending inserts and loaded rows of the session first, then the database."""
    spaces: dict[str, str] = {}
    for obj in session.new:
        if type(obj) is model and obj.id in ids:
            spaces[obj.id] = obj.space_id or PERSONAL_SPACE_ID
    mapper = inspect(model)
    for parent_id in ids - spaces.keys():
        obj = session.identity_map.get(mapper.identity_key_from_primary_key((parent_id,)))
        loaded = inspect(obj).dict.get("space_id") if obj is not None else None
        if loaded:
            spaces[parent_id] = loaded
    missing = sorted(ids - spaces.keys())
    for start in range(0, len(missing), 500):
        statement = select(model.id, model.space_id).where(model.id.in_(missing[start : start + 500]))
        spaces.update({str(row[0]): row[1] for row in session.execute(statement).all() if row[1]})
    return spaces


# Bulk DML helpers


def _key_columns(tracked: TrackedModel) -> tuple[Any, ...]:
    if tracked.key_fields:
        return tuple(getattr(tracked.model, tracked.columns[name]) for name in tracked.key_fields)
    return (tracked.model.id,)


def _row_key(tracked: TrackedModel, row: Any) -> str:
    if tracked.key_fields:
        return composite_key(*(str(row[index]) for index in range(len(tracked.key_fields))))
    return str(row[0])


def _select_values(session: Session, column: Any, where: Any) -> set[str]:
    statement = select(column)
    if where is not None:
        statement = statement.where(where)
    return {str(value) for value in session.scalars(statement) if value is not None}


def _bulk_delete_keys(session: Session, tracked: TrackedModel, where: Any) -> dict[str, _Deleted]:
    """Keys a bulk delete is about to remove, with each row's backend and space (read before it runs)."""
    keys = _key_columns(tracked)
    extra = _extra_columns(tracked)
    parent = _parent_column(tracked)
    statement = select(*keys, *extra.values(), *(() if parent is None else (parent,)))
    if where is not None:
        statement = statement.where(where)
    rows = session.execute(statement).all()
    parents: dict[str, str] = {}
    if parent is not None:
        ids = {str(row[-1]) for row in rows if row[-1] is not None}
        parents = _parent_spaces(session, _PARENTS[tracked.entity][0], ids) if ids else {}
    deleted: dict[str, _Deleted] = {}
    for row in rows:
        values = dict(zip(extra, row[len(keys) : len(keys) + len(extra)], strict=True))
        if parent is not None:
            space_id = parents.get(str(row[-1])) if row[-1] is not None else None
        else:
            space_id = values.get(_SPACE)
        deleted[_row_key(tracked, row)] = _Deleted(values.get(_BACKEND), space_id or PERSONAL_SPACE_ID)
    return deleted


def _extra_columns(tracked: TrackedModel) -> dict[str, Any]:
    """Local columns the bulk helpers read besides synced fields: a blob's backend, the row's own space."""
    extra: dict[str, Any] = {}
    if tracked is BLOB:
        extra[_BACKEND] = BlobRefModel.backend
    space = _own_space_column(tracked)
    if space is not None:
        extra[_SPACE] = space
    return extra


def _synced_columns(tracked: TrackedModel) -> tuple[Any, ...]:
    columns = tuple(getattr(tracked.model, attribute) for attribute in tracked.columns.values())
    return (*columns, *_extra_columns(tracked).values())


def _as_dict(tracked: TrackedModel, row: Any, offset: int) -> dict[str, Any]:
    names = (*tracked.columns, *_extra_columns(tracked))
    return dict(zip(names, row[offset : offset + len(names)], strict=True))


def _bulk_rows(session: Session, tracked: TrackedModel, where: Any) -> dict[str, dict[str, Any]]:
    keys = _key_columns(tracked)
    statement = select(*keys, *_synced_columns(tracked))
    if where is not None:
        statement = statement.where(where)
    with session.no_autoflush:
        rows = session.execute(statement).all()
    return {_row_key(tracked, row): _as_dict(tracked, row, len(keys)) for row in rows}


def _rows_by_key(session: Session, tracked: TrackedModel, keys: Iterable[str]) -> dict[str, dict[str, Any]]:
    key_columns = _key_columns(tracked)
    wanted = list(keys)
    found: dict[str, dict[str, Any]] = {}
    for start in range(0, len(wanted), 500):
        chunk = wanted[start : start + 500]
        if tracked.key_fields:
            condition = tuple_(*key_columns).in_([split_composite_key(tracked, key) for key in chunk])
        else:
            condition = key_columns[0].in_(chunk)
        statement = select(*key_columns, *_synced_columns(tracked)).where(condition)
        with session.no_autoflush:
            for row in session.execute(statement).all():
                found[_row_key(tracked, row)] = _as_dict(tracked, row, len(key_columns))
    return found


__all__ = [
    "SYNC_APPLY",
    "TRACKED_MODELS",
    "ChangeCapture",
    "configure_change_capture",
    "install_change_capture",
]
