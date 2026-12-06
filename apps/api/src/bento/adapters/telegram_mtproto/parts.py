"""`RemotePartStorePort` over Telethon: ciphertext parts as documents in the vault Files channel.

Uploads honor the parallel transfer slots and the bandwidth budget (token bucket fed by Telethon's progress
callback). Downloads stream with `iter_download` and resume at the same offset after a file reference refresh.
"""

from __future__ import annotations

import asyncio
import os
import shutil
import tempfile
import time
from collections import OrderedDict, defaultdict
from collections.abc import Sequence
from pathlib import Path
from typing import Any

from telethon import errors, types

from bento.adapters import upload_meter
from bento.adapters.telegram_mtproto.session import MtprotoSession
from bento.adapters.telegram_mtproto.upload import upload_input_file
from bento.domain.errors import IntegrityError, StorageUnavailableError, ValidationFailedError
from bento.domain.storage import StorageBackend
from bento.domain.telegram import ALBUM_MAX_DOCUMENTS, RemotePart
from bento.domain.vault import VaultLayout

REQUEST_SIZE = 512 * 1024
ALBUM_SIZE = ALBUM_MAX_DOCUMENTS
FILE_REFERENCE_RETRIES = 3
FIND_RECENT_LIMIT = 100
"""Most recent channel messages read when looking for a part sent before a crash (it is necessarily recent)."""
FIND_CACHE_SECONDS = 60.0
"""One history read serves every lookup of a resumed batch (an album asks once per item)."""
DOC_CACHE_TTL_SECONDS = 1800.0
"""Cached Telegram `document` (with file_reference) avoids repeating `get_messages` on range reads or retries."""
DOC_CACHE_MAX_ENTRIES = 2000
FETCH_BATCH_LIMIT = 100
FETCH_COALESCE_SECONDS = 0.025


