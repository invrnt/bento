from __future__ import annotations

import asyncio
from collections.abc import AsyncIterator, Callable, Sequence
from contextlib import asynccontextmanager
from dataclasses import dataclass, field
from datetime import UTC, datetime
from pathlib import Path
from typing import Any

import pytest

from bento.application.indexing.embedding import ChunkVector, EmbeddingIndexingService
from bento.application.indexing.ocr import OCRIndexingService
from bento.domain.asset_sources import AssetSourceKind
from bento.domain.assets import Asset, AssetKind, AssetMetadata, AssetMode, AssetOrigin, MediaSubtype, ProcessingState
from bento.domain.errors import StorageUnavailableError
from bento.domain.indexing import AssetIndexingMetadata, EmbeddingRecord, OCRBlock
from bento.domain.jobs import Job, JobPriority, JobStatus, JobType
from bento.domain.manifest import ManifestEntityType, ManifestEvent, ManifestEventType
from bento.domain.search import SearchResults
from bento.domain.smart_search import EmbeddingSpace, legacy_space_id, space_id_for
from bento.domain.storage import BlobKind, BlobRef, StorageBackend

NOW = datetime(2026, 1, 15, 12, 0, tzinfo=UTC)

SPACE = EmbeddingSpace(
    id=space_id_for("embeddinggemma-2-q8_0", "6ea3e3a309d12a4779cfda98b8c19800d2d5da71", 4),
    model_id="embeddinggemma-2-q8_0",
    revision="6ea3e3a309d12a4779cfda98b8c19800d2d5da71",
    dims=4,
)


# ---------------------------------------------------------------------------
# 1. OCR — Hard Telegram ToS & fail-closed checks
# ---------------------------------------------------------------------------


def test_peer_ocr_skips_telegram_only_source(tmp_path: Path) -> None:
    async def scenario() -> None:
        asset = make_asset(origin=None)
        preview = make_blob(asset, BlobKind.PREVIEW, tmp_path)
        original = make_blob(asset, BlobKind.ORIGINAL, tmp_path)
        materializer = FakeMaterializer({preview.id: tmp_path / preview.object_key})
        provider = FakeOCRProvider((OCRBlock(id="ocr_1", asset_id=asset.id, text="should not run"),))
        blob_refs = FakeBlobRefs([original, preview])
        resolver = FakeResolver(tmp_path)
        ocr_status = FakeOCRCompletion()
        recorder = FakeIndexRecorder()
        jobs = FakeJobs()
        service = build_ocr_service(
            asset,
            blob_refs=blob_refs,
            resolver=resolver,
            materializer=materializer,
            provider=provider,
            source_kinds=FakeSourceKinds({asset.id: frozenset({AssetSourceKind.TELEGRAM})}),
            ocr_status=ocr_status,
            recorder=recorder,
            allow_peer_assets=True,
            embeddings_enabled=True,
            jobs=jobs,
            active=FakeActiveJobs(),
        )

        blocks = await service.process_asset_ocr(asset.id)

        assert blocks == ()
        assert materializer.calls == []
        assert resolver.calls == []
        assert blob_refs.lookups == []
        assert provider.calls == []
        assert ocr_status.marked == []
        assert recorder.ocr_calls == []
        assert jobs.enqueued == []

    asyncio.run(scenario())


def test_peer_ocr_skips_empty_asset_sources(tmp_path: Path) -> None:
    async def scenario() -> None:
        asset = make_asset(origin=None)
        preview = make_blob(asset, BlobKind.PREVIEW, tmp_path)
        materializer = FakeMaterializer({preview.id: tmp_path / preview.object_key})
        provider = FakeOCRProvider((OCRBlock(id="ocr_1", asset_id=asset.id, text="should not run"),))
        blob_refs = FakeBlobRefs([preview])
        service = build_ocr_service(
            asset,
            blob_refs=blob_refs,
            resolver=FakeResolver(tmp_path),
            materializer=materializer,
            provider=provider,
            source_kinds=FakeSourceKinds({}),
            allow_peer_assets=True,
        )

        blocks = await service.process_asset_ocr(asset.id)

        assert blocks == ()
        assert materializer.calls == []
        assert blob_refs.lookups == []
        assert provider.calls == []

    asyncio.run(scenario())


def test_peer_ocr_skips_when_allow_peer_assets_disabled(tmp_path: Path) -> None:
    async def scenario() -> None:
        asset = make_asset(origin=None)
        preview = make_blob(asset, BlobKind.PREVIEW, tmp_path)
        materializer = FakeMaterializer({preview.id: tmp_path / preview.object_key})
        provider = FakeOCRProvider((OCRBlock(id="ocr_1", asset_id=asset.id, text="Factura"),))
        blob_refs = FakeBlobRefs([preview])
        service = build_ocr_service(
            asset,
            blob_refs=blob_refs,
            resolver=FakeResolver(tmp_path),
            materializer=materializer,
            provider=provider,
            source_kinds=FakeSourceKinds({asset.id: frozenset({AssetSourceKind.PHONE_FOLDER})}),
            allow_peer_assets=False,
        )

        blocks = await service.process_asset_ocr(asset.id)

        assert blocks == ()
        assert materializer.calls == []
        assert blob_refs.lookups == []
        assert provider.calls == []

    asyncio.run(scenario())


