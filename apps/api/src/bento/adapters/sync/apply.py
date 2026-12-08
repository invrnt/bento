"""`SyncApplyPort`: remote ops and snapshot states applied to local tables with field-level LWW.

Every batch is applied in one `sync_apply` transaction (never captured). Foreign keys are off for that
connection so ops referencing entities this device does not have yet are applied as-is (readers treat
unknown parents as root); purges therefore mirror the schema's `ON DELETE` actions explicitly. Search index
writes for `asset_index` ops run after the commit and are journaled in `sync_state` for crash recovery.

Remote clocks are bounded (architecture § Operations): ops and snapshot clocks that are malformed or ahead of
the local clock by more than the allowed skew are skipped (the engine applies the stricter Sync message date
bound first), and stored clocks beyond that bound are treated as absent and overwritten.

The device registry is the trust anchor of key grants (architecture § Devices): a registered `public_key`
never changes, this device's own row only takes `removed_at` from peers, devices are never purged remotely,
a device removed by an accepted keys message is never re-activated, and rows first seen through sync are
flagged for review (`introduced_by`, `first_seen_at`, `reviewed_at` are device-local).

An applier works for one space (`space_id`): its applied batches, field clocks, purge tombstones and space-scoped
state are that space's, rows it creates belong to it, and `device` ops apply only in the personal space (the
device registry is the personal vault's). An op that would change a local row of another space (or attach data
to another space's asset or album) is a cross-space reference and is skipped without recording clocks.
"""

from __future__ import annotations

import json
import logging
from collections.abc import AsyncIterator, Iterator, Mapping
from contextlib import contextmanager
from datetime import datetime
from typing import Any

from sqlalchemy import delete, select, update
from sqlalchemy.orm import Session, sessionmaker

from bento.adapters.db.engine import session_scope
from bento.adapters.db.models import (
    AlbumAssetModel,
    AlbumModel,
    AssetEmbeddingChunkModel,
    AssetEmbeddingModel,
    AssetModel,
    AssetOCRCheckModel,
    AssetSourceModel,
    AssetTextModel,
    BlobPartModel,
    BlobRefModel,
    DeviceModel,
    FolderModel,
    JobModel,
    OCRBlockModel,
    PDFPageModel,
    SyncAppliedBatchModel,
    SyncFieldClockModel,
    SyncPurgedModel,
    SyncStateModel,
    ThumbnailModel,
    ThumbnailPackEntryModel,
    ThumbnailPackModel,
)
from bento.adapters.sync.capture import SYNC_APPLY
from bento.adapters.sync.index_data import AssetIndexData
from bento.adapters.sync.mapping import (
    ALBUM_ITEM,
    ASSET_IDS_FIELD,
    BY_ENTITY,
    PARTS_FIELD,
    REMOTE_OBJECT_KEY_PREFIX,
    REMOVED_FIELD,
    TELEGRAM_BACKEND,
    TrackedModel,
    asset_ids_from_wire,
    from_wire,
    parts_from_wire,
    split_album_item_key,
    split_composite_key,
)
from bento.adapters.sync.records import (
    HlcCursor,
    Now,
    NowMs,
    get_state,
    load_capture_config,
    put_state,
    system_now,
    system_now_ms,
    trusted_clock,
)
from bento.domain.assets import AssetKind, AssetMode, ProcessingState
from bento.domain.devices import DevicePlatform
from bento.domain.spaces import PERSONAL_SPACE_ID
from bento.domain.storage import BlobKind
from bento.domain.sync import SyncEntity, SyncOperation, SyncOpKind
from bento.domain.sync_merge import cycle_breaker, find_folder_cycle
from bento.domain.sync_state import BOOTSTRAP, LAST_NOTICE, PENDING_INDEX_PREFIX, REMOVED_DEVICES
from bento.ports.indexing import SyncIndexTriggerPort
from bento.ports.sync import EntityState

LOGGER = logging.getLogger("bento.sync.apply")

UNNAMED = "Sin nombre"
UNKNOWN_SOURCE = "sync"
"""`introduced_by` of device rows created from data whose sending device is unknown."""
_SNAPSHOT_CHUNK = 500
_ASSET_SCOPED = frozenset(
    {SyncEntity.ASSET_INDEX, SyncEntity.THUMBNAIL, SyncEntity.ALBUM_ITEM, SyncEntity.ASSET_SOURCE}
)


