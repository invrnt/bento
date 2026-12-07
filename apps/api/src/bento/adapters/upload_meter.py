"""Bytes of the remote uploads being sent right now, in this process, and how fast they go.

A blob part only shows up in `upload_sessions.completed_parts` once Telegram confirmed all of it, so a 100 MB
video would read as 0 % until its last byte. The Telegram adapter feeds this meter as parts go out and the
activity source adds it to the confirmed bytes. Only same-process readers see it (Android runs API and worker in
one process; on desktop the API falls back to confirmed parts and reports no live speed)."""

from __future__ import annotations

import itertools
import threading
import time
from collections import deque

RATE_WINDOW_SECONDS = 10.0
"""Live speed = bytes handed to Telegram over the last this many seconds."""
MIN_RATE_SPAN_SECONDS = 1.0


class UploadMeter:
    def __init__(self) -> None:
        self._lock = threading.Lock()
        self._ids = itertools.count(1)
        self._sending: dict[int, int] = {}
        self._samples: deque[tuple[float, int]] = deque()
        self._active_since: float | None = None
        self._used = False

    def start(self, *, now: float | None = None) -> int:
        at = time.monotonic() if now is None else now
        with self._lock:
            self._prune(at)
            if not self._sending and not self._samples:
                self._active_since = at  # a fresh burst: do not average it over an idle window
            self._used = True
            token = next(self._ids)
            self._sending[token] = 0
            return token

    def add(self, token: int, size_bytes: int, *, now: float | None = None) -> None:
        at = time.monotonic() if now is None else now
        with self._lock:
            if token in self._sending and size_bytes > 0:
                self._sending[token] += size_bytes
                self._samples.append((at, size_bytes))
                self._prune(at)

    def finish(self, token: int) -> None:
        with self._lock:
            self._sending.pop(token, None)

    def sending_bytes(self) -> int:
        with self._lock:
            return sum(self._sending.values())

    def bytes_per_second(self, *, now: float | None = None) -> int | None:
        """Bytes per second sent over the last [RATE_WINDOW_SECONDS]; `None` when this process never uploaded
        (the desktop API, whose worker is another process). 0 means uploads exist but nothing moved lately."""
        at = time.monotonic() if now is None else now
        with self._lock:
            if not self._used:
                return None
            self._prune(at)
            sent = sum(size for _, size in self._samples)
            if sent == 0:
                return 0
            since = self._active_since if self._active_since is not None else at - RATE_WINDOW_SECONDS
            span = min(RATE_WINDOW_SECONDS, max(MIN_RATE_SPAN_SECONDS, at - since))
            return int(sent / span)

    def _prune(self, now: float) -> None:
        while self._samples and self._samples[0][0] < now - RATE_WINDOW_SECONDS:
            self._samples.popleft()


_meter = UploadMeter()


def start() -> int:
    return _meter.start()


def add(token: int, size_bytes: int) -> None:
    _meter.add(token, size_bytes)


def finish(token: int) -> None:
    _meter.finish(token)


def sending_bytes() -> int:
    return _meter.sending_bytes()


def bytes_per_second() -> int | None:
    return _meter.bytes_per_second()