@pytest.mark.parametrize("origin", [AssetOrigin.TELEGRAM_INBOX, AssetOrigin.TELEGRAM_IMPORT])
def test_local_telegram_assets_skipped_even_when_peer_indexing_enabled(
    tmp_path: Path, origin: AssetOrigin
) -> None:
    async def scenario() -> None:
        asset = make_asset(origin=origin)
        original = make_blob(asset, BlobKind.ORIGINAL, tmp_path)
        preview = make_blob(asset, BlobKind.PREVIEW, tmp_path)
        assets = FakeAssets(asset)
        materializer = FakeMaterializer({preview.id: tmp_path / preview.object_key})
        resolver = FakeResolver(tmp_path)
        provider = FakeOCRProvider((OCRBlock(id="ocr_1", asset_id=asset.id, text="Telegram text"),))
        blob_refs = FakeBlobRefs([original, preview])
        service = build_ocr_service(
            asset,
            assets=assets,
            blob_refs=blob_refs,
            resolver=resolver,
            materializer=materializer,
            provider=provider,
            source_kinds=FakeSourceKinds({asset.id: frozenset({AssetSourceKind.PHONE_FOLDER})}),
            allow_peer_assets=True,
        )

        blocks = await service.process_asset_ocr(asset.id)

        assert blocks == ()
        assert materializer.calls == []
        assert resolver.calls == []
        assert blob_refs.lookups == []
        assert provider.calls == []
        assert assets.saved == []

    asyncio.run(scenario())


def test_peer_ocr_skips_pdf_even_with_phone_folder_source(tmp_path: Path) -> None:
    async def scenario() -> None:
        asset = make_asset(kind=AssetKind.PDF, filename="contrato.pdf", origin=None)
        original = make_blob(asset, BlobKind.ORIGINAL, tmp_path)
        preview = make_blob(asset, BlobKind.PREVIEW, tmp_path)
        materializer = FakeMaterializer(
            {
                original.id: tmp_path / original.object_key,
                preview.id: tmp_path / preview.object_key,
            }
        )
        resolver = FakeResolver(tmp_path)
        blob_refs = FakeBlobRefs([original, preview])
        provider = FakeOCRProvider((OCRBlock(id="ocr_1", asset_id=asset.id, text="PDF text"),))
        service = build_ocr_service(
            asset,
            blob_refs=blob_refs,
            resolver=resolver,
            materializer=materializer,
            provider=provider,
            source_kinds=FakeSourceKinds({asset.id: frozenset({AssetSourceKind.PHONE_FOLDER})}),
            allow_peer_assets=True,
        )

        blocks = await service.process_asset_ocr(asset.id)

        assert blocks == ()
        assert materializer.calls == []
        assert resolver.calls == []
        assert blob_refs.lookups == []
        assert provider.calls == []

    asyncio.run(scenario())


# ---------------------------------------------------------------------------
# 2. OCR — Hard Preview-only guarantee (ZERO original downloads)
# ---------------------------------------------------------------------------


def test_peer_image_ocr_uses_preview_only_marks_checked_records_and_enqueues_embedding(tmp_path: Path) -> None:
    async def scenario() -> None:
        asset = make_asset(origin=None, processing_state=ProcessingState.INDEXED)
        original = make_blob(asset, BlobKind.ORIGINAL, tmp_path)
        preview = make_blob(asset, BlobKind.PREVIEW, tmp_path)
        preview_path = tmp_path / preview.object_key
        blob_refs = FakeBlobRefs([original, preview])
        resolver = FakeResolver(tmp_path)
        materializer = FakeMaterializer(
            {
                original.id: tmp_path / original.object_key,
                preview.id: preview_path,
            }
        )
        extracted = (OCRBlock(id="ocr_1", asset_id=asset.id, text="Factura Iberdrola 42 EUR"),)
        provider = FakeOCRProvider(extracted)
        index = FakeSearchIndex()
        manifest = FakeManifest()
        ocr_status = FakeOCRCompletion()
        recorder = FakeIndexRecorder()
        jobs = FakeJobs()
        service = build_ocr_service(
            asset,
            blob_refs=blob_refs,
            resolver=resolver,
            materializer=materializer,
            provider=provider,
            index=index,
            manifest=manifest,
            source_kinds=FakeSourceKinds({asset.id: frozenset({AssetSourceKind.PHONE_FOLDER})}),
            ocr_status=ocr_status,
            recorder=recorder,
            allow_peer_assets=lambda: True,
            embeddings_enabled=lambda: True,
            jobs=jobs,
            active=FakeActiveJobs(),
        )

        blocks = await service.process_asset_ocr(asset.id)

        assert blocks == extracted
        assert blob_refs.lookups == [(asset.id, BlobKind.PREVIEW)]
        assert materializer.calls == [preview]
        assert all(ref.kind == BlobKind.PREVIEW for ref in materializer.calls)
        assert resolver.calls == []
        assert provider.calls == [(asset.id, str(preview_path))]
        assert index.blocks == list(extracted)
        assert ocr_status.marked == [(asset.id, NOW)]
        assert recorder.ocr_calls == [
            {
                "asset_id": asset.id,
                "ocr_text": "Factura Iberdrola 42 EUR",
                "pdf_pages": (),
                "language": None,
            }
        ]
        assert [event.type for event in manifest.events] == [ManifestEventType.OCR_INDEXED]
        assert len(jobs.enqueued) == 1
        assert jobs.enqueued[0].type == JobType.EMBEDDING
        assert jobs.enqueued[0].priority == int(JobPriority.EMBEDDING)
        assert jobs.enqueued[0].asset_id == asset.id
        assert jobs.enqueued[0].payload == {"asset_id": asset.id}

    asyncio.run(scenario())