class SQLiteSyncApplier:
    def __init__(
        self,
        session_factory: sessionmaker[Session],
        *,
        space_id: str = PERSONAL_SPACE_ID,
        index: AssetIndexData | None = None,
        on_applied: SyncIndexTriggerPort | None = None,
        now_ms: NowMs = system_now_ms,
        now: Now = system_now,
    ) -> None:
        self._session_factory = session_factory
        self._space_id = space_id
        self._index = index
        self._on_applied = on_applied
        self._now_ms = now_ms
        self._now = now

    @property
    def space_id(self) -> str:
        return self._space_id

    def _journal_key(self, name: str) -> str:
        """Index journal key (device-wide `sync_state`); other spaces get their own names so concurrent loops
        never overwrite each other's journals."""
        if self._space_id == PERSONAL_SPACE_ID:
            return f"{PENDING_INDEX_PREFIX}{name}"
        return f"{PENDING_INDEX_PREFIX}{self._space_id}/{name}"

    def _context(self, session: Session, source: str | None, *, reviewed: bool = False) -> _ApplyContext:
        return _ApplyContext(
            session, space_id=self._space_id, now_ms=self._now_ms, now=self._now, source=source, reviewed=reviewed
        )

    async def apply_batch(
        self,
        batch_id: str,
        message_id: int,
        operations: tuple[SyncOperation, ...],
        *,
        sender: str | None = None,
        sent_at: datetime | None = None,
    ) -> int:
        await self.recover_pending_index()
        journal = self._journal_key(batch_id)
        with self._apply_session() as session:
            if session.get(SyncAppliedBatchModel, (self._space_id, batch_id)) is not None:
                return 0
            context = self._context(session, sender)
            applied = 0
            for operation in sorted(operations, key=lambda item: item.hlc):
                applied += context.apply_op(operation)
            if sender is not None:
                context.mark_seen(sender, sent_at or context.now)
            context.finish(journal_key=journal)
            session.add(
                SyncAppliedBatchModel(
                    space_id=self._space_id, batch_id=batch_id, message_id=message_id, applied_at=self._now()
                )
            )
        await self._write_index(journal, context.index_work, context.purged_assets)
        if self._on_applied is not None and (
            context.touched_assets or context.preview_assets or context.text_updated_assets or context.embedded_assets
        ):
            try:
                await self._on_applied.on_batch_applied(
                    touched_assets=frozenset(context.touched_assets),
                    preview_assets=frozenset(context.preview_assets),
                    text_updated_assets=frozenset(context.text_updated_assets),
                    embedded_assets=frozenset(context.embedded_assets),
                )
            except Exception as exc:  # noqa: BLE001 - post-sync indexing trigger must not fail an applied batch
                LOGGER.warning("Post-sync indexing trigger failed for batch %s: %s", batch_id, exc)
        return applied

    async def apply_snapshot(
        self, states: AsyncIterator[EntityState], purged: tuple[tuple[str, str, str], ...], *, source: str | None = None
    ) -> int:
        await self.recover_pending_index()
        journal = self._journal_key("snapshot-purged")
        with self._apply_session() as session:
            context = self._context(session, source, reviewed=True)
            for entity, entity_id, hlc in purged:
                context.apply_tombstone(SyncEntity(entity), entity_id, hlc)
            context.finish(journal_key=journal)
        await self._write_index(journal, context.index_work, context.purged_assets)

        applied = 0
        chunk: list[EntityState] = []
        async for state in states:
            chunk.append(state)
            if len(chunk) >= _SNAPSHOT_CHUNK:
                applied += await self._apply_states(chunk, source)
                chunk = []
        if chunk:
            applied += await self._apply_states(chunk, source)
        if self._on_applied is not None:
            try:
                await self._on_applied.on_snapshot_applied()
            except Exception as exc:  # noqa: BLE001 - post-sync indexing trigger must not fail an applied snapshot
                LOGGER.warning("Post-sync indexing trigger failed after snapshot: %s", exc)
        return applied

    async def _apply_states(self, states: list[EntityState], source: str | None) -> int:
        journal = self._journal_key("snapshot")
        with self._apply_session() as session:
            context = self._context(session, source, reviewed=True)
            applied = sum(context.apply_state(state) for state in states)
            context.finish(journal_key=journal)
        await self._write_index(journal, context.index_work, context.purged_assets)
        return applied

    async def recover_pending_index(self) -> None:
        """Finish search index writes journaled by a batch whose process stopped right after committing.

        Journals of every space are recovered: index writes are device-wide and idempotent."""
        with session_scope(self._session_factory) as session:
            rows = list(
                session.scalars(select(SyncStateModel).where(SyncStateModel.key.startswith(PENDING_INDEX_PREFIX)))
            )
            journals = [(row.key, row.value) for row in rows]
        for key, value in journals:
            try:
                data = json.loads(value)
                work = {str(asset_id): dict(fields) for asset_id, fields in data.get("index", {}).items()}
                purged = [str(asset_id) for asset_id in data.get("purged", [])]
            except (ValueError, AttributeError, TypeError):
                work, purged = {}, []
            await self._write_index(key, work, purged)

    async def _write_index(self, journal_key: str, work: Mapping[str, Mapping[str, Any]], purged: list[str]) -> None:
        if self._index is not None:
            for asset_id, fields in work.items():
                await self._index.write(asset_id, fields)
            for asset_id in purged:
                await self._index.remove(asset_id)
        with session_scope(self._session_factory) as session:
            session.execute(delete(SyncStateModel).where(SyncStateModel.key == journal_key))

    @contextmanager
    def _apply_session(self) -> Iterator[Session]:
        engine = self._session_factory.kw["bind"]
        with engine.connect() as connection:
            connection.exec_driver_sql("PRAGMA foreign_keys=OFF")
            connection.commit()
            try:
                session = self._session_factory(bind=connection, info={SYNC_APPLY: True})
                try:
                    yield session
                    session.commit()
                except BaseException:
                    session.rollback()
                    raise
                finally:
                    session.close()
            finally:
                connection.exec_driver_sql("PRAGMA foreign_keys=ON")
                connection.commit()