class MtprotoRemotePartStore:
    def __init__(
        self,
        session: MtprotoSession,
        *,
        clock: Any = time.monotonic,
        coalesce_seconds: float = FETCH_COALESCE_SECONDS,
    ) -> None:
        self._session = session
        self._clock = clock
        self._coalesce_seconds = coalesce_seconds
        self._recent: dict[int, tuple[float, list[Any]]] = {}
        self._recent_lock = asyncio.Lock()
        self._doc_cache: OrderedDict[tuple[int, int], tuple[float, Any]] = OrderedDict()
        self._pending_fetches: dict[int, dict[int, list[asyncio.Future[Any]]]] = defaultdict(dict)
        self._flush_tasks: dict[int, asyncio.Task[None]] = {}
        self._bg_tasks: set[asyncio.Task[None]] = set()

    async def upload_part(self, layout: VaultLayout, source: Path, *, filename: str) -> RemotePart:
        async with self._session.transfers.upload_slot():

            async def upload(client: Any) -> Any:
                channel = await self._session.input_peer(client, layout.files_channel_id)
                token = upload_meter.start()
                try:
                    handle = await upload_input_file(client, source, name=filename, progress=self._progress(token))
                finally:
                    upload_meter.finish(token)
                return await client.send_file(
                    channel,
                    handle,
                    force_document=True,
                    attributes=[types.DocumentAttributeFilename(file_name=filename)],
                    mime_type="application/octet-stream",
                    silent=True,
                )

            try:
                message = await self._session.call(upload)
            finally:
                self._recent.clear()  # a send (even one whose answer was lost) makes the cached history stale
        return _part(layout.files_channel_id, message)

    async def upload_parts(self, layout: VaultLayout, items: Sequence[tuple[Path, str]]) -> tuple[RemotePart, ...]:
        """One album request per 10 documents; each document is named after its `filename`."""
        if not items:
            return ()
        staging = Path(tempfile.mkdtemp(prefix="album-"))
        try:
            paths = [
                await asyncio.to_thread(_named, staging, index, Path(path), name)
                for index, (path, name) in enumerate(items)
            ]
            parts: list[RemotePart] = []
            for offset in range(0, len(paths), ALBUM_SIZE):
                chunk = [str(path) for path in paths[offset : offset + ALBUM_SIZE]]
                async with self._session.transfers.upload_slot():

                    async def upload(client: Any, files: list[str] = chunk) -> Any:
                        channel = await self._session.input_peer(client, layout.files_channel_id)
                        # Small blobs side by side (each has its own byte counter for the bandwidth budget).
                        token = upload_meter.start()
                        try:
                            handles = await asyncio.gather(
                                *(
                                    upload_input_file(client, file, parallel=2, progress=self._progress(token))
                                    for file in files
                                )
                            )
                        finally:
                            upload_meter.finish(token)
                        return await client.send_file(channel, list(handles), force_document=True, silent=True)

                    try:
                        messages = await self._session.call(upload)
                    finally:
                        self._recent.clear()
                if not isinstance(messages, list) or len(messages) != len(chunk):
                    raise StorageUnavailableError(StorageBackend.TELEGRAM.value)
                parts.extend(_part(layout.files_channel_id, message) for message in messages)
            return tuple(parts)
        finally:
            await asyncio.to_thread(shutil.rmtree, staging, True)

    async def find_part(self, layout: VaultLayout, filename: str, size_bytes: int) -> RemotePart | None:
        """An already sent, unedited part document named `filename` of exactly `size_bytes`, or `None`.

        A send whose answer was lost (crash, dropped connection) still leaves the message in the channel; the blob
        store asks this before sending that part again, so a retry adopts it instead of posting a duplicate.

        Reads the recent history once (plain `getHistory`; `messages.search` is rate limited hard and an album of
        resumed items would fire one per item) and reuses it for `FIND_CACHE_SECONDS`.
        """
        for message in await self._recent_messages(layout.files_channel_id):
            if _is_part(message, filename, size_bytes):
                return _part(layout.files_channel_id, message)
        return None

    async def _recent_messages(self, channel_id: int) -> list[Any]:
        async with self._recent_lock:
            cached = self._recent.get(channel_id)
            if cached is not None and self._clock() - cached[0] < FIND_CACHE_SECONDS:
                return cached[1]

            async def read(client: Any) -> list[Any]:
                channel = await self._session.input_peer(client, channel_id)
                return [message async for message in client.iter_messages(channel, limit=FIND_RECENT_LIMIT)]

            messages = await self._session.call(read)
            self._recent[channel_id] = (self._clock(), messages)
            return messages

    async def download_part(self, part: RemotePart, destination: Path, *, fast_lane: bool = False) -> Path:
        destination = Path(destination)
        destination.parent.mkdir(parents=True, exist_ok=True)
        # Resolve documents before acquiring a transfer slot so a burst of grid thumbnails coalesces into one
        # `get_messages(ids=[...])` RPC instead of being throttled to the 3-slot stream concurrency.
        prefetched = (
            await self._resolve_document(part.channel_id, part.message_id, force_refresh=False, coalesce=True)
            if fast_lane
            else None
        )
        slot = self._session.transfers.thumbnail_slot() if fast_lane else self._session.transfers.download_slot()
        async with slot:
            with destination.open("wb") as handle:  # noqa: ASYNC230  streamed chunk writes

                async def write(chunk: bytes) -> bool:
                    handle.write(chunk)
                    return True

                written = await self._stream(part, 0, write, coalesce=fast_lane, initial_document=prefetched)
        if written != part.size_bytes:
            destination.unlink(missing_ok=True)
            raise IntegrityError("blob_part")
        return destination

    async def read_part_range(self, part: RemotePart, offset: int, length: int) -> bytes:
        if offset < 0 or length < 0:
            raise ValidationFailedError("Range offset and length cannot be negative")
        if length == 0 or offset >= part.size_bytes:
            return b""
        aligned = offset - offset % REQUEST_SIZE
        needed = offset - aligned + length
        buffer = bytearray()

        async def collect(chunk: bytes) -> bool:
            buffer.extend(chunk)
            return len(buffer) < needed

        async with self._session.transfers.download_slot():
            await self._stream(part, aligned, collect, coalesce=False)
        return bytes(buffer[offset - aligned : offset - aligned + length])

    async def delete_parts(self, parts: tuple[RemotePart, ...]) -> None:
        by_channel: dict[int, list[int]] = defaultdict(list)
        for part in parts:
            by_channel[part.channel_id].append(part.message_id)
            self._doc_cache.pop((part.channel_id, part.message_id), None)
        for channel_id, message_ids in by_channel.items():

            async def delete(client: Any, channel_id: int = channel_id, ids: list[int] = message_ids) -> None:
                channel = await self._session.input_peer(client, channel_id)
                await client.delete_messages(channel, ids)

            await self._session.call(delete)

    async def _stream(
        self,
        part: RemotePart,
        offset: int,
        sink: Any,
        *,
        coalesce: bool = False,
        initial_document: Any = None,
    ) -> int:
        """Feed chunks from `offset` to `sink` until it returns False; returns the bytes delivered.

        The position survives retries (flood waits) and file reference refreshes, so no byte is delivered twice.
        """
        position = offset
        force_refresh = False
        document = initial_document
        for _ in range(FILE_REFERENCE_RETRIES + 1):
            if document is None or force_refresh:
                document = await self._resolve_document(
                    part.channel_id,
                    part.message_id,
                    force_refresh=force_refresh,
                    coalesce=coalesce and not force_refresh,
                )
            if document is None:
                raise StorageUnavailableError(StorageBackend.TELEGRAM.value)

            async def pump(client: Any, source: Any = document) -> bool:
                nonlocal position
                stream = client.iter_download(
                    source, offset=position, request_size=REQUEST_SIZE, file_size=part.size_bytes
                )
                try:
                    async for chunk in stream:
                        position += len(chunk)
                        if not await sink(bytes(chunk)):
                            break
                except (errors.FileReferenceExpiredError, errors.FileReferenceInvalidError):
                    return False
                finally:
                    close = getattr(stream, "close", None)
                    if close is not None:
                        await close()
                return True

            if await self._session.call(pump):
                return position - offset
            self._doc_cache.pop((part.channel_id, part.message_id), None)
            force_refresh = True
        raise StorageUnavailableError(StorageBackend.TELEGRAM.value)

    async def _resolve_document(self, channel_id: int, message_id: int, *, force_refresh: bool, coalesce: bool) -> Any:
        key = (channel_id, message_id)
        if not force_refresh:
            cached = self._doc_cache.get(key)
            if cached is not None and self._clock() - cached[0] < DOC_CACHE_TTL_SECONDS:
                self._doc_cache.move_to_end(key)
                return cached[1]
            self._doc_cache.pop(key, None)
        if not coalesce or self._coalesce_seconds <= 0:
            message = await self._fetch_single_message(channel_id, message_id)
            document = getattr(message, "document", None) if message is not None else None
            if document is not None:
                self._cache_document(channel_id, message_id, document)
            return document
        loop = asyncio.get_running_loop()
        future: asyncio.Future[Any] = loop.create_future()
        pending = self._pending_fetches[channel_id]
        pending.setdefault(message_id, []).append(future)
        if len(pending) >= FETCH_BATCH_LIMIT:
            task = self._flush_tasks.pop(channel_id, None)
            if task is not None:
                task.cancel()
            bg = asyncio.create_task(self._flush_channel_fetches(channel_id))
            self._bg_tasks.add(bg)
            bg.add_done_callback(self._bg_tasks.discard)
        elif channel_id not in self._flush_tasks:
            self._flush_tasks[channel_id] = asyncio.create_task(self._delayed_flush(channel_id))
        return await future

    async def _delayed_flush(self, channel_id: int) -> None:
        try:
            await asyncio.sleep(self._coalesce_seconds)
        except asyncio.CancelledError:
            return
        self._flush_tasks.pop(channel_id, None)
        await self._flush_channel_fetches(channel_id)

    async def _flush_channel_fetches(self, channel_id: int) -> None:
        pending = self._pending_fetches.pop(channel_id, None)
        if not pending:
            return
        message_ids = list(pending.keys())
        try:
            if len(message_ids) == 1:
                message = await self._fetch_single_message(channel_id, message_ids[0])
                resolved: dict[int, Any] = {message_ids[0]: message}
            else:
                resolved = await self._fetch_many_messages(channel_id, message_ids)
        except BaseException as exc:  # noqa: BLE001 - propagate any transport or cancellation error to waiting callers
            for futures in pending.values():
                for fut in futures:
                    if not fut.done():
                        fut.set_exception(exc)
            return
        for msg_id, futures in pending.items():
            message = resolved.get(msg_id)
            document = getattr(message, "document", None) if message is not None else None
            if document is not None:
                self._cache_document(channel_id, msg_id, document)
            for fut in futures:
                if not fut.done():
                    fut.set_result(document)

    async def _fetch_single_message(self, channel_id: int, message_id: int) -> Any:
        async def fetch(client: Any) -> Any:
            channel = await self._session.input_peer(client, channel_id)
            return await client.get_messages(channel, ids=message_id)

        return await self._session.call(fetch)

    async def _fetch_many_messages(self, channel_id: int, message_ids: list[int]) -> dict[int, Any]:
        async def fetch(client: Any) -> Any:
            channel = await self._session.input_peer(client, channel_id)
            return await client.get_messages(channel, ids=message_ids)

        raw = await self._session.call(fetch)
        items = raw if isinstance(raw, list) else [raw]
        resolved: dict[int, Any] = {}
        for index, message in enumerate(items):
            if message is None:
                continue
            msg_id = int(getattr(message, "id", message_ids[index] if index < len(message_ids) else -1))
            resolved[msg_id] = message
        return resolved

    def _cache_document(self, channel_id: int, message_id: int, document: Any) -> None:
        key = (channel_id, message_id)
        self._doc_cache[key] = (self._clock(), document)
        self._doc_cache.move_to_end(key)
        while len(self._doc_cache) > DOC_CACHE_MAX_ENTRIES:
            self._doc_cache.popitem(last=False)

    def _progress(self, token: int | None = None) -> Any:
        sent = 0

        async def progress(current: float, total: float) -> None:
            nonlocal sent
            del total
            delta = int(current) - sent
            if delta > 0:
                sent = int(current)
                if token is not None:
                    upload_meter.add(token, delta)
                await self._session.transfers.consume_upload(delta)

        return progress


def _part(channel_id: int, message: Any) -> RemotePart:
    size = getattr(getattr(message, "file", None), "size", None)
    if size is None:
        raise StorageUnavailableError(StorageBackend.TELEGRAM.value)
    return RemotePart(channel_id=channel_id, message_id=int(message.id), size_bytes=int(size))


def _is_part(message: Any, filename: str, size_bytes: int) -> bool:
    file = getattr(message, "file", None)
    if file is None or getattr(message, "document", None) is None or getattr(message, "edit_date", None) is not None:
        return False
    return bool(file.name == filename and file.size == size_bytes)


def _named(staging: Path, index: int, source: Path, filename: str) -> Path:
    """`source` reachable under `filename` (albums take document names from paths)."""
    if source.name == filename:
        return source
    directory = staging / str(index)
    directory.mkdir()
    target = directory / Path(filename).name
    try:
        os.link(source, target)
    except OSError:
        shutil.copyfile(source, target)
    return target
