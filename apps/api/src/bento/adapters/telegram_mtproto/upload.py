"""Parallel file upload for Telethon: several `upload.saveFilePart`/`saveBigFilePart` requests in flight at once.

Telethon's own `upload_file` sends one 512 KiB part, waits for the server's answer, then sends the next, so a
transfer runs at `part / (transmit time + round trip)`. On a phone ~70-200 ms from its data center that is a third
of the link or less. Pipelining `PARALLEL_PARTS` parts on the same connection keeps the link busy; the result is a
regular `InputFile`/`InputFileBig` handle that `send_file` (single documents and albums) accepts as is.
"""

from __future__ import annotations

import asyncio
import hashlib
import math
import os
from collections.abc import Awaitable, Callable
from pathlib import Path
from typing import Any

from telethon import helpers, types
from telethon.tl.functions.upload import SaveBigFilePartRequest, SaveFilePartRequest

from bento.domain.file_io import IO_CHUNK_BYTES

PART_SIZE = 512 * 1024
"""The largest part Telegram accepts (`524288 % part_size == 0`, divisible by 1024)."""
BIG_FILE_BYTES = 10 * 1024 * 1024
"""Above this, Telegram wants `saveBigFilePart` + `InputFileBig` (Telethon's threshold too)."""
PARALLEL_PARTS = 8
PART_RETRIES = 2

Progress = Callable[[float, float], Awaitable[None]]


async def upload_input_file(
    client: Any,
    path: Path | str,
    *,
    name: str | None = None,
    parallel: int = PARALLEL_PARTS,
    progress: Progress | None = None,
) -> types.InputFile | types.InputFileBig:
    """Upload `path` and return the handle to pass to `client.send_file` (`name` becomes the document name)."""
    source = Path(path)
    size = source.stat().st_size
    file_name = name or source.name
    file_id = helpers.generate_random_long()
    total_parts = max(1, math.ceil(size / PART_SIZE))
    big = size > BIG_FILE_BYTES
    md5 = "" if big else await asyncio.to_thread(_md5, source)

    queue: asyncio.Queue[int] = asyncio.Queue()
    for index in range(total_parts):
        queue.put_nowait(index)
    sent = 0
    progress_lock = asyncio.Lock()

    async def report(count: int) -> None:
        nonlocal sent
        async with progress_lock:
            sent += count
            if progress is not None:
                await progress(sent, size)

    async def send_parts() -> None:
        handle = await asyncio.to_thread(open, source, "rb")
        try:
            while True:
                try:
                    index = queue.get_nowait()
                except asyncio.QueueEmpty:
                    return
                data = await asyncio.to_thread(_read_part, handle, index)
                request = (
                    SaveBigFilePartRequest(file_id, index, total_parts, data)
                    if big
                    else SaveFilePartRequest(file_id, index, data)
                )
                await _send_part(client, request)
                await report(len(data))
        finally:
            await asyncio.to_thread(handle.close)

    workers = [asyncio.create_task(send_parts()) for _ in range(max(1, min(parallel, total_parts)))]
    try:
        await asyncio.gather(*workers)
    except BaseException:
        for worker in workers:
            worker.cancel()
        await asyncio.gather(*workers, return_exceptions=True)
        raise
    if big:
        return types.InputFileBig(file_id, total_parts, file_name)
    return types.InputFile(file_id, total_parts, file_name, md5)


async def _send_part(client: Any, request: Any) -> None:
    """One part, retried a couple of times on a transient failure (a lost answer re-sends the same bytes)."""
    for attempt in range(PART_RETRIES + 1):
        try:
            if await client(request):
                return
            raise ConnectionError("Telegram did not accept the file part")
        except (TimeoutError, ConnectionError, OSError):
            if attempt == PART_RETRIES:
                raise
            await asyncio.sleep(0.5 * (attempt + 1))


def _read_part(handle: Any, index: int) -> bytes:
    handle.seek(index * PART_SIZE, os.SEEK_SET)
    return bytes(handle.read(PART_SIZE))


def _md5(path: Path) -> str:
    digest = hashlib.md5(usedforsecurity=False)
    with path.open("rb") as handle:
        for chunk in iter(lambda: handle.read(IO_CHUNK_BYTES), b""):
            digest.update(chunk)
    return digest.hexdigest()
