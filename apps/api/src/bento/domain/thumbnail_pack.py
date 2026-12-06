"""Encrypted thumbnail pack (`BTP1`) container codec: pure domain logic, no IO.

A pack bundles 1..512 micro-thumbnails (256 px WebP or JPEG) into one immutable binary blob that is
then encrypted with Bento's streaming AEAD v2 (`BNT2`) and uploaded as a single Telegram document.
See `docs/architecture/thumbnails.md` §3.1.
"""

from __future__ import annotations

import struct
from collections.abc import Sequence
from dataclasses import dataclass
from enum import IntEnum

from bento.domain.errors import IntegrityError, ValidationFailedError

PACK_MAGIC = b"BTP1"
PACK_VERSION = 1
HEADER_STRUCT = struct.Struct(">4sBBHII")
HEADER_SIZE = HEADER_STRUCT.size  # 16 bytes
ENTRY_FIXED_STRUCT = struct.Struct(">HHBBII")  # width u16, height u16, format u8, reserved u8, offset u32, length u32

MAX_PACK_BYTES = 2 * 1024 * 1024
MAX_PACK_ENTRIES = 512
MAX_PACK_ENTRY_BYTES = 64 * 1024
MAX_ASSET_ID_BYTES = 64


class PackFormat(IntEnum):
    WEBP = 1
    JPEG = 2

    @property
    def mime_type(self) -> str:
        return "image/webp" if self == PackFormat.WEBP else "image/jpeg"

    @property
    def label(self) -> str:
        return "webp" if self == PackFormat.WEBP else "jpeg"

    @classmethod
    def from_label(cls, value: str | None) -> PackFormat:
        if value and value.lower() in {"webp", "image/webp"}:
            return cls.WEBP
        return cls.JPEG


@dataclass(frozen=True, slots=True)
class PackEntryInput:
    asset_id: str
    width: int
    height: int
    fmt: PackFormat
    data: bytes


@dataclass(frozen=True, slots=True)
class PackIndexEntry:
    asset_id: str
    width: int
    height: int
    fmt: PackFormat
    offset: int
    length: int


@dataclass(frozen=True, slots=True)
class ParsedPackIndex:
    entries: tuple[PackIndexEntry, ...]
    payload_offset: int
    total_bytes: int


def sniff_pack_format(data: bytes) -> PackFormat:
    if len(data) >= 12 and data[:4] == b"RIFF" and data[8:12] == b"WEBP":
        return PackFormat.WEBP
    return PackFormat.JPEG


def encode_pack(entries: Sequence[PackEntryInput]) -> bytes:
    """Encode `entries` into a deterministic `BTP1` pack sorted ascending by `asset_id` UTF-8."""
    if not entries:
        raise ValidationFailedError("Thumbnail pack requires at least one entry")
    if len(entries) > MAX_PACK_ENTRIES:
        raise ValidationFailedError(
            "Too many thumbnail pack entries", {"count": len(entries), "max": MAX_PACK_ENTRIES}
        )

    ordered = sorted(entries, key=lambda item: item.asset_id.encode("utf-8"))
    seen: set[str] = set()
    index_parts: list[bytes] = []
    payload_parts: list[bytes] = []
    offset = 0

    for item in ordered:
        raw_id = item.asset_id.encode("utf-8")
        if not raw_id or len(raw_id) > MAX_ASSET_ID_BYTES:
            raise ValidationFailedError("Invalid asset_id in thumbnail pack", {"asset_id": item.asset_id})
        if item.asset_id in seen:
            raise ValidationFailedError("Duplicate asset_id in thumbnail pack", {"asset_id": item.asset_id})
        seen.add(item.asset_id)

        length = len(item.data)
        if length == 0 or length > MAX_PACK_ENTRY_BYTES:
            raise ValidationFailedError(
                "Invalid thumbnail entry size", {"asset_id": item.asset_id, "size_bytes": length}
            )
        width = max(0, min(int(item.width), 65535))
        height = max(0, min(int(item.height), 65535))
        index_parts.append(
            bytes((len(raw_id),)) + raw_id + ENTRY_FIXED_STRUCT.pack(width, height, int(item.fmt), 0, offset, length)
        )
        payload_parts.append(item.data)
        offset += length

    index_bytes = b"".join(index_parts)
    total_size = HEADER_SIZE + len(index_bytes) + offset
    if total_size > MAX_PACK_BYTES:
        raise ValidationFailedError("Thumbnail pack exceeds size limit", {"size_bytes": total_size})

    header = HEADER_STRUCT.pack(PACK_MAGIC, PACK_VERSION, 0, len(ordered), len(index_bytes), 0)
    return header + index_bytes + b"".join(payload_parts)


