"""End-to-end integration tests for peer device indexing over real SQLite adapters.

Covers:
1. Live sync -> `SyncPeerIndexingTrigger` -> preview-only OCR + metadata/text embeddings + FTS/vec search
   + `asset_ocr_checks` + `sync_outbox` publication + `ReindexService` idempotency.
2. Delayed phone OCR arrival triggering automatic re-embedding without re-running OCR.
3. Second desktop receiving synced OCR + matching-space embedding with zero ping-pong jobs.
4. Synced `PURGE` cleaning `asset_ocr_checks` explicitly even with foreign keys disabled.
5. `PATCH /api/settings/values` toggling `index_peer_assets` from `False` to `True` enqueueing `JobType.REINDEX`.
"""

from __future__ import annotations

import asyncio
import hashlib
import json
from collections.abc import AsyncIterator, Sequence
from contextlib import asynccontextmanager
from dataclasses import dataclass
from pathlib import Path
from typing import Any

from fastapi.testclient import TestClient
from sqlalchemy import select, text
from sqlalchemy.orm import Session, sessionmaker
from tests.integration.db.support import migrated_session_factory
from tests.integration.search.vector_support import seeded_unit, space
from tests.integration.sync.support import SyncClock

from bento.adapters.db.clock import SystemClock
from bento.adapters.db.engine import session_scope
from bento.adapters.db.models import (
    AssetModel,
    AssetOCRCheckModel,
    JobModel,
    SyncFieldClockModel,
    SyncStateModel,
)
from bento.adapters.embeddings import SQLiteEmbeddingMetadataContext, SQLiteEmbeddingTextCatalog
from bento.adapters.jobs.sqlite_queue import SQLiteJobQueue
from bento.adapters.media.catalog import SQLiteBlobRefCatalog
from bento.adapters.ocr import SQLiteOCRCompletionStore
from bento.adapters.repositories import SqlAssetSourceRepository, SQLiteAssetRepository
from bento.adapters.search.sqlite_fts import SQLiteFTSSearchIndex
from bento.adapters.search.sqlite_vec import SQLiteVecSearchIndex
from bento.adapters.settings import SQLiteSettingsRepository
from bento.adapters.sync import SQLiteSyncAdapters, install_change_capture
from bento.adapters.sync.mapping import asset_source_key
from bento.application.indexing.embedding import EmbeddingIndexingService, SpaceEmbeddingProviderPort
from bento.application.indexing.ocr import OCRIndexingService
from bento.application.indexing.peer_sync import SyncPeerIndexingTrigger
from bento.application.indexing.reindex import ReindexService
from bento.application.settings import EditableSettingsService
from bento.application.sync.asset_index import AssetIndexRecorder
from bento.domain.asset_sources import AssetSourceKind
from bento.domain.assets import AssetKind, AssetMode
from bento.domain.indexing import OCRBlock
from bento.domain.jobs import JobStatus, JobType
from bento.domain.search import SearchQuery
from bento.domain.security import EncryptionMode
from bento.domain.smart_search import EmbeddingSpace, Vector
from bento.domain.storage import BlobKind, BlobRef
from bento.domain.sync import SyncEntity, SyncOperation, SyncOpKind
from bento.domain.sync_index import embedding_fields, ocr_fields
from bento.infrastructure.settings import Settings
from bento.interfaces.http.main import create_app

PHONE_DEVICE_ID = "dev_phone_e2e"
DESKTOP_DEVICE_ID = "dev_desktop_e2e"
SECOND_DESKTOP_DEVICE_ID = "dev_desktop_two"
VAULT_ID = "vlt_peer_indexing_e2e"
TEST_SPACE = space("test-embed", 8)


class _NoopManifest:
    async def append(self, **kwargs: Any) -> None:
        del kwargs


class _ForbiddenResolver:
    """Fails immediately if peer indexing ever tries to read a local file path directly."""

    def resolve(self, blob_ref: BlobRef) -> Path:
        raise AssertionError(f"Unexpected local path resolution for peer blob {blob_ref.id} ({blob_ref.kind})")


