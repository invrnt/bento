"""Post-sync indexing trigger for peer-device assets (`SyncIndexTriggerPort`).

After sync applies a batch or full snapshot, desktop workers inspect newly synced or updated peer assets
(`asset.origin is None`) that have at least one non-Telegram device source (`can_index_asset`) and enqueue:
- Preview-only image OCR (`JobType.OCR`) when OCR has not already completed and `BlobKind.PREVIEW` exists.
- Text/metadata embeddings (`JobType.EMBEDDING`) when the asset has no vector in the active space or received
  updated OCR text without a matching embedding in the same batch.
- A single deduplicated `JobType.REINDEX` sweep after a full snapshot bootstrap.
"""

from __future__ import annotations

from collections.abc import Awaitable, Callable, Sequence
from typing import Protocol, runtime_checkable

from bento.application.indexing.reindex import ActiveSpacePort, SpaceVectorsPort, embedding_payload
from bento.application.media.service import BlobRefCatalogPort
from bento.domain.assets import Asset, AssetKind
from bento.domain.indexing import can_index_asset
from bento.domain.jobs import JobPriority, JobType
from bento.domain.storage import BlobKind
from bento.ports.indexing import AssetSourceKindsPort, OCRCompletionPort
from bento.ports.jobs import ActiveJobsPort, JobBacklog, JobQueuePort

_OCR_TYPES = frozenset({JobType.OCR})
_EMBEDDING_TYPES = frozenset({JobType.EMBEDDING})
_REINDEX_TYPES = frozenset({JobType.REINDEX})
SNAPSHOT_REINDEX_PRIORITY = int(JobPriority.EMBEDDING) + 1


class PeerAssetsLookupPort(Protocol):
    """Batch lookup of live assets by id (matches `SQLiteAssetRepository.get_many`)."""

    async def get_many(self, asset_ids: Sequence[str]) -> dict[str, Asset]: ...


@runtime_checkable
class _BacklogJobsPort(Protocol):
    async def backlog(self, *, types: frozenset[JobType] | None = None) -> JobBacklog: ...


