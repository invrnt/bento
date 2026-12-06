from __future__ import annotations

from dataclasses import dataclass
from datetime import datetime
from typing import Protocol

from bento.domain.storage import BlobRef
from bento.domain.trash import TrashItem


class TrashRepositoryPort(Protocol):
    async def list(self, *, cursor: str | None = None, limit: int = 50) -> tuple[tuple[TrashItem, ...], str | None]: ...

    async def restore(self, ids: tuple[str, ...]) -> int: ...

    async def expired(self, *, now: datetime, limit: int = 100) -> tuple[TrashItem, ...]: ...

    async def purge(self, ids: tuple[str, ...]) -> int:
        """Removes catalog rows after their blobs were deleted remotely and locally."""
        ...


@dataclass(frozen=True, slots=True)
class PurgeScope:
    top_level_ids: tuple[str, ...]
    asset_ids: tuple[str, ...]
    folder_ids: tuple[str, ...]


@dataclass(frozen=True, slots=True)
class PurgeBlob:
    blob_ref: BlobRef
    remote_deleted: bool