class _RecordingMaterializer:
    """Fake `BlobSourceMaterializerPort` that records every materialized `(asset_id, kind, blob_id)`."""

    def __init__(self, cache_dir: Path) -> None:
        self._cache_dir = cache_dir
        self.downloads: list[tuple[str | None, BlobKind, str]] = []

    @asynccontextmanager
    async def materialize(self, blob_ref: BlobRef) -> AsyncIterator[Path]:
        self.downloads.append((blob_ref.asset_id, blob_ref.kind, blob_ref.id))
        path = self._cache_dir / f"{blob_ref.id}.jpg"
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(b"\xff\xd8\xff\xd9")
        yield path


class _FakeOCRProvider:
    """Deterministic fake `OCRProviderPort` with no ML models or I/O."""

    def __init__(self, texts_by_asset: dict[str, str], *, enabled: bool = True) -> None:
        self._texts_by_asset = dict(texts_by_asset)
        self._enabled = enabled
        self.calls: list[tuple[str, str]] = []

    async def is_enabled(self) -> bool:
        return self._enabled

    async def extract_text(self, asset_id: str, source_ref: str) -> tuple[OCRBlock, ...]:
        self.calls.append((asset_id, source_ref))
        extracted = self._texts_by_asset.get(asset_id, "")
        if not extracted:
            return ()
        return (OCRBlock(id=f"ocr_{asset_id}_0", asset_id=asset_id, text=extracted, confidence=0.95),)


class _FakeSpaceEmbeddingProvider:
    """Deterministic fake `SpaceEmbeddingProviderPort` computing unit vectors directly from input text."""

    def __init__(self, embedding_space: EmbeddingSpace, *, enabled: bool = True) -> None:
        self._space = embedding_space
        self._enabled = enabled
        self.calls: list[tuple[str | None, tuple[str, ...]]] = []

    async def is_enabled(self) -> bool:
        return self._enabled

    @property
    def space(self) -> EmbeddingSpace:
        return self._space

    async def embed_documents(self, texts: Sequence[str], *, title: str | None = None) -> tuple[Vector, ...]:
        batch = tuple(texts)
        self.calls.append((title, batch))
        return tuple(seeded_unit(item, self._space.dims) for item in batch)


@dataclass
class _DesktopNode:
    factory: sessionmaker[Session]
    clock: SyncClock
    space: EmbeddingSpace
    assets: SQLiteAssetRepository
    sources: SqlAssetSourceRepository
    ocr_status: SQLiteOCRCompletionStore
    metadata_context: SQLiteEmbeddingMetadataContext
    text_catalog: SQLiteEmbeddingTextCatalog
    blob_refs: SQLiteBlobRefCatalog
    jobs: SQLiteJobQueue
    fts: SQLiteFTSSearchIndex
    vectors: SQLiteVecSearchIndex
    sync: SQLiteSyncAdapters
    materializer: _RecordingMaterializer
    ocr_provider: _FakeOCRProvider
    embedding_provider: _FakeSpaceEmbeddingProvider
    ocr_service: OCRIndexingService
    embedding_service: EmbeddingIndexingService
    reindex_service: ReindexService

    async def drain_indexing_jobs(self) -> list[tuple[JobType, str | None]]:
        """Run all queued OCR and EMBEDDING jobs in priority order until the queue is empty."""
        executed: list[tuple[JobType, str | None]] = []
        while True:
            job = await self.jobs.claim_next(
                "worker-e2e",
                types=frozenset({JobType.OCR, JobType.EMBEDDING}),
            )
            if job is None:
                break
            asset_id = str(job.payload.get("asset_id") or job.asset_id or "")
            if job.type == JobType.OCR:
                await self.ocr_service.process_asset_ocr(asset_id)
            elif job.type == JobType.EMBEDDING:
                await self.embedding_service.process_asset_embedding(asset_id)
            await self.jobs.complete(job.id)
            executed.append((job.type, asset_id))
        return executed


