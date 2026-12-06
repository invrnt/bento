"""A device that keeps producing ops (a running photo backup) still pulls other devices' changes."""

from __future__ import annotations

import asyncio
from pathlib import Path

from tests.integration.sync.support import SyncClock, folder_names, make_trio

from bento.application.drive import CreateFolderCommand
from bento.application.sync import SyncPolicy


def test_a_budgeted_flush_leaves_the_rest_due_so_the_pull_runs(tmp_path: Path) -> None:
    clock = SyncClock()
    laptop, _desktop, phone = make_trio(tmp_path, clock, SyncPolicy(post_interval_seconds=0, max_batch_ops=2))

    async def scenario() -> None:
        for index in range(6):
            await phone.drive.create_folder(CreateFolderCommand(name=f"Respaldo {index}"))
        await laptop.drive.create_folder(CreateFolderCommand(name="Universidad"))
        await laptop.push()

        context = await phone.engine.prepare(await phone.context())
        published = await phone.engine.flush(context, force=True, budget_seconds=0)
        assert 0 < published < 6, "one round, then the budget is spent"
        await phone.engine.pull(context)
        assert "Universidad" in folder_names(phone).values()

        assert await phone.push() == 6 - published, "the rest publishes on the next cycle"

    asyncio.run(scenario())
