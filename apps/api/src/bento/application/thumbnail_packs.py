"""Encrypted thumbnail pack reader (coalesced download + slice serving) and builder."""

from __future__ import annotations

import asyncio
import hashlib
import logging
import os
import uuid
from collections.abc import Callable
from dataclasses import dataclass
from datetime import timedelta
from pathlib import Path

from bento.application.content import AssetContentService, ContentCachePort
from bento.application.storage_pipeline import RemoteStoreProvider
from bento.domain.assets import AssetMetadata
from bento.domain.errors import DomainError, IntegrityError
from bento.domain.spaces import PERSONAL_SPACE_ID
from bento.domain.storage import BlobKind, StorageBackend
from bento.domain.thumbnail_pack import (
    MAX_PACK_ENTRY_BYTES,
    PackEntryInput,
    PackFormat,
    decode_pack_index,
    encode_pack,
    extract_entry,
    sniff_pack_format,
)
from bento.ports.repositories import ClockPort
from bento.ports.thumbnail_packs import ThumbnailPackCatalogPort

LOGGER = logging.getLogger("bento.thumbnail_packs")

FIRST_PACK_THRESHOLD = 50
REGULAR_PACK_THRESHOLD = 20
IDLE_PACK_THRESHOLD = 10
IDLE_PACK_WAIT = timedelta(seconds=60)
TARGET_PACK_ENTRIES = 200
TARGET_PACK_PAYLOAD_BYTES = 1_500_000
PREFETCH_MAX_PACKS = 2
PREFETCH_MAX_BYTES = 2 * 1024 * 1024

ThumbnailTranscoder = Callable[[Path], tuple[bytes, int, int, PackFormat] | None]


@dataclass(frozen=True, slots=True)
class PackedThumbnail:
    data: bytes
    mime_type: str
    etag: str


class ThumbnailPackReader:
    """Serves micro-thumbnails from `.tpack` files, coalescing concurrent grid requests per pack."""

    def __init__(
        self,
        *,
        catalog: ThumbnailPackCatalogPort,
        content: AssetContentService,
        cache: ContentCachePort,
    ) -> None:
        self._catalog = catalog
        self._content = content
        self._cache = cache
        self._pack_locks: dict[str, asyncio.Lock] = {}

    async def read_thumbnail(self, asset_id: str) -> PackedThumbnail | None:
        lookup = await self._catalog.lookup_for_asset(asset_id)
        if lookup is None:
            return None
        etag = f"{lookup.pack_id}:{asset_id}"

        # Fast path: pack is cached on disk and this entry's byte range is already indexed.
        if (
            lookup.payload_offset is not None
            and lookup.byte_offset is not None
            and lookup.byte_length is not None
            and lookup.byte_length > 0
        ):
            local_path = await self._content.local_path(lookup.blob_ref)
            if local_path is not None:
                data = await self._read_slice(
                    lookup.blob_ref.id, local_path, lookup.payload_offset + lookup.byte_offset, lookup.byte_length
                )
                if len(data) == lookup.byte_length:
                    fmt = lookup.fmt or sniff_pack_format(data)
                    return PackedThumbnail(data=data, mime_type=fmt.mime_type, etag=etag)

        # Slow path: coalesce all concurrent requests for this pack into one download + index pass.
        lock = self._pack_locks.setdefault(lookup.pack_id, asyncio.Lock())
        try:
            async with lock:
                pack_path = await self._content.blob_path(lookup.blob_ref)
                raw = await asyncio.to_thread(pack_path.read_bytes)
                parsed = decode_pack_index(raw)
                await self._catalog.populate_offsets(
                    pack_id=lookup.pack_id, entries=parsed.entries, payload_offset=parsed.payload_offset
                )
        finally:
            if not lock.locked():
                self._pack_locks.pop(lookup.pack_id, None)

        by_asset = {entry.asset_id: entry for entry in parsed.entries}
        entry = by_asset.get(asset_id)
        if entry is None:
            return None
        data = extract_entry(raw, entry, parsed.payload_offset)
        return PackedThumbnail(data=data, mime_type=entry.fmt.mime_type, etag=etag)

    async def prefetch_newest(self, *, max_packs: int = PREFETCH_MAX_PACKS, max_bytes: int = PREFETCH_MAX_BYTES) -> int:
        """Download and index the newest 1–2 uncached packs so top-of-timeline tiles load with 0 ms network latency."""
        candidates = await self._catalog.newest_packs(limit=max_packs)
        fetched = 0
        spent = 0
        for item in candidates:
            if spent + item.size_bytes > max_bytes:
                break
            if await self._content.local_path(item.blob_ref) is not None:
                continue
            lock = self._pack_locks.setdefault(item.pack_id, asyncio.Lock())
            try:
                async with lock:
                    if await self._content.local_path(item.blob_ref) is not None:
                        continue
                    pack_path = await self._content.blob_path(item.blob_ref)
                    raw = await asyncio.to_thread(pack_path.read_bytes)
                    parsed = decode_pack_index(raw)
                    await self._catalog.populate_offsets(
                        pack_id=item.pack_id, entries=parsed.entries, payload_offset=parsed.payload_offset
                    )
                    fetched += 1
                    spent += item.size_bytes
            except (DomainError, OSError, IntegrityError) as exc:
                LOGGER.debug("Skipping thumbnail pack prefetch %s: %s", item.pack_id, exc)
            finally:
                if not lock.locked():
                    self._pack_locks.pop(item.pack_id, None)
        return fetched

    async def _read_slice(self, blob_id: str, path: Path, offset: int, length: int) -> bytes:
        with self._cache.lease(blob_id):
            return await asyncio.to_thread(_read_file_slice, path, offset, length)