class _ApplyContext:
    """State of one apply transaction."""

    def __init__(
        self,
        session: Session,
        *,
        space_id: str,
        now_ms: NowMs,
        now: Now,
        source: str | None = None,
        reviewed: bool = False,
    ) -> None:
        self.session = session
        self.space_id = space_id
        self._personal = space_id == PERSONAL_SPACE_ID
        self.now: datetime = now()
        self._now = now
        self._now_ms = now_ms
        self._at_ms = now_ms()
        config = load_capture_config(session)
        self._device_id = config.device_id if config is not None else None
        self._hlc = HlcCursor(session, config.device_id, now_ms=now_ms, now=now) if config is not None else None
        self._source = source
        # Devices first seen in a snapshot or while bootstrapping predate this device: nothing to review.
        self._reviewed = reviewed or get_state(session, BOOTSTRAP, space_id=space_id) is not None
        self._removed_devices: frozenset[str] | None = None
        self._clocks: dict[tuple[str, str], dict[str, SyncFieldClockModel]] = {}
        self._purged: dict[tuple[str, str], bool] = {}
        self._max_hlc = ""
        self.touched_folders: set[str] = set()
        self.touched_assets: set[str] = set()
        self.preview_assets: set[str] = set()
        self.text_updated_assets: set[str] = set()
        self.embedded_assets: set[str] = set()
        self.index_work: dict[str, dict[str, Any]] = {}
        self.purged_assets: list[str] = []
        self.notices: list[dict[str, Any]] = []

    # Ops

    def apply_op(self, operation: SyncOperation) -> int:
        if not self._in_scope(operation.entity):
            return 0
        if not self._trusted(operation.hlc):
            LOGGER.warning("Integrity: skipped a %s op whose clock runs ahead of this device", operation.entity.value)
            return 0
        self._observe(operation.hlc)
        if self.is_purged(operation.entity, operation.entity_id):
            return 0
        if operation.kind == SyncOpKind.PURGE:
            if operation.entity == SyncEntity.DEVICE:
                LOGGER.warning("Integrity: ignored a remote purge of a registered device")
                return 0
            return self.purge(operation.entity, operation.entity_id, operation.hlc)
        clocks = self._clock_rows(operation.entity, operation.entity_id)
        accepted = {
            name: value for name, value in operation.fields.items() if self._local_clock(clocks, name) < operation.hlc
        }
        if not accepted:
            return 0
        written = self._write(operation.entity, operation.entity_id, accepted)
        for name in written:
            self._set_clock(operation.entity, operation.entity_id, name, operation.hlc)
        return len(written)

    def apply_state(self, state: EntityState) -> int:
        if not self._in_scope(state.entity):
            return 0
        snapshot_clocks = {name: clock for name, clock in state.clocks.items() if self._trusted(clock)}
        if len(snapshot_clocks) != len(state.clocks):
            LOGGER.warning("Integrity: skipped snapshot fields of a %s with untrusted clocks", state.entity.value)
        for clock in snapshot_clocks.values():
            self._observe(clock)
        if self.is_purged(state.entity, state.entity_id):
            return 0
        clocks = self._clock_rows(state.entity, state.entity_id)
        fresh = not clocks and not self._exists(state.entity, state.entity_id)
        accepted: dict[str, Any] = {}
        for name, value in state.fields.items():
            if name in state.clocks and name not in snapshot_clocks:
                continue
            snapshot_clock = snapshot_clocks.get(name)
            if (snapshot_clock is not None and snapshot_clock > self._local_clock(clocks, name)) or (
                snapshot_clock is None and fresh
            ):
                accepted[name] = value
        if not accepted:
            return 0
        written = self._write(state.entity, state.entity_id, accepted)
        for name in written:
            if name in snapshot_clocks:
                self._set_clock(state.entity, state.entity_id, name, snapshot_clocks[name])
        return len(written)

    def apply_tombstone(self, entity: SyncEntity, entity_id: str, hlc: str) -> int:
        """A snapshot's purge record: same rules as a remote purge op."""
        if not self._trusted(hlc):
            LOGGER.warning("Integrity: skipped a snapshot tombstone with an untrusted clock")
            return 0
        if entity == SyncEntity.DEVICE:
            if self._personal:
                LOGGER.warning("Integrity: ignored a snapshot tombstone of a registered device")
            return 0
        return self.purge(entity, entity_id, hlc)

    def _in_scope(self, entity: SyncEntity) -> bool:
        """Device registry ops belong to the personal space; other spaces ignore them."""
        return self._personal or entity != SyncEntity.DEVICE

    def mark_seen(self, device_id: str, at: datetime) -> None:
        """`last_seen_at` is device-local: only the time this device last received a batch from that peer."""
        row = self.session.get(DeviceModel, device_id)
        if row is None:
            return
        current = row.last_seen_at
        if current is not None and current.tzinfo is None:
            current = current.replace(tzinfo=at.tzinfo)
        if current is None or at > current:
            row.last_seen_at = at

    def finish(self, *, journal_key: str) -> None:
        self._repair_folders()
        if self._hlc is not None and self._max_hlc:
            self._hlc.observe(self._max_hlc)
        if self.notices:
            put_state(self.session, LAST_NOTICE, json.dumps(self.notices[-1], sort_keys=True), self.now)
        if self.index_work or self.purged_assets:
            journal = {"index": self.index_work, "purged": self.purged_assets}
            put_state(self.session, journal_key, json.dumps(journal, sort_keys=True), self.now)

    # Purges

    def is_purged(self, entity: SyncEntity, entity_id: str) -> bool:
        key = (entity.value, entity_id)
        if key not in self._purged:
            self._purged[key] = self.session.get(SyncPurgedModel, (self.space_id, *key)) is not None
        if self._purged[key]:
            return True
        if entity == SyncEntity.ASSET_INDEX:
            return self.is_purged(SyncEntity.ASSET, entity_id)
        return False

    def purge(self, entity: SyncEntity, entity_id: str, hlc: str) -> int:
        key = (entity.value, entity_id)
        if self.is_purged(entity, entity_id) and self._purged.get(key):
            return 0
        if self._foreign_target(entity, entity_id):
            LOGGER.warning("Integrity: ignored a %s purge that targets another space", entity.value)
            return 0
        self._observe(hlc)
        self.session.add(
            SyncPurgedModel(
                space_id=self.space_id, entity=entity.value, entity_id=entity_id, hlc=hlc, purged_at=self.now
            )
        )
        self._purged[key] = True
        self.session.execute(
            delete(SyncFieldClockModel).where(
                SyncFieldClockModel.space_id == self.space_id,
                SyncFieldClockModel.entity == entity.value,
                SyncFieldClockModel.entity_id == entity_id,
            )
        )
        self._clocks.pop(key, None)
        self.session.flush()
        _CASCADES[entity](self, entity_id)
        return 1

    def _purge_folder(self, folder_id: str) -> None:
        space = self.space_id
        self.session.execute(
            update(FolderModel)
            .where(FolderModel.parent_id == folder_id, FolderModel.space_id == space)
            .values(parent_id=None)
        )
        self.session.execute(
            update(AssetModel)
            .where(AssetModel.folder_id == folder_id, AssetModel.space_id == space)
            .values(folder_id=None)
        )
        self.session.execute(delete(FolderModel).where(FolderModel.id == folder_id, FolderModel.space_id == space))

    def _purge_asset(self, asset_id: str) -> None:
        # Chunk vectors go explicitly, in every space: the FK cascade only runs with `PRAGMA foreign_keys` on.
        # The `vec0` search rows follow after commit (`AssetIndexData.remove` through `purged_assets`).
        for model in (
            ThumbnailModel,
            AlbumAssetModel,
            AssetSourceModel,
            AssetTextModel,
            AssetOCRCheckModel,
            OCRBlockModel,
            PDFPageModel,
            AssetEmbeddingChunkModel,
            AssetEmbeddingModel,
        ):
            self.session.execute(delete(model).where(model.asset_id == asset_id))
        self.session.execute(
            update(BlobRefModel)
            .where(BlobRefModel.asset_id == asset_id, BlobRefModel.space_id == self.space_id)
            .values(asset_id=None)
        )
        self.session.execute(update(JobModel).where(JobModel.asset_id == asset_id).values(asset_id=None))
        self.session.execute(delete(AssetModel).where(AssetModel.id == asset_id, AssetModel.space_id == self.space_id))
        self.purged_assets.append(asset_id)
        self.index_work.pop(asset_id, None)
        self.touched_assets.discard(asset_id)
        self.preview_assets.discard(asset_id)
        self.text_updated_assets.discard(asset_id)
        self.embedded_assets.discard(asset_id)

    def _purge_album(self, album_id: str) -> None:
        self.session.execute(delete(AlbumAssetModel).where(AlbumAssetModel.album_id == album_id))
        self.session.execute(delete(AlbumModel).where(AlbumModel.id == album_id, AlbumModel.space_id == self.space_id))

    def _purge_album_item(self, key: str) -> None:
        try:
            album_id, asset_id = split_album_item_key(key)
        except ValueError:
            return
        self.session.execute(
            delete(AlbumAssetModel).where(AlbumAssetModel.album_id == album_id, AlbumAssetModel.asset_id == asset_id)
        )

    def _purge_asset_source(self, key: str) -> None:
        try:
            asset_id, device_id, kind, label = split_composite_key(BY_ENTITY[SyncEntity.ASSET_SOURCE], key)
        except ValueError:
            return
        self.session.execute(
            delete(AssetSourceModel).where(
                AssetSourceModel.asset_id == asset_id,
                AssetSourceModel.device_id == device_id,
                AssetSourceModel.kind == kind,
                AssetSourceModel.label == label,
            )
        )

    def _purge_blob(self, blob_id: str) -> None:
        self.session.execute(delete(BlobPartModel).where(BlobPartModel.blob_ref_id == blob_id))
        self.session.execute(
            update(ThumbnailModel).where(ThumbnailModel.blob_ref_id == blob_id).values(blob_ref_id=None)
        )
        self.session.execute(
            delete(BlobRefModel).where(BlobRefModel.id == blob_id, BlobRefModel.space_id == self.space_id)
        )

    def _purge_thumbnail(self, thumbnail_id: str) -> None:
        self.session.execute(delete(ThumbnailModel).where(ThumbnailModel.id == thumbnail_id))

    def _purge_thumbnail_pack(self, pack_id: str) -> None:
        self.session.execute(delete(ThumbnailPackEntryModel).where(ThumbnailPackEntryModel.pack_id == pack_id))
        self.session.execute(
            delete(ThumbnailPackModel).where(
                ThumbnailPackModel.id == pack_id, ThumbnailPackModel.space_id == self.space_id
            )
        )

    def _purge_asset_index(self, asset_id: str) -> None:
        self.index_work.pop(asset_id, None)
        self.purged_assets.append(asset_id)

    def _purge_device(self, device_id: str) -> None:
        self.session.execute(delete(DeviceModel).where(DeviceModel.id == device_id))

    # Field writes

    def _write(self, entity: SyncEntity, entity_id: str, fields: dict[str, Any]) -> set[str]:
        if entity == SyncEntity.ASSET_INDEX:
            if self._foreign_asset(entity_id):
                LOGGER.warning("Integrity: ignored an asset_index op for an asset of another space")
                return set()
            self.index_work.setdefault(entity_id, {}).update(fields)
            if "ocr_text" in fields or "pdf_pages" in fields:
                self.text_updated_assets.add(entity_id)
            if "embedding" in fields:
                self.embedded_assets.add(entity_id)
            return set(fields)
        if entity == SyncEntity.ALBUM_ITEM:
            return self._write_album_item(entity_id, fields)
        tracked = BY_ENTITY[entity]
        key_values: dict[str, str] = {}
        if tracked.key_fields:
            try:
                key_values = dict(zip(tracked.key_fields, split_composite_key(tracked, entity_id), strict=True))
            except ValueError:
                LOGGER.warning("Skipped a %s op with a malformed key", entity.value)
                return set()
        values: dict[str, Any] = {}
        for name, value in fields.items():
            if name == PARTS_FIELD:
                continue
            try:
                converted = from_wire(tracked, name, value)
            except (TypeError, ValueError):
                LOGGER.warning("Skipped a malformed %s.%s value", entity.value, name)
                continue
            if converted is None and name in _REQUIRED.get(entity, ()):
                continue
            if name in key_values and converted != key_values[name]:
                LOGGER.warning("Skipped a %s.%s value that disagrees with its key", entity.value, name)
                continue
            values[name] = converted
        parts = None
        if entity == SyncEntity.BLOB and PARTS_FIELD in fields:
            try:
                parts = parts_from_wire(entity_id, fields[PARTS_FIELD])
            except (KeyError, TypeError, ValueError):
                LOGGER.warning("Skipped malformed blob parts")
        pack_entries = None
        if entity == SyncEntity.THUMBNAIL_PACK and ASSET_IDS_FIELD in fields:
            try:
                pack_entries = asset_ids_from_wire(entity_id, fields[ASSET_IDS_FIELD])
            except (KeyError, TypeError, ValueError):
                LOGGER.warning("Skipped malformed thumbnail_pack asset_ids")
        if entity == SyncEntity.DEVICE:
            values = self._device_values(entity_id, values)
        if not values and parts is None and pack_entries is None:
            return set()
        scoped_asset = key_values.get("asset_id") or values.get("asset_id")
        if isinstance(scoped_asset, str) and scoped_asset and self._foreign_asset(scoped_asset):
            LOGGER.warning("Integrity: ignored a %s op that references an asset of another space", entity.value)
            return set()
        if entity in _ASSET_SCOPED and self.is_purged(SyncEntity.ASSET, str(scoped_asset or "")):
            return set(values)
        row = self.session.get(tracked.model, _primary_key(tracked, entity_id, key_values))
        if row is not None and self._foreign_row(row):
            LOGGER.warning("Integrity: ignored a %s op for a row of another space", entity.value)
            return set()
        created = row is None
        if row is None:
            row = _CREATORS[entity](entity_id, self.now)
            if isinstance(row, _SPACED_MODELS):
                row.space_id = self.space_id
            if isinstance(row, DeviceModel):
                row.introduced_by = self._source or UNKNOWN_SOURCE
                row.first_seen_at = self.now
                row.reviewed_at = self.now if self._reviewed else None
            self.session.add(row)
        for name, value in values.items():
            if name not in key_values:
                setattr(row, tracked.columns[name], value)
        if hasattr(row, "updated_at"):
            row.updated_at = self.now
        if parts is not None:
            _replace_parts(row, parts)
        if pack_entries is not None:
            _replace_pack_entries(row, pack_entries)
        if created:
            self.session.flush()  # later ops of this batch find the row through `Session.get`
        if entity == SyncEntity.FOLDER and "parent_id" in values:
            self.touched_folders.add(entity_id)
        if entity == SyncEntity.ASSET:
            self.touched_assets.add(entity_id)
        elif entity == SyncEntity.ASSET_SOURCE:
            asset_id = key_values.get("asset_id") or values.get("asset_id")
            if isinstance(asset_id, str) and asset_id:
                self.touched_assets.add(asset_id)
        elif (
            entity == SyncEntity.BLOB
            and isinstance(row, BlobRefModel)
            and row.kind == BlobKind.PREVIEW.value
            and row.asset_id
        ):
            self.preview_assets.add(row.asset_id)
        return (
            set(values)
            | ({PARTS_FIELD} if parts is not None else set())
            | ({ASSET_IDS_FIELD} if pack_entries is not None else set())
        )

    def _write_album_item(self, key: str, fields: dict[str, Any]) -> set[str]:
        try:
            album_id, asset_id = split_album_item_key(key)
        except ValueError:
            return set()
        written = {name for name in fields if name in {"album_id", "asset_id"}}
        removed = fields.get(REMOVED_FIELD)
        if REMOVED_FIELD in fields and not isinstance(removed, bool):
            removed = None
        created_at = None
        if "created_at" in fields:
            try:
                created_at = from_wire(ALBUM_ITEM, "created_at", fields["created_at"])
                written.add("created_at")
            except (TypeError, ValueError):
                created_at = None
        if self._foreign_album_item(album_id, asset_id):
            LOGGER.warning("Integrity: ignored an album_item op that references another space")
            return set()
        row = self.session.get(AlbumAssetModel, (album_id, asset_id))
        if removed is None:
            removed = row is None and REMOVED_FIELD in self._clock_rows(SyncEntity.ALBUM_ITEM, key)
        else:
            written.add(REMOVED_FIELD)
        if removed or self.is_purged(SyncEntity.ASSET, asset_id) or self.is_purged(SyncEntity.ALBUM, album_id):
            if row is not None:
                self.session.delete(row)
            return written
        if row is None:
            row = AlbumAssetModel(album_id=album_id, asset_id=asset_id, created_at=created_at or self.now)
            self.session.add(row)
            self.session.flush()
        elif created_at is not None:
            row.created_at = created_at
        return written

    def _device_values(self, device_id: str, values: dict[str, Any]) -> dict[str, Any]:
        """Registry rules for remote device data; dropped fields keep their local clocks."""
        row = self.session.get(DeviceModel, device_id)
        if device_id == self._device_id or (row is not None and row.is_current):
            # Peers may tell this device it was removed; nothing else about it is theirs to change.
            allowed = {name: value for name, value in values.items() if name == "removed_at"} if row is not None else {}
            if set(values) - set(allowed):
                LOGGER.warning("Integrity: ignored remote changes to this device's own registry row")
            return allowed
        kept = dict(values)
        if row is not None and row.public_key and "public_key" in kept and kept["public_key"] != row.public_key:
            LOGGER.warning("Integrity: ignored a remote change of a registered device public key")
            kept.pop("public_key")
        if "removed_at" in kept and kept["removed_at"] is None and device_id in self._removed_device_ids():
            LOGGER.warning("Integrity: ignored a remote re-activation of a removed device")
            kept.pop("removed_at")
        return kept

    def _removed_device_ids(self) -> frozenset[str]:
        if self._removed_devices is None:
            value = get_state(self.session, REMOVED_DEVICES, space_id=self.space_id)
            try:
                stored = json.loads(value) if value is not None else []
            except ValueError:
                stored = []
            self._removed_devices = (
                frozenset(item for item in stored if isinstance(item, str)) if isinstance(stored, list) else frozenset()
            )
        return self._removed_devices

    # Cross-space references

    def _foreign_asset(self, asset_id: str) -> bool:
        """The asset exists here and belongs to another space (an unknown asset is not foreign)."""
        row = self.session.get(AssetModel, asset_id)
        return row is not None and row.space_id != self.space_id

    def _foreign_row(self, row: Any) -> bool:
        """A loaded row of another space: by its own `space_id`, else (thumbnails, asset sources) by its asset's."""
        space_id = getattr(row, "space_id", None)
        if isinstance(space_id, str):
            return space_id != self.space_id
        asset_id = getattr(row, "asset_id", None)
        return isinstance(asset_id, str) and bool(asset_id) and self._foreign_asset(asset_id)

    def _foreign_album_item(self, album_id: str, asset_id: str) -> bool:
        album = self.session.get(AlbumModel, album_id)
        return (album is not None and album.space_id != self.space_id) or self._foreign_asset(asset_id)

    def _foreign_target(self, entity: SyncEntity, entity_id: str) -> bool:
        """Whether a purge of this entity would remove rows of another space."""
        if entity == SyncEntity.ASSET_INDEX:
            return self._foreign_asset(entity_id)
        if entity == SyncEntity.DEVICE:
            return False
        try:
            if entity == SyncEntity.ALBUM_ITEM:
                return self._foreign_album_item(*split_album_item_key(entity_id))
            tracked = BY_ENTITY[entity]
            key: Any = split_composite_key(tracked, entity_id) if tracked.key_fields else entity_id
        except ValueError:
            return False
        row = self.session.get(tracked.model, key)
        return row is not None and self._foreign_row(row)

    def _exists(self, entity: SyncEntity, entity_id: str) -> bool:
        if entity == SyncEntity.ASSET_INDEX:
            return False
        if entity == SyncEntity.ALBUM_ITEM:
            try:
                return self.session.get(AlbumAssetModel, split_album_item_key(entity_id)) is not None
            except ValueError:
                return False
        tracked = BY_ENTITY[entity]
        if tracked.key_fields:
            try:
                return self.session.get(tracked.model, split_composite_key(tracked, entity_id)) is not None
            except ValueError:
                return False
        return self.session.get(tracked.model, entity_id) is not None

    # Clocks and HLC

    def _clock_rows(self, entity: SyncEntity, entity_id: str) -> dict[str, SyncFieldClockModel]:
        key = (entity.value, entity_id)
        cached = self._clocks.get(key)
        if cached is None:
            cached = {
                row.field: row
                for row in self.session.scalars(
                    select(SyncFieldClockModel).where(
                        SyncFieldClockModel.space_id == self.space_id,
                        SyncFieldClockModel.entity == entity.value,
                        SyncFieldClockModel.entity_id == entity_id,
                    )
                )
            }
            self._clocks[key] = cached
        return cached

    def _set_clock(self, entity: SyncEntity, entity_id: str, name: str, hlc: str) -> None:
        clocks = self._clock_rows(entity, entity_id)
        row = clocks.get(name)
        if row is None:
            row = SyncFieldClockModel(
                space_id=self.space_id, entity=entity.value, entity_id=entity_id, field=name, hlc=hlc
            )
            self.session.add(row)
            clocks[name] = row
        elif row.hlc < hlc or not self._trusted(row.hlc):
            row.hlc = hlc

    def _local_clock(self, clocks: Mapping[str, SyncFieldClockModel], name: str) -> str:
        """The stored clock of a field; an untrusted (poisoned) one counts as absent so newer ops repair it."""
        row = clocks.get(name)
        return row.hlc if row is not None and self._trusted(row.hlc) else ""

    def _trusted(self, hlc: str) -> bool:
        return trusted_clock(hlc, self._at_ms)

    def _observe(self, hlc: str) -> None:
        if hlc > self._max_hlc and self._trusted(hlc):
            self._max_hlc = hlc

    # Folder cycles

    def _repair_folders(self) -> None:
        if not self.touched_folders:
            return
        self.session.flush()

        def parent_of(folder_id: str) -> str | None:
            row = self.session.get(FolderModel, folder_id)
            return row.parent_id if row is not None and row.space_id == self.space_id else None

        for folder_id in sorted(self.touched_folders):
            row = self.session.get(FolderModel, folder_id)
            if row is None or row.parent_id is None or row.space_id != self.space_id:
                continue
            if self.is_purged(SyncEntity.FOLDER, row.parent_id):
                self._move_to_root(row, "purged_parent")
                continue
            while (cycle := find_folder_cycle(folder_id, parent_of)) is not None:
                clocks = {
                    member: (self._clock_rows(SyncEntity.FOLDER, member).get("parent_id") or _NO_CLOCK).hlc
                    for member in cycle
                }
                breaker = self.session.get(FolderModel, cycle_breaker(cycle, clocks))
                if breaker is None:
                    break
                self._move_to_root(breaker, "cycle")

    def _move_to_root(self, row: FolderModel, reason: str) -> None:
        row.parent_id = None
        row.updated_at = self.now
        self.notices.append(
            {"kind": "folder_moved_to_root", "folder_id": row.id, "reason": reason, "at": self.now.isoformat()}
        )
        LOGGER.info("Moved a synced folder to the root (%s)", reason)
        self.session.flush()


