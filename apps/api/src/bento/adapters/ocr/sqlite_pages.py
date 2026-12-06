from __future__ import annotations

from collections.abc import Sequence
from datetime import datetime

from sqlalchemy import delete, select
from sqlalchemy.orm import Session, sessionmaker

from bento.adapters.repositories.batching import chunks
from bento.adapters.repositories.ids import new_id
from bento.domain.sync import SyncEntity
from bento.infrastructure.db.engine import session_scope
from bento.infrastructure.db.models import (
    AssetOCRCheckModel,
    OCRBlockModel,
    PDFPageModel,
    SyncFieldClockModel,
)
from bento.ports.repositories import ClockPort


class SQLitePDFPageTextCatalog:
    def __init__(self, session_factory: sessionmaker[Session], clock: ClockPort) -> None:
        self._session_factory = session_factory
        self._clock = clock

    async def save_page_text(self, *, asset_id: str, page_number: int, text: str) -> None:
        with session_scope(self._session_factory) as session:
            session.execute(
                delete(PDFPageModel).where(
                    PDFPageModel.asset_id == asset_id,
                    PDFPageModel.page_number == page_number,
                )
            )
            session.add(
                PDFPageModel(
                    id=new_id("pdfpage"),
                    asset_id=asset_id,
                    page_number=page_number,
                    text=text,
                    created_at=self._clock.now(),
                )
            )


class SQLiteOCRCompletionStore:
    """`OCRCompletionPort` backed by local checks, synced `asset_index.ocr_text` clocks, and `ocr_blocks`."""

    def __init__(self, session_factory: sessionmaker[Session]) -> None:
        self._session_factory = session_factory

    async def has_ocr_completed(self, asset_id: str) -> bool:
        return asset_id in await self.assets_with_ocr_completed((asset_id,))

    async def assets_with_ocr_completed(self, asset_ids: Sequence[str]) -> frozenset[str]:
        if not asset_ids:
            return frozenset()
        completed: set[str] = set()
        with session_scope(self._session_factory) as session:
            for batch in chunks(asset_ids):
                completed.update(
                    session.scalars(
                        select(AssetOCRCheckModel.asset_id).where(AssetOCRCheckModel.asset_id.in_(batch))
                    )
                )
                remaining = [asset_id for asset_id in batch if asset_id not in completed]
                if not remaining:
                    continue
                completed.update(
                    session.scalars(
                        select(SyncFieldClockModel.entity_id).where(
                            SyncFieldClockModel.entity == SyncEntity.ASSET_INDEX.value,
                            SyncFieldClockModel.entity_id.in_(remaining),
                            SyncFieldClockModel.field == "ocr_text",
                        )
                    )
                )
                remaining = [asset_id for asset_id in remaining if asset_id not in completed]
                if not remaining:
                    continue
                completed.update(
                    session.scalars(
                        select(OCRBlockModel.asset_id)
                        .where(OCRBlockModel.asset_id.in_(remaining))
                        .distinct()
                    )
                )
        return frozenset(completed)

    async def mark_ocr_checked(self, asset_id: str, at: datetime) -> None:
        with session_scope(self._session_factory) as session:
            session.merge(AssetOCRCheckModel(asset_id=asset_id, checked_at=at))
