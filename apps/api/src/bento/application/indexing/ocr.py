from __future__ import annotations

import logging
from collections.abc import Callable
from dataclasses import dataclass, replace
from pathlib import Path
from typing import Protocol

from bento.application.media.service import BlobPathResolverPort, BlobRefCatalogPort, BlobSourceMaterializerPort
from bento.application.sync.ports import AssetIndexRecorderPort
from bento.application.work_budget import WorkBudgetExceeded
from bento.domain.assets import Asset, AssetKind, ProcessingState
from bento.domain.errors import AssetNotFoundError, StorageUnavailableError, ValidationFailedError
from bento.domain.indexing import OCRBlock, can_index_asset
from bento.domain.jobs import JobPriority, JobType
from bento.domain.manifest import ManifestEntityType, ManifestEventType
from bento.domain.storage import BlobKind
from bento.ports.indexing import AssetSourceKindsPort, OCRCompletionPort
from bento.ports.jobs import ActiveJobsPort, JobQueuePort
from bento.ports.manifest import ManifestJournalPort
from bento.ports.providers import OCRProviderPort
from bento.ports.repositories import AssetRepositoryPort, ClockPort
from bento.ports.search import SearchIndexPort

LOGGER = logging.getLogger("bento.indexing.ocr")

_EMBEDDING_TYPES = frozenset({JobType.EMBEDDING})


@dataclass(frozen=True, slots=True)
class PDFPageRender:
    page_number: int
    image_path: Path


class PDFPageRendererPort(Protocol):
    async def render_pages(self, *, asset_id: str, source_path: Path) -> tuple[PDFPageRender, ...]: ...


class PDFPageTextCatalogPort(Protocol):
    async def save_page_text(self, *, asset_id: str, page_number: int, text: str) -> None: ...


class DocumentTextPresencePort(Protocol):
    async def has_document_text(self, asset_id: str) -> bool:
        """Whether `text_extract` stored a text layer for the asset (then OCR of its PDF pages is not needed)."""
        ...