class _NoClock:
    hlc = ""


_NO_CLOCK = _NoClock()

_REQUIRED: Mapping[SyncEntity, frozenset[str]] = {
    SyncEntity.FOLDER: frozenset({"name", "created_at"}),
    SyncEntity.ASSET: frozenset(
        {
            "kind",
            "mode",
            "filename",
            "original_filename",
            "mime_type",
            "size_bytes",
            "sha256",
            "favorite",
            "created_at",
            "placement",
            "rotation",
        }
    ),
    SyncEntity.ALBUM: frozenset({"title", "created_at"}),
    SyncEntity.BLOB: frozenset({"kind", "size_bytes", "encryption_mode", "format_version"}),
    SyncEntity.THUMBNAIL: frozenset({"asset_id"}),
    SyncEntity.THUMBNAIL_PACK: frozenset({"entry_count", "created_at"}),
    SyncEntity.DEVICE: frozenset({"name", "platform", "public_key", "added_at"}),
    SyncEntity.ASSET_SOURCE: frozenset({"asset_id", "device_id", "kind", "label", "added_at"}),
}
"""Non-nullable columns: a null wire value is ignored instead of breaking the transaction."""


def _primary_key(tracked: TrackedModel, entity_id: str, key_values: Mapping[str, str]) -> Any:
    if tracked.key_fields:
        return tuple(key_values[name] for name in tracked.key_fields)
    return entity_id


