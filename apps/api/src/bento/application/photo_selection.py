"""Server-side photo selections (`POST /photos/selection`): "select all / a day / a month" over items the client
never loaded. In memory only (process-local), short-lived, bounded in size and number."""

from __future__ import annotations

import secrets
import threading
from collections import OrderedDict
from dataclasses import dataclass
from datetime import datetime, timedelta

from bento.domain.errors import DomainError, ValidationFailedError
from bento.ports.repositories import ClockPort

SELECTION_TTL = timedelta(minutes=10)
MAX_SELECTION_IDS = 100_000
MAX_SELECTIONS = 32


class SelectionNotFoundError(DomainError):
    def __init__(self, selection_id: str) -> None:
        super().__init__("selection_not_found", "Selection not found or expired", {"selection_id": selection_id})


@dataclass(frozen=True, slots=True)
class PhotoSelection:
    id: str
    asset_ids: tuple[str, ...]
    expires_at: datetime

    @property
    def count(self) -> int:
        return len(self.asset_ids)


class PhotoSelectionStore:
    def __init__(
        self,
        *,
        clock: ClockPort,
        ttl: timedelta = SELECTION_TTL,
        max_ids: int = MAX_SELECTION_IDS,
        max_selections: int = MAX_SELECTIONS,
    ) -> None:
        self._clock = clock
        self._ttl = ttl
        self._max_ids = max_ids
        self._max_selections = max_selections
        self._selections: OrderedDict[str, PhotoSelection] = OrderedDict()
        self._lock = threading.Lock()

    @property
    def max_ids(self) -> int:
        return self._max_ids

    def create(self, asset_ids: tuple[str, ...]) -> PhotoSelection:
        unique = tuple(dict.fromkeys(asset_ids))
        if len(unique) > self._max_ids:
            raise ValidationFailedError("Selection is too large", {"count": len(unique), "max": self._max_ids})
        selection = PhotoSelection(
            id="sel_" + secrets.token_urlsafe(16), asset_ids=unique, expires_at=self._clock.now() + self._ttl
        )
        with self._lock:
            self._expire()
            self._selections[selection.id] = selection
            while len(self._selections) > self._max_selections:
                self._selections.popitem(last=False)
        return selection

    def get(self, selection_id: str) -> PhotoSelection:
        with self._lock:
            self._expire()
            selection = self._selections.get(selection_id)
        if selection is None:
            raise SelectionNotFoundError(selection_id)
        return selection

    def _expire(self) -> None:
        now = self._clock.now()
        for key in [key for key, value in self._selections.items() if value.expires_at <= now]:
            del self._selections[key]