def decode_pack_index(data: bytes | memoryview) -> ParsedPackIndex:
    """Parse and strictly validate a `BTP1` pack header and index (fail-closed with `IntegrityError`)."""
    view = memoryview(data)
    total_bytes = len(view)
    if total_bytes < HEADER_SIZE or total_bytes > MAX_PACK_BYTES:
        raise IntegrityError("thumbnail_pack")

    magic, version, flags, entry_count, index_bytes, reserved = HEADER_STRUCT.unpack_from(view, 0)
    if magic != PACK_MAGIC or version != PACK_VERSION or flags != 0 or reserved != 0:
        raise IntegrityError("thumbnail_pack")
    if entry_count < 1 or entry_count > MAX_PACK_ENTRIES:
        raise IntegrityError("thumbnail_pack")

    payload_offset = HEADER_SIZE + index_bytes
    if payload_offset > total_bytes:
        raise IntegrityError("thumbnail_pack")
    payload_size = total_bytes - payload_offset

    cursor = HEADER_SIZE
    seen_ids: set[str] = set()
    ranges: list[tuple[int, int]] = []
    entries: list[PackIndexEntry] = []

    for _ in range(entry_count):
        if cursor + 1 > payload_offset:
            raise IntegrityError("thumbnail_pack")
        id_len = view[cursor]
        cursor += 1
        if id_len < 1 or id_len > MAX_ASSET_ID_BYTES:
            raise IntegrityError("thumbnail_pack")
        if cursor + id_len + ENTRY_FIXED_STRUCT.size > payload_offset:
            raise IntegrityError("thumbnail_pack")
        try:
            asset_id = bytes(view[cursor : cursor + id_len]).decode("utf-8")
        except UnicodeDecodeError as exc:
            raise IntegrityError("thumbnail_pack") from exc
        cursor += id_len
        if asset_id in seen_ids:
            raise IntegrityError("thumbnail_pack")
        seen_ids.add(asset_id)

        width, height, fmt_raw, entry_reserved, offset, length = ENTRY_FIXED_STRUCT.unpack_from(view, cursor)
        cursor += ENTRY_FIXED_STRUCT.size
        if entry_reserved != 0 or length < 1 or length > MAX_PACK_ENTRY_BYTES:
            raise IntegrityError("thumbnail_pack")
        try:
            fmt = PackFormat(fmt_raw)
        except ValueError as exc:
            raise IntegrityError("thumbnail_pack") from exc
        if offset + length > payload_size:
            raise IntegrityError("thumbnail_pack")
        ranges.append((offset, offset + length))
        entries.append(
            PackIndexEntry(asset_id=asset_id, width=width, height=height, fmt=fmt, offset=offset, length=length)
        )

    if cursor != payload_offset:
        raise IntegrityError("thumbnail_pack")

    # Verify byte ranges are non-overlapping.
    ranges.sort()
    prev_end = 0
    for start, end in ranges:
        if start < prev_end:
            raise IntegrityError("thumbnail_pack")
        prev_end = end

    return ParsedPackIndex(entries=tuple(entries), payload_offset=payload_offset, total_bytes=total_bytes)


def extract_entry(pack_bytes: bytes | memoryview, entry: PackIndexEntry, payload_offset: int) -> bytes:
    start = payload_offset + entry.offset
    end = start + entry.length
    if start < payload_offset or end > len(pack_bytes):
        raise IntegrityError("thumbnail_pack")
    return bytes(pack_bytes[start:end])
