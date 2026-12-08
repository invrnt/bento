"""Coalescing of watcher events into backup scans."""

from __future__ import annotations

import threading
import time
from collections.abc import Callable
from dataclasses import dataclass, field

from bento.application.backup.constants import (
    MEDIA_STORE_PREFIX,
    MEDIA_WATCH_DEBOUNCE_SECONDS,
    WATCH_DEBOUNCE_SECONDS,
    WATCH_MAX_DELAY_SECONDS,
    WATCH_MAX_PATHS,
)


class ScanDebouncer:
    """Coalesces watcher events per source; a source is due `delay` seconds after its last event
    (`media_delay` for phone library paths, `media_store:…`) or `max_delay` after its first one while events keep
    arriving. Thread-safe."""

    def __init__(
        self,
        *,
        delay: float = WATCH_DEBOUNCE_SECONDS,
        media_delay: float = MEDIA_WATCH_DEBOUNCE_SECONDS,
        max_delay: float = WATCH_MAX_DELAY_SECONDS,
        max_paths: int = WATCH_MAX_PATHS,
        clock: Callable[[], float] = time.monotonic,
    ) -> None:
        self._delay = delay
        self._media_delay = media_delay
        self._max_delay = max_delay
        self._max_paths = max_paths
        self._clock = clock
        self._lock = threading.Lock()
        self._pending: dict[str, _PendingEvents] = {}

    def add(self, source_id: str, absolute_path: str) -> None:
        now = self._clock()
        with self._lock:
            pending = self._pending.get(source_id)
            if pending is None:
                delay = self._media_delay if absolute_path.startswith(MEDIA_STORE_PREFIX) else self._delay
                pending = self._pending[source_id] = _PendingEvents(first_at=now, last_at=now, delay=delay)
            pending.last_at = now
            if pending.paths is not None:
                pending.paths.add(absolute_path)
                if len(pending.paths) > self._max_paths:
                    pending.paths = None

    def due(self) -> list[tuple[str, tuple[str, ...] | None]]:
        """Pop sources ready to scan: `(source_id, changed paths)`; None paths means a full scan."""
        now = self._clock()
        ready: list[tuple[str, tuple[str, ...] | None]] = []
        with self._lock:
            for source_id, pending in list(self._pending.items()):
                if now - pending.last_at >= pending.delay or now - pending.first_at >= self._max_delay:
                    del self._pending[source_id]
                    ready.append((source_id, None if pending.paths is None else tuple(sorted(pending.paths))))
        return ready

    def next_due_in(self) -> float | None:
        """Seconds until the earliest pending source is due (0 when one already is); None when nothing is pending."""
        now = self._clock()
        with self._lock:
            waits = [
                min(pending.last_at + pending.delay, pending.first_at + self._max_delay) - now
                for pending in self._pending.values()
            ]
        return max(0.0, min(waits)) if waits else None

    def discard(self, source_id: str) -> None:
        with self._lock:
            self._pending.pop(source_id, None)


@dataclass(slots=True)
class _PendingEvents:
    first_at: float
    last_at: float
    delay: float
    paths: set[str] | None = field(default_factory=set)
