"""`sync_state` keys owned by the sync engine and typed accessors over the key/value store.

Values are text: integers in decimal, timestamps in ISO-8601 UTC, structured values as compact JSON.
"""

from __future__ import annotations

import json
from datetime import UTC, datetime
from typing import Any

from bento.application.sync.ports import SyncStateStorePort


class SyncStateValues:
    """Typed helpers over `SyncStateStorePort`."""

    def __init__(self, store: SyncStateStorePort) -> None:
        self.store = store

    async def get_json(self, key: str) -> Any:
        raw = await self.store.get_value(key)
        if raw is None:
            return None
        try:
            return json.loads(raw)
        except ValueError:
            return None

    async def set_json(self, key: str, value: Any) -> None:
        await self.store.set_value(key, json.dumps(value, ensure_ascii=False, sort_keys=True, separators=(",", ":")))

    async def get_int(self, key: str, default: int = 0) -> int:
        raw = await self.store.get_value(key)
        try:
            return int(raw) if raw is not None else default
        except ValueError:
            return default

    async def set_int(self, key: str, value: int) -> None:
        await self.store.set_value(key, str(int(value)))

    async def get_datetime(self, key: str) -> datetime | None:
        return parse_timestamp(await self.store.get_value(key))

    async def set_datetime(self, key: str, value: datetime) -> None:
        await self.store.set_value(key, format_timestamp(value))

    async def delete(self, key: str) -> None:
        await self.store.delete_value(key)


def format_timestamp(value: datetime) -> str:
    if value.tzinfo is None:
        value = value.replace(tzinfo=UTC)
    return value.astimezone(UTC).isoformat()


def parse_timestamp(value: str | None) -> datetime | None:
    if not value:
        return None
    try:
        parsed = datetime.fromisoformat(value)
    except ValueError:
        return None
    return parsed if parsed.tzinfo is not None else parsed.replace(tzinfo=UTC)
