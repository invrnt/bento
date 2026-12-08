"""Backup results, errors and the PATCH `UNSET` marker."""

from __future__ import annotations

from dataclasses import dataclass

from bento.domain.errors import DomainError


class BackupSourceNotFoundError(DomainError):
    def __init__(self, source_id: str) -> None:
        super().__init__("backup_source_not_found", "Backup folder not found", {"source_id": source_id})


@dataclass(frozen=True, slots=True)
class FreeUpSpaceItem:
    asset_id: str
    media_id: str
    size_bytes: int


@dataclass(frozen=True, slots=True)
class FreeUpSpacePreview:
    items: tuple[FreeUpSpaceItem, ...]

    @property
    def total_bytes(self) -> int:
        return sum(item.size_bytes for item in self.items)


@dataclass(frozen=True, slots=True)
class ScanSummary:
    queued: int = 0
    removed: int = 0
    skipped: bool = False
    full: bool = False


class _Unset:
    pass


UNSET = _Unset()
"""Marker for optional PATCH fields where None is a value (`since_ms=None` = back up everything)."""
