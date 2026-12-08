"""Port for persisting and querying encrypted thumbnail packs (`.tpack`)."""

from __future__ import annotations

from dataclasses import dataclass
from datetime import datetime
from typing import Protocol

from bento.domain.spaces import PERSONAL_SPACE_ID
from bento.domain.storage import BlobRef
from bento.domain.thumbnail_pack import PackFormat, PackIndexEntry


@dataclass(frozen=True, slots=True)
class PackLookup:
    pack_id: str
    blob_ref: BlobRef
    asset_id: str
    width: int | None
    height: int | None
    fmt: PackFormat | None
    payload_offset: int | None
    byte_offset: int | None
    byte_length: int | None


@dataclass(frozen=True, slots=True)
class UnpackedThumbnailCandidate:
    asset_id: str
    taken_local: str | None
    thumb_blob_ref: BlobRef
    width: int | None
    height: int | None
    created_at: datetime


@dataclass(frozen=True, slots=True)
class PackPrefetchCandidate:
    pack_id: str
    blob_ref: BlobRef
    size_bytes: int


class ThumbnailPackCatalogPort(Protocol):
    async def lookup_for_asset(self, asset_id: str) -> PackLookup | None: ...

    async def unpacked_candidates(
        self, *, limit: int = 500, space_id: str = PERSONAL_SPACE_ID
    ) -> tuple[UnpackedThumbnailCandidate, ...]: ...

    async def has_any_pack(self) -> bool: ...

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
    ) -> None: ...

    async def populate_offsets(
        self,
        *,
        pack_id: str,
        entries: tuple[PackIndexEntry, ...],
        payload_offset: int,
    ) -> None: ...

    async def newest_packs(self, *, limit: int = 4) -> tuple[PackPrefetchCandidate, ...]: ...
