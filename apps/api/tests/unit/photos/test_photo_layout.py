from __future__ import annotations

import hashlib
import re
from datetime import date

import pytest

from bento.domain.photo_layout import (
    MONTH_NAMES_ES,
    PHOTOS_ROOT_NAME,
    Placement,
    photo_folder_ids,
    photo_folder_names,
    unique_filename,
)


def test_folder_names() -> None:
    assert PHOTOS_ROOT_NAME == "Fotos"
    assert photo_folder_names(date(2026, 11, 29)) == ("Fotos", "2026", "2026-11 noviembre")
    assert photo_folder_names(date(2024, 1, 1)) == ("Fotos", "2024", "2024-01 enero")
    assert len(MONTH_NAMES_ES) == 12
    assert MONTH_NAMES_ES[8] == "septiembre"


def test_folder_ids_are_deterministic_and_shaped_like_new_ids() -> None:
    root, year, month = photo_folder_ids(date(2026, 11, 29))
    assert photo_folder_ids(date(2026, 11, 1)) == (root, year, month)
    for value in (root, year, month):
        assert re.fullmatch(r"folder_[0-9a-f]{32}", value)
    expected = "folder_" + hashlib.sha256(b"bento/photo-layout/v1/2026-11").hexdigest()[:32]
    assert month == expected
    assert root == "folder_" + hashlib.sha256(b"bento/photo-layout/v1/root").hexdigest()[:32]
    assert year == "folder_" + hashlib.sha256(b"bento/photo-layout/v1/2026").hexdigest()[:32]


def test_folder_ids_differ_per_month_and_year() -> None:
    a = photo_folder_ids(date(2026, 11, 1))
    b = photo_folder_ids(date(2026, 12, 1))
    c = photo_folder_ids(date(2025, 11, 1))
    assert a[0] == b[0] == c[0]
    assert a[1] == b[1] != c[1]
    assert len({a[2], b[2], c[2]}) == 3


@pytest.mark.parametrize(
    ("name", "taken", "expected"),
    [
        ("a.jpg", [], "a.jpg"),
        ("a.jpg", ["a.jpg"], "a (2).jpg"),
        ("a.jpg", ["a.jpg", "a (2).jpg"], "a (3).jpg"),
        ("A.JPG", ["a.jpg"], "A (2).JPG"),
        ("a.jpg", ["A.JPG", "A (2).jpg"], "a (3).jpg"),
        ("PXL_1.MP.jpg", ["PXL_1.MP.jpg"], "PXL_1.MP (2).jpg"),
        ("notes", ["notes"], "notes (2)"),
        (".hidden", [".hidden"], ".hidden (2)"),
        ("trailing.", ["trailing."], "trailing. (2)"),
        ("b.jpg", ["a.jpg"], "b.jpg"),
    ],
)
def test_unique_filename(name: str, taken: list[str], expected: str) -> None:
    assert unique_filename(name, taken) == expected


def test_placement_values() -> None:
    assert Placement.AUTO == "auto"
    assert Placement.MANUAL == "manual"