async def _make_desktop_node(
    root: Path,
    *,
    device_id: str,
    clock: SyncClock,
    embedding_space: EmbeddingSpace = TEST_SPACE,
    ocr_texts: dict[str, str] | None = None,
) -> _DesktopNode:
    root.mkdir(parents=True, exist_ok=True)
    factory = migrated_session_factory(root, session_hooks=False)
    install_change_capture(factory, now_ms=clock.now_ms, now=clock.now)
    with session_scope(factory) as session:
        session.add(
            SyncStateModel(
                key="capture",
                value=json.dumps({"vault_id": VAULT_ID, "device_id": device_id}),
                updated_at=clock.now(),
            )
        )

    assets = SQLiteAssetRepository(factory)
    sources = SqlAssetSourceRepository(factory)
    ocr_status = SQLiteOCRCompletionStore(factory)
    metadata_context = SQLiteEmbeddingMetadataContext(factory)
    text_catalog = SQLiteEmbeddingTextCatalog(factory)
    blob_refs = SQLiteBlobRefCatalog(factory, clock)
    jobs = SQLiteJobQueue(factory, clock)
    fts = SQLiteFTSSearchIndex(factory, clock)
    vectors = SQLiteVecSearchIndex(factory, clock, dimensions=embedding_space.dims)
    await vectors.register_space(embedding_space)
    await vectors.activate_space(embedding_space.id)

    trigger = SyncPeerIndexingTrigger(
        assets=assets,
        source_kinds=sources,
        ocr_status=ocr_status,
        blob_refs=blob_refs,
        jobs=jobs,
        active=jobs,
        allow_peer_assets=lambda: True,
        ocr_enabled=lambda: True,
        embeddings_enabled=lambda: True,
        spaces=vectors,
        vectors=vectors,
    )
    sync = SQLiteSyncAdapters.create(
        factory,
        clock,
        vector_dimensions=embedding_space.dims,
        on_applied=trigger,
        now_ms=clock.now_ms,
        now=clock.now,
    )
    index_recorder = AssetIndexRecorder(outbox=sync.outbox, hlc=sync.hlc, state=sync.state)
    materializer = _RecordingMaterializer(root / "materialized")
    ocr_provider = _FakeOCRProvider(ocr_texts or {})
    embedding_provider = _FakeSpaceEmbeddingProvider(embedding_space)
    assert isinstance(embedding_provider, SpaceEmbeddingProviderPort)

    ocr_service = OCRIndexingService(
        assets=assets,
        blob_refs=blob_refs,
        resolver=_ForbiddenResolver(),
        provider=ocr_provider,
        index=fts,
        manifest=_NoopManifest(),
        clock=clock,
        index_recorder=index_recorder,
        materializer=materializer,
        source_kinds=sources,
        ocr_status=ocr_status,
        allow_peer_assets=True,
        embeddings_enabled=True,
        jobs=jobs,
        active=jobs,
    )
    embedding_service = EmbeddingIndexingService(
        assets=assets,
        blob_refs=blob_refs,
        resolver=_ForbiddenResolver(),
        provider=embedding_provider,
        index=vectors,
        manifest=_NoopManifest(),
        clock=clock,
        text_catalog=text_catalog,
        index_recorder=index_recorder,
        source_kinds=sources,
        allow_peer_assets=True,
        metadata_context=metadata_context,
    )
    reindex_service = ReindexService(
        assets=assets,
        jobs=jobs,
        active=jobs,
        ocr_enabled=True,
        embeddings_enabled=True,
        spaces=vectors,
        vectors=vectors,
        source_kinds=sources,
        ocr_status=ocr_status,
        blob_refs=blob_refs,
        allow_peer_assets=True,
    )
    return _DesktopNode(
        factory=factory,
        clock=clock,
        space=embedding_space,
        assets=assets,
        sources=sources,
        ocr_status=ocr_status,
        metadata_context=metadata_context,
        text_catalog=text_catalog,
        blob_refs=blob_refs,
        jobs=jobs,
        fts=fts,
        vectors=vectors,
        sync=sync,
        materializer=materializer,
        ocr_provider=ocr_provider,
        embedding_provider=embedding_provider,
        ocr_service=ocr_service,
        embedding_service=embedding_service,
        reindex_service=reindex_service,
    )


