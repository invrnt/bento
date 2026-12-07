"""The worker as a reusable runtime: the desktop worker process, and the Android engine's worker thread.

Modes:
- `full`: job loop plus the Inbox loop (Telegram activity waits), storage-pipeline housekeeping with the folder
  watcher, and the sync loop. This is exactly the desktop worker.
- `drain`: no Inbox loop and no folder watcher; jobs run only inside `run_until` calls (Android background work).
  The sync loop and storage housekeeping still run while the runtime is up, so periodic runs pull and flush.

`run_until(deadline, kinds)` runs eligible jobs until the deadline or until nothing eligible is left, stopping only
between jobs or at a handler's safe boundary (`application/work_budget.py`). Jobs held back by device conditions
are skipped, and the result says so. One job runs at a time (`worker_concurrency` stays 1).
"""

from __future__ import annotations

import asyncio
import contextlib
import json
import logging
import os
import time
from collections.abc import Callable, Mapping
from dataclasses import dataclass
from datetime import UTC, datetime
from typing import TYPE_CHECKING, Literal, Protocol

from bento.application.work_budget import WorkBudgetExceeded, work_deadline
from bento.domain.device import DeviceConditions, JobClass, JobDeferral, WaitReason
from bento.domain.jobs import JobType
from bento.infrastructure import services
from bento.infrastructure.settings import Settings
from bento.interfaces.worker.dispatch import WorkerDispatcher
from bento.ports.jobs import JobBacklog

if TYPE_CHECKING:
    from bento.interfaces.worker.storage_pipeline import StoragePipelineLoop

LOGGER = logging.getLogger("bento.worker")

WorkerMode = Literal["full", "drain"]
StoppedReason = Literal["idle", "deadline", "conditions", "error", "stopped"]
IDLE_POLL_SECONDS = 1.0
LANE_IDLE_SECONDS = 0.5
SHORT_WAIT_SECONDS = 10.0
UPLOAD_LANE_TYPES = frozenset({JobType.REMOTE_UPLOAD})
HEALTHY_RUN_SECONDS = 60.0
"""Clean running after which a recorded crash no longer shows in Activity."""
ANNOUNCE_INTERVAL_SECONDS = 30.0
PROGRESS_INTERVAL_SECONDS = 2.0


@dataclass(frozen=True, slots=True)
class RunResult:
    ran: int
    remaining: int
    next_eligible_at: datetime | None
    stopped_reason: StoppedReason
    waiting: dict[str, int]

    def as_dict(self) -> dict[str, object]:
        return {
            "ran": self.ran,
            "remaining": self.remaining,
            "next_eligible_at": int(self.next_eligible_at.timestamp() * 1000) if self.next_eligible_at else None,
            "stopped_reason": self.stopped_reason,
            "waiting": dict(self.waiting),
        }


