"""`reindex` job (`POST /api/admin/reindex`): queue text extraction, OCR and embeddings again for this device's
own files and, when `index_peer_assets` is enabled, OCR (preview-only) and embeddings for eligible peer files.
`payload.text_only` (the one-off backfill queued by migration 0010) queues only `text_extract` on this device's own
files; each extraction that finds text then queues the asset's embedding refresh itself.

Files obtained from Telegram (Inbox, imports) and peer assets without a non-Telegram device source are always
skipped: Telegram's API terms forbid feeding its data to ML models.

Space-aware: embedding jobs name the embedding space they fill (`payload.space_id`, the active space when one is
known), and `missing_only` skips assets that already have vectors in that space.
"""

from __future__ import annotations

from collections.abc import AsyncIterator, Callable, Sequence
from typing import Protocol

from bento.application.media.service import BlobRefCatalogPort
from bento.domain.assets import Asset, AssetKind, supports_ocr
from bento.domain.indexing import can_index_asset, supports_text_extraction
from bento.domain.jobs import TEXT_EXTRACT_PRIORITY, JobPriority, JobType
from bento.domain.storage import BlobKind
from bento.ports.indexing import AssetSourceKindsPort, OCRCompletionPort
from bento.ports.jobs import ActiveJobsPort, JobQueuePort

REINDEX_PAGE_SIZE = 200


class IndexableAssetsPort(Protocol):
    async def list_live(self, *, after_id: str | None = None, limit: int = 200) -> tuple[Asset, ...]: ...


class ActiveSpacePort(Protocol):
    async def active_space_id(self) -> str | None: ...


class SpaceVectorsPort(Protocol):
    async def assets_with_vectors(self, space_id: str, asset_ids: Sequence[str]) -> frozenset[str]: ...


def _bool_flag(value: Callable[[], bool] | bool) -> Callable[[], bool]:
    if callable(value):
        return value
    flag = bool(value)
    return lambda: flag


async def own_indexable_pages(
    assets: IndexableAssetsPort, *, page_size: int = REINDEX_PAGE_SIZE
) -> AsyncIterator[tuple[Asset, ...]]:
    """Keyset pages of live assets that this device may index (`ai_indexing_allowed`); empty pages are skipped."""
    after: str | None = None
    while True:
        page = await assets.list_live(after_id=after, limit=page_size)
        own = tuple(asset for asset in page if asset.ai_indexing_allowed)
        if own:
            yield own
        if len(page) < page_size:
            return
        after = page[-1].id


async def indexable_asset_pages(
    assets: IndexableAssetsPort,
    *,
    source_kinds: AssetSourceKindsPort | None = None,
    allow_peer_assets: bool = False,
    page_size: int = REINDEX_PAGE_SIZE,
) -> AsyncIterator[tuple[Asset, ...]]:
    """Keyset pages of live indexable assets (local own files, plus eligible peer files when enabled)."""
    after: str | None = None
    while True:
        page = await assets.list_live(after_id=after, limit=page_size)
        if allow_peer_assets and source_kinds is not None:
            peer_ids = [asset.id for asset in page if asset.origin is None]
            kinds = await source_kinds.kinds_for_assets(peer_ids) if peer_ids else {}
            eligible = tuple(
                asset for asset in page if can_index_asset(asset, kinds.get(asset.id, ()), allow_peer_assets=True)
            )
        else:
            eligible = tuple(asset for asset in page if asset.ai_indexing_allowed)
        if eligible:
            yield eligible
        if len(page) < page_size:
            return
        after = page[-1].id


def embedding_payload(asset_id: str, space_id: str | None) -> dict[str, object]:
    payload: dict[str, object] = {"asset_id": asset_id}
    if space_id is not None:
        payload["space_id"] = space_id
    return payload