def test_peer_image_ocr_skips_cleanly_when_only_original_exists_without_preview(tmp_path: Path) -> None:
    async def scenario() -> None:
        asset = make_asset(origin=None, processing_state=ProcessingState.INDEXED)
        original = make_blob(asset, BlobKind.ORIGINAL, tmp_path)
        assets = FakeAssets(asset)
        blob_refs = FakeBlobRefs([original])
        resolver = FakeResolver(tmp_path)
        materializer = FakeMaterializer({original.id: tmp_path / original.object_key})
        provider = FakeOCRProvider((OCRBlock(id="ocr_1", asset_id=asset.id, text="never"),))
        ocr_status = FakeOCRCompletion()
        recorder = FakeIndexRecorder()
        jobs = FakeJobs()
        service = build_ocr_service(
            asset,
            assets=assets,
            blob_refs=blob_refs,
            resolver=resolver,
            materializer=materializer,
            provider=provider,
            source_kinds=FakeSourceKinds({asset.id: frozenset({AssetSourceKind.PHONE_FOLDER})}),
            ocr_status=ocr_status,
            recorder=recorder,
            allow_peer_assets=True,
            embeddings_enabled=True,
            jobs=jobs,
            active=FakeActiveJobs(),
        )

        blocks = await service.process_asset_ocr(asset.id)

        assert blocks == ()
        assert blob_refs.lookups == [(asset.id, BlobKind.PREVIEW)]
        assert materializer.calls == []
        assert resolver.calls == []
        assert provider.calls == []
        assert ocr_status.marked == []
        assert recorder.ocr_calls == []
        assert jobs.enqueued == []
        assert assets.saved == []
        assert assets.by_id[asset.id].processing_state == ProcessingState.INDEXED

    asyncio.run(scenario())


# ---------------------------------------------------------------------------
# 3. OCR — Skip already completed & zero-text idempotency
# ---------------------------------------------------------------------------


def test_peer_image_ocr_skips_already_completed_asset_without_downloading(tmp_path: Path) -> None:
    async def scenario() -> None:
        asset = make_asset(origin=None, processing_state=ProcessingState.INDEXED)
        preview = make_blob(asset, BlobKind.PREVIEW, tmp_path)
        blob_refs = FakeBlobRefs([preview])
        resolver = FakeResolver(tmp_path)
        materializer = FakeMaterializer({preview.id: tmp_path / preview.object_key})
        provider = FakeOCRProvider((OCRBlock(id="ocr_1", asset_id=asset.id, text="dup"),))
        ocr_status = FakeOCRCompletion(completed={asset.id})
        recorder = FakeIndexRecorder()
        jobs = FakeJobs()
        service = build_ocr_service(
            asset,
            blob_refs=blob_refs,
            resolver=resolver,
            materializer=materializer,
            provider=provider,
            source_kinds=FakeSourceKinds({asset.id: frozenset({AssetSourceKind.PHONE_FOLDER})}),
            ocr_status=ocr_status,
            recorder=recorder,
            allow_peer_assets=True,
            embeddings_enabled=True,
            jobs=jobs,
            active=FakeActiveJobs(),
        )

        blocks = await service.process_asset_ocr(asset.id)

        assert blocks == ()
        assert blob_refs.lookups == []
        assert materializer.calls == []
        assert resolver.calls == []
        assert provider.calls == []
        assert ocr_status.marked == []
        assert recorder.ocr_calls == []
        assert jobs.enqueued == []

    asyncio.run(scenario())


def test_peer_image_ocr_zero_blocks_marks_checked_records_empty_no_embedding_and_is_idempotent(
    tmp_path: Path,
) -> None:
    async def scenario() -> None:
        asset = make_asset(origin=None, processing_state=ProcessingState.INDEXED)
        preview = make_blob(asset, BlobKind.PREVIEW, tmp_path)
        blob_refs = FakeBlobRefs([preview])
        materializer = FakeMaterializer({preview.id: tmp_path / preview.object_key})
        provider = FakeOCRProvider(())
        ocr_status = FakeOCRCompletion()
        recorder = FakeIndexRecorder()
        jobs = FakeJobs()
        service = build_ocr_service(
            asset,
            blob_refs=blob_refs,
            resolver=FakeResolver(tmp_path),
            materializer=materializer,
            provider=provider,
            source_kinds=FakeSourceKinds({asset.id: frozenset({AssetSourceKind.PHONE_FOLDER})}),
            ocr_status=ocr_status,
            recorder=recorder,
            allow_peer_assets=True,
            embeddings_enabled=True,
            jobs=jobs,
            active=FakeActiveJobs(),
        )

        first = await service.process_asset_ocr(asset.id)

        assert first == ()
        assert materializer.calls == [preview]
        assert len(provider.calls) == 1
        assert ocr_status.marked == [(asset.id, NOW)]
        assert await ocr_status.has_ocr_completed(asset.id) is True
        assert recorder.ocr_calls == [
            {
                "asset_id": asset.id,
                "ocr_text": "",
                "pdf_pages": (),
                "language": None,
            }
        ]
        assert jobs.enqueued == []

        second = await service.process_asset_ocr(asset.id)

        assert second == ()
        assert materializer.calls == [preview]
        assert len(provider.calls) == 1
        assert len(recorder.ocr_calls) == 1
        assert jobs.enqueued == []

    asyncio.run(scenario())


