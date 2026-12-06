from __future__ import annotations

from collections.abc import Sequence
from datetime import datetime
from typing import Protocol

from bento.domain.asset_sources import AssetSourceKind
from bento.domain.indexing import AssetIndexingMetadata


class AssetSourceKindsPort(Protocol):
    """Batch lookup of synced `asset_sources.kind` values for peer-indexing eligibility checks."""

    async def kinds_for_assets(self, asset_ids: Sequence[str]) -> dict[str, frozenset[AssetSourceKind]]: ...


class OCRCompletionPort(Protocol):
    """Tracks whether an asset already has completed OCR (synced peer clock, OCR blocks, or local check)."""

    async def has_ocr_completed(self, asset_id: str) -> bool: ...

    async def assets_with_ocr_completed(self, asset_ids: Sequence[str]) -> frozenset[str]: ...

    async def mark_ocr_checked(self, asset_id: str, at: datetime) -> None: ...


class EmbeddingMetadataContextPort(Protocol):
    """Reads folder name, album titles, and synced source labels/buckets for embedding text enrichment."""

    async def metadata_context_for_asset(self, asset_id: str) -> AssetIndexingMetadata: ...


class SyncIndexTriggerPort(Protocol):
    """Hook called after sync applies a batch or snapshot so desktop workers can index eligible peer assets."""

    async def on_batch_applied(
        self,
        *,
        touched_assets: frozenset[str],
        preview_assets: frozenset[str],
        text_updated_assets: frozenset[str],
        embedded_assets: frozenset[str],
    ) -> None: ...

    async def on_snapshot_applied(self) -> None: ...
