"""`TimeZonePort` on Android: the device zone from the conditions bridge (`TimeZone.getDefault().id`)."""

from __future__ import annotations

from typing import Any

from bento.adapters.android.bridge import time_zone_id


class BridgeTimeZone:
    def __init__(self, bridge: Any) -> None:
        self._bridge = bridge

    def current_zone(self) -> str | None:
        return time_zone_id(self._bridge)
