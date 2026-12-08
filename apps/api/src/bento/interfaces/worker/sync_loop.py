"""Worker composition of the sync loops (one per mounted space), the `asset_index` recorder, and the
`sync_snapshot` job handler."""

from __future__ import annotations

import asyncio
import contextlib
import logging
from collections.abc import Sequence

from sqlalchemy.orm import Session, sessionmaker

from bento.adapters.db.clock import SystemClock
from bento.adapters.jobs import SQLiteJobQueue
from bento.adapters.media import SQLiteBlobRefCatalog
from bento.adapters.ocr import SQLiteOCRCompletionStore
from bento.adapters.repositories import SqlAssetSourceRepository, SQLiteAssetRepository
from bento.adapters.repositories.devices import SQLiteDeviceRepository
from bento.adapters.search.sqlite_vec import SQLiteVecSearchIndex
from bento.adapters.sync import (
    ActiveSpaceResolver,
    SQLiteHlcSource,
    SQLiteSyncAdapters,
    SQLiteSyncOutbox,
    SQLiteSyncStateStore,
)
from bento.application.indexing.peer_sync import SyncPeerIndexingTrigger
from bento.application.sync import AssetIndexRecorder, SyncEngine, SyncLoop
from bento.application.sync.state import format_timestamp
from bento.domain.errors import DomainError
from bento.domain.jobs import Job
from bento.domain.spaces import PERSONAL_SPACE, SpaceInfo, SpaceKind, job_space_id
from bento.domain.sync_state import SNAPSHOT_REQUESTED_AT
from bento.infrastructure.db.engine import create_app_session_factory
from bento.infrastructure.runtime import get_telegram_runtime
from bento.infrastructure.settings import Settings, live_embeddings_provider, live_index_peer_assets

LOGGER = logging.getLogger("bento.worker.sync")


def create_sync_loop(settings: Settings) -> SyncLoop | None:
    """The personal space's sync loop; None for local storage, or when this build cannot reach Telegram yet."""
    loops = create_sync_loops(settings)
    return loops[0] if loops else None


def create_sync_loops(settings: Settings, spaces: Sequence[SpaceInfo] = (PERSONAL_SPACE,)) -> list[SyncLoop]:
    """One sync loop per mounted space, personal first (it can mount, re-key or unmount the others).

    Only the personal space can be mounted until shared spaces ship (Stage 34); other spaces are skipped.
    """
    loops: list[SyncLoop] = []
    for space in spaces:
        if space.kind != SpaceKind.PERSONAL:
            LOGGER.warning("Sync loop not started for an unsupported space kind: %s", space.kind.value)
            continue
        loop = _create_space_loop(settings, space.space_id)
        if loop is None:
            return []
        loops.append(loop)
    return loops