# ---------------------------------------------------------------------------
# 4. OCR — Transient failure safety
# ---------------------------------------------------------------------------


def test_peer_image_ocr_transient_storage_error_reraises_without_marking_failed_partial(tmp_path: Path) -> None:
    async def scenario() -> None:
        asset = make_asset(origin=None, processing_state=ProcessingState.INDEXED)
        preview = make_blob(asset, BlobKind.PREVIEW, tmp_path)
        assets = FakeAssets(asset)
        materializer = FakeMaterializer(error=StorageUnavailableError("telegram"))
        provider = FakeOCRProvider((OCRBlock(id="ocr_1", asset_id=asset.id, text="unreachable"),))
        ocr_status = FakeOCRCompletion()
        recorder = FakeIndexRecorder()
        jobs = FakeJobs()
        service = build_ocr_service(
            asset,
            assets=assets,
            blob_refs=FakeBlobRefs([preview]),
            resolver=FakeResolver(tmp_path),
            materializer=materializer,
            provider=provider,
            source_kinds=FakeSourceKinds({asset.id: frozenset({AssetSourceKind.PHONE_FOLDER})}),
            ocr_status=ocr_status,
            recorder=recorder,
            allow_peer_assets=True,
            embeddings_enabled=True,
            jobs=jobs,
            active=FakeActiveJobs(),
        )

        with pytest.raises(StorageUnavailableError):
            await service.process_asset_ocr(asset.id)

        assert materializer.calls == [preview]
        assert provider.calls == []
        assert ocr_status.marked == []
        assert recorder.ocr_calls == []
        assert jobs.enqueued == []
        assert assets.saved == []
        assert assets.by_id[asset.id].processing_state == ProcessingState.INDEXED

    asyncio.run(scenario())


# ---------------------------------------------------------------------------
# 5. Embedding — Peer eligibility, zero original reads & enriched metadata
# ---------------------------------------------------------------------------


def test_peer_image_space_embedding_uses_ocr_text_and_enriched_metadata_with_zero_blob_reads(
    tmp_path: Path,
) -> None:
    async def scenario() -> None:
        asset = make_asset(
            kind=AssetKind.IMAGE,
            filename="IMG_20250714.jpg",
            original_filename="boarding_pass_bcn.jpg",
            origin=None,
            processing_state=ProcessingState.INDEXED,
            taken_local="2025-07-14T18:30:00",
            media_subtype=MediaSubtype.SCREENSHOT,
            camera_make="Google",
            camera_model="Pixel 8",
        )
        original = make_blob(asset, BlobKind.ORIGINAL, tmp_path)
        preview = make_blob(asset, BlobKind.PREVIEW, tmp_path)
        assets = FakeAssets(asset)
        blob_refs = FakeBlobRefs([original, preview])
        resolver = FakeResolver(tmp_path)
        provider = FakeSpaceEmbeddingProvider()
        index = FakeChunkIndex()
        manifest = FakeManifest()
        recorder = FakeIndexRecorder()
        metadata_context = FakeMetadataContext(
            {
                asset.id: AssetIndexingMetadata(
                    folder_name="Viajes",
                    album_titles=("Verano 2025",),
                    source_labels=("Screenshots",),
                    source_bucket_kinds=("screenshots",),
                )
            }
        )
        service = EmbeddingIndexingService(
            assets=assets,
            blob_refs=blob_refs,
            resolver=resolver,
            provider=provider,
            index=index,
            manifest=manifest,
            clock=FakeClock(),
            text_catalog=FakeTextCatalog("Boarding pass BCN-MAD asiento 12A"),
            index_recorder=recorder,
            source_kinds=FakeSourceKinds({asset.id: frozenset({AssetSourceKind.PHONE_FOLDER})}),
            allow_peer_assets=True,
            metadata_context=metadata_context,
        )

        record = await service.process_asset_embedding(asset.id)

        assert record is not None
        assert blob_refs.lookups == []
        assert resolver.calls == []
        ((batch, title),) = provider.calls
        assert title == "IMG_20250714.jpg"
        assert len(batch) == 1
        embedded_text = batch[0]
        assert "Boarding pass BCN-MAD asiento 12A" in embedded_text
        assert "Viajes" in embedded_text
        assert "Verano 2025" in embedded_text
        assert "Screenshots" in embedded_text
        assert "2025-07-14" in embedded_text
        assert "Captura de pantalla" in embedded_text
        assert "Google Pixel 8" in embedded_text
        ((space_id, indexed_record, chunks),) = index.calls
        assert space_id == SPACE.id
        assert indexed_record == record
        assert len(chunks) == 1
        (sync_call,) = recorder.embedding_calls
        assert sync_call["asset_id"] == asset.id
        assert sync_call["space"] == SPACE.id
        assert sync_call["provider"] == SPACE.model_id
        assert sync_call["dimensions"] == SPACE.dims
        assert [event.type for event in manifest.events] == [ManifestEventType.EMBEDDING_INDEXED]
        assert assets.by_id[asset.id].processing_state == ProcessingState.INDEXED

    asyncio.run(scenario())