class _OpBuilder:
    """Builds monotonically ordered `SyncOperation`s anchored to `clock`."""

    def __init__(self, clock: SyncClock, device_id: str = PHONE_DEVICE_ID) -> None:
        self._clock = clock
        self._device_id = device_id
        self._counter = 0

    def _next_hlc(self) -> str:
        hlc = f"{self._clock.now_ms():016d}-{self._counter:06d}-{self._device_id}"
        self._counter += 1
        return hlc

    def _op(
        self,
        entity: SyncEntity,
        entity_id: str,
        fields: dict[str, Any],
        *,
        kind: SyncOpKind = SyncOpKind.UPSERT,
    ) -> SyncOperation:
        hlc = self._next_hlc()
        return SyncOperation(
            op_id=f"op-{self._device_id}-{self._counter}-{entity.value}-{entity_id}",
            hlc=hlc,
            device_id=self._device_id,
            entity=entity,
            entity_id=entity_id,
            kind=kind,
            fields=fields,
        )

    def photo_asset(self, asset_id: str, *, filename: str) -> SyncOperation:
        iso_now = self._clock.now().isoformat()
        return self._op(
            SyncEntity.ASSET,
            asset_id,
            {
                "kind": AssetKind.IMAGE.value,
                "mode": AssetMode.PHOTOS.value,
                "folder_id": None,
                "filename": filename,
                "original_filename": filename,
                "mime_type": "image/jpeg",
                "size_bytes": 204800,
                "sha256": hashlib.sha256(asset_id.encode()).hexdigest(),
                "taken_at": iso_now,
                "taken_local": "2026-03-01T11:30:00",
                "camera_make": "Google",
                "camera_model": "Pixel 9",
                "media_subtype": "photo",
                "exif": {"camera": "Pixel 9"},
                "favorite": False,
                "placement": "auto",
                "rotation": 0,
                "created_at": iso_now,
                "deleted_at": None,
            },
        )

    def asset_source(
        self,
        asset_id: str,
        *,
        kind: AssetSourceKind,
        label: str = "Camera",
        bucket_kind: str | None = "camera",
    ) -> SyncOperation:
        entity_id = asset_source_key(asset_id, self._device_id, kind.value, label)
        return self._op(
            SyncEntity.ASSET_SOURCE,
            entity_id,
            {
                "asset_id": asset_id,
                "device_id": self._device_id,
                "kind": kind.value,
                "label": label,
                "bucket_kind": bucket_kind,
                "added_at": self._clock.now().isoformat(),
            },
        )

    def remote_blob(self, asset_id: str, *, kind: BlobKind, blob_id: str, message_id: int) -> SyncOperation:
        size = 204800 if kind == BlobKind.ORIGINAL else 12288
        return self._op(
            SyncEntity.BLOB,
            blob_id,
            {
                "asset_id": asset_id,
                "kind": kind.value,
                "size_bytes": size,
                "sha256": hashlib.sha256(f"{blob_id}:{kind.value}".encode()).hexdigest(),
                "encryption_mode": EncryptionMode.AES_GCM_STREAM.value,
                "key_epoch": 1,
                "format_version": 2,
                "parts": [
                    {
                        "index": 0,
                        "channel_id": -1001000000001,
                        "message_id": message_id,
                        "size_bytes": size + 64,
                    }
                ],
            },
        )

    def asset_index(self, asset_id: str, fields: dict[str, Any]) -> SyncOperation:
        return self._op(SyncEntity.ASSET_INDEX, asset_id, fields)

    def purge_asset(self, asset_id: str) -> SyncOperation:
        return self._op(SyncEntity.ASSET, asset_id, {}, kind=SyncOpKind.PURGE)


def _queued_asset_ids(factory: sessionmaker[Session], job_type: JobType) -> list[str]:
    with session_scope(factory) as session:
        rows = session.scalars(
            select(JobModel.asset_id)
            .where(JobModel.type == job_type.value, JobModel.status == JobStatus.QUEUED.value)
            .order_by(JobModel.asset_id.asc())
        )
        return [asset_id for asset_id in rows if asset_id is not None]


def _stored_vector_bytes(factory: sessionmaker[Session], space_id: str, asset_id: str) -> bytes | None:
    with session_scope(factory) as session:
        value = session.execute(
            text(
                "SELECT vector FROM asset_embedding_chunks "
                "WHERE space_id = :space_id AND asset_id = :asset_id AND chunk_no = 0"
            ),
            {"space_id": space_id, "asset_id": asset_id},
        ).scalar()
        return bytes(value) if value is not None else None


