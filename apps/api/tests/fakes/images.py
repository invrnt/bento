"""Tiny image files built by hand for the image-format allowlist tests (SEC-02)."""

from __future__ import annotations

import struct
from pathlib import Path


def write_psd(path: Path) -> Path:
    """A minimal valid 2x2 RGB Photoshop file (Pillow opens it when every plugin is enabled)."""
    header = b"8BPS" + struct.pack(">H6xHIIHH", 1, 3, 2, 2, 8, 3)
    path.write_bytes(header + struct.pack(">III", 0, 0, 0) + struct.pack(">H", 0) + bytes(3 * 2 * 2))
    return path
