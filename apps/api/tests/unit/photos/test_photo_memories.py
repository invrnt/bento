from __future__ import annotations

import asyncio
from datetime import UTC, date, datetime

from bento.application.photos import PhotosUseCases, SelectPhotosCommand
from bento.domain.photos import MemoryDay, TimelineFilterSpec


class Clock:
    def now(self) -> datetime:
        return datetime(2026, 11, 29, tzinfo=UTC)


class Assets:
    def __init__(self, days: tuple[MemoryDay, ...]) -> None:
        self.days = days
        self.calls: list[dict[str, object]] = []

    async def on_this_day(self, *, month_day: str, before_year: int, limit_years: int = 10) -> tuple[MemoryDay, ...]:
        self.calls.append({"month_day": month_day, "before_year": before_year, "limit_years": limit_years})
        return self.days

    async def photo_ids_in_range(
        self, *, filter: TimelineFilterSpec, local_from: str | None, local_to: str | None, limit: int
    ) -> tuple[str, ...]:
        self.calls.append({"filter": filter, "local_from": local_from, "local_to": local_to, "limit": limit})
        return ("x", "y")


def _day(years_ago: int, count: int) -> MemoryDay:
    year = 2026 - years_ago
    return MemoryDay(years_ago=years_ago, day=f"{year}-11-29", count=count, cover_asset_id=f"c{year}", cursor="k.x")


def _use_cases(assets: Assets) -> PhotosUseCases:
    return PhotosUseCases(assets=assets, albums=object(), clock=Clock())  # type: ignore[arg-type]


def test_memories_keep_past_years_with_three_items_newest_first_at_most_ten() -> None:
    days = (_day(6, 4), _day(1, 3), _day(2, 2), _day(0, 9), *(_day(n, 3) for n in range(7, 15)))
    assets = Assets(days)
    result = asyncio.run(_use_cases(assets).memories(date(2026, 11, 29)))
    assert [day.years_ago for day in result] == [1, 6, 7, 8, 9, 10, 11, 12, 13, 14]
    assert assets.calls == [{"month_day": "11-29", "before_year": 2026, "limit_years": 10}]


def test_selection_bounds_cover_whole_prefixes() -> None:
    assets = Assets(())
    selection = asyncio.run(
        _use_cases(assets).create_selection(
            SelectPhotosCommand(from_local="2026-03", to_local="2026-02", asset_ids=("z",))
        )
    )
    assert selection.asset_ids == ("x", "y", "z")
    call = assets.calls[0]
    assert call["local_from"] == "2026-02\x7f" and call["local_to"] == "2026-03\x7f"
    only_ids = Assets(())
    explicit = asyncio.run(_use_cases(only_ids).create_selection(SelectPhotosCommand(asset_ids=("z",))))
    assert explicit.asset_ids == ("z",) and only_ids.calls == []
