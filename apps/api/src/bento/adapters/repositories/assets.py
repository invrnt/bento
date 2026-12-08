from __future__ import annotations

import base64
import json
from collections import OrderedDict
from collections.abc import Sequence
from datetime import date

from sqlalchemy import ColumnElement, Select, and_, func, or_, select
from sqlalchemy.orm import Session, sessionmaker

from bento.adapters.db.engine import session_scope
from bento.adapters.db.models import AlbumAssetModel, AssetModel, AssetSourceModel
from bento.adapters.repositories.batching import chunks, parent_conditions
from bento.adapters.repositories.ids import new_id
from bento.adapters.repositories.mappers import asset_from_model, asset_to_model
from bento.domain.assets import Asset, AssetKind, AssetMode, MediaSubtype
from bento.domain.errors import ValidationFailedError
from bento.domain.photos import MemoryDay, TimelineFilter, TimelineFilterSpec, TimelineGroup, TimelineMonth


class SQLiteAssetRepository:
    def __init__(self, session_factory: sessionmaker[Session]) -> None:
        self._session_factory = session_factory

    async def next_id(self) -> str:
        return new_id("asset")

    async def get(self, asset_id: str) -> Asset | None:
        with session_scope(self._session_factory) as session:
            model = session.scalar(select(AssetModel).where(AssetModel.id == asset_id, AssetModel.deleted_at.is_(None)))
            return asset_from_model(model) if model is not None else None

    async def get_by_sha256(self, sha256: str) -> Asset | None:
        with session_scope(self._session_factory) as session:
            model = session.scalar(
                select(AssetModel)
                .where(AssetModel.sha256 == sha256, AssetModel.deleted_at.is_(None))
                .order_by(AssetModel.created_at.desc(), AssetModel.id.desc())
                .limit(1)
            )
            return asset_from_model(model) if model is not None else None

    async def get_many(self, asset_ids: Sequence[str]) -> dict[str, Asset]:
        found: dict[str, Asset] = {}
        with session_scope(self._session_factory) as session:
            for chunk in chunks(asset_ids):
                models = session.scalars(
                    select(AssetModel).where(AssetModel.id.in_(chunk), AssetModel.deleted_at.is_(None))
                )
                found.update((model.id, asset_from_model(model)) for model in models)
        return found

    async def get_many_by_sha256(self, sha256s: Sequence[str]) -> dict[str, Asset]:
        found: dict[str, Asset] = {}
        with session_scope(self._session_factory) as session:
            for chunk in chunks(sha256s):
                models = session.scalars(
                    select(AssetModel)
                    .where(AssetModel.sha256.in_(chunk), AssetModel.deleted_at.is_(None))
                    .order_by(AssetModel.created_at.desc(), AssetModel.id.desc())
                )
                for model in models:
                    if model.sha256 not in found:
                        found[model.sha256] = asset_from_model(model)
        return found

    async def list_in_folders(self, folder_ids: Sequence[str | None], *, limit: int | None = None) -> tuple[Asset, ...]:
        found: list[Asset] = []
        with session_scope(self._session_factory) as session:
            for condition in parent_conditions(AssetModel.folder_id, folder_ids):
                remaining = None if limit is None else limit - len(found)
                if remaining is not None and remaining <= 0:
                    break
                statement = (
                    select(AssetModel)
                    .where(condition, AssetModel.deleted_at.is_(None))
                    .order_by(AssetModel.folder_id, AssetModel.filename, AssetModel.id)
                )
                if remaining is not None:
                    statement = statement.limit(remaining)
                found.extend(asset_from_model(model) for model in session.scalars(statement))
        return tuple(found)

    async def add(self, asset: Asset) -> None:
        with session_scope(self._session_factory) as session:
            session.add(asset_to_model(asset))

    async def save(self, asset: Asset) -> None:
        with session_scope(self._session_factory) as session:
            session.merge(asset_to_model(asset))

    async def list_live(self, *, after_id: str | None = None, limit: int = 200) -> tuple[Asset, ...]:
        """Non-trashed assets in id order, after `after_id` (keyset pages for whole-library jobs)."""
        statement = select(AssetModel).where(AssetModel.deleted_at.is_(None))
        if after_id is not None:
            statement = statement.where(AssetModel.id > after_id)
        with session_scope(self._session_factory) as session:
            models = session.scalars(statement.order_by(AssetModel.id.asc()).limit(max(limit, 1)))
            return tuple(asset_from_model(model) for model in models)

    async def list_recent(self, *, mode: AssetMode, limit: int, favorite_only: bool = False) -> tuple[Asset, ...]:
        """Live assets of one mode, most recently updated first (ties by id)."""
        statement = select(AssetModel).where(AssetModel.mode == mode.value, AssetModel.deleted_at.is_(None))
        if favorite_only:
            statement = statement.where(AssetModel.favorite.is_(True))
        statement = statement.order_by(AssetModel.updated_at.desc(), AssetModel.id.desc()).limit(max(limit, 1))
        with session_scope(self._session_factory) as session:
            return tuple(asset_from_model(model) for model in session.scalars(statement))

    async def get_by_sha256_any(self, sha256: str) -> Asset | None:
        """Includes trashed assets; a live one wins over a trashed one."""
        with session_scope(self._session_factory) as session:
            model = session.scalar(
                select(AssetModel)
                .where(AssetModel.sha256 == sha256)
                .order_by(AssetModel.deleted_at.is_not(None), AssetModel.created_at.desc(), AssetModel.id.desc())
                .limit(1)
            )
            return asset_from_model(model) if model is not None else None

    async def names_in_folder(self, folder_id: str | None) -> frozenset[str]:
        """File names of the live assets directly in `folder_id` (`None` = the Drive root)."""
        condition = AssetModel.folder_id.is_(None) if folder_id is None else AssetModel.folder_id == folder_id
        with session_scope(self._session_factory) as session:
            return frozenset(
                session.scalars(select(AssetModel.filename).where(condition, AssetModel.deleted_at.is_(None)))
            )

    async def list_photos_timeline(
        self,
        *,
        filter: TimelineFilterSpec,
        cursor: str | None,
        limit: int,
    ) -> tuple[tuple[TimelineGroup, ...], str | None]:
        """Newest first by local capture time (`taken_local DESC, id DESC`); cursors are keyset positions (`k.`)."""
        keyset = decode_timeline_cursor(cursor)
        limit = max(limit, 1)
        statement = _timeline_select(filter).order_by(AssetModel.taken_local.desc(), AssetModel.id.desc())
        if keyset is not None:
            statement = statement.where(_before(*keyset))
        with session_scope(self._session_factory) as session:
            rows = session.execute(statement.limit(limit + 1)).all()

        visible = rows[:limit]
        groups: OrderedDict[date, list[str]] = OrderedDict()
        for asset_id, taken_local, created_at in visible:
            day = _day(taken_local) if taken_local else created_at.date()
            groups.setdefault(day, []).append(asset_id)
        next_cursor = None
        if len(rows) > limit and visible:
            last_id, last_local, _created = visible[-1]
            next_cursor = encode_timeline_cursor(last_local, last_id)
        return tuple(TimelineGroup(day=day, asset_ids=tuple(ids)) for day, ids in groups.items()), next_cursor

    async def photos_month_index(self, *, filter: TimelineFilterSpec) -> tuple[TimelineMonth, ...]:
        """Local months newest first with counts and the cursor of each month's first item: one grouped query."""
        month = func.substr(AssetModel.taken_local, 1, 7)
        statement = (
            select(month, func.count())
            .select_from(AssetModel)
            .where(*_filter_conditions(filter), AssetModel.taken_local.is_not(None))
            .group_by(month)
            .order_by(month.desc())
        )
        statement = _filter_joins(statement, filter)
        with session_scope(self._session_factory) as session:
            rows = session.execute(statement).all()
        return tuple(
            TimelineMonth(month=str(value), count=int(count), first_cursor=prefix_cursor(str(value)))
            for value, count in rows
            if value
        )

    async def photo_ids_in_range(
        self,
        *,
        filter: TimelineFilterSpec,
        local_from: str | None,
        local_to: str | None,
        limit: int,
    ) -> tuple[str, ...]:
        """Ids with `taken_local` in `[local_from, local_to)` (either bound open when None), newest first."""
        statement = select(AssetModel.id).select_from(AssetModel).where(*_filter_conditions(filter))
        statement = _filter_joins(statement, filter)
        if local_from is not None:
            statement = statement.where(AssetModel.taken_local >= local_from)
        if local_to is not None:
            statement = statement.where(AssetModel.taken_local < local_to)
        statement = statement.order_by(AssetModel.taken_local.desc(), AssetModel.id.desc()).limit(max(limit, 0))
        with session_scope(self._session_factory) as session:
            return tuple(session.scalars(statement))

    async def on_this_day(self, *, month_day: str, before_year: int, limit_years: int = 10) -> tuple[MemoryDay, ...]:
        """Photo-mode days with the same local `MM-DD` in the `limit_years` years before `before_year`, newest
        year first. `cover_asset_id` is the day's first item in timeline order."""
        if len(month_day) != 5 or month_day[2] != "-" or not (month_day[:2] + month_day[3:]).isdigit():
            raise ValidationFailedError("month_day must be MM-DD", {"month_day": month_day})
        day = func.substr(AssetModel.taken_local, 1, 10)
        year = func.substr(AssetModel.taken_local, 1, 4)
        first = func.max(AssetModel.taken_local + "|" + AssetModel.id)
        oldest = max(before_year - max(limit_years, 0), 0)
        statement = (
            select(day, func.count(), first)
            .where(
                *_filter_conditions(TimelineFilterSpec()),
                func.substr(AssetModel.taken_local, 6, 5) == month_day,
                year < f"{before_year:04d}",
                year >= f"{oldest:04d}",
            )
            .group_by(day)
            .order_by(day.desc())
        )
        with session_scope(self._session_factory) as session:
            rows = session.execute(statement).all()
        return tuple(
            MemoryDay(
                years_ago=before_year - int(str(value)[:4]),
                day=str(value),
                count=int(count),
                cover_asset_id=str(cover).partition("|")[2],
                cursor=prefix_cursor(str(value)),
            )
            for value, count, cover in rows
            if value
        )