def test_peer_image_legacy_embedding_uses_embed_text_with_zero_original_reads(tmp_path: Path) -> None:
    async def scenario() -> None:
        asset = make_asset(
            kind=AssetKind.IMAGE,
            filename="recibo.jpg",
            origin=None,
            processing_state=ProcessingState.INDEXED,
            taken_local="2025-09-02T09:15:00",
        )
        original = make_blob(asset, BlobKind.ORIGINAL, tmp_path)
        preview = make_blob(asset, BlobKind.PREVIEW, tmp_path)
        blob_refs = FakeBlobRefs([original, preview])
        resolver = FakeResolver(tmp_path)
        provider = FakeLegacyEmbeddingProvider()
        index = FakeVectorIndex()
        recorder = FakeIndexRecorder()
        service = EmbeddingIndexingService(
            assets=FakeAssets(asset),
            blob_refs=blob_refs,
            resolver=resolver,
            provider=provider,
            index=index,
            manifest=FakeManifest(),
            clock=FakeClock(),
            text_catalog=FakeTextCatalog("Recibo farmacia"),
            index_recorder=recorder,
            source_kinds=FakeSourceKinds({asset.id: frozenset({AssetSourceKind.PHONE_FOLDER})}),
            allow_peer_assets=True,
            metadata_context=FakeMetadataContext({asset.id: AssetIndexingMetadata(folder_name="Salud")}),
        )

        record = await service.process_asset_embedding(asset.id)

        assert record is not None
        assert blob_refs.lookups == []
        assert resolver.calls == []
        assert provider.image_calls == []
        assert len(provider.text_calls) == 1
        called_asset_id, called_text = provider.text_calls[0]
        assert called_asset_id == asset.id
        assert "Recibo farmacia" in called_text
        assert "Salud" in called_text
        assert "2025-09-02" in called_text
        assert index.records == [record]
        (sync_call,) = recorder.embedding_calls
        assert sync_call["asset_id"] == asset.id
        assert sync_call["space"] == legacy_space_id("mock", 4)

    asyncio.run(scenario())


@pytest.mark.parametrize("kinds", [frozenset({AssetSourceKind.TELEGRAM}), frozenset()])
def test_peer_embedding_skips_telegram_only_and_empty_sources(
    tmp_path: Path, kinds: frozenset[AssetSourceKind]
) -> None:
    async def scenario() -> None:
        asset = make_asset(origin=None, processing_state=ProcessingState.INDEXED)
        blob_refs = FakeBlobRefs([make_blob(asset, BlobKind.ORIGINAL, tmp_path)])
        resolver = FakeResolver(tmp_path)
        provider = FakeSpaceEmbeddingProvider()
        index = FakeChunkIndex()
        recorder = FakeIndexRecorder()
        service = EmbeddingIndexingService(
            assets=FakeAssets(asset),
            blob_refs=blob_refs,
            resolver=resolver,
            provider=provider,
            index=index,
            manifest=FakeManifest(),
            clock=FakeClock(),
            text_catalog=FakeTextCatalog("Texto de telegram"),
            index_recorder=recorder,
            source_kinds=FakeSourceKinds({asset.id: kinds} if kinds else {}),
            allow_peer_assets=True,
        )

        record = await service.process_asset_embedding(asset.id)

        assert record is None
        assert provider.calls == []
        assert index.calls == []
        assert recorder.embedding_calls == []
        assert blob_refs.lookups == []
        assert resolver.calls == []

    asyncio.run(scenario())


def test_peer_embedding_skips_when_allow_peer_assets_disabled(tmp_path: Path) -> None:
    async def scenario() -> None:
        asset = make_asset(origin=None, processing_state=ProcessingState.INDEXED)
        provider = FakeSpaceEmbeddingProvider()
        index = FakeChunkIndex()
        service = EmbeddingIndexingService(
            assets=FakeAssets(asset),
            blob_refs=FakeBlobRefs([]),
            resolver=FakeResolver(tmp_path),
            provider=provider,
            index=index,
            manifest=FakeManifest(),
            clock=FakeClock(),
            text_catalog=FakeTextCatalog("Texto"),
            source_kinds=FakeSourceKinds({asset.id: frozenset({AssetSourceKind.PHONE_FOLDER})}),
            allow_peer_assets=False,
        )

        record = await service.process_asset_embedding(asset.id)

        assert record is None
        assert provider.calls == []
        assert index.calls == []

    asyncio.run(scenario())


@pytest.mark.parametrize("origin", [AssetOrigin.TELEGRAM_INBOX, AssetOrigin.TELEGRAM_IMPORT])
def test_local_telegram_embedding_skipped_even_when_peer_indexing_enabled(
    tmp_path: Path, origin: AssetOrigin
) -> None:
    async def scenario() -> None:
        asset = make_asset(origin=origin, processing_state=ProcessingState.INDEXED)
        provider = FakeSpaceEmbeddingProvider()
        index = FakeChunkIndex()
        service = EmbeddingIndexingService(
            assets=FakeAssets(asset),
            blob_refs=FakeBlobRefs([make_blob(asset, BlobKind.ORIGINAL, tmp_path)]),
            resolver=FakeResolver(tmp_path),
            provider=provider,
            index=index,
            manifest=FakeManifest(),
            clock=FakeClock(),
            text_catalog=FakeTextCatalog("Mensaje reenviado"),
            source_kinds=FakeSourceKinds({asset.id: frozenset({AssetSourceKind.PHONE_FOLDER})}),
            allow_peer_assets=True,
        )

        record = await service.process_asset_embedding(asset.id)

        assert record is None
        assert provider.calls == []
        assert index.calls == []

    asyncio.run(scenario())