def _replace_parts(row: BlobRefModel, parts: list[BlobPartModel]) -> None:
    existing = {part.part_index: part for part in row.parts}
    wanted = {part.part_index: part for part in parts}
    for index, part in existing.items():
        if index not in wanted:
            row.parts.remove(part)
    for index, part in sorted(wanted.items()):
        current = existing.get(index)
        if current is None:
            row.parts.append(part)
        else:
            current.channel_id = part.channel_id
            current.message_id = part.message_id
            current.size_bytes = part.size_bytes


def _replace_pack_entries(row: ThumbnailPackModel, entries: list[ThumbnailPackEntryModel]) -> None:
    existing = {entry.asset_id: entry for entry in row.entries}
    wanted = {entry.asset_id: entry for entry in entries}
    for asset_id, entry in list(existing.items()):
        if asset_id not in wanted:
            row.entries.remove(entry)
    for asset_id, entry in sorted(wanted.items()):
        if asset_id not in existing:
            row.entries.append(entry)


def _new_folder(entity_id: str, now: datetime) -> FolderModel:
    return FolderModel(id=entity_id, name=UNNAMED, parent_id=None, created_at=now, updated_at=now)


def _new_asset(entity_id: str, now: datetime) -> AssetModel:
    return AssetModel(
        id=entity_id,
        kind=AssetKind.OTHER.value,
        mode=AssetMode.DRIVE.value,
        folder_id=None,
        filename=UNNAMED,
        original_filename=UNNAMED,
        mime_type="application/octet-stream",
        size_bytes=0,
        sha256="0" * 64,
        processing_state=ProcessingState.INDEXED.value,
        favorite=False,
        created_at=now,
        updated_at=now,
    )


