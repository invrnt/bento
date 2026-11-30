from __future__ import annotations

from datetime import UTC, datetime, timedelta

import pytest

from bento.application.photo_selection import PhotoSelectionStore, SelectionNotFoundError
from bento.domain.errors import ValidationFailedError


class Clock:
    def __init__(self) -> None:
        self.value = datetime(2026, 11, 29, tzinfo=UTC)

    def now(self) -> datetime:
        return self.value


def test_selection_dedupes_ids_keeps_order_and_expires_after_the_ttl() -> None:
    clock = Clock()
    store = PhotoSelectionStore(clock=clock)
    selection = store.create(("a", "b", "a", "c"))
    assert selection.asset_ids == ("a", "b", "c") and selection.count == 3
    assert selection.id.startswith("sel_")
    clock.value += timedelta(minutes=9)
    assert store.get(selection.id).asset_ids == ("a", "b", "c")
    clock.value += timedelta(minutes=2)
    with pytest.raises(SelectionNotFoundError):
        store.get(selection.id)


def test_selection_size_and_count_are_bounded() -> None:
    store = PhotoSelectionStore(clock=Clock(), max_ids=3, max_selections=2)
    with pytest.raises(ValidationFailedError):
        store.create(("a", "b", "c", "d"))
    first = store.create(("a",))
    second = store.create(("b",))
    third = store.create(("c",))
    with pytest.raises(SelectionNotFoundError):
        store.get(first.id)
    assert store.get(second.id).asset_ids == ("b",) and store.get(third.id).asset_ids == ("c",)
