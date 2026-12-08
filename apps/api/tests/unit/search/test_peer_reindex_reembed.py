from __future__ import annotations

import asyncio
from collections.abc import Sequence
from dataclasses import dataclass, field
from datetime import UTC, datetime

from bento.application.indexing.peer_sync import SNAPSHOT_REINDEX_PRIORITY, SyncPeerIndexingTrigger
from bento.application.indexing.reindex import ReindexService
from bento.application.smart_search.reembed import ReembedService
from bento.domain.asset_sources import AssetSourceKind
from bento.domain.assets import Asset, AssetKind, AssetMetadata, AssetMode, AssetOrigin, ProcessingState
from bento.domain.jobs import Job, JobPriority, JobStatus, JobType
from bento.domain.smart_search import EmbeddingSpaceState, space_id_for
from bento.domain.storage import BlobKind, BlobRef, StorageBackend
from bento.ports.jobs import JobBacklog

NOW = datetime(2026, 12, 6, 12, 0, tzinfo=UTC)
OLD_SPACE = space_id_for("model-old", "0" * 40, 384)
SPACE = space_id_for("model-new", "a" * 40, 512)


def _asset(
    asset_id: str,
    *,
    origin: AssetOrigin | None = AssetOrigin.DEVICE,
    kind: AssetKind = AssetKind.IMAGE,
    mode: AssetMode = AssetMode.PHOTOS,
) -> Asset:
    if kind is AssetKind.PDF:
        ext, mime = "pdf", "application/pdf"
    elif kind is AssetKind.VIDEO:
        ext, mime = "mp4", "video/mp4"
    else:
        ext, mime = "jpg", "image/jpeg"
    return Asset(
        id=asset_id,
        kind=kind,
        mode=mode,
        folder_id=None,
        filename=f"{asset_id}.{ext}",
        metadata=AssetMetadata(
            original_filename=f"{asset_id}.{ext}",
            mime_type=mime,
            size_bytes=1024,
            sha256="a" * 64,
        ),
        processing_state=ProcessingState.INDEXED,
        favorite=False,
        created_at=NOW,
        updated_at=NOW,
        origin=origin,
    )


def _preview_ref(asset_id: str) -> BlobRef:
    return BlobRef(
        id=f"blob_preview_{asset_id}",
        asset_id=asset_id,
        backend=StorageBackend.TELEGRAM,
        kind=BlobKind.PREVIEW,
        object_key=f"previews/{asset_id}.jpg",
        size_bytes=512,
    )


@dataclass
class FakeAssets:
    items: list[Asset]

    async def list_live(self, *, after_id: str | None = None, limit: int = 200) -> tuple[Asset, ...]:
        ordered = sorted((asset for asset in self.items if not asset.is_deleted), key=lambda asset: asset.id)
        if after_id is not None:
            ordered = [asset for asset in ordered if asset.id > after_id]
        return tuple(ordered[:limit])

    async def get_many(self, asset_ids: Sequence[str]) -> dict[str, Asset]:
        wanted = set(asset_ids)
        return {asset.id: asset for asset in self.items if asset.id in wanted}


@dataclass
class FakeSourceKinds:
    mapping: dict[str, frozenset[AssetSourceKind]] = field(default_factory=dict)

    async def kinds_for_assets(self, asset_ids: Sequence[str]) -> dict[str, frozenset[AssetSourceKind]]:
        return {asset_id: self.mapping[asset_id] for asset_id in asset_ids if asset_id in self.mapping}


@dataclass
class FakeOCRCompletion:
    completed: set[str] = field(default_factory=set)

    async def has_ocr_completed(self, asset_id: str) -> bool:
        return asset_id in self.completed

    async def assets_with_ocr_completed(self, asset_ids: Sequence[str]) -> frozenset[str]:
        return frozenset(set(asset_ids) & self.completed)

    async def mark_ocr_checked(self, asset_id: str, at: datetime) -> None:
        self.completed.add(asset_id)


@dataclass
class FakeBlobRefs:
    refs: dict[tuple[str, BlobKind], BlobRef] = field(default_factory=dict)

    async def add(self, blob_ref: BlobRef) -> None:
        if blob_ref.asset_id is not None:
            self.refs[(blob_ref.asset_id, blob_ref.kind)] = blob_ref

    async def latest_for_asset(self, asset_id: str, kind: BlobKind) -> BlobRef | None:
        return self.refs.get((asset_id, kind))