def _new_album(entity_id: str, now: datetime) -> AlbumModel:
    return AlbumModel(id=entity_id, title=UNNAMED, created_at=now, updated_at=now)


def _new_blob(entity_id: str, now: datetime) -> BlobRefModel:
    return BlobRefModel(
        id=entity_id,
        asset_id=None,
        backend=TELEGRAM_BACKEND,
        kind="original",
        object_key=f"{REMOTE_OBJECT_KEY_PREFIX}{entity_id}",
        size_bytes=0,
        encryption_mode="none",
        format_version=1,
        created_at=now,
    )


def _new_thumbnail(entity_id: str, now: datetime) -> ThumbnailModel:
    return ThumbnailModel(id=entity_id, asset_id="", blob_ref_id=None, created_at=now)


def _new_thumbnail_pack(entity_id: str, now: datetime) -> ThumbnailPackModel:
    return ThumbnailPackModel(id=entity_id, blob_ref_id=None, entry_count=0, created_at=now)


def _new_asset_source(entity_id: str, now: datetime) -> AssetSourceModel:
    asset_id, device_id, kind, label = split_composite_key(BY_ENTITY[SyncEntity.ASSET_SOURCE], entity_id)
    return AssetSourceModel(
        asset_id=asset_id, device_id=device_id, kind=kind, label=label, bucket_kind=None, added_at=now
    )