def test_peer_embedding_transient_error_reraises_without_marking_failed_partial(tmp_path: Path) -> None:
    async def scenario() -> None:
        asset = make_asset(origin=None, processing_state=ProcessingState.INDEXED)
        assets = FakeAssets(asset)
        provider = FakeSpaceEmbeddingProvider(fail=RuntimeError("llama server restarting"))
        index = FakeChunkIndex()
        recorder = FakeIndexRecorder()
        service = EmbeddingIndexingService(
            assets=assets,
            blob_refs=FakeBlobRefs([]),
            resolver=FakeResolver(tmp_path),
            provider=provider,
            index=index,
            manifest=FakeManifest(),
            clock=FakeClock(),
            text_catalog=FakeTextCatalog("Factura luz"),
            index_recorder=recorder,
            source_kinds=FakeSourceKinds({asset.id: frozenset({AssetSourceKind.PHONE_FOLDER})}),
            allow_peer_assets=True,
        )

        with pytest.raises(RuntimeError, match="llama server restarting"):
            await service.process_asset_embedding(asset.id)

        assert index.calls == []
        assert recorder.embedding_calls == []
        assert assets.saved == []
        assert assets.by_id[asset.id].processing_state == ProcessingState.INDEXED

    asyncio.run(scenario())


# ---------------------------------------------------------------------------
# Builders & lightweight in-memory fakes
# ---------------------------------------------------------------------------


def build_ocr_service(
    asset: Asset,
    *,
    blob_refs: FakeBlobRefs,
    resolver: FakeResolver,
    provider: FakeOCRProvider,
    assets: FakeAssets | None = None,
    index: FakeSearchIndex | None = None,
    manifest: FakeManifest | None = None,
    materializer: FakeMaterializer | None = None,
    source_kinds: FakeSourceKinds | None = None,
    ocr_status: FakeOCRCompletion | None = None,
    recorder: FakeIndexRecorder | None = None,
    allow_peer_assets: Callable[[], bool] | bool = False,
    embeddings_enabled: Callable[[], bool] | bool = False,
    jobs: FakeJobs | None = None,
    active: FakeActiveJobs | None = None,
) -> OCRIndexingService:
    return OCRIndexingService(
        assets=assets or FakeAssets(asset),
        blob_refs=blob_refs,
        resolver=resolver,
        provider=provider,
        index=index or FakeSearchIndex(),
        manifest=manifest or FakeManifest(),
        clock=FakeClock(),
        index_recorder=recorder,
        materializer=materializer,
        source_kinds=source_kinds,
        ocr_status=ocr_status,
        allow_peer_assets=allow_peer_assets,
        embeddings_enabled=embeddings_enabled,
        jobs=jobs,
        active=active,
    )


def make_asset(
    *,
    kind: AssetKind = AssetKind.IMAGE,
    filename: str = "photo.jpg",
    original_filename: str | None = None,
    origin: AssetOrigin | None = None,
    processing_state: ProcessingState = ProcessingState.INDEXED,
    taken_local: str | None = None,
    media_subtype: MediaSubtype | None = None,
    camera_make: str | None = None,
    camera_model: str | None = None,
) -> Asset:
    return Asset(
        id=f"asset_{kind.value}",
        kind=kind,
        mode=AssetMode.DRIVE if kind == AssetKind.PDF else AssetMode.PHOTOS,
        folder_id="folder_1",
        filename=filename,
        metadata=AssetMetadata(
            original_filename=original_filename or filename,
            mime_type="application/pdf" if kind == AssetKind.PDF else "image/jpeg",
            size_bytes=2048,
            sha256="a" * 64,
            taken_local=taken_local,
            media_subtype=media_subtype,
            camera_make=camera_make,
            camera_model=camera_model,
        ),
        processing_state=processing_state,
        favorite=False,
        created_at=NOW,
        updated_at=NOW,
        origin=origin,
    )


def make_blob(asset: Asset, kind: BlobKind, root: Path) -> BlobRef:
    key = f"{asset.id}_{kind.value}.bin"
    (root / key).write_bytes(f"{kind.value}-bytes".encode("utf-8"))
    return BlobRef(
        id=f"blob_{asset.id}_{kind.value}",
        asset_id=asset.id,
        backend=StorageBackend.TELEGRAM,
        kind=kind,
        object_key=key,
        size_bytes=len(kind.value) + 6,
        sha256=asset.metadata.sha256,
    )


@dataclass
class FakeClock:
    def now(self) -> datetime:
        return NOW


