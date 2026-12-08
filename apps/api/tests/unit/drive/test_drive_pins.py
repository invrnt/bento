"""Folder pins: domain rules and the quick-access use cases with in-memory fakes."""

from __future__ import annotations

import asyncio
from dataclasses import replace
from datetime import UTC, datetime

import pytest

from bento.application.drive_quick_access import DriveQuickAccessUseCases, clamp_quick_access_limit
from bento.domain.assets import Asset, AssetMode
from bento.domain.drive import Folder, PinnedFolder, next_pin_position
from bento.domain.errors import FolderNotFoundError, ValidationFailedError

NOW = datetime(2026, 12, 6, 12, 0, tzinfo=UTC)


def folder(folder_id: str, **changes: object) -> Folder:
    return replace(Folder(id=folder_id, name=folder_id, parent_id=None, created_at=NOW, updated_at=NOW), **changes)


class FakeFolders:
    def __init__(self, *folders: Folder) -> None:
        self.rows = {item.id: item for item in folders}
        self.saves = 0

    async def get(self, folder_id: str) -> Folder | None:
        row = self.rows.get(folder_id)
        return row if row is not None and not row.is_deleted else None

    async def save(self, item: Folder) -> None:
        self.saves += 1
        self.rows[item.id] = item

    async def max_pin_position(self) -> float | None:
        return max((row.pin_position for row in self.rows.values() if row.pin_position is not None), default=None)

    async def list_pinned(self) -> tuple[PinnedFolder, ...]:
        live = [row for row in self.rows.values() if row.pin_position is not None and not row.is_deleted]
        live.sort(key=lambda row: (row.pin_position, row.id))
        return tuple(PinnedFolder(folder=row, item_count=0) for row in live)


class FakeAssets:
    def __init__(self) -> None:
        self.calls: list[tuple[AssetMode, int, bool]] = []

    async def list_recent(self, *, mode: AssetMode, limit: int, favorite_only: bool = False) -> tuple[Asset, ...]:
        self.calls.append((mode, limit, favorite_only))
        return ()


def test_domain_pin_rules() -> None:
    plain = folder("folder_a")
    assert plain.pin(2).pin_position == 2.0 and plain.pin(2).updated_at == NOW
    assert plain.pin(2).unpin().pin_position is None
    for invalid in (float("nan"), float("inf"), True):
        with pytest.raises(ValidationFailedError):
            plain.pin(invalid)
    with pytest.raises(ValidationFailedError):
        folder("folder_b", deleted_at=NOW).pin(1)
    # Trashing keeps the position so a restore brings the pin back.
    assert plain.pin(3).mark_deleted(NOW).pin_position == 3.0
    assert next_pin_position([]) == 1.0
    assert next_pin_position([0.5, 2.25]) == 3.25


def test_pin_without_position_goes_last_and_is_idempotent() -> None:
    folders = FakeFolders(folder("folder_a"), folder("folder_b"), folder("folder_t", deleted_at=NOW, pin_position=7.0))
    use_cases = DriveQuickAccessUseCases(folders=folders, assets=FakeAssets())

    async def scenario() -> None:
        assert (await use_cases.pin("folder_a")).pin_position == 8.0  # after the trashed pin too
        assert (await use_cases.pin("folder_b")).pin_position == 9.0
        saves = folders.saves
        assert (await use_cases.pin("folder_a")).pin_position == 8.0
        assert folders.saves == saves
        assert (await use_cases.pin("folder_b", 7.5)).pin_position == 7.5
        assert [item.folder.id for item in await folders.list_pinned()] == ["folder_b", "folder_a"]
        assert (await use_cases.unpin("folder_b")).pin_position is None
        with pytest.raises(FolderNotFoundError):
            await use_cases.pin("folder_t")
        with pytest.raises(FolderNotFoundError):
            await use_cases.unpin("folder_missing")

    asyncio.run(scenario())


def test_quick_access_clamps_limits_and_reads_drive_mode_only() -> None:
    assets = FakeAssets()
    use_cases = DriveQuickAccessUseCases(folders=FakeFolders(), assets=assets)

    asyncio.run(use_cases.quick_access(recent_limit=0, starred_limit=500))

    assert assets.calls == [(AssetMode.DRIVE, 1, False), (AssetMode.DRIVE, 50, True)]
    assert clamp_quick_access_limit(8) == 8