def test_peer_sync_preview_only_ocr_embedding_and_reindex_idempotency(tmp_path: Path) -> None:
    async def scenario() -> None:
        clock = SyncClock()
        node = await _make_desktop_node(
            tmp_path / "desktop",
            device_id=DESKTOP_DEVICE_ID,
            clock=clock,
            ocr_texts={"asset_a": "Recibo farmacia 42 EUR"},
        )
        builder = _OpBuilder(clock, PHONE_DEVICE_ID)

        ops = (
            # Asset A: phone camera-roll photo with ORIGINAL + PREVIEW and NO asset_index yet
            builder.photo_asset("asset_a", filename="IMG_0001.jpg"),
            builder.asset_source("asset_a", kind=AssetSourceKind.PHONE_FOLDER, label="Camera", bucket_kind="camera"),
            builder.remote_blob("asset_a", kind=BlobKind.ORIGINAL, blob_id="blob_a_orig", message_id=101),
            builder.remote_blob("asset_a", kind=BlobKind.PREVIEW, blob_id="blob_a_prev", message_id=102),
            # Asset B: phone photo whose phone ML Kit already published ocr_text="" (zero text)
            builder.photo_asset("asset_b", filename="IMG_0002.jpg"),
            builder.asset_source("asset_b", kind=AssetSourceKind.PHONE_FOLDER, label="Camera", bucket_kind="camera"),
            builder.remote_blob("asset_b", kind=BlobKind.ORIGINAL, blob_id="blob_b_orig", message_id=103),
            builder.remote_blob("asset_b", kind=BlobKind.PREVIEW, blob_id="blob_b_prev", message_id=104),
            builder.asset_index("asset_b", ocr_fields(ocr_text="", pdf_pages=(), language=None)),
            # Asset C: Telegram-imported photo (must NEVER be indexed)
            builder.photo_asset("asset_c", filename="tg_photo.jpg"),
            builder.asset_source("asset_c", kind=AssetSourceKind.TELEGRAM, label="Inbox", bucket_kind=None),
            builder.remote_blob("asset_c", kind=BlobKind.ORIGINAL, blob_id="blob_c_orig", message_id=105),
            builder.remote_blob("asset_c", kind=BlobKind.PREVIEW, blob_id="blob_c_prev", message_id=106),
            # Asset D: peer photo with NO asset_sources row (fail-closed: must NEVER be indexed)
            builder.photo_asset("asset_d", filename="orphan_peer.jpg"),
            builder.remote_blob("asset_d", kind=BlobKind.ORIGINAL, blob_id="blob_d_orig", message_id=107),
            builder.remote_blob("asset_d", kind=BlobKind.PREVIEW, blob_id="blob_d_prev", message_id=108),
        )

        applied = await node.sync.applier.apply_batch(
            "batch-phone-1", 1, ops, sender=PHONE_DEVICE_ID, sent_at=clock.now()
        )
        assert applied > 0

        # Confirm Asset B's empty ocr_text recorded its sync field clock
        with session_scope(node.factory) as session:
            assert (
                session.get(SyncFieldClockModel, ("personal", SyncEntity.ASSET_INDEX.value, "asset_b", "ocr_text"))
                is not None
            )

        # Trigger enqueued OCR ONLY for Asset A, and EMBEDDING ONLY for Assets A and B
        assert _queued_asset_ids(node.factory, JobType.OCR) == ["asset_a"]
        assert _queued_asset_ids(node.factory, JobType.EMBEDDING) == ["asset_a", "asset_b"]

        # Drain queued OCR and EMBEDDING jobs (OCR priority 3 always runs before EMBEDDING priority 4)
        clock.advance(1.0)
        executed = await node.drain_indexing_jobs()
        assert len(executed) == 3
        assert executed[0] == (JobType.OCR, "asset_a")
        assert set(executed[1:]) == {
            (JobType.EMBEDDING, "asset_a"),
            (JobType.EMBEDDING, "asset_b"),
        }

        # Preview-only invariant: ONLY Asset A's PREVIEW blob was downloaded (0 ORIGINAL, 0 B/C/D)
        assert node.materializer.downloads == [("asset_a", BlobKind.PREVIEW, "blob_a_prev")]

        # Asset A's OCR text is searchable through SQLiteFTSSearchIndex
        fts_results = await node.fts.search(SearchQuery(text="farmacia"))
        assert [hit.asset_id for hit in fts_results.items] == ["asset_a"]

        # Both Asset A and Asset B have vectors in the active embedding space (and C/D do not)
        embedded_ids = await node.vectors.assets_with_vectors(
            node.space.id, ["asset_a", "asset_b", "asset_c", "asset_d"]
        )
        assert embedded_ids == frozenset({"asset_a", "asset_b"})

        # Asset A's local OCR check row is recorded in asset_ocr_checks
        with session_scope(node.factory) as session:
            assert session.get(AssetOCRCheckModel, "asset_a") is not None
            assert session.get(AssetOCRCheckModel, "asset_b") is None
            assert session.get(AssetOCRCheckModel, "asset_c") is None
            assert session.get(AssetOCRCheckModel, "asset_d") is None

        # SyncOutbox received asset_index ops for Asset A (OCR + embedding) and Asset B (embedding)
        pending = await node.sync.outbox.pending(limit=100)
        index_ops = [entry.operation for entry in pending if entry.operation.entity == SyncEntity.ASSET_INDEX]
        assert any(
            op.entity_id == "asset_a" and op.fields.get("ocr_text") == "Recibo farmacia 42 EUR" for op in index_ops
        )
        assert any(
            op.entity_id == "asset_a"
            and isinstance(op.fields.get("embedding"), dict)
            and op.fields["embedding"].get("space") == node.space.id
            for op in index_ops
        )
        assert any(
            op.entity_id == "asset_b"
            and isinstance(op.fields.get("embedding"), dict)
            and op.fields["embedding"].get("space") == node.space.id
            for op in index_ops
        )
        assert not any(op.entity_id in {"asset_c", "asset_d"} for op in index_ops)

        # Full idempotency with fresh DB-backed adapters (no in-memory state): 0 new OCR or embedding jobs
        fresh_vectors = SQLiteVecSearchIndex(node.factory, clock, dimensions=node.space.dims)
        fresh_jobs = SQLiteJobQueue(node.factory, clock)
        fresh_reindex = ReindexService(
            assets=SQLiteAssetRepository(node.factory),
            jobs=fresh_jobs,
            active=fresh_jobs,
            ocr_enabled=True,
            embeddings_enabled=True,
            spaces=fresh_vectors,
            vectors=fresh_vectors,
            source_kinds=SqlAssetSourceRepository(node.factory),
            ocr_status=SQLiteOCRCompletionStore(node.factory),
            blob_refs=SQLiteBlobRefCatalog(node.factory, clock),
            allow_peer_assets=True,
        )
        assert await fresh_reindex.run(missing_only=True) == 0
        assert _queued_asset_ids(node.factory, JobType.OCR) == []
        assert _queued_asset_ids(node.factory, JobType.EMBEDDING) == []

    asyncio.run(scenario())


