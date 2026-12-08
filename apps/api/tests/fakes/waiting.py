"""The one polling helper tests use to wait for another thread or process (a server, a worker, a subprocess).

Tests never sleep a fixed time: they wait for an explicit condition, bounded by a timeout. In-process code with
an injectable clock or `sleep` (the sync engine, the sync loop) is driven with fakes instead and never waits.
"""

from __future__ import annotations

import time
from collections.abc import Callable
from typing import Any


def wait_until[T](
    probe: Callable[[], T],
    *,
    timeout: float = 10.0,
    interval: float = 0.02,
    message: str = "condition",
) -> T:
    """Call `probe` until it returns a truthy value and return it; `AssertionError` (with the last value) once
    `timeout` seconds pass. `probe` may raise to fail fast (e.g. on a terminal error state)."""
    deadline = time.monotonic() + timeout
    last: Any = None
    while True:
        last = probe()
        if last:
            return last
        if time.monotonic() >= deadline:
            raise AssertionError(f"timed out after {timeout:g}s waiting for {message}; last value: {last!r}")
        time.sleep(interval)  # the condition lives in another thread or process