class SyncPeerIndexingTrigger:
    """Implements `SyncIndexTriggerPort` to schedule local OCR and embeddings for eligible peer assets."""

    def __init__(
        self,
        *,
        assets: PeerAssetsLookupPort,
        source_kinds: AssetSourceKindsPort,
        ocr_status: OCRCompletionPort,
        blob_refs: BlobRefCatalogPort,
        jobs: JobQueuePort,
        active: ActiveJobsPort,
        allow_peer_assets: Callable[[], bool],
        ocr_enabled: Callable[[], bool],
        embeddings_enabled: Callable[[], bool],
        spaces: ActiveSpacePort | None = None,
        vectors: SpaceVectorsPort | None = None,
        active_space_fallback: Callable[[], Awaitable[str | None]] | None = None,
        embeddings_provider: Callable[[], str] | None = None,
    ) -> None:
        self._assets = assets
        self._source_kinds = source_kinds
        self._ocr_status = ocr_status
        self._blob_refs = blob_refs
        self._jobs = jobs
        self._active = active
        self._allow_peer_assets = allow_peer_assets
        self._ocr_enabled = ocr_enabled
        self._embeddings_enabled = embeddings_enabled
        self._spaces = spaces
        self._vectors = vectors
        self._active_space_fallback = active_space_fallback
        self._embeddings_provider = embeddings_provider

    async def on_batch_applied(
        self,
        *,
        touched_assets: frozenset[str],
        preview_assets: frozenset[str],
        text_updated_assets: frozenset[str],
        embedded_assets: frozenset[str],
    ) -> None:
        if not self._allow_peer_assets():
            return
        ocr_on = self._ocr_enabled()
        emb_on = self._embeddings_enabled()
        if not ocr_on and not emb_on:
            return
        candidate_ids = sorted(touched_assets | preview_assets | text_updated_assets)
        if not candidate_ids:
            return

        assets_by_id = await self._assets.get_many(candidate_ids)
        if not assets_by_id:
            return
        kinds_by_id = await self._source_kinds.kinds_for_assets(list(assets_by_id))
        eligible = [
            asset
            for asset_id in candidate_ids
            if (asset := assets_by_id.get(asset_id)) is not None
            and not asset.is_deleted
            and asset.origin is None
            and can_index_asset(asset, kinds_by_id.get(asset.id, ()), allow_peer_assets=True)
        ]
        if not eligible:
            return

        if ocr_on:
            await self._schedule_ocr(
                eligible,
                touched_assets=touched_assets,
                preview_assets=preview_assets,
            )
        if emb_on:
            await self._schedule_embeddings(
                eligible,
                text_updated_assets=text_updated_assets,
                embedded_assets=embedded_assets,
            )

    async def on_snapshot_applied(self) -> None:
        if not self._allow_peer_assets():
            return
        ocr_on = self._ocr_enabled()
        emb_on = self._embeddings_enabled()
        if not ocr_on and not emb_on:
            return
        if await self._has_pending_reindex():
            return
        await self._jobs.enqueue(
            type=JobType.REINDEX,
            priority=SNAPSHOT_REINDEX_PRIORITY,
            payload={"missing_only": True},
        )

    async def _schedule_ocr(
        self,
        eligible: Sequence[Asset],
        *,
        touched_assets: frozenset[str],
        preview_assets: frozenset[str],
    ) -> None:
        ocr_candidates = [
            asset
            for asset in eligible
            if asset.kind == AssetKind.IMAGE and (asset.id in touched_assets or asset.id in preview_assets)
        ]
        if not ocr_candidates:
            return
        ocr_done = await self._ocr_status.assets_with_ocr_completed([asset.id for asset in ocr_candidates])
        for asset in ocr_candidates:
            if asset.id in ocr_done:
                continue
            if await self._blob_refs.latest_for_asset(asset.id, BlobKind.PREVIEW) is None:
                continue
            if await self._active.has_active(asset.id, types=_OCR_TYPES):
                continue
            await self._jobs.enqueue(
                type=JobType.OCR,
                priority=int(JobPriority.OCR),
                payload={"asset_id": asset.id},
                asset_id=asset.id,
            )

    async def _schedule_embeddings(
        self,
        eligible: Sequence[Asset],
        *,
        text_updated_assets: frozenset[str],
        embedded_assets: frozenset[str],
    ) -> None:
        space_id = await self._resolve_space_id()
        if (
            self._embeddings_provider is not None
            and self._embeddings_provider().strip().lower() == "managed"
            and space_id is None
        ):
            return
        already_embedded: frozenset[str] = (
            await self._vectors.assets_with_vectors(space_id, [asset.id for asset in eligible])
            if space_id is not None and self._vectors is not None
            else frozenset()
        )
        for asset in eligible:
            needs_embedding = (asset.id not in already_embedded) or (
                asset.id in text_updated_assets and asset.id not in embedded_assets
            )
            if not needs_embedding:
                continue
            if await self._active.has_active(asset.id, types=_EMBEDDING_TYPES):
                continue
            await self._jobs.enqueue(
                type=JobType.EMBEDDING,
                priority=int(JobPriority.EMBEDDING),
                payload=embedding_payload(asset.id, space_id),
                asset_id=asset.id,
            )

    async def _resolve_space_id(self) -> str | None:
        if self._spaces is not None:
            space_id = await self._spaces.active_space_id()
            if space_id is not None:
                return space_id
        if self._active_space_fallback is not None:
            return await self._active_space_fallback()
        return None

    async def _has_pending_reindex(self) -> bool:
        if not isinstance(self._jobs, _BacklogJobsPort):
            return False
        backlog = await self._jobs.backlog(types=_REINDEX_TYPES)
        return backlog.remaining > 0