def test_delayed_phone_ocr_triggers_automatic_reembedding(tmp_path: Path) -> None:
    async def scenario() -> None:
        clock = SyncClock()
        node = await _make_desktop_node(tmp_path / "desktop", device_id=DESKTOP_DEVICE_ID, clock=clock)
        builder = _OpBuilder(clock, PHONE_DEVICE_ID)

        # Batch 1: Asset B arrives with empty ocr_text="" (metadata-only initial embedding)
        batch_1 = (
            builder.photo_asset("asset_b", filename="IMG_0002.jpg"),
            builder.asset_source("asset_b", kind=AssetSourceKind.PHONE_FOLDER, label="Camera", bucket_kind="camera"),
            builder.remote_blob("asset_b", kind=BlobKind.ORIGINAL, blob_id="blob_b_orig", message_id=201),
            builder.remote_blob("asset_b", kind=BlobKind.PREVIEW, blob_id="blob_b_prev", message_id=202),
            builder.asset_index("asset_b", ocr_fields(ocr_text="", pdf_pages=(), language=None)),
        )
        await node.sync.applier.apply_batch("batch-1", 1, batch_1, sender=PHONE_DEVICE_ID, sent_at=clock.now())
        assert _queued_asset_ids(node.factory, JobType.OCR) == []
        assert _queued_asset_ids(node.factory, JobType.EMBEDDING) == ["asset_b"]

        await node.drain_indexing_jobs()
        initial_vector = _stored_vector_bytes(node.factory, node.space.id, "asset_b")
        assert initial_vector is not None
        assert len(node.embedding_provider.calls) == 1
        assert "Factura de electricidad 2026" not in "\n".join(node.embedding_provider.calls[0][1])

        # Batch 2: phone later sends real OCR text for Asset B without an embedding
        clock.advance(5.0)
        batch_2 = (
            builder.asset_index(
                "asset_b",
                ocr_fields(ocr_text="Factura de electricidad 2026", pdf_pages=(), language="es"),
            ),
        )
        await node.sync.applier.apply_batch("batch-2", 2, batch_2, sender=PHONE_DEVICE_ID, sent_at=clock.now())

        # Trigger enqueues a fresh EMBEDDING job for Asset B and 0 OCR jobs
        assert _queued_asset_ids(node.factory, JobType.OCR) == []
        assert _queued_asset_ids(node.factory, JobType.EMBEDDING) == ["asset_b"]

        # Running EmbeddingIndexingService updates Asset B's vector with the new OCR text (0 downloads)
        executed = await node.drain_indexing_jobs()
        assert executed == [(JobType.EMBEDDING, "asset_b")]
        assert node.materializer.downloads == []
        assert len(node.embedding_provider.calls) == 2
        reembedded_text = "\n".join(node.embedding_provider.calls[1][1])
        assert "Factura de electricidad 2026" in reembedded_text
        assert "Camera" in reembedded_text

        updated_vector = _stored_vector_bytes(node.factory, node.space.id, "asset_b")
        assert updated_vector is not None
        assert updated_vector != initial_vector

        # New OCR text is also searchable via FTS
        fts_hits = await node.fts.search(SearchQuery(text="electricidad"))
        assert [hit.asset_id for hit in fts_hits.items] == ["asset_b"]

    asyncio.run(scenario())