@dataclass
class FakeAssets:
    asset: Asset
    saved: list[Asset] = field(default_factory=list)

    def __post_init__(self) -> None:
        self.by_id: dict[str, Asset] = {self.asset.id: self.asset}

    async def next_id(self) -> str:
        return "asset_next"

    async def get(self, asset_id: str) -> Asset | None:
        return self.by_id.get(asset_id)

    async def get_by_sha256(self, sha256: str) -> Asset | None:
        del sha256
        return None

    async def get_by_sha256_any(self, sha256: str) -> Asset | None:
        del sha256
        return None

    async def add(self, asset: Asset) -> None:
        self.by_id[asset.id] = asset

    async def save(self, asset: Asset) -> None:
        self.by_id[asset.id] = asset
        self.saved.append(asset)

    async def list_photos_timeline(self, *, filter: Any, cursor: str | None, limit: int) -> tuple[tuple[Any, ...], None]:
        del filter, cursor, limit
        return (), None

    async def names_in_folder(self, folder_id: str | None) -> frozenset[str]:
        return frozenset(a.filename for a in self.by_id.values() if a.folder_id == folder_id and not a.is_deleted)

    async def photos_month_index(self, *, filter: Any) -> tuple[Any, ...]:
        del filter
        return ()

    async def photo_ids_in_range(
        self, *, filter: Any, local_from: str | None, local_to: str | None, limit: int
    ) -> tuple[str, ...]:
        del filter, local_from, local_to, limit
        return ()

    async def on_this_day(self, *, month_day: str, before_year: int, limit_years: int = 10) -> tuple[Any, ...]:
        del month_day, before_year, limit_years
        return ()


@dataclass
class FakeBlobRefs:
    blobs: list[BlobRef] = field(default_factory=list)
    lookups: list[tuple[str, BlobKind]] = field(default_factory=list)

    async def add(self, blob_ref: BlobRef) -> None:
        self.blobs.append(blob_ref)

    async def latest_for_asset(self, asset_id: str, kind: BlobKind) -> BlobRef | None:
        self.lookups.append((asset_id, kind))
        for blob in reversed(self.blobs):
            if blob.asset_id == asset_id and blob.kind == kind:
                return blob
        return None


@dataclass
class FakeResolver:
    root: Path
    calls: list[BlobRef] = field(default_factory=list)

    def resolve(self, blob_ref: BlobRef) -> Path:
        self.calls.append(blob_ref)
        return self.root / blob_ref.object_key


@dataclass
class FakeMaterializer:
    paths_by_blob_id: dict[str, Path] = field(default_factory=dict)
    error: Exception | None = None
    calls: list[BlobRef] = field(default_factory=list)

    @asynccontextmanager
    async def materialize(self, blob_ref: BlobRef) -> AsyncIterator[Path]:
        self.calls.append(blob_ref)
        if self.error is not None:
            raise self.error
        yield self.paths_by_blob_id[blob_ref.id]


@dataclass
class FakeSourceKinds:
    mapping: dict[str, frozenset[AssetSourceKind]] = field(default_factory=dict)

    async def kinds_for_assets(self, asset_ids: Sequence[str]) -> dict[str, frozenset[AssetSourceKind]]:
        return {asset_id: self.mapping[asset_id] for asset_id in asset_ids if asset_id in self.mapping}


@dataclass
class FakeOCRCompletion:
    completed: set[str] = field(default_factory=set)
    marked: list[tuple[str, datetime]] = field(default_factory=list)

    async def has_ocr_completed(self, asset_id: str) -> bool:
        return asset_id in self.completed

    async def assets_with_ocr_completed(self, asset_ids: Sequence[str]) -> frozenset[str]:
        return frozenset(asset_id for asset_id in asset_ids if asset_id in self.completed)

    async def mark_ocr_checked(self, asset_id: str, at: datetime) -> None:
        self.completed.add(asset_id)
        self.marked.append((asset_id, at))


@dataclass
class FakeOCRProvider:
    blocks: tuple[OCRBlock, ...] = ()
    enabled: bool = True
    calls: list[tuple[str, str]] = field(default_factory=list)

    async def is_enabled(self) -> bool:
        return self.enabled

    async def extract_text(self, asset_id: str, source_ref: str) -> tuple[OCRBlock, ...]:
        self.calls.append((asset_id, source_ref))
        return self.blocks


@dataclass
class FakeSearchIndex:
    blocks: list[OCRBlock] = field(default_factory=list)

    async def index_asset(self, asset: Asset) -> None:
        del asset

    async def index_ocr(self, block: OCRBlock) -> None:
        self.blocks.append(block)

    async def index_embedding(self, record: Any) -> None:
        del record

    async def remove_asset(self, asset_id: str) -> None:
        del asset_id

    async def search(self, query: Any) -> SearchResults:
        del query
        return SearchResults(items=(), facets=(), next_cursor=None)


@dataclass
class FakeManifest:
    events: list[ManifestEvent] = field(default_factory=list)

    async def next_id(self) -> str:
        return f"event-{len(self.events) + 1}"

    async def append(
        self,
        *,
        type: ManifestEventType,
        entity_type: ManifestEntityType,
        entity_id: str,
        payload: dict[str, object],
    ) -> ManifestEvent:
        event = ManifestEvent(
            id=await self.next_id(),
            type=type,
            entity_type=entity_type,
            entity_id=entity_id,
            payload=payload,
            created_at=NOW,
        )
        self.events.append(event)
        return event

    async def export_jsonl(self) -> None:
        return None