class ThumbnailPackBuilder:
    """Bundles locally available micro-thumbnails into newest-first encrypted `.tpack` blobs."""

    def __init__(
        self,
        *,
        catalog: ThumbnailPackCatalogPort,
        content: AssetContentService,
        cache: ContentCachePort,
        remote: RemoteStoreProvider,
        clock: ClockPort,
        transcoder: ThumbnailTranscoder | None = None,
    ) -> None:
        self._catalog = catalog
        self._content = content
        self._cache = cache
        self._remote = remote
        self._clock = clock
        self._transcoder = transcoder

    async def pack_pending(self, *, force: bool = False, space_id: str = PERSONAL_SPACE_ID) -> int:
        """Build and upload `.tpack` bundles for the unpacked local/cached micro-thumbnails of one space (packs live
        in that space). Returns packs created."""
        store = self._remote()
        if store is None:
            return 0
        candidates = await self._catalog.unpacked_candidates(limit=500, space_id=space_id)
        if not candidates:
            return 0

        ready: list[tuple[str, str | None, Path, int, int, object]] = []
        for item in candidates:
            path = await self._content.local_path(item.thumb_blob_ref)
            if path is None or not path.is_file():
                continue
            ready.append((item.asset_id, item.taken_local, path, item.width or 0, item.height or 0, item.created_at))

        if not ready:
            return 0

        has_packs = await self._catalog.has_any_pack()
        if not force:
            threshold = REGULAR_PACK_THRESHOLD if has_packs else FIRST_PACK_THRESHOLD
            if len(ready) < threshold:
                newest_created = max(item[5] for item in ready)
                idle_ready = (
                    len(ready) >= IDLE_PACK_THRESHOLD and (self._clock.now() - newest_created) >= IDLE_PACK_WAIT
                )
                if not idle_ready:
                    return 0

        created = 0
        batch_limit = FIRST_PACK_THRESHOLD if (not has_packs and not force) else TARGET_PACK_ENTRIES
        cursor = 0
        while cursor < len(ready):
            if not force and created > 0 and (len(ready) - cursor) < REGULAR_PACK_THRESHOLD:
                break
            entries: list[PackEntryInput] = []
            taken_dates: list[str] = []
            payload_bytes = 0
            while cursor < len(ready) and len(entries) < batch_limit:
                asset_id, taken_local, path, width, height, _created_at = ready[cursor]
                entry = await asyncio.to_thread(self._prepare_entry, asset_id, path, width, height)
                cursor += 1
                if entry is None:
                    continue
                if entries and payload_bytes + len(entry.data) > TARGET_PACK_PAYLOAD_BYTES:
                    cursor -= 1
                    break
                entries.append(entry)
                if taken_local:
                    taken_dates.append(taken_local)
                payload_bytes += len(entry.data)
            if not entries:
                continue

            pack_bytes = encode_pack(entries)
            parsed = decode_pack_index(pack_bytes)
            pack_id = f"tpack_{uuid.uuid4().hex}"
            digest = hashlib.sha256(pack_bytes).hexdigest()
            temp_path = self._cache.path_for(f".staging-{pack_id}.tpack")
            temp_path.parent.mkdir(parents=True, exist_ok=True)
            await asyncio.to_thread(temp_path.write_bytes, pack_bytes)
            try:
                metadata = AssetMetadata(
                    original_filename=f"{pack_id}.tpack",
                    mime_type="application/octet-stream",
                    size_bytes=len(pack_bytes),
                    sha256=digest,
                )
                remote_ref = await store.store(
                    str(temp_path),
                    asset_id=None,
                    kind=BlobKind.THUMBNAIL_PACK,
                    metadata=metadata,
                    space_id=space_id,
                )
                if remote_ref.backend != StorageBackend.TELEGRAM or not remote_ref.parts:
                    raise IntegrityError("thumbnail_pack")
                final_path = self._cache.path_for(remote_ref.id)
                final_path.parent.mkdir(parents=True, exist_ok=True)
                await asyncio.to_thread(os.replace, temp_path, final_path)
            except BaseException:
                temp_path.unlink(missing_ok=True)
                raise

            await self._cache.register(remote_ref.id, final_path, len(pack_bytes))
            await self._catalog.save_pack(
                pack_id=pack_id,
                blob_ref=remote_ref,
                min_taken_local=min(taken_dates) if taken_dates else None,
                max_taken_local=max(taken_dates) if taken_dates else None,
                entries=parsed.entries,
                payload_offset=parsed.payload_offset,
                created_at=self._clock.now(),
            )
            created += 1
            batch_limit = TARGET_PACK_ENTRIES
        return created

    def _prepare_entry(self, asset_id: str, path: Path, width: int, height: int) -> PackEntryInput | None:
        try:
            raw = path.read_bytes()
        except OSError:
            return None
        if not raw:
            return None
        fmt = sniff_pack_format(raw)
        # Transcode oversized or legacy JPEG thumbnails down to compact 256px WebP when transcoder is available.
        if self._transcoder is not None and (fmt != PackFormat.WEBP or len(raw) > 10_000):
            converted = self._transcoder(path)
            if converted is not None:
                c_bytes, c_w, c_h, c_fmt = converted
                if 0 < len(c_bytes) <= MAX_PACK_ENTRY_BYTES and (
                    len(c_bytes) < len(raw) or len(raw) > MAX_PACK_ENTRY_BYTES
                ):
                    return PackEntryInput(asset_id=asset_id, width=c_w, height=c_h, fmt=c_fmt, data=c_bytes)
        if len(raw) > MAX_PACK_ENTRY_BYTES:
            return None
        return PackEntryInput(asset_id=asset_id, width=width, height=height, fmt=fmt, data=raw)


def _read_file_slice(path: Path, offset: int, length: int) -> bytes:
    with path.open("rb") as handle:
        handle.seek(offset)
        return handle.read(length)
