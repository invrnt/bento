"""SQLite adapter for `ThumbnailPackCatalogPort`."""

from __future__ import annotations

from datetime import datetime

from sqlalchemy import func, select
from sqlalchemy.orm import Session, sessionmaker

from bento.adapters.db.engine import session_scope
from bento.adapters.db.models import (
    AssetModel,
    BlobRefModel,
    ThumbnailModel,
    ThumbnailPackEntryModel,
    ThumbnailPackModel,
)
from bento.adapters.repositories.mappers import aware, blob_ref_from_model, blob_ref_to_model
from bento.domain.spaces import PERSONAL_SPACE_ID
from bento.domain.storage import BlobRef
from bento.domain.thumbnail_pack import PackFormat, PackIndexEntry
from bento.ports.thumbnail_packs import PackLookup, PackPrefetchCandidate, UnpackedThumbnailCandidate


class SQLiteThumbnailPackCatalog:
    def __init__(self, session_factory: sessionmaker[Session]) -> None:
        self._session_factory = session_factory

    async def lookup_for_asset(self, asset_id: str) -> PackLookup | None:
        with session_scope(self._session_factory) as session:
            row = session.execute(
                select(ThumbnailPackModel, ThumbnailPackEntryModel, BlobRefModel)
                .join(ThumbnailPackEntryModel, ThumbnailPackEntryModel.pack_id == ThumbnailPackModel.id)
                .join(BlobRefModel, BlobRefModel.id == ThumbnailPackModel.blob_ref_id)
                .where(
                    ThumbnailPackEntryModel.asset_id == asset_id,
                    ThumbnailPackModel.deleted_at.is_(None),
                )
                .order_by(ThumbnailPackModel.created_at.desc(), ThumbnailPackModel.id.desc())
                .limit(1)
            ).first()
            if row is None:
                return None
            pack, entry, blob = row
            return PackLookup(
                pack_id=pack.id,
                blob_ref=blob_ref_from_model(blob),
                asset_id=entry.asset_id,
                width=entry.width,
                height=entry.height,
                fmt=PackFormat.from_label(entry.format) if entry.format else None,
                payload_offset=entry.payload_offset,
                byte_offset=entry.byte_offset,
                byte_length=entry.byte_length,
            )

    async def unpacked_candidates(
        self, *, limit: int = 500, space_id: str = PERSONAL_SPACE_ID
    ) -> tuple[UnpackedThumbnailCandidate, ...]:
        """Assets of one space with a stored thumbnail not yet covered by any active pack, newest `taken_local` first."""
        packed_assets = (
            select(ThumbnailPackEntryModel.asset_id)
            .join(ThumbnailPackModel, ThumbnailPackModel.id == ThumbnailPackEntryModel.pack_id)
            .where(ThumbnailPackModel.deleted_at.is_(None))
        )
        with session_scope(self._session_factory) as session:
            rows = session.execute(
                select(
                    AssetModel.id,
                    AssetModel.taken_local,
                    ThumbnailModel.width,
                    ThumbnailModel.height,
                    ThumbnailModel.created_at,
                    BlobRefModel,
                )
                .join(ThumbnailModel, ThumbnailModel.asset_id == AssetModel.id)
                .join(BlobRefModel, BlobRefModel.id == ThumbnailModel.blob_ref_id)
                .where(
                    AssetModel.space_id == space_id,
                    AssetModel.deleted_at.is_(None),
                    AssetModel.id.not_in(packed_assets),
                )
                .order_by(
                    AssetModel.taken_local.desc().nullslast(),
                    AssetModel.created_at.desc(),
                    AssetModel.id.desc(),
                )
                .limit(max(limit * 2, 1))
            ).all()

            # Pick the smallest thumbnail per asset (preferring 256px micro over legacy 1024px).
            chosen: dict[str, tuple[int, UnpackedThumbnailCandidate]] = {}
            order: list[str] = []
            for asset_id, taken_local, width, height, created_at, blob_model in rows:
                side = max(width or 0, height or 0) or 999999
                candidate = UnpackedThumbnailCandidate(
                    asset_id=asset_id,
                    taken_local=taken_local,
                    thumb_blob_ref=blob_ref_from_model(blob_model),
                    width=width,
                    height=height,
                    created_at=aware(created_at) or created_at,
                )
                existing = chosen.get(asset_id)
                if existing is None:
                    if len(order) >= limit:
                        continue
                    order.append(asset_id)
                    chosen[asset_id] = (side, candidate)
                elif side < existing[0]:
                    chosen[asset_id] = (side, candidate)
            return tuple(chosen[asset_id][1] for asset_id in order)

    async def has_any_pack(self) -> bool:
        with session_scope(self._session_factory) as session:
            count = session.scalar(
                select(func.count()).select_from(ThumbnailPackModel).where(ThumbnailPackModel.deleted_at.is_(None))
            )
            return bool(count)

    async def save_pack(
        self,
        *,
        pack_id: str,
        blob_ref: BlobRef,
        min_taken_local: str | None,
        max_taken_local: str | None,
        entries: tuple[PackIndexEntry, ...],
        payload_offset: int,
        created_at: datetime,
    ) -> None:
        with session_scope(self._session_factory) as session:
            session.merge(blob_ref_to_model(blob_ref, created_at=created_at))
            session.flush()
            pack = ThumbnailPackModel(
                id=pack_id,
                blob_ref_id=blob_ref.id,
                min_taken_local=min_taken_local,
                max_taken_local=max_taken_local,
                entry_count=len(entries),
                created_at=created_at,
                space_id=blob_ref.space_id,
            )
            session.add(pack)
            for item in entries:
                session.add(
                    ThumbnailPackEntryModel(
                        pack_id=pack_id,
                        asset_id=item.asset_id,
                        width=item.width,
                        height=item.height,
                        format=item.fmt.label,
                        payload_offset=payload_offset,
                        byte_offset=item.offset,
                        byte_length=item.length,
                    )
                )

    async def populate_offsets(
        self,
        *,
        pack_id: str,
        entries: tuple[PackIndexEntry, ...],
        payload_offset: int,
    ) -> None:
        with session_scope(self._session_factory) as session:
            existing = {
                row.asset_id: row
                for row in session.scalars(
                    select(ThumbnailPackEntryModel).where(ThumbnailPackEntryModel.pack_id == pack_id)
                )
            }
            for item in entries:
                row = existing.get(item.asset_id)
                if row is None:
                    session.add(
                        ThumbnailPackEntryModel(
                            pack_id=pack_id,
                            asset_id=item.asset_id,
                            width=item.width,
                            height=item.height,
                            format=item.fmt.label,
                            payload_offset=payload_offset,
                            byte_offset=item.offset,
                            byte_length=item.length,
                        )
                    )
                else:
                    row.width = item.width
                    row.height = item.height
                    row.format = item.fmt.label
                    row.payload_offset = payload_offset
                    row.byte_offset = item.offset
                    row.byte_length = item.length

    async def newest_packs(self, *, limit: int = 4) -> tuple[PackPrefetchCandidate, ...]:
        with session_scope(self._session_factory) as session:
            rows = session.execute(
                select(ThumbnailPackModel, BlobRefModel)
                .join(BlobRefModel, BlobRefModel.id == ThumbnailPackModel.blob_ref_id)
                .where(ThumbnailPackModel.deleted_at.is_(None))
                .order_by(
                    ThumbnailPackModel.max_taken_local.desc().nullslast(),
                    ThumbnailPackModel.created_at.desc(),
                    ThumbnailPackModel.id.desc(),
                )
                .limit(max(limit, 1))
            ).all()
            return tuple(
                PackPrefetchCandidate(
                    pack_id=pack.id,
                    blob_ref=blob_ref_from_model(blob),
                    size_bytes=int(blob.size_bytes),
                )
                for pack, blob in rows
            )
