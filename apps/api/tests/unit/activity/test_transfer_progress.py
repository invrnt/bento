"""`ActivityService.report_progress`: the host notification follows files reaching Telegram over the whole batch."""

from __future__ import annotations

import asyncio

from tests.unit.activity.test_attention_announcer import Clock, Notifier, Policy, Source

from bento.application.activity import ActivityService
from bento.ports.activity import ActivitySnapshot


def _service(source: Source, notifier: Notifier) -> ActivityService:
    return ActivityService(source=source, policy=Policy(), clock=Clock(), notifier=notifier)  # type: ignore[arg-type]


def test_progress_counts_the_whole_batch_and_finishes_once() -> None:
    async def scenario() -> list[tuple[str, dict[str, object]]]:
        source, notifier = Source(), Notifier()
        service = _service(source, notifier)
        await service.report_progress()  # nothing to do: silent
        source.snapshot_value = ActivitySnapshot(
            upload_files_completed=20,
            uploads_running=1,
            uploads_queued=7,
            backup_pending_files=1820,
            upload_bytes_completed=40,
            upload_bytes_total=16,
            backup_pending_bytes=3640,
        )
        await service.report_progress()
        source.snapshot_value = ActivitySnapshot(upload_files_completed=1848, upload_bytes_completed=3696)
        await service.report_progress()
        await service.report_progress()  # already announced the end
        return [(event.name, event.payload) for event in notifier.events]

    events = asyncio.run(scenario())
    assert events == [
        (
            "transfer_progress",
            {"kind": "backup", "done": 20, "total": 1848, "bytes_done": 40, "bytes_total": 3696, "paused": False},
        ),
        ("transfer_finished", {"kind": "backup", "count": 1848, "failed": 0}),
    ]


def test_hosts_that_do_not_deliver_skip_the_work() -> None:
    class Silent(Notifier):
        delivers = False

    async def scenario() -> list[object]:
        source, notifier = Source(ActivitySnapshot(uploads_queued=3)), Silent()
        await _service(source, notifier).report_progress()
        return list(notifier.events)

    assert asyncio.run(scenario()) == []
