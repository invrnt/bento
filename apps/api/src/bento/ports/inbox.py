"""Records of the Telegram Inbox items this device handled (`application/inbox.py`)."""

from __future__ import annotations

from dataclasses import dataclass
from datetime import datetime
from enum import StrEnum


class InboxState(StrEnum):
    QUEUED = "queued"
    DONE = "done"
    FAILED = "failed"
    SKIPPED = "skipped"
    DELETED = "deleted"


@dataclass(frozen=True, slots=True)
class InboxRecord:
    message_id: int
    state: InboxState
    created_at: datetime
    updated_at: datetime
    asset_id: str | None = None
    error_code: str | None = None