_PREFIX_END = "\x7f"
"""Sorts after every character of a `taken_local` value: `prefix + _PREFIX_END` is past all values of the prefix."""


def prefix_upper_bound(prefix: str) -> str:
    """The smallest string greater than every `taken_local` starting with `prefix` (a full value included)."""
    return prefix + _PREFIX_END


def prefix_cursor(prefix: str) -> str:
    """A cursor whose first page starts with the newest item of `prefix` (`YYYY-MM` month, `YYYY-MM-DD` day)."""
    return encode_timeline_cursor(prefix_upper_bound(prefix), "")


def encode_timeline_cursor(taken_local: str | None, asset_id: str) -> str:
    raw = json.dumps([taken_local, asset_id], separators=(",", ":")).encode()
    return "k." + base64.urlsafe_b64encode(raw).decode().rstrip("=")


def decode_timeline_cursor(cursor: str | None) -> tuple[str | None, str] | None:
    """`(taken_local, id)` of a `k.` cursor; anything else is rejected (no legacy offsets)."""
    if cursor is None or not cursor.strip():
        return None
    if not cursor.startswith("k."):
        raise ValidationFailedError("Invalid timeline cursor", {"cursor": cursor})
    token = cursor[2:]
    try:
        values = json.loads(base64.urlsafe_b64decode(token + "=" * (-len(token) % 4)))
        taken_local, asset_id = values
    except (ValueError, TypeError, json.JSONDecodeError) as exc:
        raise ValidationFailedError("Invalid timeline cursor", {"cursor": cursor}) from exc
    if (taken_local is not None and not isinstance(taken_local, str)) or not isinstance(asset_id, str):
        raise ValidationFailedError("Invalid timeline cursor", {"cursor": cursor})
    return taken_local, asset_id


