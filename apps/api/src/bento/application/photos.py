from __future__ import annotations

import re
from dataclasses import dataclass, field
from datetime import UTC, date, datetime, timedelta
from enum import StrEnum

from bento.application.drive import DriveUseCases, MoveAssetCommand
from bento.application.photo_placement import PhotoPlacementService
from bento.application.photo_selection import PhotoSelection, PhotoSelectionStore
from bento.domain.assets import Asset
from bento.domain.errors import AlbumNotFoundError, AssetNotFoundError, ValidationFailedError
from bento.domain.manifest import ManifestEntityType, ManifestEventType
from bento.domain.photo_time import (
    CaptureSource,
    CaptureTime,
    format_taken_local,
    shift_capture_time,
    user_capture_time,
)
from bento.domain.photos import Album, MemoryDay, TimelineFilterSpec, TimelineGroup, TimelineMonth
from bento.ports.manifest import ManifestJournalPort
from bento.ports.repositories import AlbumRepositoryPort, AssetRepositoryPort, ClockPort

MEMORY_MIN_COUNT = 3
MEMORY_MAX_YEARS = 10

_LOCAL_BOUND = re.compile(r"^\d{4}(-\d{2}(-\d{2}(T\d{2}(:\d{2}(:\d{2}(\.\d{1,6})?)?)?)?)?)?$")
_PREFIX_END = "\x7f"
"""Sorts after every character of a `taken_local` value."""


@dataclass(frozen=True, slots=True)
class TimelineQuery:
    cursor: str | None = None
    limit: int = 50
    filter: TimelineFilterSpec = field(default_factory=TimelineFilterSpec)


@dataclass(frozen=True, slots=True)
class TimelineResult:
    groups: tuple[TimelineGroup, ...]
    next_cursor: str | None


@dataclass(frozen=True, slots=True)
class CreateAlbumCommand:
    title: str


@dataclass(frozen=True, slots=True)
class AddAlbumAssetCommand:
    album_id: str
    asset_id: str


@dataclass(frozen=True, slots=True)
class UpdateAlbumCommand:
    album_id: str
    title: str | None = None
    cover_asset_id: str | None = None
    set_cover: bool = False
    """`cover_asset_id` applies only when set (`None` then clears the cover)."""


class BulkAction(StrEnum):
    FAVORITE = "favorite"
    UNFAVORITE = "unfavorite"
    TRASH = "trash"
    ADD_TO_ALBUM = "add_to_album"
    MOVE = "move"
    SHIFT_DATE = "shift_date"
    SET_DATE = "set_date"


@dataclass(frozen=True, slots=True)
class SelectPhotosCommand:
    filter: TimelineFilterSpec = field(default_factory=TimelineFilterSpec)
    from_local: str | None = None
    """Newest bound, inclusive: a `taken_local` value or a `YYYY`/`YYYY-MM`/`YYYY-MM-DD` prefix (all of it)."""
    to_local: str | None = None
    """Oldest bound, exclusive: a `taken_local` value or a prefix (all of it excluded, with everything older)."""
    asset_ids: tuple[str, ...] = ()
    """Explicit ids, added to the range. Without bounds and ids the selection is the whole filter."""


@dataclass(frozen=True, slots=True)
class PhotoBulkCommand:
    action: BulkAction
    selection_id: str | None = None
    asset_ids: tuple[str, ...] = ()
    album_id: str | None = None
    folder_id: str | None = None
    delta_minutes: int | None = None
    taken_local: str | None = None
    offset_min: int | None = None


@dataclass(frozen=True, slots=True)
class EditPhotoDateCommand:
    asset_id: str
    taken_local: str
    offset_min: int | None = None


