from __future__ import annotations

import struct

import pytest

from bento.domain.errors import IntegrityError, ValidationFailedError
from bento.domain.thumbnail_pack import (
    HEADER_STRUCT,
    MAX_PACK_ENTRIES,
    MAX_PACK_ENTRY_BYTES,
    PackEntryInput,
    PackFormat,
    decode_pack_index,
    encode_pack,
    extract_entry,
    sniff_pack_format,
)


def test_pack_round_trip_sorts_entries_and_extracts_exact_bytes() -> None:
    webp_bytes = b"RIFF\x10\x00\x00\x00WEBPVP8 fake-webp-payload"
    jpeg_bytes = b"\xff\xd8\xff\xe0fake-jpeg-payload"
    raw = encode_pack(
        [
            PackEntryInput("asset_b", 256, 192, sniff_pack_format(jpeg_bytes), jpeg_bytes),
            PackEntryInput("asset_a", 192, 256, sniff_pack_format(webp_bytes), webp_bytes),
        ]
    )

    parsed = decode_pack_index(raw)
    assert parsed.total_bytes == len(raw)
    assert [(e.asset_id, e.width, e.height, e.fmt) for e in parsed.entries] == [
        ("asset_a", 192, 256, PackFormat.WEBP),
        ("asset_b", 256, 192, PackFormat.JPEG),
    ]
    assert extract_entry(raw, parsed.entries[0], parsed.payload_offset) == webp_bytes
    assert extract_entry(raw, parsed.entries[1], parsed.payload_offset) == jpeg_bytes


def test_encode_pack_rejects_empty_duplicates_and_bounds() -> None:
    with pytest.raises(ValidationFailedError):
        encode_pack([])
    with pytest.raises(ValidationFailedError):
        encode_pack(
            [
                PackEntryInput("asset_1", 10, 10, PackFormat.WEBP, b"a"),
                PackEntryInput("asset_1", 10, 10, PackFormat.WEBP, b"b"),
            ]
        )
    with pytest.raises(ValidationFailedError):
        encode_pack([PackEntryInput("asset_1", 10, 10, PackFormat.WEBP, b"x" * (MAX_PACK_ENTRY_BYTES + 1))])
    with pytest.raises(ValidationFailedError):
        encode_pack(
            [PackEntryInput(f"asset_{i}", 10, 10, PackFormat.WEBP, b"x") for i in range(MAX_PACK_ENTRIES + 1)]
        )


def test_decode_pack_rejects_corrupt_header_truncation_and_overlapping_slices() -> None:
    valid = encode_pack([PackEntryInput("asset_1", 256, 144, PackFormat.WEBP, b"RIFF1234WEBP")])

    # Bad magic
    with pytest.raises(IntegrityError):
        decode_pack_index(b"NOPE" + valid[4:])
    # Truncated payload
    with pytest.raises(IntegrityError):
        decode_pack_index(valid[:-1])
    # Overlapping slices in crafted pack
    id_a = b"a"
    id_b = b"b"
    rec = struct.Struct(">HHBBII")
    idx = bytes((1,)) + id_a + rec.pack(10, 10, 1, 0, 0, 5) + bytes((1,)) + id_b + rec.pack(10, 10, 1, 0, 3, 5)
    crafted = HEADER_STRUCT.pack(b"BTP1", 1, 0, 2, len(idx), 0) + idx + b"01234567"
    with pytest.raises(IntegrityError):
        decode_pack_index(crafted)
