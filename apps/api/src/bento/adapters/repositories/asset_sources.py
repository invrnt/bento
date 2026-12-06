from __future__ import annotations

from collections.abc import Sequence

from sqlalchemy import select
from sqlalchemy.orm import Session, sessionmaker

from bento.adapters.repositories.batching import chunks
from bento.adapters.repositories.mappers import asset_source_from_model, asset_source_to_model
from bento.domain.asset_sources import AssetSource, AssetSourceKind
from bento.infrastructure.db.engine import session_scope
from bento.infrastructure.db.models import AssetSourceModel


class SqlAssetSourceRepository:
    """`AssetSourceRepositoryPort` and `AssetSourceKindsPort` over `asset_sources`. Writes go through the ORM
    (no bulk DML) so change capture sees every row."""

    def __init__(self, session_factory: sessionmaker[Session]) -> None:
        self._session_factory = session_factory

    async def add(self, source: AssetSource) -> None:
        with session_scope(self._session_factory) as session:
            _add(session, asset_source_to_model(source))

    async def for_asset(self, asset_id: str) -> tuple[AssetSource, ...]:
        with session_scope(self._session_factory) as session:
            rows = session.scalars(
                select(AssetSourceModel)
                .where(AssetSourceModel.asset_id == asset_id)
                .order_by(
                    AssetSourceModel.added_at, AssetSourceModel.device_id, AssetSourceModel.kind, AssetSourceModel.label
                )
            )
            return tuple(source for row in rows if (source := asset_source_from_model(row)) is not None)

    async def kinds_for_assets(self, asset_ids: Sequence[str]) -> dict[str, frozenset[AssetSourceKind]]:
        if not asset_ids:
            return {}
        by_asset: dict[str, set[AssetSourceKind]] = {}
        with session_scope(self._session_factory) as session:
            for batch in chunks(asset_ids):
                rows = session.execute(
                    select(AssetSourceModel.asset_id, AssetSourceModel.kind)
                    .where(AssetSourceModel.asset_id.in_(batch))
                    .distinct()
                ).all()
                for asset_id, raw_kind in rows:
                    try:
                        kind = AssetSourceKind(raw_kind)
                    except ValueError:
                        continue
                    by_asset.setdefault(asset_id, set()).add(kind)
        return {asset_id: frozenset(kinds) for asset_id, kinds in by_asset.items()}

    async def copy(self, from_asset_id: str, to_asset_id: str) -> None:
        if from_asset_id == to_asset_id:
            return
        with session_scope(self._session_factory) as session:
            rows = list(session.scalars(select(AssetSourceModel).where(AssetSourceModel.asset_id == from_asset_id)))
            for row in rows:
                _add(
                    session,
                    AssetSourceModel(
                        asset_id=to_asset_id,
                        device_id=row.device_id,
                        kind=row.kind,
                        label=row.label,
                        bucket_kind=row.bucket_kind,
                        added_at=row.added_at,
                    ),
                )


def _add(session: Session, model: AssetSourceModel) -> None:
    """Insert, or fill a missing `bucket_kind` on the existing row; the first `added_at` is kept."""
    existing = session.get(AssetSourceModel, (model.asset_id, model.device_id, model.kind, model.label))
    if existing is None:
        session.add(model)
        session.flush()
        return
    if existing.bucket_kind is None and model.bucket_kind is not None:
        existing.bucket_kind = model.bucket_kind