def test_second_desktop_receives_synced_ocr_and_matching_embedding_with_zero_ping_pong(tmp_path: Path) -> None:
    async def scenario() -> None:
        clock = SyncClock()
        desktop_two = await _make_desktop_node(
            tmp_path / "desktop_two",
            device_id=SECOND_DESKTOP_DEVICE_ID,
            clock=clock,
        )
        builder = _OpBuilder(clock, DESKTOP_DEVICE_ID)

        synced_vector = seeded_unit("Recibo farmacia 42 EUR", desktop_two.space.dims)
        combined_index_fields = {
            **ocr_fields(ocr_text="Recibo farmacia 42 EUR", pdf_pages=(), language="es"),
            **embedding_fields(
                provider=desktop_two.space.model_id,
                dimensions=desktop_two.space.dims,
                vector=synced_vector,
                space=desktop_two.space.id,
            ),
        }
        ops = (
            builder.photo_asset("asset_a", filename="IMG_0001.jpg"),
            builder.asset_source("asset_a", kind=AssetSourceKind.PHONE_FOLDER, label="Camera", bucket_kind="camera"),
            builder.remote_blob("asset_a", kind=BlobKind.ORIGINAL, blob_id="blob_a_orig", message_id=301),
            builder.remote_blob("asset_a", kind=BlobKind.PREVIEW, blob_id="blob_a_prev", message_id=302),
            builder.asset_index("asset_a", combined_index_fields),
        )
        await desktop_two.sync.applier.apply_batch(
            "batch-from-desktop-1", 1, ops, sender=DESKTOP_DEVICE_ID, sent_at=clock.now()
        )

        # Zero ping-pong: neither OCR nor EMBEDDING is queued on the second desktop
        assert _queued_asset_ids(desktop_two.factory, JobType.OCR) == []
        assert _queued_asset_ids(desktop_two.factory, JobType.EMBEDDING) == []
        assert desktop_two.materializer.downloads == []

        # Synced text and vector are immediately searchable on the second desktop
        assert await desktop_two.vectors.assets_with_vectors(desktop_two.space.id, ["asset_a"]) == frozenset(
            {"asset_a"}
        )
        fts_hits = await desktop_two.fts.search(SearchQuery(text="farmacia"))
        assert [hit.asset_id for hit in fts_hits.items] == ["asset_a"]

    asyncio.run(scenario())