class OCRIndexingService:
    def __init__(
        self,
        *,
        assets: AssetRepositoryPort,
        blob_refs: BlobRefCatalogPort,
        resolver: BlobPathResolverPort,
        provider: OCRProviderPort,
        index: SearchIndexPort,
        manifest: ManifestJournalPort,
        clock: ClockPort,
        pdf_renderer: PDFPageRendererPort | None = None,
        pdf_pages: PDFPageTextCatalogPort | None = None,
        index_recorder: AssetIndexRecorderPort | None = None,
        document_text: DocumentTextPresencePort | None = None,
        materializer: BlobSourceMaterializerPort | None = None,
        source_kinds: AssetSourceKindsPort | None = None,
        ocr_status: OCRCompletionPort | None = None,
        allow_peer_assets: Callable[[], bool] | bool = False,
        embeddings_enabled: Callable[[], bool] | bool = False,
        jobs: JobQueuePort | None = None,
        active: ActiveJobsPort | None = None,
    ) -> None:
        self._assets = assets
        self._blob_refs = blob_refs
        self._resolver = resolver
        self._provider = provider
        self._index = index
        self._manifest = manifest
        self._clock = clock
        self._pdf_renderer = pdf_renderer
        self._pdf_pages = pdf_pages
        self._index_recorder = index_recorder
        self._document_text = document_text
        self._materializer = materializer
        self._source_kinds = source_kinds
        self._ocr_status = ocr_status
        self._allow_peer_assets = allow_peer_assets
        self._embeddings_enabled_flag = embeddings_enabled
        self._jobs = jobs
        self._active = active

    async def process_asset_ocr(self, asset_id: str) -> tuple[OCRBlock, ...]:
        asset = await self._assets.get(asset_id)
        if asset is None:
            raise AssetNotFoundError(asset_id)
        if asset.origin is not None:
            if not asset.ai_indexing_allowed:
                LOGGER.info(
                    "Skipped OCR of asset %s (origin %s): only this device's own files are indexed",
                    asset.id,
                    asset.origin,
                )
                return ()
            return await self._process_local_asset(asset)

        if not self._peer_indexing_enabled() or self._source_kinds is None:
            LOGGER.info("Skipped peer OCR of asset %s: peer indexing is disabled", asset.id)
            return ()
        kinds = (await self._source_kinds.kinds_for_assets((asset.id,))).get(asset.id, frozenset())
        if not can_index_asset(asset, kinds, allow_peer_assets=True):
            LOGGER.info("Skipped peer OCR of asset %s: no eligible device source", asset.id)
            return ()
        if asset.kind != AssetKind.IMAGE:
            return ()
        return await self._process_peer_image(asset)

    async def _process_local_asset(self, asset: Asset) -> tuple[OCRBlock, ...]:
        if asset.kind not in {AssetKind.IMAGE, AssetKind.PDF}:
            return ()

        pending_asset = await self._mark_ocr_pending(asset)
        try:
            if not await self._provider.is_enabled() or await self._has_text_layer(pending_asset):
                await self._mark_ocr_ready(pending_asset)
                return ()

            original_ref = await self._blob_refs.latest_for_asset(asset.id, BlobKind.ORIGINAL)
            if original_ref is None:
                raise AssetNotFoundError(asset.id)

            source_path = self._resolver.resolve(original_ref)
            blocks = await self._extract_blocks(pending_asset, source_path)
            for block in blocks:
                await self._index.index_ocr(block)
            await self._mark_ocr_ready(pending_asset)
            await self._mark_ocr_checked(asset.id)
            await self._manifest.append(
                type=ManifestEventType.OCR_INDEXED,
                entity_type=ManifestEntityType.ASSET,
                entity_id=asset.id,
                payload={
                    "asset_id": asset.id,
                    "block_count": len(blocks),
                    "page_count": len({block.page_number for block in blocks if block.page_number is not None}),
                },
            )
        except Exception:
            await self._mark_partial_failure(pending_asset)
            raise
        await self._record_index(asset.id, blocks)
        return blocks

    async def _process_peer_image(self, asset: Asset) -> tuple[OCRBlock, ...]:
        if not await self._provider.is_enabled():
            return ()
        if self._ocr_status is not None and await self._ocr_status.has_ocr_completed(asset.id):
            LOGGER.info("Skipped peer OCR of asset %s: OCR already completed", asset.id)
            return ()

        preview_ref = await self._blob_refs.latest_for_asset(asset.id, BlobKind.PREVIEW)
        if preview_ref is None:
            LOGGER.info("Skipped peer OCR: preview blob is not available yet (asset %s)", asset.id)
            return ()

        try:
            if self._materializer is not None:
                async with self._materializer.materialize(preview_ref) as source_path:
                    blocks = await self._provider.extract_text(asset.id, str(source_path))
            else:
                source_path = self._resolver.resolve(preview_ref)
                blocks = await self._provider.extract_text(asset.id, str(source_path))
            for block in blocks:
                await self._index.index_ocr(block)
            await self._mark_ocr_checked(asset.id)
            await self._manifest.append(
                type=ManifestEventType.OCR_INDEXED,
                entity_type=ManifestEntityType.ASSET,
                entity_id=asset.id,
                payload={
                    "asset_id": asset.id,
                    "block_count": len(blocks),
                    "page_count": len({block.page_number for block in blocks if block.page_number is not None}),
                },
            )
        except (StorageUnavailableError, WorkBudgetExceeded):
            raise
        except Exception:
            LOGGER.warning("Peer OCR failed for asset %s", asset.id, exc_info=True)
            raise

        await self._record_index(asset.id, blocks)
        if any(block.text.strip() for block in blocks):
            await self._refresh_embedding(asset.id)
        return blocks

    def _peer_indexing_enabled(self) -> bool:
        return _flag_enabled(self._allow_peer_assets)

    def _embeddings_enabled(self) -> bool:
        return _flag_enabled(self._embeddings_enabled_flag)

    async def _mark_ocr_checked(self, asset_id: str) -> None:
        if self._ocr_status is None:
            return
        await self._ocr_status.mark_ocr_checked(asset_id, self._clock.now())

    async def _refresh_embedding(self, asset_id: str) -> None:
        if not self._embeddings_enabled() or self._jobs is None or self._active is None:
            return
        if await self._active.has_active(asset_id, types=_EMBEDDING_TYPES):
            return
        await self._jobs.enqueue(
            type=JobType.EMBEDDING,
            priority=int(JobPriority.EMBEDDING),
            payload={"asset_id": asset_id},
            asset_id=asset_id,
        )

    async def _has_text_layer(self, asset: Asset) -> bool:
        """A PDF whose text layer was extracted needs no OCR: the text layer is preferred when both exist."""
        if asset.kind != AssetKind.PDF or self._document_text is None:
            return False
        return await self._document_text.has_document_text(asset.id)

    async def _record_index(self, asset_id: str, blocks: tuple[OCRBlock, ...]) -> None:
        """Publish the OCR result to other devices (`asset_index` op); sync failures never fail indexing."""
        if self._index_recorder is None:
            return
        pages: dict[int, list[str]] = {}
        for block in blocks:
            if block.page_number is not None and block.text.strip():
                pages.setdefault(block.page_number, []).append(block.text)
        try:
            await self._index_recorder.record_ocr(
                asset_id,
                ocr_text="\n".join(block.text for block in blocks if block.text.strip()),
                pdf_pages=tuple((page, "\n".join(texts)) for page, texts in sorted(pages.items())),
            )
        except Exception as exc:  # noqa: BLE001
            LOGGER.warning("Could not queue the OCR result for sync: %s", exc.__class__.__name__)

    async def _extract_blocks(self, asset: Asset, source_path: Path) -> tuple[OCRBlock, ...]:
        if asset.kind != AssetKind.PDF:
            return await self._provider.extract_text(asset.id, str(source_path))
        if self._pdf_renderer is None:
            raise ValidationFailedError("PDF OCR renderer is not configured")

        blocks: list[OCRBlock] = []
        for page in await self._pdf_renderer.render_pages(asset_id=asset.id, source_path=source_path):
            page_blocks = await self._provider.extract_text(asset.id, str(page.image_path))
            normalized_blocks = tuple(
                replace(block, id=_page_block_id(block, page.page_number, index), page_number=page.page_number)
                for index, block in enumerate(page_blocks)
            )
            blocks.extend(normalized_blocks)
            if self._pdf_pages is not None:
                await self._pdf_pages.save_page_text(
                    asset_id=asset.id,
                    page_number=page.page_number,
                    text="\n".join(block.text for block in normalized_blocks if block.text.strip()),
                )
        return tuple(blocks)

    async def _mark_ocr_pending(self, asset: Asset) -> Asset:
        if asset.processing_state == ProcessingState.OCR_PENDING:
            return asset
        if asset.processing_state == ProcessingState.OCR_READY:
            return asset
        if asset.processing_state == ProcessingState.INDEXED:
            return asset
        pending = asset.transition_to(ProcessingState.OCR_PENDING, self._clock.now())
        await self._assets.save(pending)
        return pending

    async def _mark_ocr_ready(self, asset: Asset) -> None:
        if asset.processing_state == ProcessingState.INDEXED:
            return
        ready = asset.transition_to(ProcessingState.OCR_READY, self._clock.now())
        await self._assets.save(ready)

    async def _mark_partial_failure(self, asset: Asset) -> None:
        if asset.processing_state == ProcessingState.FAILED_PARTIAL:
            return
        await self._assets.save(asset.transition_to(ProcessingState.FAILED_PARTIAL, self._clock.now()))


def _flag_enabled(flag: Callable[[], bool] | bool) -> bool:
    return bool(flag()) if callable(flag) else bool(flag)


def _page_block_id(block: OCRBlock, page_number: int, index: int) -> str:
    suffix = f"_p{page_number}_{index}"
    if block.id.endswith(suffix):
        return block.id
    return f"{block.id}{suffix}"
