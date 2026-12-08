from __future__ import annotations

import hashlib
from pathlib import Path

import pytest

from bento.domain.file_io import IO_CHUNK_BYTES, sha256_file
from bento.domain.indexing import ocr_block_id
from bento.domain.sync_codec import b64url_encode


@pytest.mark.parametrize("size", [0, 5, IO_CHUNK_BYTES, IO_CHUNK_BYTES + 3])
def test_sha256_file_matches_hashlib_across_chunk_boundaries(tmp_path: Path, size: int) -> None:
    data = bytes(range(256)) * (size // 256) + b"x" * (size % 256)
    path = tmp_path / "blob.bin"
    path.write_bytes(data)

    assert sha256_file(path) == hashlib.sha256(data).hexdigest()
    assert sha256_file(path, chunk_bytes=7) == hashlib.sha256(data).hexdigest()


def test_sha256_file_known_vector(tmp_path: Path) -> None:
    path = tmp_path / "hello.txt"
    path.write_bytes(b"hello")

    assert sha256_file(path) == "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824"


def test_ocr_block_id_is_stable_and_distinct() -> None:
    expected = hashlib.sha1(b"asset-1:page.png:0", usedforsecurity=False).hexdigest()[:16]

    assert ocr_block_id("asset-1", "page.png", 0) == f"ocr_{expected}"
    assert ocr_block_id("asset-1", "page.png", 0) == ocr_block_id("asset-1", "page.png", 0)
    assert ocr_block_id("asset-1", "page.png", 1) != ocr_block_id("asset-1", "page.png", 0)


@pytest.mark.parametrize(
    ("data", "encoded"),
    [(b"", ""), (b"\xfb", "-w"), (b"\xfb\xff", "-_8"), (b"\xfb\xff\xbf", "-_-_")],
)
def test_b64url_encode_is_unpadded_url_safe(data: bytes, encoded: str) -> None:
    assert b64url_encode(data) == encoded
