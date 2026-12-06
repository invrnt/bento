"""One MTProto runtime per event loop: Android hosts the API and the worker as two loops of one process, and a
Telethon client cannot move between loops."""

from __future__ import annotations

import asyncio
from pathlib import Path
from typing import Any

import pytest

from bento.infrastructure import runtime as runtime_module
from bento.infrastructure.runtime import get_telegram_runtime, reset_telegram_runtime
from bento.infrastructure.settings import Settings


@pytest.fixture
def created(monkeypatch: pytest.MonkeyPatch) -> list[Any]:
    made: list[Any] = []

    def create(settings: Settings, key_store: Any) -> Any:
        made.append(object())
        return made[-1]

    monkeypatch.setattr(runtime_module, "_create_runtime", create)
    reset_telegram_runtime()
    yield made
    reset_telegram_runtime()


def _settings(tmp_path: Path, backend: str = "telegram") -> Settings:
    return Settings(_env_file=None, data_dir=str(tmp_path), storage_backend=backend)  # type: ignore[call-arg]


def test_each_event_loop_gets_its_own_mtproto_runtime(tmp_path: Path, created: list[Any]) -> None:
    settings = _settings(tmp_path)

    async def twice() -> tuple[Any, Any]:
        return get_telegram_runtime(settings, None), get_telegram_runtime(settings, None)  # type: ignore[arg-type]

    api_first, api_again = asyncio.run(twice())
    worker_first, worker_again = asyncio.run(twice())  # e.g. the worker loop, or the worker after a restart
    assert api_first is api_again
    assert worker_first is worker_again
    assert api_first is not worker_first
    assert len(created) == 2


def test_outside_a_loop_and_for_the_fake_backend_the_runtime_stays_per_process(
    tmp_path: Path, created: list[Any]
) -> None:
    settings = _settings(tmp_path)
    assert get_telegram_runtime(settings, None) is get_telegram_runtime(settings, None)  # type: ignore[arg-type]

    fake = _settings(tmp_path, "fake")

    async def one() -> Any:
        return get_telegram_runtime(fake, None)  # type: ignore[arg-type]

    assert asyncio.run(one()) is asyncio.run(one())