def _new_device(entity_id: str, now: datetime) -> DeviceModel:
    return DeviceModel(
        id=entity_id, name=UNNAMED, platform=DevicePlatform.OTHER.value, public_key="", added_at=now, is_current=False
    )


_CREATORS = {
    SyncEntity.FOLDER: _new_folder,
    SyncEntity.ASSET: _new_asset,
    SyncEntity.ALBUM: _new_album,
    SyncEntity.BLOB: _new_blob,
    SyncEntity.THUMBNAIL: _new_thumbnail,
    SyncEntity.THUMBNAIL_PACK: _new_thumbnail_pack,
    SyncEntity.DEVICE: _new_device,
    SyncEntity.ASSET_SOURCE: _new_asset_source,
}

_SPACED_MODELS = (FolderModel, AssetModel, AlbumModel, BlobRefModel, ThumbnailPackModel)
"""Models whose rows carry `space_id` (the others follow their asset, album or the personal registry)."""

_CASCADES = {
    SyncEntity.FOLDER: _ApplyContext._purge_folder,
    SyncEntity.ASSET: _ApplyContext._purge_asset,
    SyncEntity.ALBUM: _ApplyContext._purge_album,
    SyncEntity.ALBUM_ITEM: _ApplyContext._purge_album_item,
    SyncEntity.BLOB: _ApplyContext._purge_blob,
    SyncEntity.THUMBNAIL: _ApplyContext._purge_thumbnail,
    SyncEntity.THUMBNAIL_PACK: _ApplyContext._purge_thumbnail_pack,
    SyncEntity.ASSET_INDEX: _ApplyContext._purge_asset_index,
    SyncEntity.DEVICE: _ApplyContext._purge_device,
    SyncEntity.ASSET_SOURCE: _ApplyContext._purge_asset_source,
}
