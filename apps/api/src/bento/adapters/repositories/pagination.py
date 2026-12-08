"""Offset cursors shared by the SQLite repositories, queue and search adapters.

A cursor is the decimal offset of the next page, as returned in `next_cursor`.
"""

from __future__ import annotations


def decode_offset_cursor(cursor: str | None) -> int:
    """Return the offset a cursor encodes; a missing, malformed or negative cursor starts at 0."""
    if cursor is None:
        return 0
    try:
        value = int(cursor)
    except ValueError:
        return 0
    return max(value, 0)
