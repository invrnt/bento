from __future__ import annotations

from dataclasses import dataclass, replace
from datetime import date, datetime
from enum import StrEnum

from bento.domain.errors import ValidationFailedError
from bento.domain.spaces import PERSONAL_SPACE_ID


@dataclass(frozen=True, slots=True)
class Album:
    id: str
    title: str
    asset_ids: frozenset[str]
    created_at: datetime
    updated_at: datetime
    deleted_at: datetime | None = None
    cover_asset_id: str | None = None
    """Chosen on this device (not synced); always a member, `None` lets clients pick one."""
    space_id: str = PERSONAL_SPACE_ID
    """Library space of the item (`domain/spaces.py`); local, never synced."""

    def __post_init__(self) -> None:
        if not self.id.strip():
            raise ValidationFailedError("Album id is required")
        if not self.title.strip():
            raise ValidationFailedError("Album title is required")

    def rename(self, title: str, at: datetime) -> Album:
        if not title.strip():
            raise ValidationFailedError("Album title is required")
        return replace(self, title=title, updated_at=at)

    def add_asset(self, asset_id: str, at: datetime) -> Album:
        if not asset_id.strip():
            raise ValidationFailedError("Asset id is required")
        return replace(self, asset_ids=self.asset_ids | {asset_id}, updated_at=at)

    def remove_asset(self, asset_id: str, at: datetime) -> Album:
        cover = None if self.cover_asset_id == asset_id else self.cover_asset_id
        return replace(self, asset_ids=self.asset_ids - {asset_id}, cover_asset_id=cover, updated_at=at)

    def with_cover(self, asset_id: str | None, at: datetime) -> Album:
        if asset_id is not None and asset_id not in self.asset_ids:
            raise ValidationFailedError("The cover must be a photo of the album", {"asset_id": asset_id})
        return replace(self, cover_asset_id=asset_id, updated_at=at)

    def mark_deleted(self, at: datetime) -> Album:
        return replace(self, deleted_at=at, updated_at=at)


@dataclass(frozen=True, slots=True)
class TimelineGroup:
    day: date
    asset_ids: tuple[str, ...]


class TimelineFilter(StrEnum):
    ALL = "all"
    FAVORITES = "favorites"
    VIDEOS = "videos"
    SCREENSHOTS = "screenshots"
    MOTION = "motion"
    ALBUM = "album"
    DEVICE = "device"


_VALUED_FILTERS = frozenset({TimelineFilter.ALBUM, TimelineFilter.DEVICE})


@dataclass(frozen=True, slots=True)
class TimelineFilterSpec:
    kind: TimelineFilter = TimelineFilter.ALL
    value: str | None = None
    """Album id (`album`) or device id (`device`); None for the other kinds."""

    def __post_init__(self) -> None:
        if self.kind in _VALUED_FILTERS:
            if not self.value or not self.value.strip():
                raise ValidationFailedError("Timeline filter needs an id", {"filter": self.kind.value})
        elif self.value is not None:
            raise ValidationFailedError("Timeline filter takes no id", {"filter": self.kind.value})

    @staticmethod
    def parse(raw: str | None) -> TimelineFilterSpec:
        """`all` | `favorites` | `videos` | `screenshots` | `motion` | `album:<id>` | `device:<id>`; empty = all."""
        if raw is None or not raw.strip():
            return TimelineFilterSpec()
        name, separator, value = raw.strip().partition(":")
        try:
            kind = TimelineFilter(name)
        except ValueError as exc:
            raise ValidationFailedError("Unknown timeline filter", {"filter": raw}) from exc
        if (kind in _VALUED_FILTERS) != bool(separator):
            raise ValidationFailedError("Invalid timeline filter", {"filter": raw})
        return TimelineFilterSpec(kind, value if separator else None)

    @property
    def wire(self) -> str:
        return f"{self.kind.value}:{self.value}" if self.value is not None else self.kind.value


@dataclass(frozen=True, slots=True)
class TimelineMonth:
    month: str
    """Local month `YYYY-MM`."""
    count: int
    first_cursor: str


@dataclass(frozen=True, slots=True)
class MemoryDay:
    years_ago: int
    day: str
    """Local day `YYYY-MM-DD`."""
    count: int
    cover_asset_id: str
    cursor: str