@dataclass
class FakeClock:
    current: datetime = NOW

    def now(self) -> datetime:
        return self.current


@dataclass
class FakeJobs:
    queued: list[tuple[JobType, dict[str, object], str | None]] = field(default_factory=list)
    busy: set[tuple[str, JobType]] = field(default_factory=set)
    jobs: dict[str, Job] = field(default_factory=dict)
    _seq: int = 0

    async def enqueue(
        self,
        *,
        type: JobType,
        priority: int,
        payload: dict[str, object],
        asset_id: str | None = None,
        max_attempts: int = 3,
    ) -> Job:
        self._seq += 1
        job = Job(
            id=f"job_{self._seq}",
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
        self.jobs[job.id] = job
        self.queued.append((type, dict(payload), asset_id))
        return job

    async def get(self, job_id: str) -> Job | None:
        return self.jobs.get(job_id)

    async def save(self, job: Job) -> None:
        self.jobs[job.id] = job

    async def list(self, *, cursor: str | None = None, limit: int = 50) -> tuple[tuple[Job, ...], str | None]:
        return tuple(list(self.jobs.values())[:limit]), None

    async def claim_next(self, worker_id: str) -> Job | None:
        return None

    async def release_abandoned(self, worker_id: str) -> tuple[Job, ...]:
        return ()

    async def has_active(self, asset_id: str, *, types: frozenset[JobType], exclude_job_id: str | None = None) -> bool:
        if any((asset_id, job_type) in self.busy for job_type in types):
            return True
        active_statuses = {JobStatus.QUEUED, JobStatus.RUNNING, JobStatus.RETRYING}
        return any(
            job.id != exclude_job_id
            and job.asset_id == asset_id
            and job.type in types
            and job.status in active_statuses
            for job in self.jobs.values()
        )

    async def backlog(self, *, types: frozenset[JobType] | None = None) -> JobBacklog:
        pending_statuses = {JobStatus.QUEUED, JobStatus.RETRYING}
        count = sum(
            1 for job in self.jobs.values() if job.status in pending_statuses and (types is None or job.type in types)
        )
        return JobBacklog(runnable=count)

    def complete_asset_jobs(self, asset_id: str, job_type: JobType) -> None:
        for job_id, job in list(self.jobs.items()):
            if job.asset_id == asset_id and job.type is job_type and job.status is JobStatus.QUEUED:
                self.jobs[job_id] = job.complete(NOW)


@dataclass
class FakeSpaces:
    active: str | None
    states: dict[str, EmbeddingSpaceState] = field(default_factory=dict)

    async def active_space_id(self) -> str | None:
        return self.active

    async def space_state(self, space_id: str) -> EmbeddingSpaceState | None:
        return self.states.get(space_id)

    async def activate_space(self, space_id: str) -> tuple[str, ...]:
        dropped: list[str] = []
        for existing, state in list(self.states.items()):
            if existing != space_id and state is EmbeddingSpaceState.ACTIVE:
                self.states[existing] = EmbeddingSpaceState.RETIRED
                dropped.append(existing)
        self.states[space_id] = EmbeddingSpaceState.ACTIVE
        self.active = space_id
        return tuple(dropped)


@dataclass
class FakeVectors:
    embedded: dict[str, set[str]] = field(default_factory=dict)

    async def assets_with_vectors(self, space_id: str, asset_ids: Sequence[str]) -> frozenset[str]:
        return frozenset(set(asset_ids) & self.embedded.get(space_id, set()))


@dataclass
class FakeReembedObserver:
    progress_events: list[tuple[str, int, int]] = field(default_factory=list)
    activated_events: list[tuple[str, tuple[str, ...]]] = field(default_factory=list)

    async def progress(self, space_id: str, done: int, total: int) -> None:
        self.progress_events.append((space_id, done, total))

    async def activated(self, space_id: str, dropped_space_ids: Sequence[str]) -> None:
        self.activated_events.append((space_id, tuple(dropped_space_ids)))


def _mixed_reindex_fixture() -> tuple[FakeAssets, FakeSourceKinds, FakeOCRCompletion, FakeBlobRefs]:
    assets = FakeAssets(
        [
            _asset("01_local_device_pdf", origin=AssetOrigin.DEVICE, kind=AssetKind.PDF, mode=AssetMode.DRIVE),
            _asset("02_local_tg_inbox_img", origin=AssetOrigin.TELEGRAM_INBOX, kind=AssetKind.IMAGE),
            _asset("03_peer_phone_img_preview", origin=None, kind=AssetKind.IMAGE),
            _asset("04_peer_phone_img_no_preview", origin=None, kind=AssetKind.IMAGE),
            _asset("05_peer_phone_img_ocr_done", origin=None, kind=AssetKind.IMAGE),
            _asset("06_peer_phone_pdf", origin=None, kind=AssetKind.PDF, mode=AssetMode.DRIVE),
            _asset("07_peer_tg_only_img", origin=None, kind=AssetKind.IMAGE),
            _asset("08_peer_no_source_img", origin=None, kind=AssetKind.IMAGE),
        ]
    )
    source_kinds = FakeSourceKinds(
        {
            "03_peer_phone_img_preview": frozenset({AssetSourceKind.PHONE_FOLDER}),
            "04_peer_phone_img_no_preview": frozenset({AssetSourceKind.PHONE_FOLDER}),
            "05_peer_phone_img_ocr_done": frozenset({AssetSourceKind.PHONE_FOLDER}),
            "06_peer_phone_pdf": frozenset({AssetSourceKind.PHONE_FOLDER}),
            "07_peer_tg_only_img": frozenset({AssetSourceKind.TELEGRAM}),
        }
    )
    ocr_status = FakeOCRCompletion(completed={"05_peer_phone_img_ocr_done"})
    blob_refs = FakeBlobRefs(
        {
            ("03_peer_phone_img_preview", BlobKind.PREVIEW): _preview_ref("03_peer_phone_img_preview"),
            ("05_peer_phone_img_ocr_done", BlobKind.PREVIEW): _preview_ref("05_peer_phone_img_ocr_done"),
            ("06_peer_phone_pdf", BlobKind.PREVIEW): _preview_ref("06_peer_phone_pdf"),
            ("07_peer_tg_only_img", BlobKind.PREVIEW): _preview_ref("07_peer_tg_only_img"),
            ("08_peer_no_source_img", BlobKind.PREVIEW): _preview_ref("08_peer_no_source_img"),
        }
    )
    return assets, source_kinds, ocr_status, blob_refs


# 1. ReindexService -------------------------------------------------------------------------------------------


def test_reindex_with_peer_assets_enabled_routes_local_and_peer_jobs() -> None:
    assets, source_kinds, ocr_status, blob_refs = _mixed_reindex_fixture()
    jobs = FakeJobs()
    service = ReindexService(
        assets=assets,
        jobs=jobs,
        active=jobs,
        ocr_enabled=True,
        embeddings_enabled=True,
        spaces=FakeSpaces(SPACE),
        source_kinds=source_kinds,
        ocr_status=ocr_status,
        blob_refs=blob_refs,
        allow_peer_assets=True,
        page_size=3,
    )

    queued = asyncio.run(service.run())

    assert queued == 8
    assert [(job_type, payload) for job_type, payload, _ in jobs.queued] == [
        # Local DEVICE PDF -> text_extract, ocr, embedding
        (JobType.TEXT_EXTRACT, {"asset_id": "01_local_device_pdf"}),
        (JobType.OCR, {"asset_id": "01_local_device_pdf"}),
        (JobType.EMBEDDING, {"asset_id": "01_local_device_pdf", "space_id": SPACE}),
        # Peer PHONE_FOLDER image WITH preview & no OCR -> ocr + embedding (never text_extract)
        (JobType.OCR, {"asset_id": "03_peer_phone_img_preview"}),
        (JobType.EMBEDDING, {"asset_id": "03_peer_phone_img_preview", "space_id": SPACE}),
        # Peer PHONE_FOLDER image WITHOUT preview -> embedding only
        (JobType.EMBEDDING, {"asset_id": "04_peer_phone_img_no_preview", "space_id": SPACE}),
        # Peer PHONE_FOLDER image WITH preview & completed OCR -> embedding only
        (JobType.EMBEDDING, {"asset_id": "05_peer_phone_img_ocr_done", "space_id": SPACE}),
        # Peer PHONE_FOLDER PDF -> embedding only (never text_extract or ocr)
        (JobType.EMBEDDING, {"asset_id": "06_peer_phone_pdf", "space_id": SPACE}),
    ]
    queued_assets = {asset_id for _, _, asset_id in jobs.queued}
    assert "02_local_tg_inbox_img" not in queued_assets
    assert "07_peer_tg_only_img" not in queued_assets
    assert "08_peer_no_source_img" not in queued_assets


def test_reindex_text_only_skips_all_peer_assets() -> None:
    assets, source_kinds, ocr_status, blob_refs = _mixed_reindex_fixture()
    jobs = FakeJobs()
    service = ReindexService(
        assets=assets,
        jobs=jobs,
        active=jobs,
        ocr_enabled=True,
        embeddings_enabled=True,
        spaces=FakeSpaces(SPACE),
        source_kinds=source_kinds,
        ocr_status=ocr_status,
        blob_refs=blob_refs,
        allow_peer_assets=True,
    )

    queued = asyncio.run(service.run(text_only=True))

    assert queued == 1
    assert jobs.queued == [(JobType.TEXT_EXTRACT, {"asset_id": "01_local_device_pdf"}, "01_local_device_pdf")]


def test_reindex_with_allow_peer_assets_false_skips_all_peer_assets() -> None:
    assets, source_kinds, ocr_status, blob_refs = _mixed_reindex_fixture()
    jobs = FakeJobs()
    service = ReindexService(
        assets=assets,
        jobs=jobs,
        active=jobs,
        ocr_enabled=True,
        embeddings_enabled=True,
        spaces=FakeSpaces(SPACE),
        source_kinds=source_kinds,
        ocr_status=ocr_status,
        blob_refs=blob_refs,
        allow_peer_assets=False,
    )

    queued = asyncio.run(service.run())

    assert queued == 3
    assert [(job_type, payload) for job_type, payload, _ in jobs.queued] == [
        (JobType.TEXT_EXTRACT, {"asset_id": "01_local_device_pdf"}),
        (JobType.OCR, {"asset_id": "01_local_device_pdf"}),
        (JobType.EMBEDDING, {"asset_id": "01_local_device_pdf", "space_id": SPACE}),
    ]


# 2. ReembedService -------------------------------------------------------------------------------------------


def test_reembed_with_peer_assets_enabled_tracks_progress_and_activates_space() -> None:
    assets = FakeAssets(
        [
            _asset("01_local_done", origin=AssetOrigin.DEVICE, kind=AssetKind.IMAGE),
            _asset("02_local_pending", origin=AssetOrigin.DEVICE, kind=AssetKind.PDF, mode=AssetMode.DRIVE),
            _asset("03_local_tg_inbox", origin=AssetOrigin.TELEGRAM_INBOX, kind=AssetKind.IMAGE),
            _asset("04_peer_done", origin=None, kind=AssetKind.IMAGE),
            _asset("05_peer_pending", origin=None, kind=AssetKind.IMAGE),
            _asset("06_peer_tg_only", origin=None, kind=AssetKind.IMAGE),
            _asset("07_peer_no_source", origin=None, kind=AssetKind.IMAGE),
        ]
    )
    source_kinds = FakeSourceKinds(
        {
            "04_peer_done": frozenset({AssetSourceKind.PHONE_FOLDER}),
            "05_peer_pending": frozenset({AssetSourceKind.PHONE_FOLDER}),
            "06_peer_tg_only": frozenset({AssetSourceKind.TELEGRAM}),
        }
    )
    spaces = FakeSpaces(
        active=OLD_SPACE,
        states={OLD_SPACE: EmbeddingSpaceState.ACTIVE, SPACE: EmbeddingSpaceState.BUILDING},
    )
    vectors = FakeVectors(embedded={SPACE: {"01_local_done", "04_peer_done"}})
    jobs = FakeJobs()
    observer = FakeReembedObserver()
    service = ReembedService(
        assets=assets,
        spaces=spaces,
        vectors=vectors,
        jobs=jobs,
        active=jobs,
        clock=FakeClock(),
        observer=observer,
        source_kinds=source_kinds,
        allow_peer_assets=True,
        page_size=2,
    )

    initial = asyncio.run(service.run(SPACE))

    assert initial.total == 4
    assert initial.done == 2
    assert initial.queued == 2
    assert not initial.complete
    assert not initial.active
    assert initial.scheduled_check is True
    assert spaces.active == OLD_SPACE

    embedding_jobs = [
        (payload, asset_id) for job_type, payload, asset_id in jobs.queued if job_type is JobType.EMBEDDING
    ]
    assert embedding_jobs == [
        ({"asset_id": "02_local_pending", "space_id": SPACE}, "02_local_pending"),
        ({"asset_id": "05_peer_pending", "space_id": SPACE}, "05_peer_pending"),
    ]
    wait_jobs = [job for job in jobs.jobs.values() if job.type is JobType.REEMBED]
    assert len(wait_jobs) == 1
    assert wait_jobs[0].status is JobStatus.QUEUED

    # Finish first pending asset (local) -> 3/4, still building
    vectors.embedded[SPACE].add("02_local_pending")
    jobs.complete_asset_jobs("02_local_pending", JobType.EMBEDDING)
    asyncio.run(service.embedding_finished("02_local_pending"))

    assert spaces.active == OLD_SPACE
    assert observer.progress_events == [(SPACE, 2, 4), (SPACE, 3, 4)]
    assert observer.activated_events == []

    # Finish last pending asset (peer) -> 4/4, space activates and wait check is dropped
    vectors.embedded[SPACE].add("05_peer_pending")
    jobs.complete_asset_jobs("05_peer_pending", JobType.EMBEDDING)
    asyncio.run(service.embedding_finished("05_peer_pending"))

    assert spaces.active == SPACE
    assert spaces.states[SPACE] is EmbeddingSpaceState.ACTIVE
    assert spaces.states[OLD_SPACE] is EmbeddingSpaceState.RETIRED
    assert observer.progress_events == [(SPACE, 2, 4), (SPACE, 3, 4), (SPACE, 4, 4)]
    assert observer.activated_events == [(SPACE, (OLD_SPACE,))]
    assert jobs.jobs[wait_jobs[0].id].status is JobStatus.SUCCEEDED

    final = asyncio.run(service.run(SPACE, queue=False, schedule=False))
    assert final.complete is True
    assert final.active is True
    assert final.done == 4
    assert final.total == 4
    assert final.queued == 0


def test_reembed_with_allow_peer_assets_false_ignores_peer_assets() -> None:
    assets = FakeAssets(
        [
            _asset("01_local_done", origin=AssetOrigin.DEVICE, kind=AssetKind.IMAGE),
            _asset("02_local_pending", origin=AssetOrigin.DEVICE, kind=AssetKind.IMAGE),
            _asset("03_peer_pending", origin=None, kind=AssetKind.IMAGE),
        ]
    )
    source_kinds = FakeSourceKinds({"03_peer_pending": frozenset({AssetSourceKind.PHONE_FOLDER})})
    spaces = FakeSpaces(
        active=OLD_SPACE,
        states={OLD_SPACE: EmbeddingSpaceState.ACTIVE, SPACE: EmbeddingSpaceState.BUILDING},
    )
    vectors = FakeVectors(embedded={SPACE: {"01_local_done"}})
    jobs = FakeJobs()
    service = ReembedService(
        assets=assets,
        spaces=spaces,
        vectors=vectors,
        jobs=jobs,
        active=jobs,
        clock=FakeClock(),
        source_kinds=source_kinds,
        allow_peer_assets=False,
    )

    progress = asyncio.run(service.run(SPACE))

    assert progress.total == 2
    assert progress.done == 1
    assert progress.queued == 1
    assert [asset_id for job_type, _, asset_id in jobs.queued if job_type is JobType.EMBEDDING] == ["02_local_pending"]


# 3. SyncPeerIndexingTrigger ----------------------------------------------------------------------------------


def _make_trigger(
    *,
    assets: FakeAssets,
    source_kinds: FakeSourceKinds,
    ocr_status: FakeOCRCompletion,
    blob_refs: FakeBlobRefs,
    jobs: FakeJobs,
    vectors: FakeVectors | None = None,
    allow_peer: bool = True,
    ocr_enabled: bool = True,
    embeddings_enabled: bool = True,
) -> SyncPeerIndexingTrigger:
    return SyncPeerIndexingTrigger(
        assets=assets,
        source_kinds=source_kinds,
        ocr_status=ocr_status,
        blob_refs=blob_refs,
        jobs=jobs,
        active=jobs,
        allow_peer_assets=lambda: allow_peer,
        ocr_enabled=lambda: ocr_enabled,
        embeddings_enabled=lambda: embeddings_enabled,
        spaces=FakeSpaces(SPACE),
        vectors=vectors if vectors is not None else FakeVectors(),
    )


def test_sync_trigger_batch_new_peer_image_with_preview_queues_ocr_and_embedding() -> None:
    peer_img = _asset("peer_img_1", origin=None, kind=AssetKind.IMAGE)
    jobs = FakeJobs()
    trigger = _make_trigger(
        assets=FakeAssets([peer_img]),
        source_kinds=FakeSourceKinds({peer_img.id: frozenset({AssetSourceKind.PHONE_FOLDER})}),
        ocr_status=FakeOCRCompletion(),
        blob_refs=FakeBlobRefs({(peer_img.id, BlobKind.PREVIEW): _preview_ref(peer_img.id)}),
        jobs=jobs,
    )

    asyncio.run(
        trigger.on_batch_applied(
            touched_assets=frozenset({peer_img.id}),
            preview_assets=frozenset({peer_img.id}),
            text_updated_assets=frozenset(),
            embedded_assets=frozenset(),
        )
    )

    assert jobs.queued == [
        (JobType.OCR, {"asset_id": peer_img.id}, peer_img.id),
        (JobType.EMBEDDING, {"asset_id": peer_img.id, "space_id": SPACE}, peer_img.id),
    ]
    priorities = {job.type: job.priority for job in jobs.jobs.values()}
    assert priorities == {JobType.OCR: int(JobPriority.OCR), JobType.EMBEDDING: int(JobPriority.EMBEDDING)}


def test_sync_trigger_batch_peer_image_with_completed_ocr_queues_embedding_only() -> None:
    peer_img = _asset("peer_img_ocr_done", origin=None, kind=AssetKind.IMAGE)
    jobs = FakeJobs()
    trigger = _make_trigger(
        assets=FakeAssets([peer_img]),
        source_kinds=FakeSourceKinds({peer_img.id: frozenset({AssetSourceKind.PHONE_FOLDER})}),
        ocr_status=FakeOCRCompletion(completed={peer_img.id}),
        blob_refs=FakeBlobRefs({(peer_img.id, BlobKind.PREVIEW): _preview_ref(peer_img.id)}),
        jobs=jobs,
    )

    asyncio.run(
        trigger.on_batch_applied(
            touched_assets=frozenset({peer_img.id}),
            preview_assets=frozenset({peer_img.id}),
            text_updated_assets=frozenset(),
            embedded_assets=frozenset(),
        )
    )

    assert jobs.queued == [
        (JobType.EMBEDDING, {"asset_id": peer_img.id, "space_id": SPACE}, peer_img.id),
    ]


def test_sync_trigger_batch_delayed_phone_ocr_requeues_embedding_despite_existing_vector() -> None:
    peer_img = _asset("peer_img_delayed_ocr", origin=None, kind=AssetKind.IMAGE)
    jobs = FakeJobs()
    trigger = _make_trigger(
        assets=FakeAssets([peer_img]),
        source_kinds=FakeSourceKinds({peer_img.id: frozenset({AssetSourceKind.PHONE_FOLDER})}),
        ocr_status=FakeOCRCompletion(completed={peer_img.id}),
        blob_refs=FakeBlobRefs({(peer_img.id, BlobKind.PREVIEW): _preview_ref(peer_img.id)}),
        jobs=jobs,
        vectors=FakeVectors(embedded={SPACE: {peer_img.id}}),
    )

    asyncio.run(
        trigger.on_batch_applied(
            touched_assets=frozenset(),
            preview_assets=frozenset(),
            text_updated_assets=frozenset({peer_img.id}),
            embedded_assets=frozenset(),
        )
    )

    assert jobs.queued == [
        (JobType.EMBEDDING, {"asset_id": peer_img.id, "space_id": SPACE}, peer_img.id),
    ]


def test_sync_trigger_batch_with_matching_synced_embedding_enqueues_zero_jobs() -> None:
    peer_img = _asset("peer_img_synced_vec", origin=None, kind=AssetKind.IMAGE)
    jobs = FakeJobs()
    trigger = _make_trigger(
        assets=FakeAssets([peer_img]),
        source_kinds=FakeSourceKinds({peer_img.id: frozenset({AssetSourceKind.PHONE_FOLDER})}),
        ocr_status=FakeOCRCompletion(completed={peer_img.id}),
        blob_refs=FakeBlobRefs({(peer_img.id, BlobKind.PREVIEW): _preview_ref(peer_img.id)}),
        jobs=jobs,
        vectors=FakeVectors(embedded={SPACE: {peer_img.id}}),
    )

    asyncio.run(
        trigger.on_batch_applied(
            touched_assets=frozenset({peer_img.id}),
            preview_assets=frozenset({peer_img.id}),
            text_updated_assets=frozenset({peer_img.id}),
            embedded_assets=frozenset({peer_img.id}),
        )
    )

    assert jobs.queued == []


def test_sync_trigger_batch_when_disabled_or_telegram_only_enqueues_zero_jobs() -> None:
    peer_phone = _asset("peer_phone_img", origin=None, kind=AssetKind.IMAGE)
    peer_tg = _asset("peer_tg_img", origin=None, kind=AssetKind.IMAGE)
    peer_no_src = _asset("peer_no_src_img", origin=None, kind=AssetKind.IMAGE)

    # Disabled flag suppresses even eligible PHONE_FOLDER peer images
    disabled_jobs = FakeJobs()
    disabled_trigger = _make_trigger(
        assets=FakeAssets([peer_phone]),
        source_kinds=FakeSourceKinds({peer_phone.id: frozenset({AssetSourceKind.PHONE_FOLDER})}),
        ocr_status=FakeOCRCompletion(),
        blob_refs=FakeBlobRefs({(peer_phone.id, BlobKind.PREVIEW): _preview_ref(peer_phone.id)}),
        jobs=disabled_jobs,
        allow_peer=False,
    )
    asyncio.run(
        disabled_trigger.on_batch_applied(
            touched_assets=frozenset({peer_phone.id}),
            preview_assets=frozenset({peer_phone.id}),
            text_updated_assets=frozenset({peer_phone.id}),
            embedded_assets=frozenset(),
        )
    )
    assert disabled_jobs.queued == []

    # Enabled flag still blocks TELEGRAM-only and source-less peer assets
    tg_jobs = FakeJobs()
    tg_trigger = _make_trigger(
        assets=FakeAssets([peer_tg, peer_no_src]),
        source_kinds=FakeSourceKinds({peer_tg.id: frozenset({AssetSourceKind.TELEGRAM})}),
        ocr_status=FakeOCRCompletion(),
        blob_refs=FakeBlobRefs(
            {
                (peer_tg.id, BlobKind.PREVIEW): _preview_ref(peer_tg.id),
                (peer_no_src.id, BlobKind.PREVIEW): _preview_ref(peer_no_src.id),
            }
        ),
        jobs=tg_jobs,
        allow_peer=True,
    )
    asyncio.run(
        tg_trigger.on_batch_applied(
            touched_assets=frozenset({peer_tg.id, peer_no_src.id}),
            preview_assets=frozenset({peer_tg.id, peer_no_src.id}),
            text_updated_assets=frozenset({peer_tg.id, peer_no_src.id}),
            embedded_assets=frozenset(),
        )
    )
    assert tg_jobs.queued == []


def test_sync_trigger_snapshot_applied_enqueues_single_deduplicated_reindex() -> None:
    jobs = FakeJobs()
    trigger = _make_trigger(
        assets=FakeAssets([]),
        source_kinds=FakeSourceKinds(),
        ocr_status=FakeOCRCompletion(),
        blob_refs=FakeBlobRefs(),
        jobs=jobs,
        allow_peer=True,
    )

    asyncio.run(trigger.on_snapshot_applied())
    asyncio.run(trigger.on_snapshot_applied())

    assert jobs.queued == [(JobType.REINDEX, {"missing_only": True}, None)]
    reindex_job = next(iter(jobs.jobs.values()))
    assert reindex_job.priority == SNAPSHOT_REINDEX_PRIORITY

    # Disabled flag queues nothing on snapshot bootstrap
    disabled_jobs = FakeJobs()
    disabled_trigger = _make_trigger(
        assets=FakeAssets([]),
        source_kinds=FakeSourceKinds(),
        ocr_status=FakeOCRCompletion(),
        blob_refs=FakeBlobRefs(),
        jobs=disabled_jobs,
        allow_peer=False,
    )
    asyncio.run(disabled_trigger.on_snapshot_applied())
    assert disabled_jobs.queued == []