class WorkerRuntime:
    def __init__(
        self,
        settings: Settings,
        *,
        mode: WorkerMode = "full",
        dispatcher: WorkerDispatcher | None = None,
        clock: Callable[[], float] = time.monotonic,
        wall_clock: Callable[[], float] = time.time,
    ) -> None:
        if mode not in ("full", "drain"):
            raise ValueError(f"Unknown worker mode: {mode}")
        self.settings = settings
        self.mode: WorkerMode = mode
        self._dispatcher = dispatcher
        self._clock = clock
        self._wall_clock = wall_clock
        self._eligibility = with_power_state(services.get_job_eligibility(settings))
        self._job_lock: asyncio.Lock | None = None
        self._wake: asyncio.Event | None = None
        self._pipeline: StoragePipelineLoop | None = None
        self._announced_at = float("-inf")

    @property
    def dispatcher(self) -> WorkerDispatcher:
        if self._dispatcher is None:
            from bento.interfaces.worker.main import _create_dispatcher

            self._dispatcher = _create_dispatcher(worker_id=f"worker-{os.getpid()}", settings=self.settings)
        return self._dispatcher

    def wake(self) -> None:
        """Re-check the queue and the watched folders now (new conditions, new media); call on the runtime's loop."""
        self._wake_jobs()
        if self._pipeline is not None:
            self._pipeline.poke()

    def _wake_jobs(self) -> None:
        if self._wake is not None:
            self._wake.set()

    async def run(self, stop_event: asyncio.Event) -> None:
        """Run until `stop_event`: background loops always, the job loop only in `full` mode.

        A crash is written to `sync_state` (`WORKER_FAILURE_KEY`) before it propagates, so Activity can say the
        engine keeps stopping; a minute of clean running removes it."""
        try:
            await self._run(stop_event)
        except Exception as exc:
            await self._set_failure(exc)
            raise

    async def _set_failure(self, exc: BaseException | None) -> None:
        from bento.adapters.sync.store import SQLiteSyncStateStore
        from bento.domain.activity import WORKER_FAILURE_KEY
        from bento.infrastructure.db.engine import create_app_session_factory

        try:
            store = SQLiteSyncStateStore(create_app_session_factory(self.settings), now=lambda: datetime.now(UTC))
            if exc is None:
                await store.delete_value(WORKER_FAILURE_KEY)
            else:
                at = datetime.fromtimestamp(self._wall_clock(), UTC).isoformat()
                await store.set_value(WORKER_FAILURE_KEY, json.dumps({"at": at, "error": exc.__class__.__name__}))
        except Exception as error:  # noqa: BLE001 - reporting must never mask the crash itself
            LOGGER.debug("Worker failure state not written: %s", error.__class__.__name__)

    async def _run(self, stop_event: asyncio.Event) -> None:
        from bento.adapters.sync import configure_change_capture
        from bento.infrastructure.storage_pipeline import get_storage_pipeline
        from bento.interfaces.worker.storage_pipeline import StoragePipelineLoop
        from bento.interfaces.worker.sync_loop import start_sync_loop, stop_sync_loop
        from bento.interfaces.worker.telegram import run_inbox_loop

        settings = self.settings
        LOGGER.info(
            "Worker started in %s mode (%s) with concurrency=%s",
            settings.storage_backend,
            self.mode,
            settings.worker_concurrency,
        )
        self._job_lock = asyncio.Lock()
        self._wake = asyncio.Event()
        self._lane_wake = asyncio.Event()
        configure_change_capture(settings.storage_backend != "local")
        dispatcher = self.dispatcher
        released = await dispatcher.jobs.release_abandoned(dispatcher.worker_id)
        if released:
            LOGGER.info("Requeued %s jobs left running by a previous worker", released)
        tasks: list[asyncio.Task[None]] = []
        if self.mode == "full":
            tasks.append(asyncio.create_task(run_inbox_loop(settings, stop_event), name="bento-inbox-loop"))
        watcher = services.get_folder_watcher(settings) if self.mode == "full" else None
        self._pipeline = StoragePipelineLoop(
            get_storage_pipeline(settings), watcher=watcher, on_scans_queued=self._wake_jobs
        )
        pipeline_loop = asyncio.create_task(self._pipeline.run(stop_event), name="bento-pipeline-loop")
        sync_task = start_sync_loop(settings, stop_event)
        main_types, lane_types = _split_lanes(None)
        if self.mode == "full":
            tasks.append(asyncio.create_task(self._upload_lane(lane_types, stop_event), name="bento-upload-lane"))
        tasks.append(asyncio.create_task(self._progress_loop(stop_event), name="bento-transfer-progress"))
        healthy_after = self._clock() + HEALTHY_RUN_SECONDS
        try:
            while not stop_event.is_set():
                if healthy_after is not None and self._clock() >= healthy_after:
                    healthy_after = None
                    await self._set_failure(None)
                if self.mode == "full" and await self._process_one(types=main_types):
                    self._lane_wake.set()
                    continue
                await self._announce_attention()
                self._flush_notifications()
                self._wake.clear()
                waiters = [asyncio.ensure_future(stop_event.wait()), asyncio.ensure_future(self._wake.wait())]
                try:
                    await asyncio.wait(waiters, timeout=IDLE_POLL_SECONDS, return_when=asyncio.FIRST_COMPLETED)
                finally:
                    for waiter in waiters:
                        waiter.cancel()
        finally:
            stop_event.set()
            await asyncio.gather(*tasks, return_exceptions=True)
            await pipeline_loop
            await stop_sync_loop(sync_task)

    async def _announce_attention(self, *, force: bool = False) -> None:
        """At most every `ANNOUNCE_INTERVAL_SECONDS` (and at the end of bounded runs): notify new Activity items."""
        now = self._clock()
        if not force and now - self._announced_at < ANNOUNCE_INTERVAL_SECONDS:
            return
        self._announced_at = now
        from bento.infrastructure.storage_pipeline import get_storage_pipeline

        try:
            await get_storage_pipeline(self.settings).activity.announce()
        except Exception as exc:  # noqa: BLE001 - notifications are best effort
            LOGGER.debug("Attention announcement skipped: %s", exc.__class__.__name__)

    async def _progress_loop(self, stop_event: asyncio.Event) -> None:
        """Keeps the host's transfer notification on the real backup progress while the worker runs."""
        while not stop_event.is_set():
            await self._report_progress()
            with contextlib.suppress(TimeoutError):
                await asyncio.wait_for(stop_event.wait(), timeout=PROGRESS_INTERVAL_SECONDS)
        await self._report_progress()

    async def _report_progress(self) -> None:
        from bento.infrastructure.storage_pipeline import get_storage_pipeline

        try:
            await get_storage_pipeline(self.settings).activity.report_progress()
        except Exception as exc:  # noqa: BLE001 - notifications are best effort
            LOGGER.debug("Transfer progress skipped: %s", exc.__class__.__name__)

    def _flush_notifications(self) -> None:
        """Deliver progress the 1 Hz limiter is still holding once its window has closed."""
        flush = getattr(services.get_notifier(self.settings), "flush", None)
        if callable(flush):
            flush()

    async def run_until(self, deadline_epoch_ms: int, kinds: list[str] | None = None) -> RunResult:
        """Run eligible jobs (of `kinds`, or all) until `deadline_epoch_ms` or until none is eligible.

        Uploads drain in their own lane beside the other jobs (see `_split_lanes`). Each lane keeps waiting while the
        other still works (uploads free staging space that lets backup ingestion continue, ingestion queues uploads),
        and a job due within `SHORT_WAIT_SECONDS` is waited for instead of ending the run."""
        types = _job_types(kinds)
        main_types, lane_types = _split_lanes(types)
        deadline = self._clock() + max(0.0, deadline_epoch_ms / 1000 - self._wall_clock())
        ran = 0
        progress_stop = asyncio.Event()
        progress = asyncio.create_task(self._progress_loop(progress_stop), name="bento-transfer-progress")
        try:
            while True:
                lanes_ran, reason = await self._run_lanes(main_types, lane_types, deadline)
                ran += lanes_ran
                if reason != "idle":
                    break
                backlog = await self.backlog(types)
                if backlog.runnable:
                    if lanes_ran:
                        continue  # one lane stopped just before the other queued work for it
                    break
                due = _seconds_until(backlog.next_run_after, self._wall_clock())
                if due is None or due > SHORT_WAIT_SECONDS or self._clock() + due >= deadline:
                    break
                await asyncio.sleep(max(due, 0.05))
        finally:
            progress_stop.set()
            await progress
        await self._announce_attention(force=True)
        self._flush_notifications()
        backlog = await self.backlog(types)
        if reason == "idle" and backlog.deferred and not backlog.runnable:
            reason = "conditions"
        return RunResult(
            ran=ran,
            remaining=backlog.remaining,
            next_eligible_at=backlog.next_run_after,
            stopped_reason=reason,
            waiting={key.value: value for key, value in backlog.deferred.items()},
        )

    async def _run_lanes(
        self, main_types: frozenset[JobType] | None, lane_types: frozenset[JobType], deadline: float
    ) -> tuple[int, StoppedReason]:
        main_done, lane_done = asyncio.Event(), asyncio.Event()
        main_idle, lane_idle = asyncio.Event(), asyncio.Event()
        queued, uploaded = asyncio.Event(), asyncio.Event()  # wake the lane / the main loop

        async def main() -> tuple[int, StoppedReason]:
            try:
                return await self._drain(
                    main_types,
                    deadline,
                    lambda: lane_done.is_set() or lane_idle.is_set(),
                    lock=None,
                    after_job=queued.set,
                    idle=uploaded,
                    idle_flag=main_idle,
                    on_idle=queued.set,
                )
            finally:
                main_done.set()
                queued.set()

        async def lane() -> tuple[int, StoppedReason]:
            try:
                if not lane_types:
                    return 0, "idle"
                return await self._drain(
                    lane_types,
                    deadline,
                    lambda: main_done.is_set() or main_idle.is_set(),
                    lock=asyncio.Lock(),
                    after_job=uploaded.set,
                    idle=queued,
                    idle_flag=lane_idle,
                    on_idle=uploaded.set,
                )
            finally:
                lane_done.set()
                uploaded.set()

        (main_ran, main_reason), (lane_ran, lane_reason) = await asyncio.gather(main(), lane())
        reasons = {main_reason, lane_reason}
        reason: StoppedReason = "error" if "error" in reasons else "deadline" if "deadline" in reasons else "idle"
        return main_ran + lane_ran, reason

    async def _drain(
        self,
        types: frozenset[JobType] | None,
        deadline: float,
        may_stop: Callable[[], bool],
        *,
        lock: asyncio.Lock | None,
        after_job: Callable[[], None] | None = None,
        idle: asyncio.Event | None = None,
        idle_flag: asyncio.Event | None = None,
        on_idle: Callable[[], None] | None = None,
    ) -> tuple[int, StoppedReason]:
        """Process `types` until `deadline`, or until none is eligible and `may_stop()` says nothing more will come.

        `after_job` runs after each job (the main lane wakes the upload lane); an idle lane waits for `idle`."""
        ran = 0
        try:
            while True:
                if self._clock() >= deadline:
                    return ran, "deadline"
                with work_deadline(deadline, clock=self._clock):
                    processed = await self._process_one(types=types, lock=lock)
                if processed:
                    ran += 1
                    if idle_flag is not None:
                        idle_flag.clear()
                    if after_job is not None:
                        after_job()
                    continue
                if idle_flag is not None and not idle_flag.is_set():
                    idle_flag.set()
                    if on_idle is not None:
                        on_idle()
                if may_stop():
                    return ran, "idle"
                if idle is None:
                    await asyncio.sleep(LANE_IDLE_SECONDS)
                    continue
                idle.clear()
                with contextlib.suppress(TimeoutError):
                    await asyncio.wait_for(idle.wait(), timeout=LANE_IDLE_SECONDS)
        except WorkBudgetExceeded:
            return ran, "deadline"
        except Exception:
            LOGGER.exception("Bounded worker run failed")
            return ran, "error"

    async def _upload_lane(self, types: frozenset[JobType], stop_event: asyncio.Event) -> None:
        """`full` mode: uploads (network bound) run while the main loop hashes, encrypts and indexes."""
        lock = asyncio.Lock()
        while not stop_event.is_set():
            self._lane_wake.clear()
            try:
                if await self._process_one(types=types, lock=lock):
                    continue
            except Exception:
                LOGGER.exception("Upload lane step failed")
            waiters = [asyncio.ensure_future(stop_event.wait()), asyncio.ensure_future(self._lane_wake.wait())]
            try:
                await asyncio.wait(waiters, timeout=IDLE_POLL_SECONDS, return_when=asyncio.FIRST_COMPLETED)
            finally:
                for waiter in waiters:
                    waiter.cancel()

    async def backlog(self, types: frozenset[JobType] | None = None) -> JobBacklog:
        jobs = self.dispatcher.jobs
        backlog = getattr(jobs, "backlog", None)
        if backlog is None:
            return JobBacklog()
        return await backlog(types=types, deferral=self._eligibility.current())

    async def _process_one(self, *, types: frozenset[JobType] | None = None, lock: asyncio.Lock | None = None) -> bool:
        if lock is None:
            lock = self._job_lock or asyncio.Lock()
            self._job_lock = lock
        async with lock:
            return await self.dispatcher.process_one(types=types, deferral=self._eligibility.current())


