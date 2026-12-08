from __future__ import annotations

import pytest

from bento.adapters.repositories.pagination import decode_offset_cursor


@pytest.mark.parametrize(
    ("cursor", "offset"),
    [(None, 0), ("0", 0), ("25", 25), ("-4", 0), ("", 0), ("abc", 0), ("1.5", 0), (" 7 ", 7)],
)
def test_decode_offset_cursor(cursor: str | None, offset: int) -> None:
    assert decode_offset_cursor(cursor) == offset