def test_asset_purge_cleans_asset_ocr_checks(tmp_path: Path) -> None:
    async def scenario() -> None:
        clock = SyncClock()
        node = await _make_desktop_node(
            tmp_path / "desktop",
            device_id=DESKTOP_DEVICE_ID,
            clock=clock,
            ocr_texts={"asset_a": "Nota A", "asset_b": "Nota B"},
        )
        builder = _OpBuilder(clock, PHONE_DEVICE_ID)

        ops = (
            builder.photo_asset("asset_a", filename="A.jpg"),
            builder.asset_source("asset_a", kind=AssetSourceKind.PHONE_FOLDER, label="Camera", bucket_kind="camera"),
            builder.remote_blob("asset_a", kind=BlobKind.ORIGINAL, blob_id="blob_a_orig", message_id=401),
            builder.remote_blob("asset_a", kind=BlobKind.PREVIEW, blob_id="blob_a_prev", message_id=402),
            builder.photo_asset("asset_b", filename="B.jpg"),
            builder.asset_source("asset_b", kind=AssetSourceKind.PHONE_FOLDER, label="Camera", bucket_kind="camera"),
            builder.remote_blob("asset_b", kind=BlobKind.ORIGINAL, blob_id="blob_b_orig", message_id=403),
            builder.remote_blob("asset_b", kind=BlobKind.PREVIEW, blob_id="blob_b_prev", message_id=404),
        )
        await node.sync.applier.apply_batch("batch-1", 1, ops, sender=PHONE_DEVICE_ID, sent_at=clock.now())
        await node.drain_indexing_jobs()

        with session_scope(node.factory) as session:
            assert session.get(AssetOCRCheckModel, "asset_a") is not None
            assert session.get(AssetOCRCheckModel, "asset_b") is not None

        clock.advance(2.0)
        purge_op = builder.purge_asset("asset_a")
        applied = await node.sync.applier.apply_batch(
            "batch-purge", 2, (purge_op,), sender=PHONE_DEVICE_ID, sent_at=clock.now()
        )
        assert applied == 1

        with session_scope(node.factory) as session:
            assert session.get(AssetModel, "asset_a") is None
            assert session.get(AssetOCRCheckModel, "asset_a") is None
            assert session.get(AssetOCRCheckModel, "asset_b") is not None

    asyncio.run(scenario())


def test_http_settings_toggle_index_peer_assets_enqueues_reindex_job(tmp_path: Path) -> None:
    data_dir = tmp_path / "data"
    database_dir = data_dir / "db"
    database_dir.mkdir(parents=True)
    session_factory = migrated_session_factory(database_dir, session_hooks=False)

    desktop_environ = {
        "BENTO_DESKTOP_API_TOKEN": "test-token-that-is-at-least-32-characters",
        "BENTO_DESKTOP_ORIGIN": "bento://app",
    }
    app = create_app(
        Settings(data_dir=str(data_dir), runtime_mode="desktop", storage_backend="local"),
        desktop_environ=desktop_environ,
    )
    app.state.editable_settings_service = EditableSettingsService(
        repository=SQLiteSettingsRepository(session_factory, SystemClock()),
        environ={},
        runtime_mode="desktop",
    )
    client = TestClient(
        app,
        headers={
            "Authorization": f"Bearer {desktop_environ['BENTO_DESKTOP_API_TOKEN']}",
            "Origin": desktop_environ["BENTO_DESKTOP_ORIGIN"],
        },
    )

    # First disable index_peer_assets while activating ocr_provider="mock": must NOT enqueue REINDEX
    disable_response = client.patch(
        "/api/settings/values",
        json={"revision": 0, "values": {"index_peer_assets": False, "ocr_provider": "mock"}},
    )
    assert disable_response.status_code == 200
    assert disable_response.json()["revision"] == 1
    assert disable_response.json()["values"]["index_peer_assets"]["value"] is False
    assert disable_response.json()["values"]["ocr_provider"]["value"] == "mock"

    with session_scope(session_factory) as session:
        initial_reindex = list(session.scalars(select(JobModel).where(JobModel.type == JobType.REINDEX.value)))
    assert initial_reindex == []

    # Toggle index_peer_assets from False -> True with ocr_provider active: MUST enqueue REINDEX
    enable_response = client.patch(
        "/api/settings/values",
        json={"revision": 1, "values": {"index_peer_assets": True}},
    )
    assert enable_response.status_code == 200
    assert enable_response.json()["revision"] == 2
    assert enable_response.json()["values"]["index_peer_assets"]["value"] is True

    with session_scope(session_factory) as session:
        reindex_jobs = list(session.scalars(select(JobModel).where(JobModel.type == JobType.REINDEX.value)))
    assert len(reindex_jobs) == 1
    assert reindex_jobs[0].status == JobStatus.QUEUED.value

    # Toggling False -> True again while REINDEX is still queued deduplicates (still 1 REINDEX job)
    off_again = client.patch("/api/settings/values", json={"revision": 2, "values": {"index_peer_assets": False}})
    assert off_again.status_code == 200
    on_again = client.patch("/api/settings/values", json={"revision": 3, "values": {"index_peer_assets": True}})
    assert on_again.status_code == 200

    with session_scope(session_factory) as session:
        reindex_jobs_after = list(session.scalars(select(JobModel).where(JobModel.type == JobType.REINDEX.value)))
    assert len(reindex_jobs_after) == 1