class LowBatteryPort(Protocol):
    def low_battery(self) -> bool: ...


class EligibilitySource(Protocol):
    def current(self) -> JobDeferral: ...

    def conditions(self) -> DeviceConditions: ...


class PowerAwareEligibility:
    """The host's deferral plus the desktop power state: while `low_battery`, OCR and embedding jobs (the
    `indexing` class) wait with reason `battery`. Uploads, thumbnails and the rest keep running."""

    def __init__(self, inner: EligibilitySource, power: LowBatteryPort) -> None:
        self._inner = inner
        self._power = power

    def current(self) -> JobDeferral:
        base = self._inner.current()
        try:
            low = self._power.low_battery()
        except Exception:  # noqa: BLE001 - an unreadable power state means "on AC"
            low = False
        if not low or JobClass.INDEXING in base.reasons:
            return base
        return JobDeferral(
            reasons={**base.reasons, JobClass.INDEXING: WaitReason.BATTERY},
            wifi_override_before=base.wifi_override_before,
        )

    def conditions(self) -> DeviceConditions:
        return self._inner.conditions()


def with_power_state(eligibility: EligibilitySource, environ: Mapping[str, str] | None = None) -> EligibilitySource:
    """Wrap the eligibility when the desktop host publishes its power state (`BENTO_POWER_STATE_FILE`)."""
    from bento.adapters.runtime.power_state import power_state_from_environment

    power = power_state_from_environment(environ)
    return eligibility if power is None else PowerAwareEligibility(eligibility, power)


def _split_lanes(types: frozenset[JobType] | None) -> tuple[frozenset[JobType] | None, frozenset[JobType]]:
    """(main lane, upload lane) job types for a run limited to `types` (None: all).

    Uploads are network bound and take one Telegram transfer slot; everything else (hashing, encryption,
    thumbnails, OCR, embeddings) stays one at a time, so CPU use is unchanged (worker concurrency 1)."""
    if types is None:
        return frozenset(JobType) - UPLOAD_LANE_TYPES, UPLOAD_LANE_TYPES
    return types - UPLOAD_LANE_TYPES, types & UPLOAD_LANE_TYPES


def _job_types(kinds: list[str] | None) -> frozenset[JobType] | None:
    if kinds is None:
        return None
    try:
        return frozenset(JobType(kind) for kind in kinds)
    except ValueError as exc:
        raise ValueError(f"Unknown job kind: {exc}") from None


def _seconds_until(when: datetime | None, now_epoch: float) -> float | None:
    if when is None:
        return None
    moment = when if when.tzinfo is not None else when.replace(tzinfo=UTC)
    return moment.timestamp() - now_epoch
