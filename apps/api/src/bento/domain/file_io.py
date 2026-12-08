"""Streaming file helpers shared by every layer (standard library only)."""

from __future__ import annotations

import hashlib
from pathlib import Path

IO_CHUNK_BYTES = 1024 * 1024
"""Read size for streaming files: big enough to amortize syscalls, small enough to keep memory flat."""


def sha256_file(path: Path, *, chunk_bytes: int = IO_CHUNK_BYTES) -> str:
    """Hex SHA-256 of a file, read in `chunk_bytes` blocks."""
    digest = hashlib.sha256()
    with path.open("rb") as handle:
        while chunk := handle.read(chunk_bytes):
            digest.update(chunk)
    return digest.hexdigest()