class ReindexService:
    def __init__(
        self,
        *,
        assets: IndexableAssetsPort,
        jobs: JobQueuePort,
        active: ActiveJobsPort,
        ocr_enabled: Callable[[], bool] | bool,
        embeddings_enabled: Callable[[], bool] | bool,
        spaces: ActiveSpacePort | None = None,
        vectors: SpaceVectorsPort | None = None,
        source_kinds: AssetSourceKindsPort | None = None,
        ocr_status: OCRCompletionPort | None = None,
        blob_refs: BlobRefCatalogPort | None = None,
        allow_peer_assets: Callable[[], bool] | bool = False,
        page_size: int = REINDEX_PAGE_SIZE,
    ) -> None:
        self._assets = assets
        self._jobs = jobs
        self._active = active
        self._ocr_enabled = _bool_flag(ocr_enabled)
        self._embeddings_enabled = _bool_flag(embeddings_enabled)
        self._spaces = spaces
        self._vectors = vectors
        self._source_kinds = source_kinds
        self._ocr_status = ocr_status
        self._blob_refs = blob_refs
        self._peer_indexing_enabled = _bool_flag(allow_peer_assets)
        self._page_size = max(page_size, 1)

    async def run(self, *, space_id: str | None = None, missing_only: bool = False, text_only: bool = False) -> int:
        """Returns how many jobs were queued. Assets that already wait for a job of that type are not queued twice.

        `space_id` defaults to the active space. `missing_only` (needs a vector port and a space) queues
        embeddings only for assets without vectors in that space (and no text extraction). `text_only` queues only
        text extraction on this device's own files.
        """
        ocr = self._ocr_enabled() and not text_only
        embeddings = self._embeddings_enabled() and not text_only
        peer_allowed = self._peer_indexing_enabled() and not text_only
        target = space_id
        if target is None and embeddings and self._spaces is not None:
            target = await self._spaces.active_space_id()
        queued = 0
        async for page in indexable_asset_pages(
            self._assets,
            source_kinds=self._source_kinds,
            allow_peer_assets=peer_allowed,
            page_size=self._page_size,
        ):
            embedded = await self._embedded(target, page) if missing_only and embeddings else frozenset()
            peer_ids = [asset.id for asset in page if asset.origin is None]
            ocr_done = (
                await self._ocr_status.assets_with_ocr_completed(peer_ids)
                if ocr and self._ocr_status is not None and peer_ids
                else frozenset()
            )
            for asset in page:
                if asset.origin is not None:
                    if not missing_only and supports_text_extraction(asset.metadata.mime_type):
                        queued += await self._queue(
                            asset, JobType.TEXT_EXTRACT, TEXT_EXTRACT_PRIORITY, {"asset_id": asset.id}
                        )
                    if ocr and supports_ocr(asset.kind):
                        queued += await self._queue(asset, JobType.OCR, JobPriority.OCR, {"asset_id": asset.id})
                    if embeddings and asset.id not in embedded:
                        queued += await self._queue(
                            asset, JobType.EMBEDDING, JobPriority.EMBEDDING, embedding_payload(asset.id, target)
                        )
                else:
                    if (
                        ocr
                        and asset.kind == AssetKind.IMAGE
                        and asset.id not in ocr_done
                        and (
                            self._blob_refs is None
                            or await self._blob_refs.latest_for_asset(asset.id, BlobKind.PREVIEW) is not None
                        )
                    ):
                        queued += await self._queue(asset, JobType.OCR, JobPriority.OCR, {"asset_id": asset.id})
                    if embeddings and asset.id not in embedded:
                        queued += await self._queue(
                            asset, JobType.EMBEDDING, JobPriority.EMBEDDING, embedding_payload(asset.id, target)
                        )
        return queued

    async def _embedded(self, space_id: str | None, page: tuple[Asset, ...]) -> frozenset[str]:
        if space_id is None or self._vectors is None:
            return frozenset()
        return await self._vectors.assets_with_vectors(space_id, [asset.id for asset in page])

    async def _queue(self, asset: Asset, job_type: JobType, priority: int, payload: dict[str, object]) -> int:
        if await self._active.has_active(asset.id, types=frozenset({job_type})):
            return 0
        await self._jobs.enqueue(type=job_type, priority=int(priority), payload=payload, asset_id=asset.id)
        return 1
