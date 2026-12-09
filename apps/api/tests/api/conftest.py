"""Fixtures shared by the HTTP API tests (both targets, see `tests/api/real_apps.py`)."""

from __future__ import annotations

from collections.abc import Iterator

import pytest
from tests.api.real_apps import fresh_runtime, use_fake_login


@pytest.fixture
def fake_login(monkeypatch: pytest.MonkeyPatch) -> Iterator[None]:
    """Apps sign in with a phone code on the fake cloud; each test starts and ends with a fresh Telegram runtime."""
    use_fake_login(monkeypatch)
    yield
    fresh_runtime()