class PhotosUseCases:
    def __init__(
        self,
        *,
        assets: AssetRepositoryPort,
        albums: AlbumRepositoryPort,
        clock: ClockPort,
        manifest: ManifestJournalPort | None = None,
        drive: DriveUseCases | None = None,
        placement: PhotoPlacementService | None = None,
        selections: PhotoSelectionStore | None = None,
    ) -> None:
        self._assets = assets
        self._albums = albums
        self._clock = clock
        self._manifest = manifest
        self._drive = drive
        self._placement = placement
        self._selections = selections or PhotoSelectionStore(clock=clock)

    async def timeline(self, query: TimelineQuery) -> TimelineResult:
        groups, next_cursor = await self._assets.list_photos_timeline(
            filter=query.filter, cursor=query.cursor, limit=query.limit
        )
        return TimelineResult(groups=groups, next_cursor=next_cursor)

    async def month_index(self, spec: TimelineFilterSpec) -> tuple[TimelineMonth, ...]:
        return await self._assets.photos_month_index(filter=spec)

    async def create_selection(self, command: SelectPhotosCommand) -> PhotoSelection:
        explicit = tuple(asset_id for asset_id in command.asset_ids if asset_id.strip())
        ids: tuple[str, ...] = ()
        if command.from_local is not None or command.to_local is not None or not explicit:
            ids = await self._assets.photo_ids_in_range(
                filter=command.filter,
                local_from=_bound_after(command.to_local),
                local_to=_bound_after(command.from_local),
                limit=self._selections.max_ids + 1,
            )
        return self._selections.create((*ids, *explicit))

    async def bulk(self, command: PhotoBulkCommand) -> int:
        """Applies `action` to every live asset of the selection and/or `asset_ids`; returns how many changed
        (missing or trashed ids are skipped)."""
        ids = list(self._selections.get(command.selection_id).asset_ids) if command.selection_id else []
        ids = list(dict.fromkeys((*ids, *command.asset_ids)))
        action = command.action
        if action is BulkAction.ADD_TO_ALBUM:
            return await self._bulk_add_to_album(command.album_id, ids)
        if action is BulkAction.SHIFT_DATE and command.delta_minutes is None:
            raise ValidationFailedError("shift_date requires delta_minutes")
        capture: CaptureTime | None = None
        if action is BulkAction.SET_DATE:
            if command.taken_local is None:
                raise ValidationFailedError("set_date requires taken_local")
            capture = user_capture_time(_parse_local(command.taken_local), command.offset_min)
        count = 0
        for asset_id in ids:
            asset = await self._assets.get(asset_id)
            if asset is None:
                continue
            if action in {BulkAction.FAVORITE, BulkAction.UNFAVORITE}:
                if asset.favorite != (action is BulkAction.FAVORITE):
                    await self.toggle_favorite(asset_id)
            elif action is BulkAction.TRASH:
                await self._require_drive().delete_asset(asset_id)
            elif action is BulkAction.MOVE:
                await self._require_drive().move_asset(MoveAssetCommand(asset_id=asset_id, folder_id=command.folder_id))
            elif action is BulkAction.SHIFT_DATE:
                assert command.delta_minutes is not None
                shifted = shift_capture_time(current_capture(asset), timedelta(minutes=command.delta_minutes))
                await self._apply_capture(asset, shifted)
            elif capture is not None:
                await self._apply_capture(asset, capture)
            count += 1
        return count

    async def edit_date(self, command: EditPhotoDateCommand) -> Asset:
        asset = await self._require_asset(command.asset_id)
        capture = user_capture_time(_parse_local(command.taken_local), command.offset_min)
        return await self._apply_capture(asset, capture)

    async def rotate(self, asset_id: str, degrees: int) -> Asset:
        asset = await self._require_asset(asset_id)
        updated = asset.rotate(degrees, self._clock.now())
        await self._assets.save(updated)
        await self._require_manifest().append(
            type=ManifestEventType.ASSET_UPDATED,
            entity_type=ManifestEntityType.ASSET,
            entity_id=updated.id,
            payload={"rotation": updated.rotation},
        )
        return updated

    async def memories(self, today: date) -> tuple[MemoryDay, ...]:
        """Days of earlier years with the same local `MM-DD` as `today`: one per year, at least
        `MEMORY_MIN_COUNT` items, newest year first, at most `MEMORY_MAX_YEARS`."""
        days = await self._assets.on_this_day(
            month_day=f"{today.month:02d}-{today.day:02d}", before_year=today.year, limit_years=MEMORY_MAX_YEARS
        )
        by_year: dict[int, MemoryDay] = {}
        for day in days:
            if day.years_ago < 1 or day.count < MEMORY_MIN_COUNT:
                continue
            kept = by_year.get(day.years_ago)
            if kept is None or day.count > kept.count:
                by_year[day.years_ago] = day
        return tuple(by_year[years] for years in sorted(by_year))[:MEMORY_MAX_YEARS]

    async def _apply_capture(self, asset: Asset, capture: CaptureTime) -> Asset:
        updated = asset.edit_capture(capture, self._clock.now())
        await self._assets.save(updated)
        metadata = updated.metadata
        await self._require_manifest().append(
            type=ManifestEventType.ASSET_UPDATED,
            entity_type=ManifestEntityType.ASSET,
            entity_id=updated.id,
            payload={
                "taken_at": metadata.taken_at.isoformat() if metadata.taken_at else None,
                "taken_offset_min": metadata.taken_offset_min,
                "taken_local": metadata.taken_local,
                "taken_source": metadata.taken_source.value if metadata.taken_source else None,
            },
        )
        if self._placement is not None:
            updated = await self._placement.replace_after_date_edit(updated)
        return updated

    async def _bulk_add_to_album(self, album_id: str | None, ids: list[str]) -> int:
        if not album_id:
            raise ValidationFailedError("add_to_album requires album_id")
        album = await self._require_album(album_id)
        now = self._clock.now()
        count = 0
        for asset_id in ids:
            if await self._assets.get(asset_id) is None:
                continue
            album = album.add_asset(asset_id, now)
            count += 1
        if count:
            await self._albums.save(album)
        return count

    async def _require_asset(self, asset_id: str) -> Asset:
        asset = await self._assets.get(asset_id)
        if asset is None:
            raise AssetNotFoundError(asset_id)
        return asset

    def _require_drive(self) -> DriveUseCases:
        if self._drive is None:
            raise RuntimeError("PhotosUseCases was built without drive use cases")
        return self._drive

    def _require_manifest(self) -> ManifestJournalPort:
        if self._manifest is None:
            raise RuntimeError("PhotosUseCases was built without a manifest journal")
        return self._manifest

    async def toggle_favorite(self, asset_id: str) -> Asset:
        asset = await self._assets.get(asset_id)
        if asset is None:
            raise AssetNotFoundError(asset_id)
        updated = asset.toggle_favorite(self._clock.now())
        await self._assets.save(updated)
        return updated

    async def create_album(self, command: CreateAlbumCommand) -> Album:
        now = self._clock.now()
        album = Album(
            id=await self._albums.next_id(),
            title=command.title,
            asset_ids=frozenset(),
            created_at=now,
            updated_at=now,
        )
        await self._albums.add(album)
        return album

    async def list_albums(self, *, cursor: str | None = None, limit: int = 50) -> tuple[tuple[Album, ...], str | None]:
        return await self._albums.list(cursor=cursor, limit=limit)

    async def get_album(self, album_id: str) -> Album:
        return await self._require_album(album_id)

    async def add_asset_to_album(self, command: AddAlbumAssetCommand) -> Album:
        album = await self._require_album(command.album_id)
        if await self._assets.get(command.asset_id) is None:
            raise AssetNotFoundError(command.asset_id)
        updated = album.add_asset(command.asset_id, self._clock.now())
        await self._albums.save(updated)
        return updated

    async def remove_asset_from_album(self, command: AddAlbumAssetCommand) -> Album:
        album = await self._require_album(command.album_id)
        updated = album.remove_asset(command.asset_id, self._clock.now())
        await self._albums.save(updated)
        return updated

    async def update_album(self, command: UpdateAlbumCommand) -> Album:
        """Rename (synced through the album's `title`) and/or choose the cover (device-local)."""
        album = await self._require_album(command.album_id)
        if command.title is None and not command.set_cover:
            raise ValidationFailedError("Album update requires title or cover_asset_id")
        now = self._clock.now()
        if command.title is not None:
            album = album.rename(command.title.strip(), now)
        if command.set_cover:
            album = album.with_cover(command.cover_asset_id, now)
        await self._albums.save(album)
        return album

    async def delete_album(self, album_id: str) -> Album:
        """Deletes the album only (synced through `deleted_at`); its photos stay in the library."""
        album = await self._require_album(album_id)
        deleted = album.mark_deleted(self._clock.now())
        await self._albums.save(deleted)
        return deleted

    async def _require_album(self, album_id: str) -> Album:
        album = await self._albums.get(album_id)
        if album is None:
            raise AlbumNotFoundError(album_id)
        return album


