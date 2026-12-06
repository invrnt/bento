"""Bytes of the remote uploads being sent right now, in this process.

A blob part only shows up in `upload_sessions.completed_parts` once Telegram confirmed all of it, so a 100 MB
video would read as 0 % until its last byte. The Telegram adapter feeds this meter as parts go out and the
activity source adds it to the confirmed bytes. Only same-process readers see it (Android runs API and worker in
one process; on desktop the API falls back to confirmed parts)."""

from __future__ import annotations

import itertools
import threading

_lock = threading.Lock()
_ids = itertools.count(1)
_sending: dict[int, int] = {}


def start() -> int:
    with _lock:
        token = next(_ids)
        _sending[token] = 0
        return token


def add(token: int, size_bytes: int) -> None:
    with _lock:
        if token in _sending and size_bytes > 0:
            _sending[token] += size_bytes


def finish(token: int) -> None:
    with _lock:
        _sending.pop(token, None)


def sending_bytes() -> int:
    with _lock:
        return sum(_sending.values())