@dataclass
class FakeIndexRecorder:
    ocr_calls: list[dict[str, Any]] = field(default_factory=list)
    embedding_calls: list[dict[str, Any]] = field(default_factory=list)

    async def record_ocr(
        self, asset_id: str, *, ocr_text: str, pdf_pages: Sequence[tuple[int, str]], language: str | None = None
    ) -> None:
        self.ocr_calls.append(
            {
                "asset_id": asset_id,
                "ocr_text": ocr_text,
                "pdf_pages": tuple(pdf_pages),
                "language": language,
            }
        )

    async def record_embedding(
        self,
        asset_id: str,
        *,
        provider: str,
        dimensions: int,
        vector: Sequence[float],
        space: str | None = None,
        chunks: Sequence[Sequence[float]] | None = None,
        pages: Sequence[int | None] | None = None,
    ) -> None:
        self.embedding_calls.append(
            {
                "asset_id": asset_id,
                "provider": provider,
                "dimensions": dimensions,
                "vector": tuple(vector),
                "space": space,
                "chunks": None if chunks is None else [tuple(chunk) for chunk in chunks],
                "pages": None if pages is None else list(pages),
            }
        )


@dataclass
class FakeJobs:
    enqueued: list[Job] = field(default_factory=list)

    async def enqueue(
        self,
        *,
        type: JobType,
        priority: int,
        payload: dict[str, object],
        asset_id: str | None = None,
        max_attempts: int = 3,
    ) -> Job:
        job = Job(
            id=f"job_{len(self.enqueued) + 1}",
            type=type,
            status=JobStatus.QUEUED,
            priority=priority,
            payload=dict(payload),
            attempts=0,
            max_attempts=max_attempts,
            created_at=NOW,
            updated_at=NOW,
            asset_id=asset_id,
        )
        self.enqueued.append(job)
        return job

    async def get(self, job_id: str) -> Job | None:
        del job_id
        return None

    async def save(self, job: Job) -> None:
        del job

    async def list(self, *, cursor: str | None = None, limit: int = 50) -> tuple[tuple[Job, ...], str | None]:
        del cursor, limit
        return tuple(self.enqueued), None

    async def claim_next(self, worker_id: str) -> Job | None:
        del worker_id
        return None

    async def release_abandoned(self, worker_id: str) -> int:
        del worker_id
        return 0


@dataclass
class FakeActiveJobs:
    active: set[tuple[str, JobType]] = field(default_factory=set)

    async def has_active(
        self, asset_id: str, *, types: frozenset[JobType], exclude_job_id: str | None = None
    ) -> bool:
        del exclude_job_id
        return any((asset_id, job_type) in self.active for job_type in types)


@dataclass
class FakeTextCatalog:
    text: str | None = None

    async def text_for_asset(self, asset_id: str) -> str | None:
        del asset_id
        return self.text


@dataclass
class FakeMetadataContext:
    by_asset_id: dict[str, AssetIndexingMetadata] = field(default_factory=dict)

    async def metadata_context_for_asset(self, asset_id: str) -> AssetIndexingMetadata:
        return self.by_asset_id.get(asset_id, AssetIndexingMetadata())


@dataclass
class FakeSpaceEmbeddingProvider:
    enabled: bool = True
    fail: Exception | None = None
    calls: list[tuple[tuple[str, ...], str | None]] = field(default_factory=list)

    @property
    def space(self) -> EmbeddingSpace:
        return SPACE

    async def is_enabled(self) -> bool:
        return self.enabled

    async def embed_documents(
        self, texts: Sequence[str], *, title: str | None = None
    ) -> tuple[tuple[float, ...], ...]:
        self.calls.append((tuple(texts), title))
        if self.fail is not None:
            raise self.fail
        return tuple((1.0, 0.0, 0.0, 0.0) for _ in texts)


@dataclass
class FakeLegacyEmbeddingProvider:
    """Legacy `EmbeddingVectorProviderPort` (no `.space`, no `.embed_documents`)."""

    enabled: bool = True
    fail: Exception | None = None
    text_calls: list[tuple[str, str]] = field(default_factory=list)
    image_calls: list[tuple[str, Path]] = field(default_factory=list)

    async def is_enabled(self) -> bool:
        return self.enabled

    async def embed_text(self, asset_id: str, text: str) -> tuple[EmbeddingRecord, tuple[float, ...]]:
        self.text_calls.append((asset_id, text))
        if self.fail is not None:
            raise self.fail
        record = EmbeddingRecord(
            id=f"emb_legacy_{asset_id}",
            asset_id=asset_id,
            provider="mock",
            vector_ref=f"vec:{asset_id}",
            dimensions=4,
        )
        return record, (1.0, 0.0, 0.0, 0.0)

    async def embed_image(self, asset_id: str, image_path: Path) -> tuple[EmbeddingRecord, tuple[float, ...]]:
        self.image_calls.append((asset_id, image_path))
        raise AssertionError("Peer assets must never call embed_image on original blobs")


@dataclass
class FakeChunkIndex:
    calls: list[tuple[str, EmbeddingRecord, tuple[ChunkVector, ...]]] = field(default_factory=list)

    async def index_chunk_vectors(self, space_id: str, record: EmbeddingRecord, chunks: Sequence[ChunkVector]) -> None:
        self.calls.append((space_id, record, tuple(chunks)))


@dataclass
class FakeVectorIndex:
    records: list[EmbeddingRecord] = field(default_factory=list)
    vectors: list[tuple[float, ...]] = field(default_factory=list)

    async def index_embedding_vector(self, record: EmbeddingRecord, vector: tuple[float, ...]) -> None:
        self.records.append(record)
        self.vectors.append(vector)