def current_capture(asset: Asset) -> CaptureTime:
    """The asset's capture time as stored; assets without one use their creation instant (UTC wall time)."""
    metadata = asset.metadata
    instant = metadata.taken_at or asset.created_at
    instant = instant if instant.tzinfo else instant.replace(tzinfo=UTC)
    local = metadata.taken_local
    if local is None:
        offset = metadata.taken_offset_min or 0
        local = format_taken_local((instant.astimezone(UTC) + timedelta(minutes=offset)).replace(tzinfo=None))
    return CaptureTime(
        taken_at=instant,
        offset_min=metadata.taken_offset_min,
        taken_local=local,
        source=metadata.taken_source or CaptureSource.UPLOAD,
    )


def _bound_after(bound: str | None) -> str | None:
    """The smallest string past every `taken_local` value starting with `bound` (a full value included)."""
    if bound is None:
        return None
    if not _LOCAL_BOUND.match(bound):
        raise ValidationFailedError("Invalid local time bound", {"bound": bound})
    return bound + _PREFIX_END


def _parse_local(value: str) -> datetime:
    try:
        parsed = datetime.fromisoformat(value.strip())
    except ValueError as exc:
        raise ValidationFailedError(
            "taken_local must be YYYY-MM-DDTHH:MM[:SS[.ffffff]]", {"taken_local": value}
        ) from exc
    if parsed.tzinfo is not None:
        raise ValidationFailedError("taken_local must be a local wall time without offset", {"taken_local": value})
    return parsed