def _create_space_loop(settings: Settings, space_id: str) -> SyncLoop | None:
    if settings.storage_backend == "local":
        return None
    from bento.infrastructure import services

    try:
        key_store = services.get_key_store(settings)
        vault = services.get_vault_session(settings)
        crypto = services.get_vault_crypto()
        runtime = get_telegram_runtime(settings, key_store)
    except (NotImplementedError, DomainError) as exc:
        LOGGER.warning("Sync loop disabled: %s", exc)
        return None
    if runtime is None:
        return None
    clock = SystemClock()
    session_factory = create_app_session_factory(settings)
    active_space = _worker_active_space(settings)
    jobs = SQLiteJobQueue(session_factory, clock)
    vec_index = SQLiteVecSearchIndex(session_factory, clock, dimensions=settings.embedding_dimensions)
    embeddings_provider = live_embeddings_provider(settings)
    trigger = SyncPeerIndexingTrigger(
        assets=SQLiteAssetRepository(session_factory),
        source_kinds=SqlAssetSourceRepository(session_factory),
        ocr_status=SQLiteOCRCompletionStore(session_factory),
        blob_refs=SQLiteBlobRefCatalog(session_factory, clock),
        jobs=jobs,
        active=jobs,
        allow_peer_assets=live_index_peer_assets(settings),
        ocr_enabled=lambda: str(settings.ocr_provider) != "disabled",
        embeddings_provider=embeddings_provider,
        embeddings_enabled=lambda: embeddings_provider() != "disabled",
        spaces=vec_index,
        vectors=vec_index,
        active_space_fallback=active_space,
    )
    adapters = SQLiteSyncAdapters.create(
        session_factory,
        clock,
        space_id=space_id,
        vector_dimensions=settings.embedding_dimensions,
        legacy_provider=legacy_embedding_provider(settings),
        active_space=active_space,
        on_applied=trigger,
    )
    engine = SyncEngine(
        vault=vault,
        transport=runtime.transport,
        crypto=crypto,
        outbox=adapters.outbox,
        state=adapters.state,
        applier=adapters.applier,
        snapshots=adapters.snapshots,
        hlc=adapters.hlc,
        holds=adapters.holds,
        publisher=adapters.publisher,
        devices=SQLiteDeviceRepository(session_factory),
        clock=clock,
        notifier=services.get_notifier(settings),
    )
    return SyncLoop(engine=engine, vault=vault, transport=runtime.transport, state=adapters.state, clock=clock)


def legacy_embedding_provider(settings: Settings) -> str | None:
    """Pre-space providers keep their vectors in `legacy:<provider>/<dims>`: today only `mock`."""
    provider = str(settings.embeddings_provider)
    return provider if provider == "mock" else None


def _worker_active_space(settings: Settings) -> ActiveSpaceResolver | None:
    """The space this worker embeds into when no managed space is active yet (`custom` models, or a managed
    model whose space is not registered yet): peers' vectors in it are indexed, not only stored."""
    if str(settings.embeddings_provider) not in {"managed", "custom"}:
        return None
    from bento.interfaces.worker.main import worker_space_id

    async def resolve() -> str | None:
        return worker_space_id(settings)

    return resolve


def start_sync_loop(settings: Settings, stop_event: asyncio.Event) -> asyncio.Task[None] | None:
    """One task running the sync loop of every mounted space."""
    loops = create_sync_loops(settings)
    if not loops:
        return None
    LOGGER.info("Sync loops started for %s space(s)", len(loops))
    return asyncio.create_task(_run_loops(loops, stop_event), name="bento-sync-loop")


async def _run_loops(loops: Sequence[SyncLoop], stop_event: asyncio.Event) -> None:
    await asyncio.gather(*(loop.run(stop_event) for loop in loops))


async def stop_sync_loop(task: asyncio.Task[None] | None, *, timeout_seconds: float = 10.0) -> None:
    if task is None:
        return
    try:
        await asyncio.wait_for(asyncio.shield(task), timeout=timeout_seconds)
    except TimeoutError:
        task.cancel()
        with contextlib.suppress(asyncio.CancelledError):
            await task


def create_asset_index_recorder(
    settings: Settings, session_factory: sessionmaker[Session]
) -> AssetIndexRecorder | None:
    if settings.storage_backend == "local":
        return None
    return AssetIndexRecorder(
        outbox=SQLiteSyncOutbox(session_factory),
        hlc=SQLiteHlcSource(session_factory),
        state=SQLiteSyncStateStore(session_factory),
    )


class SyncSnapshotJobHandler:
    """`sync_snapshot` jobs ask the job's space's sync loop for a snapshot on its next caught-up cycle."""

    def __init__(self, session_factory: sessionmaker[Session]) -> None:
        self._session_factory = session_factory
        self._clock = SystemClock()

    async def __call__(self, job: Job) -> None:
        state = SQLiteSyncStateStore(self._session_factory, space_id=job_space_id(job.payload))
        await state.set_value(SNAPSHOT_REQUESTED_AT, format_timestamp(self._clock.now()))
