from __future__ import annotations

from dataclasses import dataclass
from pathlib import Path
from typing import Protocol

from bento.domain.storage import BlobKind, BlobRef


class ThumbnailPort(Protocol):
    async def create_thumbnail(self, asset_id: str, source_ref: str) -> BlobRef: ...

    async def create_preview(self, asset_id: str, source_ref: str) -> BlobRef | None: ...


@dataclass(frozen=True, slots=True)
class GeneratedMediaFile:
    path: Path
    kind: BlobKind
    filename: str
    mime_type: str
    size_bytes: int
    sha256: str
    width: int | None = None
    height: int | None = None
    thumbhash: str | None = None
    """Base64 ThumbHash, set on the 256 px thumbnail only (`adapters/media/thumbhash.py`)."""