def _before(taken_local: str | None, asset_id: str) -> ColumnElement[bool]:
    """Rows after the keyset position in `taken_local DESC, id DESC` order (NULL capture times sort last)."""
    if taken_local is None:
        return and_(AssetModel.taken_local.is_(None), AssetModel.id < asset_id)
    return or_(
        AssetModel.taken_local < taken_local,
        and_(AssetModel.taken_local == taken_local, AssetModel.id < asset_id),
        AssetModel.taken_local.is_(None),
    )


def _filter_conditions(spec: TimelineFilterSpec) -> list[ColumnElement[bool]]:
    conditions: list[ColumnElement[bool]] = [AssetModel.deleted_at.is_(None)]
    if spec.kind != TimelineFilter.ALBUM:  # an album shows every member, whatever its mode
        conditions.append(AssetModel.mode == AssetMode.PHOTOS.value)
    if spec.kind == TimelineFilter.FAVORITES:
        conditions.append(AssetModel.favorite.is_(True))
    elif spec.kind == TimelineFilter.VIDEOS:
        conditions.append(AssetModel.kind == AssetKind.VIDEO.value)
    elif spec.kind == TimelineFilter.SCREENSHOTS:
        conditions.append(AssetModel.media_subtype == MediaSubtype.SCREENSHOT.value)
    elif spec.kind == TimelineFilter.MOTION:
        conditions.append(AssetModel.media_subtype == MediaSubtype.MOTION_PHOTO.value)
    elif spec.kind == TimelineFilter.ALBUM:
        conditions.append(AlbumAssetModel.album_id == spec.value)
    elif spec.kind == TimelineFilter.DEVICE:
        conditions.append(
            AssetModel.id.in_(select(AssetSourceModel.asset_id).where(AssetSourceModel.device_id == spec.value))
        )
    return conditions


def _filter_joins(statement: Select, spec: TimelineFilterSpec) -> Select:  # type: ignore[type-arg]
    if spec.kind == TimelineFilter.ALBUM:
        return statement.join(AlbumAssetModel, AlbumAssetModel.asset_id == AssetModel.id)
    return statement


def _timeline_select(spec: TimelineFilterSpec) -> Select:  # type: ignore[type-arg]
    statement = select(AssetModel.id, AssetModel.taken_local, AssetModel.created_at).select_from(AssetModel)
    return _filter_joins(statement, spec).where(*_filter_conditions(spec))


def _day(taken_local: str) -> date:
    return date.fromisoformat(taken_local[:10])
